import argparse
from contextlib import ExitStack, contextmanager
import ctypes
from ctypes import wintypes
from datetime import datetime, timezone
from importlib import import_module
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import socket
import subprocess
import sys
import time

witness = import_module("codex-installed-native-witness")
CODEX_SHA256 = "935a1911ed2556e4ffcec995f4886ac2ac425863ba26fed264df62e30272ad9d"
MCP_READY = b"semctx MCP server ready (root: pin-on-first-request)\n"
OLD_IDENTITY_REFUSAL = (
    b"semctx: invalid native plugin payload for win32-x64: opened handle identity differs "
    b"(inode matches: true, device matches: false, low-32 volume serial matches: false)\n"
)


@contextmanager
def absent(path):
    backup = path.with_suffix(".witness-backup")
    assert not backup.exists()
    path.rename(backup)
    try:
        yield
    finally:
        backup.rename(path)


class ProcessEntry(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
        ("heap_id", ctypes.c_size_t), ("module_id", wintypes.DWORD), ("threads", wintypes.DWORD),
        ("parent", wintypes.DWORD), ("priority", wintypes.LONG), ("flags", wintypes.DWORD),
        ("name", wintypes.WCHAR * 260),
    ]


def windows_process_observer(handles):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)

    def bind(name, result, *arguments):
        function = getattr(kernel, name)
        function.restype = result
        function.argtypes = arguments
        return function

    dword, handle, boolean = wintypes.DWORD, wintypes.HANDLE, wintypes.BOOL
    entry_ptr = ctypes.POINTER(ProcessEntry)
    time_ptr = ctypes.POINTER(wintypes.FILETIME)
    snapshot = bind("CreateToolhelp32Snapshot", handle, dword, dword)
    first = bind("Process32FirstW", boolean, handle, entry_ptr)
    next_entry = bind("Process32NextW", boolean, handle, entry_ptr)
    close = bind("CloseHandle", boolean, handle)
    open_process = bind("OpenProcess", handle, dword, boolean, dword)
    image = bind("QueryFullProcessImageNameW", boolean, handle, dword, wintypes.LPWSTR, ctypes.POINTER(dword))
    times = bind("GetProcessTimes", boolean, handle, time_ptr, time_ptr, time_ptr, time_ptr)
    wait = bind("WaitForSingleObject", dword, handle, dword)
    terminate = bind("TerminateProcess", boolean, handle, wintypes.UINT)

    def process_table():
        table = {}
        view = snapshot(0x00000002, 0)
        if view == ctypes.c_void_p(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            row = ProcessEntry()
            row.size = ctypes.sizeof(row)
            if not first(view, ctypes.byref(row)):
                raise ctypes.WinError(ctypes.get_last_error())
            while True:
                table[row.pid] = (row.parent, row.name)
                if not next_entry(view, ctypes.byref(row)):
                    error = ctypes.get_last_error()
                    if error != 18:
                        raise ctypes.WinError(error)
                    return table
        finally:
            close(view)

    def identify(process_id, parent, executable, cleanup=True):
        query_limited_information, synchronize, process_terminate = 0x1000, 0x100000, 0x0001
        rights = query_limited_information | synchronize | (process_terminate if cleanup else 0)
        process = open_process(rights, False, process_id)
        if not process:
            raise ctypes.WinError(ctypes.get_last_error())
        handles.callback(close, process)
        path = ctypes.create_unicode_buffer(32768)
        length = dword(len(path))
        if not image(process, 0, path, ctypes.byref(length)):
            raise ctypes.WinError(ctypes.get_last_error())
        file_times = [wintypes.FILETIME() for _ in range(4)]
        if not times(process, *(ctypes.byref(value) for value in file_times)):
            raise ctypes.WinError(ctypes.get_last_error())
        result = wait(process, 0)
        if result == 0xffffffff:
            raise ctypes.WinError(ctypes.get_last_error())
        assert result == 258 and Path(path.value).samefile(executable), (process_id, path.value)
        created = (file_times[0].dwHighDateTime << 32) | file_times[0].dwLowDateTime
        return process, {"ProcessId": process_id, "ParentProcessId": parent, "ExecutablePath": path.value,
                         "CreationFiletime": created}

    def attest_exited(descendants):
        deadline = time.monotonic() + 8
        overdue = []
        for process, observed in descendants:
            remaining = max(0, int((deadline - time.monotonic()) * 1000))
            result = wait(process, remaining)
            if result == 0:
                continue
            if result != 258:
                raise ctypes.WinError(ctypes.get_last_error())
            error = None
            if not terminate(process, 1):
                error = ctypes.get_last_error()
                if wait(process, 0) == 0:
                    error = None
            overdue.append((observed, error))
        if overdue:
            raise RuntimeError(f"Observed children remained after RPC EOF: {overdue}")

    return process_table, identify, attest_exited


def archive_identity(args):
    if args.product_receipt_sha256:
        assert args.archive_receipt.is_file() and not args.archive_receipt.is_symlink()
    with args.archive_receipt.open("rb") as stream:
        raw = stream.read(64 * 1024 + 1)
    assert len(raw) <= 64 * 1024
    if args.product_receipt_sha256:
        assert hashlib.sha256(raw).hexdigest() == args.product_receipt_sha256
    receipt = json.loads(raw)
    identity = {"sourceHead": receipt["payloadHead"], "archiveSha256": receipt["archiveSha256"]}
    if args.product_receipt_sha256:
        assert identity == {"sourceHead": args.source_head, "archiveSha256": args.product_archive_sha256}
        identity["productReceiptSha256"] = args.product_receipt_sha256
    else:
        identity["lockSha256"] = receipt["selectorLockSha256"]
    return receipt, identity


def observe(args, closed_proxy):
    assert __debug__ and platform.system() == "Windows" and platform.machine().lower() in {"amd64", "x86_64"}
    system = Path(os.environ["SystemRoot"]).resolve(strict=True)
    market = args.marketplace.resolve(strict=True)
    host, node, git = (path.resolve(strict=True) for path in (args.codex, args.node, args.git))
    assert witness.digest(host) == CODEX_SHA256 and node.name.lower() == "node.exe"
    receipt, identity = archive_identity(args)
    expected_tools = 39 if args.product_receipt_sha256 else 26
    work = args.out.resolve()
    work.mkdir()
    home, temporary, project, other = (work / name for name in ("home", "tmp", "project with spaces", "other project"))
    for directory in (home, temporary, project, other):
        directory.mkdir()
    plugin = market / "plugins/semctx-control"
    environment = {
        "PATH": os.pathsep.join(map(str, (node.parent, git.parent))), "PATHEXT": ".EXE", "HOME": str(home),
        "CODEX_HOME": str(home), "USERPROFILE": str(home), "APPDATA": str(home / "appdata"),
        "LOCALAPPDATA": str(home / "localappdata"), "SystemRoot": str(system), "WINDIR": str(system),
        "ComSpec": str(system / "System32/cmd.exe"), "TEMP": str(temporary), "TMP": str(temporary), "TMPDIR": str(temporary),
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "NUL", "GIT_ALLOW_PROTOCOL": "file",
        "GIT_OPTIONAL_LOCKS": "0", "NoDefaultCurrentDirectoryInExePath": "1", "NO_COLOR": "1",
        "RUST_LOG": "codex_rmcp_client::stdio_server_launcher=info",
        "HTTP_PROXY": closed_proxy, "HTTPS_PROXY": closed_proxy, "SEMCTX_FIXTURE_CODEX_API_KEY": "synthetic-unused-key",
    }
    assert not any(shutil.which(name, path=environment["PATH"]) for name in ("bun.exe", "semctx.exe", "semctx.cmd"))
    assert Path(shutil.which("node.exe", path=environment["PATH"])).samefile(node)
    (home / "config.toml").write_text(
        'model_provider = "semctx_fixture"\nchatgpt_base_url = "http://127.0.0.1:1/backend-api/"\n'
        'cli_auth_credentials_store = "ephemeral"\ncheck_for_update_on_startup = false\n'
        '[analytics]\nenabled = false\n[feedback]\nenabled = false\n[features]\nrespect_system_proxy = false\n'
        '[otel]\nexporter = "none"\ntrace_exporter = "none"\nmetrics_exporter = "none"\n'
        '[model_providers.semctx_fixture]\nname = "Semctx offline model fixture"\n'
        'base_url = "http://127.0.0.1:1/v1"\nwire_api = "responses"\nenv_key = "SEMCTX_FIXTURE_CODEX_API_KEY"\n',
        encoding="utf-8",
    )

    def run(program, *argv, cwd=project):
        process = subprocess.run([program, *argv], env=environment, cwd=cwd, stdin=subprocess.DEVNULL,
                                 capture_output=True, timeout=30, encoding="utf-8")
        assert process.returncode == 0, (argv, process.stdout, process.stderr)
        return process.stdout.strip()

    assert run(host, "--version") == "codex-cli 0.147.0" and run(node, "--version") == "v22.12.0"
    for repo in (project, other):
        run(git, "init", "-q", cwd=repo)
        workspace = repo / ".semctx"
        workspace.mkdir()
        (workspace / "config.json").write_bytes((market / "packages/core/src/config-defaults-v1.json").read_bytes())
    registered = json.loads(run(host, "plugin", "marketplace", "add", str(market), "--json"))
    assert Path(registered.pop("installedRoot")).samefile(market)
    assert registered == {"marketplaceName": "semctx-stable", "alreadyAdded": False}, registered
    installation = json.loads(run(host, "plugin", "add", "semctx-control@semctx-stable", "--json"))
    cache = Path(installation["installedPath"]).resolve(strict=True)
    assert cache.is_relative_to(home / "plugins/cache") and cache.name == installation["version"]
    entry, = json.loads(run(host, "plugin", "list", "--json"))["installed"]
    assert entry["installed"] and entry["enabled"] and Path(entry["source"]["path"]).samefile(plugin)
    assert witness.windows_marketplace_origin_problem(entry["marketplaceSource"]["source"], market) is None
    ids = {row["path"]: row["sha256"] for row in receipt["payloads"]}
    assert len(ids) == 5
    notices = {}
    if args.product_receipt_sha256:
        notices = {row["noticePath"]: row["noticeSha256"] for row in receipt["productInputs"]}
        assert len(notices) == 5
        notices.update({Path(name).with_name("LICENSE").as_posix(): receipt["licenseSha256"] for name in ids})
    measurements = ids | notices
    for name in (*measurements, ".mcp.json", "dist/launch.mjs", "dist/semctx-native-mcp.mjs", "dist/native-payloads.json", "hooks/hooks.json"):
        original, cached = plugin / name, cache / name
        assert not original.samefile(cached)
        assert witness.digest(cached) == witness.digest(original) == measurements.get(name, witness.digest(original))
    server, = json.loads(run(host, "mcp", "list", "--json"))
    transport = server["transport"]
    assert server["name"] == "semctx" and server["enabled"] and Path(transport["cwd"]).samefile(cache)
    assert transport["command"] == "node" and transport["args"] == ["./dist/semctx-native-mcp.mjs"]

    def snapshot():
        return {str(path): (("link", str(path.readlink())) if path.is_symlink() else
                ("file", witness.digest(path)) if path.is_file() else ("directory", None))
                for repo in (project, other) for path in repo.rglob("*")}

    chosen = "dist/native/win32-x64/semctx.exe"
    selected = cache / chosen
    processes = {}
    stock_node = node
    stock_environment = environment

    def observe_tree(pid, handles):
        process_table, identify, attest_exited = windows_process_observer(handles)
        table = process_table()
        _, parent = identify(pid, table[pid][0], host, cleanup=False)
        descendants = []
        launchers = [child for child, (owner, name) in table.items() if owner == pid and name.lower() == "node.exe"]
        assert launchers, "Stock Codex MCP had no live Node launcher"
        for launcher_pid in sorted(launchers):
            launcher = identify(launcher_pid, pid, stock_node)
            child_pid, = [child for child, (owner, name) in table.items()
                          if owner == launcher_pid and name.lower() == "semctx.exe"]
            native = identify(child_pid, launcher_pid, selected)
            assert parent["CreationFiletime"] <= launcher[1]["CreationFiletime"] <= native[1]["CreationFiletime"]
            descendants.extend((native, launcher))
            processes.setdefault("pairs", []).append({"launcher": launcher[1], "native": native[1]})
        assert witness.digest(selected) == ids[chosen]
        processes["parent"] = parent
        return lambda: attest_exited(descendants)

    before = snapshot()
    initialize = [
        {"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "fixture", "version": "1"}}},
        {"method": "initialized"}, {"id": 2, "method": "mcpServerStatus/list", "params": {}},
    ]

    def status_request(request_id, repository):
        return lambda results: {"id": request_id, "method": "mcpServer/tool/call", "params": {
            "threadId": results[3]["thread"]["id"], "server": "semctx", "tool": "semctx_control_status",
            "arguments": {"repositoryRoot": str(repository)}}}

    def require_inventory(results):
        server, = results[2]["data"]
        assert server["name"] == "semctx" and len(server["tools"]) == expected_tools and server["serverInfo"], (
            "stock Codex catalogue MCP did not initialize", results[2],
        )
        return {"id": 3, "method": "thread/start", "params": {"cwd": str(project), "ephemeral": True}}

    def run_direct_launcher(runtime):
        client = {"name": "cached-launcher-preflight", "version": "1"}
        requests = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": client}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        ]
        return subprocess.run(
            [runtime, "./dist/semctx-native-mcp.mjs"], cwd=cache, env=environment,
            input="".join(json.dumps(message) + "\n" for message in requests).encode(),
            capture_output=True, timeout=20,
        )

    def check_direct_launcher(run_result):
        assert run_result.returncode == 0 and run_result.stderr == MCP_READY, (
            "cached Node launcher did not initialize and exit cleanly at EOF",
            run_result.returncode, run_result.stdout[:4096], run_result.stderr[:4096],
        )
        response, inventory = [json.loads(line) for line in run_result.stdout.splitlines()]
        assert response["id"] == 1 and response["result"]["serverInfo"]["name"] == "semctx", response
        assert inventory["id"] == 2 and len(inventory["result"]["tools"]) == expected_tools, inventory
        print("Exact cached Node launcher direct stdio initialization and EOF exit succeeded", file=sys.stderr)

    def compare_node_versions(candidate):
        pins = [
            (node, "v22.12.0", "1.49.1", "b3b117a08ee61efee09e6fd523ab33c0c018da1b570bde08e4fd914dc1170ed6"),
            (candidate, "v22.23.5", "1.51.0", "247e9693d316da9857e44990e5e11709f596f18112251b8026ec6eed80bdf38a"),
        ]
        for runtime, version, _, digest in pins:
            assert runtime.name.lower() == "node.exe" and witness.digest(runtime) == digest
            assert run(runtime, "--version", cwd=cache) == version
        measured_paths = [selected, *(cache / "dist" / file for file in (
            "semctx-native-mcp.mjs", "launch.mjs", "native-measure.mjs", "native-payloads.json"))]
        assert not (plugin / chosen).exists()
        before = [witness.digest(path) for path in measured_paths]
        assert before[0] == ids[chosen]
        assert before[1:] == [witness.digest(plugin / path.relative_to(cache)) for path in measured_paths[1:]]
        program = """
const fs = require('node:fs');
const path = process.argv[1];
const byName = fs.lstatSync(path, {bigint: true});
const fd = fs.openSync(path, 'r');
try {
  const byHandle = fs.fstatSync(fd, {bigint: true});
  const after = fs.lstatSync(path, {bigint: true});
  console.log(JSON.stringify({
    node: process.version, uv: process.versions.uv,
    ordinaryFiles: byName.isFile() && byHandle.isFile() && after.isFile(),
    inodeMatches: byName.ino === byHandle.ino,
    deviceMatches: byName.dev === byHandle.dev,
    low32Matches: BigInt.asUintN(32, byName.dev) === BigInt.asUintN(32, byHandle.dev),
    pathDeviceZero: byName.dev === 0n, handleDeviceZero: byHandle.dev === 0n,
    sizesMatch: byName.size === byHandle.size,
    laterPathIdentityMatches: byName.ino === after.ino && byName.dev === after.dev && byName.size === after.size,
  }));
} finally {
  fs.closeSync(fd);
}
"""
        observations = []
        results = []
        for runtime, version, uv, node_sha256 in pins:
            stat = json.loads(run(runtime, "-e", program, str(selected), cwd=cache))
            assert stat["node"] == version and stat["uv"] == uv
            result = run_direct_launcher(runtime)
            results.append(result)
            replies = result.stdout.splitlines()
            inventory = None
            if result.returncode == 0 and result.stderr == MCP_READY and len(replies) == 2:
                response, listed = map(json.loads, replies)
                assert response["id"] == 1 and response["result"]["serverInfo"]["name"] == "semctx"
                assert listed["id"] == 2
                inventory = len(listed["result"]["tools"])
            observations.append({
                **stat, "nodeSha256": node_sha256, "wrapperExit": result.returncode, "wrapperResponseLines": len(replies),
                "wrapperToolCount": inventory,
                "wrapperHasStderr": bool(result.stderr),
                "wrapperReadinessBannerMatches": result.stderr == MCP_READY,
                "wrapperRejectedHandleIdentity": b"opened handle identity differs" in result.stderr,
            })
        assert [witness.digest(path) for path in measured_paths] == before
        (work / "node-stat-pair.json").write_text(json.dumps({
            "observedAtUtc": datetime.now(timezone.utc).isoformat(),
            "sourceHead": receipt["payloadHead"], "payloadSha256": before[0], "wrapperSha256": before[1],
            "observations": observations,
        }, indent=2) + "\n", encoding="utf-8")
        return results

    command = [str(host), "app-server", "--stdio"]
    with absent(plugin / chosen):
        if args.diagnostic_node:
            candidate = args.diagnostic_node.resolve(strict=True)
            original, candidate_result = compare_node_versions(candidate)
        else:
            original = run_direct_launcher(node)
        if args.prove_new_node_stock:
            assert original.returncode == 1 and original.stdout == b"" and original.stderr == OLD_IDENTITY_REFUSAL, (
                "expected the pinned old Node to refuse cache handle identity", original.returncode, original.stdout[:4096],
                original.stderr[:4096],
            )
            check_direct_launcher(candidate_result)
            stock_node = candidate
            stock_environment = {**environment, "PATH": os.pathsep.join(map(str, (candidate.parent, git.parent)))}
            assert Path(shutil.which("node.exe", path=stock_environment["PATH"])).samefile(stock_node)
            assert not any(shutil.which(name, path=stock_environment["PATH"]) for name in ("bun.exe", "semctx.exe", "semctx.cmd"))
        else:
            check_direct_launcher(original)
        with ExitStack() as handles:
            active = witness.rpc(command, project, stock_environment, [
                *initialize, require_inventory,
                status_request(4, project), status_request(5, other),
            ], observe_process=lambda pid: observe_tree(pid, handles))
        server, = active[2]["data"]
        assert server["name"] == "semctx" and len(server["tools"]) == expected_tools and processes
        if args.product_receipt_sha256:
            assert "semctx_control_target_propose" in server["tools"]
        assert not active[4].get("isError") and active[4]["structuredContent"]["verdict"] == "UNSEALED", active[4]
        assert active[5]["isError"] and "REPOSITORY_ROOT_MISMATCH" in json.dumps(active[5]), active[5]
        with absent(selected):
            denied = witness.rpc(command, project, stock_environment, initialize)[2]
            empty, = denied["data"]
            assert empty["name"] == "semctx" and not empty["tools"] and empty["serverInfo"] is None, denied
    assert snapshot() == before and not (project / ".mcp.json").exists()
    assert "\n[mcp_servers" not in (home / "config.toml").read_text(encoding="utf-8")
    return {"host": "codex-cli 0.147.0", "hostSha256": CODEX_SHA256, "platform": "win32-x64",
            "node": "22.23.5" if args.prove_new_node_stock else "22.12.0", "nodeSha256": witness.digest(stock_node),
            "oldNodeHandleIdentityRefusal": args.prove_new_node_stock, **identity,
            "scope": "private-stock-product-monotar-mcp-manifest-only" if args.product_receipt_sha256 else "private-stock-mcp-manifest-only",
            **({"payloadSha256": ids[chosen]} if args.product_receipt_sha256 else {}), "networkIsolation": "network-accessible-runner",
            "processes": processes, "appServerCompletedAtEof": True, "descendantsAbsentAfterAppServerExit": True,
            "directCachedLauncherExitedAtEof": True, "toolCount": expected_tools, "status": "UNSEALED",
            "crossedScope": "REPOSITORY_ROOT_MISMATCH", "missingCacheTools": 0, "fixtureUnchanged": True}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("codex", "node", "git", "marketplace", "archive-receipt", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--diagnostic-node", type=Path)
    parser.add_argument("--prove-new-node-stock", action="store_true")
    parser.add_argument("--product-archive-sha256")
    parser.add_argument("--product-receipt-sha256")
    parser.add_argument("--source-head")
    args = parser.parse_args()
    product = (args.product_archive_sha256, args.product_receipt_sha256, args.source_head)
    if any(value is not None for value in product) and not (
        all(product) and re.fullmatch(r"[a-f0-9]{64}", args.product_archive_sha256)
        and re.fullmatch(r"[a-f0-9]{64}", args.product_receipt_sha256)
        and re.fullmatch(r"[a-f0-9]{40}", args.source_head) and args.prove_new_node_stock
    ):
        parser.error("product replay requires both SHA-256 values, source head and the pinned Node comparison")
    if args.prove_new_node_stock and not args.diagnostic_node:
        parser.error("--prove-new-node-stock requires --diagnostic-node")
    with socket.socket() as proxy:
        proxy.bind(("127.0.0.1", 0))
        result = observe(args, f"http://127.0.0.1:{proxy.getsockname()[1]}")
    (args.out / "receipt.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
