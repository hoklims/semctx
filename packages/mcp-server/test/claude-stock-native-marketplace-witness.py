import argparse
from contextlib import contextmanager
from importlib import import_module
import json
from pathlib import Path
import platform
import re
import shutil
import subprocess

claude_fixture = import_module("claude-installed-native-witness")
rpc = import_module("codex-installed-native-witness").rpc


def component_inventory(output, plugin_id, version):
    lines = output.splitlines()
    assert lines[0] == f"semctx {version}" and f"  Source: {plugin_id}" in lines, output
    expected = {
        "Skills": ["index-control-plane", "semctx-control", "semctx-semantic", "semctx-verify"],
        "Hooks": ["PreToolUse", "PostToolUse", "Stop"],
        "MCP servers": ["semctx"],
    }
    observed = {}
    for component, values in expected.items():
        pattern = rf"^\s+{component} \((\d+)\)\s+(.+?)(?:\s{{2,}}\(.*\))?$"
        row, = [match for line in lines if (match := re.fullmatch(pattern, line))]
        entries = row[2].split(", ")
        assert int(row[1]) == len(entries) and sorted(entries) == sorted(values), output
        observed[component] = entries
    return observed


@contextmanager
def absent(path):
    backup = path.with_suffix(".witness-backup")
    assert not backup.exists()
    path.rename(backup)
    try:
        yield
    finally:
        backup.rename(path)


