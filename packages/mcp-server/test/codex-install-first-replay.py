import argparse
import json
import os
import platform
import pwd
import runpy
import shutil
import subprocess
import tempfile
from pathlib import Path


STABLE = "35e6c4198851efa5288a25452c78bbfb7f1da1c0"
ORIGIN = "https://github.com/hoklims/semctx.git"
PLUGIN = Path("plugins/semctx-control")
MARKETPLACE = Path(".agents/plugins/marketplace.json")
CACHE = Path("plugins/cache/semctx-stable/semctx-control")
HOST_WITNESS = runpy.run_path(str(Path(__file__).with_name("codex-installed-native-witness.py")))
digest, rpc, write_json = (HOST_WITNESS[key] for key in ("digest", "rpc", "write_json"))
CASES = {
    "stable": (0, (True, True, ["0.4.5"])),
    "native": (0, (True, True, ["0.4.5"])),
    "native-text": (0, (True, True, ["0.4.5"])),
    "plan": (0, (False, False, [])),
    "no-stable": (1, (False, False, [])),
    "no-plugin": (1, (True, True, [])),
    "wrong-version": (1, (True, True, ["0.4.6"])),
}


WORKSPACE_PLANS = ("plan-workspace", "plan-workspace-explicit")
MISSING_CLAUDE = {
    "missing-claude-apply": ["--json"],
    "missing-claude-apply-skip": ["--json", "--skip-setup"],
    "missing-claude-apply-text": [],
    "missing-claude-plan": ["--json", "--dry-run"],
}

def invoke(command, cwd, env):
    return subprocess.run(command, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=60)


def good(command, cwd, env):
    result = invoke(command, cwd, env)
    assert result.returncode == 0, (result.returncode, result.stderr.decode(errors="replace"))
    return result.stdout


def mirror(case, source, git, work, env, payload):
    repository = work / "fixtures"
    git_env = {**env, "GIT_AUTHOR_DATE": "2026-12-03T00:00:00Z", "GIT_COMMITTER_DATE": "2026-12-03T00:00:00Z"}
    good([git, "init", "-q", "--bare", repository], work, git_env)
    reference = "other" if case == "no-stable" else "stable"
    good([git, "-C", repository, "fetch", "-q", "--no-tags", "--depth=1", source.as_uri(),
          STABLE + ":refs/heads/" + reference], work, git_env)
    good([git, "-C", repository, "symbolic-ref", "HEAD", "refs/heads/" + reference], work, git_env)
    if case not in ("native", "no-plugin", "wrong-version"):
        return repository, STABLE
    checkout = work / "marketplace-source"
    good([git, "clone", "-q", "--no-checkout", repository.as_uri(), checkout], work, git_env)
    rewrites = {
        "native": PLUGIN / ".mcp.json",
        "no-plugin": MARKETPLACE,
        "wrong-version": PLUGIN / ".codex-plugin/plugin.json",
    }
    subject = rewrites[case]
    good([git, "-C", checkout, "sparse-checkout", "set", "--no-cone", "/" + str(subject)], work, git_env)
    good([git, "-C", checkout, "checkout", "-q", "-b", "fixture"], work, git_env)
    doc = json.loads((checkout / subject).read_bytes())
    if case == "native":
        doc["mcpServers"]["semctx"].update(command="./dist/semctx-mcp", args=[])
        installed = checkout / PLUGIN / "dist/semctx-mcp"
        installed.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(payload, installed)
        installed.chmod(0o755)
        good([git, "-C", checkout, "add", "--sparse", "-f", "--", installed.relative_to(checkout)], work, git_env)
    elif case == "no-plugin":
        doc["plugins"] = []
    else:
        doc["version"] = "0.4.6"
    write_json(checkout / subject, doc)
    good([git, "-C", checkout, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
          "commit", "-qam", "Codex installation fixture " + case], work, git_env)
    head = good([git, "-C", checkout, "rev-parse", "HEAD"], work, git_env).decode().strip()
    good([git, "-C", repository, "fetch", "-q", "--no-tags", "--depth=1", checkout.as_uri(),
          "+" + head + ":refs/heads/stable"], work, git_env)
    return repository, head


