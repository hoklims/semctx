import argparse
import json
import platform
import runpy
import shutil
import subprocess
import tempfile
from pathlib import Path


SHARED = runpy.run_path(str(Path(__file__).with_name("codex-install-first-replay.py")))
STABLE = SHARED["STABLE"]
digest, invoke, good, isolation = (SHARED[key] for key in ("digest", "invoke", "good", "isolation"))
PLUGIN = Path("plugins/claude-code")
MARKETPLACE = Path(".claude-plugin/marketplace.json")
PLUGIN_ID = "semctx@semctx-stable"
SOURCE = {"source": "github", "repo": "hoklims/semctx", "ref": "stable"}
CASES = (
    "stable", "native", "native-home-profile", "native-home-default", "plan", "text", "no-branch", "no-plugin", "wrong-version",
    "malformed-settings", "project-disabled", "conflict", "missing",
)


def marketplace_fixture(options, git, work, env, case):
    if case not in ("native", "no-branch", "no-plugin", "wrong-version"):
        return options.stable, STABLE
    bare = work / "marketplace.git"
    reference = "other" if case == "no-branch" else "stable"
    good([git, "init", "-q", "--bare", bare], work, env)
    good([git, "-C", bare, "fetch", "-q", "--no-tags", "--depth=1", options.stable.as_uri(),
          STABLE + ":refs/heads/" + reference], work, env)
    good([git, "-C", bare, "symbolic-ref", "HEAD", "refs/heads/" + reference], work, env)
    if case == "no-branch":
        return bare, STABLE
    checkout = work / "fixture-source"
    good([git, "clone", "-q", "--no-checkout", bare.as_uri(), checkout], work, env)
    subject = {"native": PLUGIN / ".mcp.json", "no-plugin": MARKETPLACE,
               "wrong-version": PLUGIN / ".claude-plugin/plugin.json"}[case]
    good([git, "-C", checkout, "sparse-checkout", "set", "--no-cone", "/" + str(subject)], work, env)
    good([git, "-C", checkout, "checkout", "-q", "-b", "fixture"], work, env)
    data = json.loads((checkout / subject).read_bytes())
    if case == "native":
        data["mcpServers"]["semctx"].update(command="${CLAUDE_PLUGIN_ROOT}/dist/semctx-mcp", args=[])
        installed = checkout / PLUGIN / "dist/semctx-mcp"
        installed.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(options.native_payload, installed)
        installed.chmod(0o755)
        good([git, "-C", checkout, "add", "--sparse", "-f", "--", installed.relative_to(checkout)], work, env)
    elif case == "no-plugin":
        data["plugins"] = []
    else:
        data["version"] = "0.4.6"
    (checkout / subject).write_text(json.dumps(data, indent=2) + "\n")
    dating = dict.fromkeys(("GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"), "2026-12-03T00:00:00Z")
    good([git, "-C", checkout, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
          "commit", "-qam", "Claude installation fixture " + case], work, {**env, **dating})
    head = good([git, "-C", checkout, "rev-parse", "HEAD"], work, env).decode().strip()
    good([git, "-C", bare, "fetch", "-q", "--no-tags", "--depth=1", checkout.as_uri(),
          "+" + head + ":refs/heads/stable"], work, env)
    return bare, head


def inspect_effects(options, profile, expected_head, case):
    def metadata(path):
        return json.loads(path.read_bytes()) if path.is_file() else {}

    discovered = metadata(profile / "plugins/known_marketplaces.json")
    source = discovered.get("semctx-stable", {}).get("source")
    registry = metadata(profile / "plugins/installed_plugins.json")
    registrations = registry.get("plugins", {}).get(PLUGIN_ID, [])
    settings = profile / "settings.json"
    if case == "malformed-settings":
        assert settings.read_bytes() == b"{\n"
    configured = {} if case == "malformed-settings" else metadata(settings)
    enabled = configured.get("enabledPlugins", {}).get(PLUGIN_ID)
    cache = profile / "plugins/cache/semctx-stable/semctx"
    cache_versions = sorted(path.name for path in cache.iterdir()) if cache.is_dir() else []
    installed_version = {"stable": "0.4.5", "native": "0.4.5", "text": "0.4.5",
                         "wrong-version": "0.4.6"}.get(case)
    if installed_version:
        assert registry["version"] == 2 and enabled is True
        [registration] = registrations
        assert registration["scope"] == "user" and registration["version"] == installed_version
        assert registration["gitCommitSha"] == expected_head
        assert Path(registration["installPath"]) == cache / installed_version
        assert cache_versions == [installed_version]
    else:
        assert not registrations and not cache_versions and enabled is None
    if installed_version or case == "no-plugin":
        assert source == SOURCE
        assert Path(discovered["semctx-stable"]["installLocation"]) == profile / "plugins/marketplaces/semctx-stable"
    elif case == "conflict":
        assert source and source["source"] == "directory"
        source = "directory"
    else:
        assert source is None
    if case in ("plan", "missing", "project-disabled"):
        assert not any(profile.iterdir())
    if case == "native":
        executable = cache / "0.4.5/dist/semctx-mcp"
        assert digest(executable) == options.payload_sha
        assert not executable.samefile(profile / "plugins/marketplaces/semctx-stable" / PLUGIN / "dist/semctx-mcp")
    return {"source": source, "cacheVersions": cache_versions, "enabled": enabled,
            "registrations": [(entry["scope"], entry["version"], entry["gitCommitSha"])
                              for entry in registrations]}


