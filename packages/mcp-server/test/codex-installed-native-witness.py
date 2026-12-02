import argparse
import hashlib
import json
import os
import platform
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import tarfile
import threading
import time
from pathlib import Path


TIMEOUT = 45
MAX_LINE = 4 * 1024 * 1024
PATH = "/usr/bin:/bin"
PLUGIN = "semctx-control@semctx-stable"
PLUGIN_ROOT = Path("plugins/semctx-control")
MARKETPLACE = Path(".agents/plugins/marketplace.json")
POLICY = Path("packages/core/src/config-defaults-v1.json")
COMPATIBILITY = Path("compatibility.json")


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            result.update(chunk)
    return result.hexdigest()


def rpc(command, cwd, env, messages):
    with tempfile.TemporaryFile(dir=env["TMPDIR"]) as diagnostics, subprocess.Popen(
        command, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=diagnostics, start_new_session=True,
    ) as process:
        responses = queue.Queue(128)

        def read():
            try:
                while line := process.stdout.readline(MAX_LINE + 1):
                    if len(line) > MAX_LINE:
                        raise ValueError("RPC response exceeds fixture limit")
                    responses.put(json.loads(line), timeout=1)
                responses.put(EOFError("RPC process closed stdout"), timeout=1)
            except Exception as error:
                try:
                    responses.put(error, timeout=1)
                except queue.Full:
                    pass

        threading.Thread(target=read, daemon=True).start()
        results = {}
        deadline = time.monotonic() + TIMEOUT
        try:
            for message in messages:
                if callable(message):
                    message = message(results)
                process.stdin.write(json.dumps(message).encode() + b"\n")
                process.stdin.flush()
                if "id" not in message:
                    continue
                while True:
                    item = responses.get(timeout=max(0.01, deadline - time.monotonic()))
                    if isinstance(item, Exception):
                        raise item
                    if item.get("id") != message["id"]:
                        if time.monotonic() >= deadline:
                            raise TimeoutError("RPC fixture deadline reached")
                        continue
                    assert "result" in item, item
                    results[message["id"]] = item["result"]
                    break
            return results
        except Exception:
            diagnostics.seek(0)
            print(diagnostics.read(MAX_LINE).decode(errors="replace"), file=sys.stderr)
            raise
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=3)