def inspect_cache(sandbox, codex, root, env, tools_expected):
    client = {"name": "semctx-install-replay", "version": "1"}
    messages = [
        {"id": 1, "method": "initialize", "params": {"clientInfo": client}},
        {"method": "initialized"},
        {"id": 2, "method": "mcpServerStatus/list", "params": {}},
    ]
    if tools_expected:
        messages.extend([
            {"id": 3, "method": "thread/start", "params": {"cwd": str(root), "ephemeral": True}},
            lambda replies: {"id": 4, "method": "mcpServer/tool/call", "params": {
                "threadId": replies[3]["thread"]["id"], "server": "semctx", "tool": "semctx_control_status",
                "arguments": {"repositoryRoot": str(root)},
            }},
        ])
    replies = rpc(sandbox + [str(codex), "app-server", "--stdio"], root, env, messages)
    result = replies[2]
    [server] = result["data"]
    assert server["name"] == "semctx" and result["nextCursor"] is None
    tools = sorted(server["tools"])
    assert len(tools) == tools_expected and (server["serverInfo"] is not None) == bool(tools_expected)
    if tools_expected:
        control = replies[4]
        assert not control.get("isError") and control["structuredContent"]["verdict"] == "UNSEALED"
    return tools


def isolation(options, work, root, env):
    sentinel = root / "write-probe"
    if platform.system() == "Linux":
        assert os.getuid() != 0
        assert set(os.listdir("/sys/class/net")) == {"lo"}
        for path in (Path("/"), root, options.stable, options.native_payload):
            assert os.statvfs(path).f_flag & os.ST_RDONLY, path
        assert invoke(["/usr/bin/touch", sentinel], root, env).returncode == 1
        assert not sentinel.exists()
        return [], []
    policy = work / "sandbox.sb"
    quoted = json.dumps
    host_homes = {Path.home().resolve(), Path(pwd.getpwuid(os.getuid()).pw_dir).resolve()}
    protected = sorted(str(home / directory) for home in host_homes for directory in (".codex", ".claude"))
    policy.write_text("\n".join([
        "(version 1)", "(allow default)", "(deny network*)", "(deny file-write*)",
        "(allow file-write* (subpath " + quoted(str(work)) + "))",
        "(deny file-write* (subpath " + quoted(str(root)) + "))",
        '(allow file-write-data (literal "/dev/null"))',
        "(deny file-read* " + " ".join("(subpath " + quoted(path) + ")" for path in protected) + ")",
    ]) + "\n")
    no_bun = work / "no-bun.sb"
    no_bun.write_text(policy.read_text() + "(deny process-exec (literal " + quoted(str(options.bun)) + "))\n")
    scratch_probe = ["/usr/bin/sandbox-exec", "-f", str(no_bun)]
    assert invoke(scratch_probe + [options.bun, "--version"], root, env).returncode == 71
    probe = ["/usr/bin/sandbox-exec", "-f", str(policy)]
    sentinel = root / "write-probe"
    assert invoke(probe + ["/usr/bin/touch", sentinel], root, env).returncode == 1
    assert not sentinel.exists()
    return probe, scratch_probe


def inventory(root):
    return {
        path.relative_to(root): (
            path.lstat().st_mode,
            path.lstat().st_ino,
            os.readlink(path) if path.is_symlink() else digest(path) if path.is_file() else None,
        )
        for path in root.rglob("*")
    }


def plan_workspace(options, work, root, env, engine, case):
    env["BUN_RUNTIME_TRANSPILER_CACHE_PATH"] = "0"
    missing_claude = case in MISSING_CLAUDE
    args = (["install", "--host", "all", *MISSING_CLAUDE[case]] if missing_claude
            else ["install", "--dry-run", "--json"])
    host = work / "bin/codex"
    if case == "plan-workspace":
        del env["CODEX_HOME"]
    else:
        if not missing_claude:
            args += ["--host", "codex"]
        host.unlink()
        env["SEMCTX_FIXTURE_CODEX"] = str(options.codex)
        host.write_text(
            "#!/bin/sh\n"
            ': > "$HOME/codex-invoked"\n'
            'exec "$SEMCTX_FIXTURE_CODEX" "$@"\n'
        )
        host.chmod(0o755)
    assert shutil.which("bun", path=env["PATH"]) is None
    assert shutil.which("claude", path=env["PATH"]) is None
    probe, scratch_probe = isolation(options, work, root, env)
    command = probe + [options.bun, options.source / "apps/cli/src/index.ts"] if engine == "reference" else scratch_probe + [options.candidate]
    before = inventory(work), inventory(root)
    result = invoke(command + args, root, env)
    assert result.returncode == int(missing_claude), (engine, case, result)
    assert not (Path(env["HOME"]) / "codex-invoked").exists()
    assert before == (inventory(work), inventory(root))
    if "--json" in args:
        assert not result.stderr, (engine, case, result)
        report = json.loads(result.stdout)
        selection = "all" if missing_claude else ("auto" if case == "plan-workspace" else "codex")
        assert report["selection"] == selection
        assert report["workspace"]["root"] == str(root)
        if "--skip-setup" in args:
            assert report["workspace"]["status"] == "skipped"
        else:
            assert report["workspace"]["status"] == "planned"
            assert report["workspace"]["report"]["selection"]["selectedByLanguage"]["sql"] == 1
        assert report["hosts"]["codex"]["status"] == "planned"
        assert report["hosts"]["codex"]["version"] is None
        if missing_claude:
            assert not report["ok"] and report["hosts"]["claude"]["status"] == "missing"
    else:
        assert b"Claude   missing" in result.stdout
        assert result.stderr == b"ERROR installation is incomplete (see the recovery step below)\n"
    return {"exit": result.returncode, "stdout": result.stdout.decode().replace(str(root), "<fixture-root>"),
            "stderr": result.stderr.decode(), "effects": [], "tools": []}