def observe(args):
    assert __debug__ and platform.system() == "Linux" and platform.machine() == "aarch64"
    assert {item.name for item in Path("/sys/class/net").iterdir()} == {"lo"}
    root = args.out.resolve()
    root.mkdir()
    host = args.claude.resolve(strict=True)
    node = args.node.resolve(strict=True)
    market = args.marketplace.resolve(strict=True)
    source = market / claude_fixture.PLUGIN_ROOT
    digest = claude_fixture.digest
    receipt = json.loads(args.archive_receipt.read_text(encoding="utf-8"))
    tool_count = 26
    if args.product_receipt_sha256:
        assert digest(args.archive_receipt) == args.product_receipt_sha256
        assert (receipt["archiveSha256"], receipt["payloadHead"]) == (args.product_archive_sha256, args.source_head)
        input_identity = {"productReceiptSha256": args.product_receipt_sha256}
        tool_count = 39
    else:
        input_identity = {"lockSha256": receipt["selectorLockSha256"]}
    assert digest(host) == "ba53130acbda3ddb00b3dd5641f11733867f5d837a258b7e6ccef4927cc1a509"
    profile, project, temporary, tools = (root / part for part in ("profile", "project with spaces", "temp", "tools"))
    for directory in (profile, project, temporary, tools):
        directory.mkdir()
    git = Path("/usr/bin/git")
    assert node.name == "node"
    (tools / "node").symlink_to(node)
    config = profile / ".gitconfig"
    env = {
        "PATH": f"{tools}:/usr/bin:/bin", "HOME": str(profile), "CLAUDE_CONFIG_DIR": str(profile),
        "TMPDIR": str(temporary), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(config),
        "GIT_ALLOW_PROTOCOL": "file", "GIT_TERMINAL_PROMPT": "0", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1",
        "ANTHROPIC_BASE_URL": "http://127.0.0.1:1", "BUN_RUNTIME_TRANSPILER_CACHE_PATH": "0", "NO_COLOR": "1",
    }
    assert shutil.which("bun", path=env["PATH"]) is None

    def run(program, *argv, cwd=project):
        process = subprocess.run([program, *argv], env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                                 capture_output=True, timeout=30, encoding="utf-8")
        assert process.returncode == 0, (argv, process.stdout, process.stderr)
        return process.stdout.strip()

    assert run(host, "--version") == "2.1.229 (Claude Code)"
    assert run(node, "--version") == "v22.12.0"
    run(git, "init", "-q")
    workspace = project / ".semctx"
    workspace.mkdir()
    (workspace / "config.json").write_bytes((market / "packages/core/src/config-defaults-v1.json").read_bytes())
    url = claude_fixture.MIRROR_URL
    run(git, "config", "--global", f"url.{market.as_uri()}.insteadOf", url)
    run(git, "init", "-qb", "main", cwd=market)
    run(git, "add", "-f", ".", cwd=market)
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false",
        "commit", "-qm", "private exact archive marketplace fixture", cwd=market)
    fixture_head = run(git, "rev-parse", "--verify", "HEAD", cwd=market)
    assert run(git, "ls-remote", url, "HEAD").split()[0] == fixture_head
    assert "Successfully added marketplace: semctx-stable" in run(host, "plugin", "marketplace", "add", url, "--scope", "user")
    assert f"Successfully installed plugin: {claude_fixture.PLUGIN}" in run(
        host, "plugin", "install", claude_fixture.PLUGIN, "--scope", "user")
    installed, = json.loads(run(host, "plugin", "list", "--json"))
    assert installed["id"] == claude_fixture.PLUGIN and installed["scope"] == "user" and installed["enabled"]
    cache = Path(installed["installPath"]).resolve(strict=True)
    assert cache.is_relative_to(profile) and cache.name == installed["version"]
    mirror, = profile.glob("plugins/marketplaces/*/" + str(claude_fixture.PLUGIN_ROOT))
    assert run(git, "rev-parse", "--verify", "HEAD", cwd=mirror) == fixture_head
    transport = installed["mcpServers"]["semctx"]
    assert transport == {"command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/dist/semctx-native-mcp.mjs"],
                         "env": {"SEMCTX_ROOT": "${CLAUDE_PROJECT_DIR}"}}, transport

    for artifact in (".mcp.json", "dist/launch.mjs", "dist/native-payloads.json", "dist/semctx-native-mcp.mjs",
                     "hooks/hooks.json", "hooks/semctx-guard.mjs", "hooks/semctx-lifecycle.mjs"):
        assert digest(source / artifact) == digest(mirror / artifact) == digest(cache / artifact)
    payloads = {entry["path"]: entry["sha256"] for entry in receipt["payloads"]}
    assert len(payloads) == 5
    for name, expected in payloads.items():
        paths = [root / name for root in (source, mirror, cache)]
        assert all(digest(path) == expected for path in paths)
        assert len({path.stat().st_ino for path in paths}) == 3

    def snapshot():
        return {path.relative_to(project).as_posix(): digest(path) if path.is_file() else None
                for path in project.rglob("*")}

    before = snapshot()
    details = component_inventory(run(host, "plugin", "details", installed["id"]), installed["id"], installed["version"])
    for skill in details["Skills"]:
        path = f"skills/{skill}/SKILL.md"
        assert digest(source / path) == digest(mirror / path) == digest(cache / path)
    chosen = "dist/native/linux-arm64/semctx"
    with absent(source / chosen), absent(mirror / chosen):
        connection = claude_fixture.windows_semctx_endpoint(run(host, "mcp", "list"))
        assert "✔ Connected" in connection, connection
        with absent(cache / chosen):
            missing = claude_fixture.windows_semctx_endpoint(run(host, "mcp", "list"))
            assert "✔ Connected" not in missing and "Failed to connect" in missing, missing
        assert claude_fixture.windows_semctx_endpoint(run(host, "mcp", "list")) == connection
    assert not (project / ".mcp.json").exists()
    for path in (profile / "settings.json", profile / ".claude.json"):
        if path.is_file():
            assert not json.loads(path.read_text(encoding="utf-8")).get("mcpServers")
    client = {"name": "claude-stock-cache-witness", "version": "1"}
    result = rpc([str(node), str(cache / "dist/semctx-native-mcp.mjs")], project, {**env, "SEMCTX_ROOT": str(project)}, [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": client}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
         "params": {"name": "semctx_control_status", "arguments": {"repositoryRoot": str(project)}}},
    ])
    tool_names = sorted(tool["name"] for tool in result[2]["tools"])
    assert len(set(tool_names)) == len(tool_names) == tool_count
    assert result[3]["structuredContent"]["verdict"] == "UNSEALED"
    assert snapshot() == before and list(workspace.iterdir()) == [workspace / "config.json"]
    return {"host": "Claude Code 2.1.229", "hostSha256": digest(host), "platform": "linux-arm64",
            "sourceHead": receipt["payloadHead"], **input_identity,
            "archiveSha256": receipt["archiveSha256"], "fixtureHead": fixture_head,
            "transport": "private-HTTPS-source-rewritten-to-local-git", "scope": "user",
            "hostConnectedToCache": True, "hostFailedWithoutCacheBinary": True, "directCacheTools": tool_count,
            **({"directCacheToolNames": tool_names} if args.product_receipt_sha256 else {}),
            "directCacheStatus": "UNSEALED", "hostComponentInventory": details, "fixtureUnchanged": True}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("claude", "node", "marketplace", "archive-receipt", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("product-receipt-sha256", "product-archive-sha256", "source-head"):
        parser.add_argument("--" + name)
    args = parser.parse_args()
    product = (args.product_receipt_sha256, args.product_archive_sha256, args.source_head)
    if any(product) and not all(product):
        parser.error("provide the product receipt digest, archive digest and source head together")
    evidence = observe(args)
    (args.out / "receipt.json").write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")