def main():
    if not __debug__:
        raise RuntimeError("run the installed Codex witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--codex", required=True, type=Path)
    parser.add_argument("--node", required=True, type=Path)
    parser.add_argument("--installed-native-package", required=True, type=Path)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--repository", type=Path)
    source.add_argument("--marketplace-archive", type=Path)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--out", required=True, type=Path)
    options = parser.parse_args()
    host_platform = platform.system()
    linux = host_platform == "Linux"
    if linux:
        assert platform.machine() == "aarch64"
        assert {entry.name for entry in Path("/sys/class/net").iterdir()} == {"lo"}
        assert options.marketplace_archive is not None
        platform_name = "linux-arm64"
    else:
        assert host_platform == "Darwin" and platform.machine() == "arm64"
        assert options.repository is not None
        platform_name = "darwin-arm64"
    assert shutil.which("bun", path=PATH) is None
    assert len(options.source_commit) == 40 and all(c in "0123456789abcdef" for c in options.source_commit)
    out = options.out.resolve()
    temporary_root = Path("/tmp" if linux else "/private/tmp")
    assert out.is_relative_to(temporary_root) and out != temporary_root
    out.mkdir()
    host = Path(shutil.copy2(options.codex.resolve(strict=True), out / "codex"))
    node = Path(shutil.copy2(options.node.resolve(strict=True), out / "node"))
    installed = out / "native-package"
    package = options.installed_native_package.resolve(strict=True)
    package_entries = list(package.rglob("*"))
    assert all(not path.is_symlink() and (path.is_file() or path.is_dir()) for path in package_entries)
    package_manifest = json.loads((package / "package.json").read_text(encoding="utf-8"))
    assert package_manifest["name"] == f"semctx-native-preview-{platform_name}"
    assert package_manifest["private"] is True
    assert sorted(str(path.relative_to(package)) for path in package_entries if path.is_file()) == sorted(
        ["package.json", *package_manifest["files"]]
    )
    shutil.copytree(package, installed)
    native = installed / "semctx-mcp"
    assert digest(native) == digest(package / "semctx-mcp")
    offline = (
        '(version 1)\n(allow default)\n(deny network*)\n(deny file-write*)\n'
        f'(allow file-write* (subpath {json.dumps(str(out))}))\n'
        '(allow file-write-data (literal "/dev/null"))\n'
    )
    sandbox = []
    git = Path("/usr/bin/git")
    path = PATH
    if not linux:
        policy = out / "offline.sb"
        policy.write_text(offline + '(deny file-read* (subpath "/Users"))\n', encoding="utf-8")
        sandbox = ["/usr/bin/sandbox-exec", "-f", str(policy)]
        git = Path(subprocess.check_output(
            ["/usr/bin/xcrun", "--no-cache", "--find", "git"], text=True, timeout=TIMEOUT,
        ).strip()).resolve(strict=True)
        assert git.is_file() and git != Path("/usr/bin/git")
        tools = out / "tools"
        tools.mkdir()
        (tools / "git").symlink_to(git)
        path = f"{tools}:{PATH}"
    temporary = out / "temp"
    temporary.mkdir()
    assert shutil.which("bun", path=path) is None

    def environment(home):
        return {"PATH": path, "HOME": str(home), "CODEX_HOME": str(home), "TMPDIR": str(temporary)}

    def run(program, home, *args):
        try:
            return subprocess.run(
                sandbox + [str(program), *args], cwd=out, env=environment(home),
                capture_output=True, check=True, timeout=TIMEOUT,
            ).stdout
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
            raise RuntimeError(f"{error}\nstdout: {error.stdout!r}\nstderr: {error.stderr!r}") from error

    legacy_home = out / "legacy-home"
    native_home = out / "native-home"
    legacy_home.mkdir()
    native_home.mkdir()
    legacy_market = out / "legacy-marketplace"
    legacy_market.mkdir()
    archive = out / "marketplace.tar"
    git_env = {**environment(legacy_home), "GIT_ALLOW_PROTOCOL": "", "GIT_NO_LAZY_FETCH": "1"}
    if linux:
        archive = options.marketplace_archive.resolve(strict=True)
        with archive.open("rb") as source:
            archived_commit = subprocess.check_output(
                [str(git), "get-tar-commit-id"], stdin=source, env=git_env, timeout=TIMEOUT,
            ).decode().strip()
        assert archived_commit == options.source_commit
    else:
        archive_policy = out / "archive-offline.sb"
        archive_policy.write_text(offline, encoding="utf-8")
        subprocess.run(["/usr/bin/sandbox-exec", "-f", str(archive_policy), str(git),
                        "--no-optional-locks", "-C", str(options.repository.resolve(strict=True)),
                        "archive", "--format=tar", f"--output={archive}", options.source_commit,
                        str(MARKETPLACE), str(PLUGIN_ROOT), str(POLICY), str(COMPATIBILITY)],
                       env=git_env, check=True, timeout=TIMEOUT)
    with tarfile.open(archive, "r") as contents:
        assert all(
            (member.isfile() or member.isdir())
            and not Path(member.name).is_absolute()
            and ".." not in Path(member.name).parts
            for member in contents.getmembers()
        )
        contents.extractall(legacy_market)
    compatibility = json.loads((legacy_market / COMPATIBILITY).read_text(encoding="utf-8"))
    host_version = f"codex-cli {compatibility['hosts']['codex']['version']}"
    assert run(host, native_home, "--version").decode().strip() == host_version
    native_market = out / "native-marketplace"
    shutil.copytree(legacy_market, native_market)
    node_version = run(node, native_home, "--version").decode().strip()
    git_version = run(git, native_home, "--version").decode().strip()
    fragment = json.loads(run(node, native_home, str(installed / "semctx-mcp-config.mjs"), "codex"))
    assert fragment["mcpServers"]["semctx"]["command"] == str(native)
    write_json(native_market / PLUGIN_ROOT / ".mcp.json", fragment)

    def install(home, marketplace):
        added = json.loads(run(host, home, "plugin", "marketplace", "add", str(marketplace), "--json"))
        assert added == {"marketplaceName": "semctx-stable", "installedRoot": str(marketplace), "alreadyAdded": False}
        plugin = json.loads(run(host, home, "plugin", "add", PLUGIN, "--json"))
        assert plugin["pluginId"] == PLUGIN
        cache = Path(plugin.pop("installedPath"))
        assert cache.is_relative_to(home)
        assert cache.name == plugin["version"]
        inventory = json.loads(run(host, home, "plugin", "list", "--json"))
        assert len(inventory["installed"]) == 1 and not inventory["available"]
        entry = inventory["installed"][0]
        assert entry["installed"] and entry["enabled"]
        assert entry.pop("source") == {"source": "local", "path": str(marketplace / PLUGIN_ROOT)}
        assert entry.pop("marketplaceSource") == {"sourceType": "local", "source": str(marketplace)}
        servers = json.loads(run(host, home, "mcp", "list", "--json"))
        assert len(servers) == 1
        server = servers[0]
        assert server["name"] == "semctx" and server["enabled"]
        transport = server.pop("transport")
        assert transport["type"] == "stdio"
        return plugin, entry, server, transport, cache

    legacy = install(legacy_home, legacy_market)
    candidate = install(native_home, native_market)
    assert legacy[:3] == candidate[:3]
    assert legacy[3]["command"] == "bun" and legacy[3]["args"] == ["./dist/semctx-mcp.js"]
    assert Path(legacy[3]["cwd"]).resolve() == legacy[4]
    assert candidate[3]["command"] == str(native) and not candidate[3]["args"]
    assert candidate[3]["cwd"] == str(installed)

    fixture = out / "configured-sql"
    fixture.mkdir()
    run(git, native_home, "-C", str(fixture), "init", "-q")
    workspace = fixture / ".semctx"
    workspace.mkdir()
    shutil.copyfile(legacy_market / POLICY, workspace / "config.json")
    (fixture / ".gitignore").write_text(".semctx/\n", encoding="utf-8")
    (fixture / "schema.sql").write_text(
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
        encoding="utf-8",
    )
    run(git, native_home, "-C", str(fixture), "config", "core.autocrlf", "false")
    run(git, native_home, "-C", str(fixture), "add", "-f", ".gitignore", "schema.sql")
    run(git, native_home, "-C", str(fixture),
        "-c", "user.name=Semctx fixture", "-c", "user.email=fixture@example.test",
        "commit", "-qm", "Ordinary SQL fixture")

    def snapshot():
        return {
            str(path.relative_to(fixture)): digest(path) if path.is_file() else None
            for path in fixture.rglob("*")
        }

    def compare_status(verdict, reasons):
        before = snapshot()
        client = {"name": "semctx-installed-native-witness", "version": "1"}
        direct = rpc(sandbox + [str(native)], installed, environment(native_home), [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": client}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
             "params": {"name": "semctx_control_status", "arguments": {"repositoryRoot": str(fixture)}}},
        ])
        assert snapshot() == before
        through_host = rpc(sandbox + [str(host), "app-server", "--stdio"], out, environment(native_home), [
            {"id": 1, "method": "initialize", "params": {"clientInfo": client}},
            {"method": "initialized"},
            {"id": 2, "method": "mcpServerStatus/list", "params": {}},
            {"id": 3, "method": "thread/start", "params": {"cwd": str(fixture), "ephemeral": True}},
            lambda results: {"id": 4, "method": "mcpServer/tool/call",
                             "params": {"threadId": results[3]["thread"]["id"], "server": "semctx",
                                        "tool": "semctx_control_status", "arguments": {"repositoryRoot": str(fixture)}}},
        ])
        assert snapshot() == before
        assert through_host[2]["nextCursor"] is None
        servers = through_host[2]["data"]
        assert len(servers) == 1 and servers[0]["name"] == "semctx"
        tool_names = sorted(tool["name"] for tool in direct[2]["tools"])
        assert "semctx_control_status" in tool_names
        assert sorted(servers[0]["tools"]) == tool_names
        assert not direct[3].get("isError") and not through_host[4].get("isError")
        assert through_host[4]["content"] == direct[3]["content"]
        status = through_host[4]["structuredContent"]
        assert status == direct[3]["structuredContent"]
        assert status["verdict"] == verdict
        assert status["reasons"] == reasons
        assert status["canRunHighRiskControl"] is (verdict == "FRESH")
        return status, tool_names

    unsealed, tool_names = compare_status("UNSEALED", ["REPOSITORY_NOT_INDEXED"])
    recorded = json.loads(run(installed / "semctx", native_home, "index", "--record", "--json",
                              "--root", str(fixture)))
    assert recorded["verification"]["recorded"] is True
    assert recorded["verification"]["report"]["verdict"] == "PASS"
    baseline = json.loads((workspace / "verification-state.json").read_text(encoding="utf-8"))
    assert baseline["version"] == 3 and baseline["verdict"] == "PASS"
    indexed, indexed_tool_names = compare_status("FRESH", [])
    assert indexed_tool_names == tool_names
    recorded_files = snapshot()
    indexes = {path: recorded_files[path] for path in (
        ".git/index", ".semctx/semctx.db", ".semctx/verification-state.json"
    )}
    write_json(out / "receipt.json", {
        "host": host_version,
        "codexSha256": digest(host),
        "platform": platform_name,
        "nodeVersion": node_version,
        "gitVersion": git_version,
        "marketplaceSourceCommit": options.source_commit,
        "marketplaceMode": "local-installed-preview-config-override",
        "plugin": candidate[0],
        "installedInventory": candidate[1],
        "legacyTransport": {"command": legacy[3]["command"], "args": legacy[3]["args"]},
        "nativeTransport": {"command": native.name, "args": candidate[3]["args"]},
        "nativeMcpSha256": digest(native),
        "tools": tool_names,
        "recorded": {"verdict": recorded["verification"]["report"]["verdict"], "artifactSha256": indexes},
        "controlStatus": {"unindexed": unsealed, "indexed": indexed},
    })
    print(out / "receipt.json")


if __name__ == "__main__":
    main()