def install(options, git, work, engine, case):
    default_profile = case == "native-home-default"
    nested_profile = default_profile or case == "native-home-profile"
    if nested_profile:
        case = "native"
    home = work / "home"
    profile = home / ".claude" if nested_profile else work / "profile"
    root = options.disabled_checkout if case == "project-disabled" else options.checkout
    for path in (home, profile, work / "bin", work / "tmp"):
        path.mkdir()
    env = {
        "PATH": f"{work}/bin:/usr/bin:/bin", "HOME": str(home),
        "CLAUDE_CONFIG_DIR": str(profile), "TMPDIR": str(work / "tmp"), "NO_COLOR": "1",
        "GIT_CONFIG_GLOBAL": str(work / "gitconfig"), "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_ALLOW_PROTOCOL": "file", "GIT_TERMINAL_PROMPT": "0",
    }
    if default_profile:
        del env["CLAUDE_CONFIG_DIR"]
    if root is None:
        root = work / "root"
        root.mkdir()
        git_root = git.parent.parent
        assert (git_root / "libexec/git-core/git-submodule").is_file()
        assert (git_root / "share/git-core/templates").is_dir()
        env.update(GIT_EXEC_PATH=str(git_root / "libexec/git-core"),
                   GIT_TEMPLATE_DIR=str(git_root / "share/git-core/templates"))
        good([git, "init", "-q", root], work, env)
    (work / "bin/git").symlink_to(git)
    if case != "missing":
        (work / "bin/claude").symlink_to(options.claude)
    assert all(shutil.which(executable, path=env["PATH"]) is None for executable in ("bun", "node"))
    mirror, head = marketplace_fixture(options, git, work, env, case)
    for url in ("https://github.com/hoklims/semctx.git", "https://github.com/hoklims/semctx",
                "git@github.com:hoklims/semctx.git", "git@github.com:hoklims/semctx",
                "ssh://git@github.com/hoklims/semctx.git"):
        good([git, "config", "-f", env["GIT_CONFIG_GLOBAL"], "--add",
              "url." + mirror.as_uri() + ".insteadOf", url], work, env)
    sandbox, no_bun = isolation(options, work, root, env)
    if case == "malformed-settings":
        (profile / "settings.json").write_text("{\n")
    if case == "project-disabled":
        local = root / ".claude/settings.local.json"
        disabled = {"enabledPlugins": {PLUGIN_ID: False}}
        if options.disabled_checkout is None:
            local.parent.mkdir()
            local.write_text(json.dumps(disabled))
        else:
            assert json.loads(local.read_bytes()) == disabled
    if case == "conflict":
        directory = work / "directory-marketplace"
        (directory / MARKETPLACE).parent.mkdir(parents=True)
        (directory / MARKETPLACE).write_bytes(good([git, "-C", mirror, "show", STABLE + ":" + str(MARKETPLACE)], work, env))
        good(no_bun + [options.claude, "plugin", "marketplace", "add", directory, "--scope", "user"], root, env)
    before = {path.relative_to(root): digest(path) for path in root.rglob("*") if path.is_file()}
    args = ["install", "--host", "claude", "--skip-setup", "--root", root]
    if case != "text":
        args.append("--json")
    if case == "plan":
        args.append("--dry-run")
    command = (sandbox + [options.bun, options.source / "apps/cli/src/index.ts"]
               if engine == "reference" else no_bun + [options.candidate])
    if nested_profile and engine == "candidate":
        incumbent = home / "ordinary-profile"
        profile.rename(incumbent)
        profile.symlink_to(incumbent, target_is_directory=True)
        refused = invoke(command + args, root, env)
        assert refused.returncode == 2 and refused.stdout == b"", refused
        assert refused.stderr == b"semctx: command or repository outside native preview scope\n", refused
        assert profile.is_symlink() and set(home.iterdir()) == {incumbent, profile}
        assert profile.samefile(incumbent) and not any(incumbent.iterdir())
        profile.unlink()
        incumbent.rename(profile)
    result = invoke(command + args, root, env)
    expected_exit = 0 if case in ("stable", "native", "plan", "text") else 1
    assert result.returncode == expected_exit and result.stderr == b"", (engine, case, result.returncode, result.stdout, result.stderr)
    effects = inspect_effects(options, profile, head, case)
    if case in ("native", "stable", "text"):
        output = good(no_bun + [options.claude, "mcp", "list"], root, env).decode()
        if case == "native":
            binary = profile / "plugins/cache/semctx-stable/semctx/0.4.5/dist/semctx-mcp"
            assert f"plugin:semctx:semctx: {binary}  - ✔ Connected" in output, output
        else:
            assert "plugin:semctx:semctx: bun " in output and "Connected" not in output, output
        effects["mcp"] = "native-connected" if case == "native" else "bun-unavailable"
    assert before == {path.relative_to(root): digest(path) for path in root.rglob("*") if path.is_file()}
    assert str(root).encode() in result.stdout
    return {"exit": result.returncode, "stdout": result.stdout.decode().replace(str(work), "<fixture>"),
            "stderr": result.stderr.decode(), "effects": effects}