def install(options, work, git, engine, case, *, drift=False):
    env = {"PATH": f"{work}/bin:/usr/bin:/bin", "HOME": str(work / "home"), "CODEX_HOME": str(work / "profile"),
           "TMPDIR": str(work / "tmp"), "GIT_CONFIG_GLOBAL": str(work / "gitconfig"), "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_ALLOW_PROTOCOL": "file", "GIT_NO_LAZY_FETCH": "1", "NO_COLOR": "1"}
    root = options.checkout or work / "repository"
    for path in (work / "bin", Path(env["HOME"]), Path(env["CODEX_HOME"]), Path(env["TMPDIR"])):
        path.mkdir()
    if options.checkout is None:
        root.mkdir()
        good([git, "init", "-q", root], work, env)
    (work / "bin/git").symlink_to(git)
    host = work / "bin/codex"
    if drift:
        env["SEMCTX_FIXTURE_CODEX"] = str(options.codex)
        host.write_text(
            "#!/bin/sh\n"
            'case "$1 $2 $3" in\n'
            '  "plugin marketplace add")\n'
            '    "$SEMCTX_FIXTURE_CODEX" "$@" || exit $?\n'
            '    git -C "$CODEX_HOME/.tmp/marketplaces/semctx-stable" config --local '
            'remote.origin.url https://example.invalid/fixture-drift || exit $?\n'
            '    printf "%s\\n" reached > "$CODEX_HOME/drift-seen" ;;\n'
            '  "plugin add "*) : > "$CODEX_HOME/plugin-add-invoked"; exit 91 ;;\n'
            '  *) exec "$SEMCTX_FIXTURE_CODEX" "$@" ;;\n'
            "esac\n"
        )
        host.chmod(0o755)
    else:
        host.symlink_to(options.codex)
    if case in (*WORKSPACE_PLANS, *MISSING_CLAUDE):
        if options.checkout is None:
            (root / "schema.sql").write_text("create table t (id integer primary key);\n")
        return plan_workspace(options, work, root, env, engine, case)
    mirror_case = "native" if case == "native-text" else case
    repository, head = mirror(mirror_case, options.stable, git, work, env, options.native_payload)
    good([git, "config", "-f", env["GIT_CONFIG_GLOBAL"], "url." + repository.as_uri() + ".insteadOf", ORIGIN], work, env)
    profile = Path(env["CODEX_HOME"])
    assert shutil.which("bun", path=env["PATH"]) is None
    probe, scratch_probe = isolation(options, work, root, env)
    args = ["install", "--host", "codex", "--skip-setup", "--root", root]
    if case != "native-text":
        args += ["--json"]
    if case == "plan":
        args += ["--dry-run"]
    before = {path.relative_to(root): digest(path) for path in root.rglob("*") if path.is_file()}
    command = probe + [options.bun, options.source / "apps/cli/src/index.ts"] if engine == "reference" else scratch_probe + [options.candidate]
    result = invoke(command + args, root, env)
    if drift:
        assert (profile / "drift-seen").is_file()
        assert not (profile / "plugin-add-invoked").exists(), (result.stdout, result.stderr)
        assert not (profile / CACHE).exists()
        assert result.returncode == 1 and result.stderr == b"", result
        report = json.loads(result.stdout)
        codex = report["hosts"]["codex"]
        assert codex["status"] == "failed"
        assert [(step["action"], step["status"]) for step in codex["steps"]] == [
            ("add Semctx Codex marketplace", "ok"), ("install Semctx Codex plugin", "failed"),
        ]
        assert codex["steps"][-1]["detail"] == "cannot inspect Codex declarative plugin metadata safely"
        assert before == {path.relative_to(root): digest(path) for path in root.rglob("*") if path.is_file()}
        return None
    exit_code, expected_effects = CASES[case]
    assert result.returncode == exit_code and result.stderr == b"", (engine, case, result.returncode, result.stdout, result.stderr)
    if case != "native-text":
        report = json.loads(result.stdout)
        assert report["workspace"]["root"] == str(root)
    config, checkout = profile / "config.toml", profile / ".tmp/marketplaces/semctx-stable"
    cache = profile / CACHE
    measured = (config.is_file(), checkout.is_dir(), sorted(path.name for path in cache.iterdir()) if cache.exists() else [])
    assert measured == expected_effects, measured
    if case == "plan":
        assert not any(profile.iterdir())
    if config.exists():
        text = config.read_text()
        assert 'source_type = "git"' in text and f'source = "{ORIGIN}"' in text and 'ref = "stable"' in text
        assert good([git, "-C", checkout, "rev-parse", "HEAD"], root, env).decode().strip() == head
    tools = []
    if mirror_case in ("stable", "native"):
        transport = json.loads(good(scratch_probe + [options.codex, "mcp", "list", "--json"], root, env))[0]["transport"]
        assert Path(transport["cwd"]).resolve() == cache / "0.4.5"
        if case == "stable":
            assert transport["command"] == "bun" and transport["args"] == ["./dist/semctx-mcp.js"]
        else:
            assert transport["command"] == "./dist/semctx-mcp" and transport["args"] == []
            native = cache / "0.4.5/dist/semctx-mcp"
            assert digest(native) == options.payload_sha and not native.samefile(checkout / PLUGIN / "dist/semctx-mcp")
        tools = inspect_cache(scratch_probe, options.codex, root, env, 26 if mirror_case == "native" else 0)
    assert before == {path.relative_to(root): digest(path) for path in root.rglob("*") if path.is_file()}
    assert str(root).encode() in result.stdout
    return {"exit": result.returncode, "stdout": result.stdout.decode().replace(str(root), "<fixture-root>"),
            "stderr": result.stderr.decode(), "effects": measured, "tools": tools}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("engine", choices=("reference", "candidate", "compare"))
    parser.add_argument("case", choices=(*CASES, *WORKSPACE_PLANS, *MISSING_CLAUDE, "all"))
    for name in ("bun", "codex", "candidate", "stable", "native-payload", "checkout", "source"):
        parser.add_argument("--" + name, required=name in ("codex", "stable", "native-payload"),
                            type=lambda path: Path(path).resolve(strict=True))
    for name in ("bun-sha", "candidate-sha", "codex-sha", "payload-sha"):
        parser.add_argument("--" + name)
    options = parser.parse_args()
    system = platform.system()
    assert (system, platform.machine()) in {("Darwin", "arm64"), ("Linux", "aarch64")}
    if system == "Darwin":
        assert options.checkout is None and options.bun and options.candidate
        git = Path(subprocess.check_output(["/usr/bin/xcrun", "--no-cache", "--find", "git"], text=True).strip())
    else:
        assert options.checkout is not None and options.engine != "compare"
        assert bool(options.bun) == (options.engine == "reference")
        assert bool(options.candidate) == (options.engine == "candidate")
        if options.engine == "candidate":
            assert not Path("/reference-bun").exists()
        git = Path("/usr/bin/git")
    options.source = options.source or Path(__file__).resolve().parents[3]
    for path, sha in ((options.bun, options.bun_sha), (options.codex, options.codex_sha),
                      (options.candidate, options.candidate_sha), (options.native_payload, options.payload_sha)):
        if path is not None:
            assert path.is_file() and digest(path) == sha
    scratch_root = "/private/tmp" if system == "Darwin" else "/tmp"
    results = {}
    for case in (*CASES, *WORKSPACE_PLANS, *MISSING_CLAUDE) if options.case == "all" else (options.case,):
        engines = ("reference", "candidate") if options.engine == "compare" else (options.engine,)
        outcomes = []
        for engine in engines:
            if engine == "candidate" and case == "native":
                with tempfile.TemporaryDirectory(prefix="semctx-codex-install-replay-", dir=scratch_root) as temporary:
                    install(options, Path(temporary), git, engine, case, drift=True)
            with tempfile.TemporaryDirectory(prefix="semctx-codex-install-replay-", dir=scratch_root) as temporary:
                outcomes.append(install(options, Path(temporary), git, engine, case))
        assert outcomes[0] == outcomes[-1], case
        results[case] = outcomes[0]
    print(json.dumps(results if options.case == "all" else results[options.case], sort_keys=True))


if __name__ == "__main__":
    main()
