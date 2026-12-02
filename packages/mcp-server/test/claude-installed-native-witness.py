import argparse
import hashlib
import json
import platform
import shutil
import subprocess
import tarfile
from pathlib import Path


PLUGIN = "semctx@semctx-stable"
PLUGIN_ROOT = Path("plugins/claude-code")
MARKETPLACE = Path(".claude-plugin/marketplace.json")
PATH = "/usr/bin:/bin"


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def main():
    if not __debug__:
        raise RuntimeError("run the installed Claude witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    for name in ("claude", "node", "reference-bun", "installed-native-package", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--repository", type=Path)
    source.add_argument("--marketplace-archive", type=Path)
    parser.add_argument("--source-commit", required=True)
    options = parser.parse_args()
    host_platform = platform.system()
    linux = host_platform == "Linux"
    if linux:
        assert platform.machine() == "aarch64"
        assert {interface.name for interface in Path("/sys/class/net").iterdir()} == {"lo"}, (
            "run the Linux witness in an isolated container with --network none"
        )
        assert options.marketplace_archive is not None
        platform_name = "linux-arm64"
    else:
        assert host_platform == "Darwin" and platform.machine() == "arm64"
        assert options.repository is not None
        platform_name = "darwin-arm64"
    assert shutil.which("bun", path=PATH) is None
    commit = options.source_commit
    assert len(commit) == 40 and all(character in "0123456789abcdef" for character in commit)
    out = options.out.resolve()
    temporary_root = Path("/tmp" if linux else "/private/tmp")
    assert out.is_relative_to(temporary_root) and out != temporary_root
    out.mkdir()

    host = Path(shutil.copy2(options.claude.resolve(strict=True), out / "claude"))
    node = Path(shutil.copy2(options.node.resolve(strict=True), out / "node"))
    reference_bin = out / "reference-bin"
    reference_bin.mkdir()
    shutil.copy2(options.reference_bun.resolve(strict=True), reference_bin / "bun")
    source_package = options.installed_native_package.resolve(strict=True)
    entries = list(source_package.rglob("*"))
    assert all(not path.is_symlink() and (path.is_file() or path.is_dir()) for path in entries)
    installed = out / "native-package"
    shutil.copytree(source_package, installed)
    package = json.loads((installed / "package.json").read_text())
    assert package["name"] == f"semctx-native-preview-{platform_name}" and package["private"] is True
    assert sorted(str(path.relative_to(source_package)) for path in entries if path.is_file()) == sorted(
        ["package.json", *package["files"]]
    )
    native = installed / "semctx-mcp"
    native_hash = digest(native)
    assert native_hash == digest(source_package / "semctx-mcp")

    offline = (
        '(version 1)\n(allow default)\n(deny network*)\n(deny file-write*)\n'
        f'(allow file-write* (subpath {json.dumps(str(out))}))\n'
        '(allow file-write-data (literal "/dev/null"))\n'
    )
    archive_policy = out / "archive.sb"
    archive_policy.write_text(offline)
    policy = out / "offline.sb"
    policy.write_text(offline + '(deny file-read* (subpath "/Users"))\n')
    denial = out / "deny-native.sb"
    denial.write_text(policy.read_text() + f'(deny process-exec (literal {json.dumps(str(native))}))\n')

    archive_home = out / "archive-home"
    archive_home.mkdir()
    archive_temp = out / "archive-temp"
    archive_temp.mkdir()
    git = Path("/usr/bin/git")
    path = PATH
    if not linux:
        git = Path(subprocess.check_output(
            ["/usr/bin/xcrun", "--no-cache", "--find", "git"], text=True, timeout=30,
        ).strip()).resolve(strict=True)
        assert git.is_file() and git != Path("/usr/bin/git")
        tools = out / "tools"
        tools.mkdir()
        (tools / "git").symlink_to(git)
        path = f"{tools}:{PATH}"
        assert shutil.which("bun", path=path) is None
    archive = out / "marketplace.tar"
    legacy_market = out / "legacy-marketplace"
    legacy_market.mkdir()
    if linux:
        archive = options.marketplace_archive.resolve(strict=True)
        with archive.open("rb") as source:
            provenance = subprocess.run(
                ["/usr/bin/git", "get-tar-commit-id"], stdin=source, capture_output=True,
                text=True, timeout=30, check=True,
            ).stdout.strip()
        assert provenance == commit
    else:
        subprocess.run(
            ["/usr/bin/sandbox-exec", "-f", str(archive_policy), str(git), "--no-optional-locks",
             "-C", str(options.repository.resolve(strict=True)), "archive", "--format=tar",
             f"--output={archive}", commit, "compatibility.json", str(MARKETPLACE), str(PLUGIN_ROOT)],
            env={"PATH": path, "HOME": str(archive_home), "TMPDIR": str(archive_temp),
                 "GIT_ALLOW_PROTOCOL": "", "GIT_NO_LAZY_FETCH": "1"},
            check=True, timeout=30,
        )
    with tarfile.open(archive, "r") as contents:
        assert all(
            (member.isfile() or member.isdir())
            and not Path(member.name).is_absolute()
            and ".." not in Path(member.name).parts
            for member in contents.getmembers()
        )
        contents.extractall(legacy_market)
    compatibility = json.loads((legacy_market / "compatibility.json").read_text())
    version = compatibility["hosts"]["claude"]["version"]
    native_market = out / "native-marketplace"
    shutil.copytree(legacy_market, native_market)

    def verify_installation(label, marketplace):
        profile, project, temporary = (out / f"{label}-{name}" for name in ("profile", "project", "temp"))
        for directory in (profile, project, temporary):
            directory.mkdir()
        isolated = {
            "PATH": path, "HOME": str(profile), "CLAUDE_CONFIG_DIR": str(profile), "TMPDIR": str(temporary),
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
            "BUN_RUNTIME_TRANSPILER_CACHE_PATH": "0", "NO_COLOR": "1",
        }

        def run(program, *args, rule=policy, bun_on_path=False):
            env = dict(isolated)
            if bun_on_path:
                env["PATH"] = f"{reference_bin}:{path}"
            launcher = [] if linux else ["/usr/bin/sandbox-exec", "-f", str(rule)]
            mode = None
            if linux and rule == denial:
                mode = native.stat().st_mode & 0o777
                native.chmod(mode & ~0o111)
            try:
                response = subprocess.run(
                    [*launcher, str(program), *args], cwd=project, env=env, stdin=subprocess.DEVNULL,
                    capture_output=True, text=True, timeout=30, check=True,
                )
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
                raise RuntimeError(f"{error}\nstdout: {error.stdout!r}\nstderr: {error.stderr!r}") from error
            finally:
                if mode is not None:
                    native.chmod(mode)
            assert not response.stderr, response.stderr
            return response.stdout

        assert run(host, "--version") == f"{version} (Claude Code)\n"
        if label == "legacy":
            assert run(reference_bin / "bun", "--version") == "1.4.3\n"
        if label == "native":
            tool_versions["nodeVersion"] = run(node, "--version").strip()
            tool_versions["gitVersion"] = run(git, "--version").strip()
            fragment = run(node, str(installed / "semctx-mcp-config.mjs"), "claude")
            assert json.loads(fragment)["mcpServers"]["semctx"]["command"] == str(native)
            (marketplace / PLUGIN_ROOT / ".mcp.json").write_text(fragment)
        assert "Successfully added marketplace: semctx-stable" in run(
            host, "plugin", "marketplace", "add", str(marketplace), "--scope", "user"
        )
        assert f"Successfully installed plugin: {PLUGIN}" in run(
            host, "plugin", "install", PLUGIN, "--scope", "user"
        )
        inventory = run(host, "plugin", "list", "--json")
        if label == "native":
            assert run(host, "plugin", "list", "--json", rule=denial) == inventory
        entries = json.loads(inventory)
        assert len(entries) == 1
        entry = entries[0]
        assert entry["id"] == PLUGIN and entry["enabled"] and entry["scope"] == "user"
        cache = Path(entry.pop("installPath")).relative_to(profile)
        assert cache.name == entry["version"]
        for field in ("installedAt", "lastUpdated"):
            assert isinstance(entry.pop(field), str)
        transport = entry.pop("mcpServers")["semctx"]
        assert transport["env"] == {"SEMCTX_ROOT": "${CLAUDE_PROJECT_DIR}"}

        without_bun = run(host, "mcp", "list")
        if label == "native":
            assert transport["command"] == str(native) and not transport["args"]
            assert f"plugin:semctx:semctx: {native}  - ✔ Connected\n" in without_bun
            second = run(host, "mcp", "list", rule=denial)
            if linux:
                assert f"EACCES: permission denied, posix_spawn '{native}'" in second
            else:
                assert f"EPERM: operation not permitted, posix_spawn '{native}'" in second
        else:
            assert transport["command"] == "bun"
            assert "ENOENT: Executable not found in $PATH: \"bun\"" in without_bun
            second = run(host, "mcp", "list", bun_on_path=True)
            assert "plugin:semctx:semctx: bun --cwd " in second and "✔ Connected" in second
        assert not list(project.iterdir())
        return entry, str(cache), {"withoutBun": without_bun, "control": second}

    tool_versions = {}
    legacy = verify_installation("legacy", legacy_market)
    native_installation = verify_installation("native", native_market)
    assert legacy[:2] == native_installation[:2]
    assert native_installation[0]["version"] == package["version"]
    receipt = {
        **tool_versions,
        "host": f"Claude Code {version}", "hostSha256": digest(host), "platform": platform_name,
        "marketplaceSourceCommit": commit, "marketplaceMode": "local-installed-preview-config-override",
        "nativeMcpSha256": native_hash, "installed": native_installation[0], "cache": native_installation[1],
        "legacyHealth": legacy[2], "nativeHealth": native_installation[2],
    }
    destination = out / "receipt.json"
    destination.write_text(json.dumps(receipt, indent=2) + "\n")
    print(destination)


if __name__ == "__main__":
    main()