def main():
    if not __debug__:
        raise RuntimeError("run the first installation witness with Python assertions enabled")
    system = platform.system()
    assert (system, platform.machine()) in {("Darwin", "arm64"), ("Linux", "aarch64")}
    linux = system == "Linux"
    parser = argparse.ArgumentParser()
    parser.add_argument("engine", choices=("reference", "candidate", "compare"))
    parser.add_argument("case", choices=(*CASES, "all"))
    for name in ("bun", "claude", "candidate", "stable", "native-payload", "source",
                 "checkout", "disabled-checkout"):
        parser.add_argument("--" + name, required=name in ("claude", "stable", "native-payload"),
                            type=lambda path: Path(path).resolve(strict=True))
    for name in ("bun-sha", "candidate-sha", "claude-sha", "payload-sha"):
        parser.add_argument("--" + name, required=name in ("claude-sha", "payload-sha"))
    options = parser.parse_args()
    if linux:
        assert options.checkout and options.disabled_checkout and options.checkout != options.disabled_checkout
        assert options.engine in ("reference", "candidate")
        if options.engine == "reference":
            assert options.bun and options.bun_sha and options.source
            assert not options.candidate and not options.candidate_sha
        else:
            assert options.candidate and options.candidate_sha
            assert not any((options.bun, options.bun_sha, options.source))
            assert not Path("/reference-bun").exists() and not Path("/source").exists()
        git = Path("/usr/bin/git")
    else:
        assert options.checkout is None and options.disabled_checkout is None
        assert options.bun and options.bun_sha and options.source
        assert options.candidate and options.candidate_sha
        git = Path(subprocess.check_output(["/usr/bin/xcrun", "--no-cache", "--find", "git"], text=True).strip())
    for path, sha in ((options.bun, options.bun_sha), (options.claude, options.claude_sha),
                      (options.candidate, options.candidate_sha), (options.native_payload, options.payload_sha)):
        if path is not None:
            assert path.is_file() and digest(path) == sha
    assert good([git, "-C", options.stable, "rev-parse", "refs/heads/stable"], options.stable,
                {"PATH": "/usr/bin:/bin"}).decode().strip() == STABLE
    results = {}
    for case in CASES if options.case == "all" else (options.case,):
        outcomes = []
        for engine in ("reference", "candidate") if options.engine == "compare" else (options.engine,):
            with tempfile.TemporaryDirectory(prefix="semctx-claude-install-", dir="/tmp" if linux else "/private/tmp") as temporary:
                outcomes.append(install(options, git, Path(temporary), engine, case))
        assert outcomes[0] == outcomes[-1], (case, outcomes)
        results[case] = outcomes[0]
    print(json.dumps(results if options.case == "all" else results[options.case], sort_keys=True))


if __name__ == "__main__":
    main()
