import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

PLUGIN = "semctx@semctx-stable"
PLUGIN_ROOT = Path("plugins/claude-code")
MARKETPLACE = Path(".claude-plugin/marketplace.json")
MIRROR_URL = "https://semctx-marketplace.invalid/fixture.git"
PATH = "/usr/bin:/bin"


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def windows_semctx_endpoint(output):
    endpoints = [line for line in output.splitlines() if line.startswith("plugin:semctx:semctx: ")]
    assert len(endpoints) == 1, output
    return endpoints[0]


def main():
    if not __debug__:
        raise RuntimeError("run the installed Claude witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    for name in ("claude", "node", "reference-bun", "installed-native-package", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--git-mirror", action="store_true")
    parser.add_argument("--windows-git", type=Path)
    parser.add_argument("--windows-mode", choices=("github-runner", "offline-guest"))
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--repository", type=Path)
    source.add_argument("--marketplace-archive", type=Path)
    parser.add_argument("--source-commit", required=True)
    options = parser.parse_args()
    host_platform = platform.system()
    linux = host_platform == "Linux"
    assert not options.git_mirror or linux, "Git mirror witness requires offline Linux ARM64"
    windows = host_platform == "Windows"
    if windows:
        assert platform.machine().lower() in {"amd64", "x86_64"}
        assert options.marketplace_archive is not None and options.windows_git is not None
        assert options.windows_mode is not None
        system_root = Path(os.environ["SystemRoot"]).resolve(strict=True)
        assert system_root.is_absolute() and system_root.is_dir()
        windows_system = {
            "SystemRoot": str(system_root), "SystemDrive": system_root.drive, "WINDIR": str(system_root),
            "ComSpec": str(system_root / "System32/cmd.exe"), "PATHEXT": ".EXE",
            "NoDefaultCurrentDirectoryInExePath": "1",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "NUL",
        }
        if options.windows_mode == "offline-guest":
            powershell = system_root / "System32/WindowsPowerShell/v1.0/powershell.exe"
            active_adapters = subprocess.check_output(
                [str(powershell), "-NoProfile", "-NonInteractive", "-Command",
                 ("$ErrorActionPreference = 'Stop'; "
                  "@(Get-NetIPInterface | Where-Object { $_.ConnectionState -eq 'Connected' "
                  "-and $_.InterfaceIndex -ne 1 }).Count")],
                text=True, timeout=30, env=windows_system,
            ).strip()
            assert active_adapters == "0", "run the Claude witness in a Windows guest without a connected network adapter"
        platform_name = "win32-x64"
    else:
        assert options.windows_git is None and options.windows_mode is None
    if linux:
        assert platform.machine() == "aarch64"
        assert {interface.name for interface in Path("/sys/class/net").iterdir()} == {"lo"}, (
            "run the Linux witness in an isolated container with --network none"
        )
        assert options.marketplace_archive is not None
        platform_name = "linux-arm64"
    elif not windows:
        assert host_platform == "Darwin" and platform.machine() == "arm64"
        assert options.repository is not None
        platform_name = "darwin-arm64"
    assert windows or shutil.which("bun", path=PATH) is None
    commit = options.source_commit
    assert len(commit) == 40 and all(character in "0123456789abcdef" for character in commit)
    out = options.out.resolve()
    temporary_root = Path(tempfile.gettempdir()).resolve() if windows else Path("/tmp" if linux else "/private/tmp")
    assert out.is_relative_to(temporary_root) and out != temporary_root
    out.mkdir()

    suffix = ".exe" if windows else ""
    host = Path(shutil.copy2(options.claude.resolve(strict=True), out / f"claude{suffix}"))
    node = Path(shutil.copy2(options.node.resolve(strict=True), out / f"node{suffix}"))
    reference_bin = out / "reference-bin"
    reference_bin.mkdir()
    legacy_bun = reference_bin / f"bun{suffix}"
    shutil.copy2(options.reference_bun.resolve(strict=True), legacy_bun)
    source_package = options.installed_native_package.resolve(strict=True)
    entries = list(source_package.rglob("*"))
    assert all(not path.is_symlink() and (path.is_file() or path.is_dir()) for path in entries)
    installed = out / "native-package"
    shutil.copytree(source_package, installed)
    package = json.loads((installed / "package.json").read_text())
    assert package["name"] == f"semctx-native-preview-{platform_name}" and package["private"] is True
    assert sorted(path.relative_to(source_package).as_posix() for path in entries if path.is_file()) == sorted(
        ["package.json", *package["files"]]
    )
    native = installed / f"semctx-mcp{suffix}"
    native_hash = digest(native)
    assert native_hash == digest(source_package / native.name)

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
    if windows:
        git = options.windows_git.resolve(strict=True)
        assert git.is_file() and git.name.lower() == "git.exe"
        path = os.pathsep.join((str(git.parent), str(system_root / "System32")))
        for directory in path.split(os.pathsep):
            assert not any((Path(directory) / f"bun{extension}").exists() for extension in ("", ".exe", ".cmd", ".bat", ".com"))
    elif not linux:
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
    if linux or windows:
        archive = options.marketplace_archive.resolve(strict=True)
        with archive.open("rb") as source:
            provenance = subprocess.run(
                [str(git), "get-tar-commit-id"], stdin=source, capture_output=True,
                text=True, timeout=30, check=True,
                env={**windows_system, "PATH": path} if windows else None,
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

        if windows:
            isolated.update(windows_system)
            isolated.update({
                "USERPROFILE": str(profile), "APPDATA": str(profile / "appdata"),
                "LOCALAPPDATA": str(profile / "localappdata"),
                "TEMP": str(temporary), "TMP": str(temporary),
                "ANTHROPIC_BASE_URL": "http://127.0.0.1:1",
                "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1",
            })

        def run(program, *args, rule=policy, bun_on_path=False):
            env = dict(isolated)
            if bun_on_path:
                env["PATH"] = os.pathsep.join((str(reference_bin), path))
            launcher = [] if linux or windows else ["/usr/bin/sandbox-exec", "-f", str(rule)]
            mode = None
            moved = None
            if linux and rule == denial:
                mode = native.stat().st_mode & 0o777
                native.chmod(mode & ~0o111)
            if windows and rule == denial:
                moved = native.with_suffix(".held")
                native.rename(moved)
            try:
                response = subprocess.run(
                    [*launcher, str(program), *args], cwd=project, env=env, stdin=subprocess.DEVNULL,
                    capture_output=True, text=True, encoding="utf-8", timeout=30, check=True,
                )
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
                raise RuntimeError(f"{error}\nstdout: {error.stdout!r}\nstderr: {error.stderr!r}") from error
            finally:
                if mode is not None:
                    native.chmod(mode)
                if moved is not None:
                    moved.rename(native)
            assert not response.stderr, response.stderr
            return response.stdout

        assert run(host, "--version") == f"{version} (Claude Code)\n"
        if label == "legacy":
            assert run(legacy_bun, "--version") == "1.4.3\n"
        mirrored = options.git_mirror and label == "native"
        marketplace_source = str(marketplace)
        if label == "native":
            tool_versions["nodeVersion"] = run(node, "--version").strip()
            tool_versions["gitVersion"] = run(git, "--version").strip()
            manifest = marketplace / PLUGIN_ROOT / ".mcp.json"
            if mirrored:
                config = json.loads(manifest.read_text())
                config["mcpServers"]["semctx"].update(command="${CLAUDE_PLUGIN_ROOT}/dist/semctx-mcp", args=[])
                manifest.write_text(json.dumps(config) + "\n")
                shutil.copy2(native, manifest.parent / "dist/semctx-mcp")
            else:
                fragment = run(node, str(installed / "semctx-mcp-config.mjs"), "claude")
                assert json.loads(fragment)["mcpServers"]["semctx"]["command"] == str(native)
                manifest.write_text(fragment)
        if mirrored:
            marketplace_source = MIRROR_URL
            isolated.update({"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(profile / ".gitconfig"),
                             "GIT_ALLOW_PROTOCOL": "file", "GIT_TERMINAL_PROMPT": "0"})
            subprocess.run([str(git), "config", "--global", f"url.{marketplace.as_uri()}.insteadOf", marketplace_source],
                           env=isolated, check=True, timeout=30)
            fixture_env = {**isolated, "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
                           "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z"}
            for args in (["init","-qb","main"], ["add","-f","."],
                         ["-c","user.name=Fixture","-c","user.email=fixture@example.test",
                          "commit","-qm","Pinned native marketplace fixture"]):
                subprocess.run([str(git), *args], cwd=marketplace, env=fixture_env, check=True, timeout=30)
            fixture_commit = subprocess.check_output([str(git),"rev-parse","HEAD"], cwd=marketplace,
                                                        env=fixture_env, text=True, timeout=30).strip()
            mapped = subprocess.check_output([str(git),"ls-remote",marketplace_source,"HEAD"], cwd=profile,
                                               env=isolated, text=True, timeout=30).split()[0]
            assert mapped == fixture_commit
        assert "Successfully added marketplace: semctx-stable" in run(
            host, "plugin", "marketplace", "add", marketplace_source, "--scope", "user"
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
        location = Path(entry.pop("installPath"))
        cache = location.resolve(strict=True).relative_to(profile.resolve(strict=True)) if windows else location.relative_to(profile)
        assert cache.name == entry["version"]
        for field in ("installedAt", "lastUpdated"):
            assert isinstance(entry.pop(field), str)
        transport = entry.pop("mcpServers")["semctx"]
        assert transport["env"] == {"SEMCTX_ROOT": "${CLAUDE_PROJECT_DIR}"}

        without_bun = run(host, "mcp", "list")
        if mirrored:
            assert transport["command"] == "${CLAUDE_PLUGIN_ROOT}/dist/semctx-mcp" and not transport["args"], transport
            package_binary = marketplace / PLUGIN_ROOT / "dist/semctx-mcp"
            cache_binary = location / "dist/semctx-mcp"
            mirrors = list(profile.glob("plugins/marketplaces/*/" + str(PLUGIN_ROOT) + "/dist/semctx-mcp"))
            assert len(mirrors) == 1, (mirrors, without_bun, list(profile.rglob(".git")))
            mirror_binary = mirrors[0]
            plugin_mirror = mirror_binary.parent.parent
            assert digest(package_binary) == digest(mirror_binary) == digest(cache_binary) == native_hash
            assert len({binary.stat().st_ino for binary in (package_binary, mirror_binary, cache_binary)}) == 3
            mirror_head = subprocess.check_output([str(git),"rev-parse","HEAD"], cwd=plugin_mirror,
                                                  env=isolated, text=True, timeout=30).strip()
            assert mirror_head == fixture_commit
            assert (location / ".mcp.json").read_bytes() == (marketplace / PLUGIN_ROOT / ".mcp.json").read_bytes()
            endpoint = f"plugin:semctx:semctx: {cache_binary}"
            assert f"{endpoint}  - ✔ Connected\n" in without_bun, without_bun
            assert not (project / ".mcp.json").exists()
            for settings in (profile / ".claude.json", profile / "settings.json"):
                if settings.is_file():
                    assert not json.loads(settings.read_text()).get("mcpServers")
            def without(executable):
                old = executable.stat().st_mode
                executable.chmod(old & ~0o111)
                try:
                    return run(host, "mcp", "list")
                finally:
                    executable.chmod(old)
            without_source = without(package_binary)
            without_mirror = without(mirror_binary)
            without_cache = without(cache_binary)
            assert without_source == without_mirror == without_bun
            assert f"posix_spawn '{cache_binary}'" in without_cache and "EACCES" in without_cache
            env = {"PATH": path, "HOME": str(profile), "SEMCTX_ROOT": str(project)}
            messages = [
                {"jsonrpc": "2.0", "id": 1, "method": "initialize",
                 "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                            "clientInfo": {"name": "cache-witness", "version": "1"}}},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            ]
            response = subprocess.run(
                [str(cache_binary)], env=env, cwd=project, check=True, timeout=10,
                input="".join(json.dumps(message) + "\n" for message in messages),
                capture_output=True, text=True, encoding="utf-8",
            )
            info, listed = [json.loads(line) for line in response.stdout.splitlines()]
            assert info["id"] == 1 and info["result"]["serverInfo"]["name"] == "semctx"
            assert listed["id"] == 2
            tools = sorted(tool["name"] for tool in listed["result"]["tools"])
            assert len(tools) == 26 and "semctx_control_status" in tools
            second = {"transport": transport, "cacheSha256": digest(cache_binary),
                      "sourceUrl": marketplace_source, "fixtureCommit": fixture_commit, "mirrorCommit": mirror_head,
                      "withoutMirrorExecutable": without_mirror,
                      "withoutSourceExecutable": without_source, "withoutCacheExecutable": without_cache,
                      "toolsListDirectFromCache": tools}
        elif label == "native":
            assert transport["command"] == str(native) and not transport["args"]
            if windows:
                assert windows_semctx_endpoint(without_bun).endswith(" - √ Connected"), without_bun
            else:
                assert f"plugin:semctx:semctx: {native}  - ✔ Connected\n" in without_bun
            second = run(host, "mcp", "list", rule=denial)
            if linux:
                assert f"EACCES: permission denied, posix_spawn '{native}'" in second
            elif windows:
                endpoint = windows_semctx_endpoint(second)
                assert "Failed to connect" in endpoint and not endpoint.endswith(" Connected"), second
                assert str(native) in endpoint, second
                assert run(host, "mcp", "list") == without_bun
            else:
                assert f"EPERM: operation not permitted, posix_spawn '{native}'" in second
        else:
            assert transport["command"] == "bun"
            if windows:
                endpoint = windows_semctx_endpoint(without_bun)
                assert "Failed to connect" in endpoint and not endpoint.endswith(" Connected"), without_bun
            else:
                assert "ENOENT: Executable not found in $PATH: \"bun\"" in without_bun
            second = run(host, "mcp", "list", bun_on_path=True)
            if windows:
                assert windows_semctx_endpoint(second).endswith(" - √ Connected"), second
            else:
                assert "plugin:semctx:semctx: bun --cwd " in second and "✔ Connected" in second, second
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
        "marketplaceSourceCommit": commit,
        "marketplaceMode": ("embedded-native-private-git-mirror" if options.git_mirror
                            else "local-installed-preview-config-override"),
        "nativeMcpSha256": native_hash, "installed": native_installation[0], "cache": native_installation[1],
        "legacyHealth": legacy[2], "nativeHealth": native_installation[2],
    }
    if windows:
        receipt.update({
            "windowsMode": options.windows_mode,
            "networkIsolation": "not_observed" if options.windows_mode == "github-runner"
            else "no_connected_nonloopback_adapter",
            "modelTurnRequested": False,
        })
    destination = out / "receipt.json"
    destination.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(destination)


if __name__ == "__main__":
    main()
