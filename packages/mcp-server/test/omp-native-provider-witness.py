import argparse
import ctypes
from contextlib import ExitStack
import hashlib
from importlib import import_module
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import platform
import selectors
import shlex
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import threading
from pathlib import Path

PLUGIN = "semctx@semctx-stable"
PLUGIN_ROOT = Path("plugins/claude-code")
MARKETPLACE = Path(".omp-plugin/marketplace.json")
PATH = "/usr/bin:/bin"
TOOL_PREFIX = "- xd://mcp__semctx_"


common = import_module("omp-installed-native-witness")
digest = common.digest
rpc = common.rpc
observe_inventory = common.observe_inventory
fixture_bytes = common.fixture_bytes
observe_filesystem_cli = common.observe_filesystem_cli


class FixtureModel(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(message)
        observed = len(self.server.requests)
        if observed <= len(self.server.commands):
            command = self.server.commands[observed - 1]
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": f"tool{observed}",
                "type": "function", "function": {"name": "bash", "arguments": json.dumps({"command": command})}}]}
            reason = "tool_calls"
        else:
            delta, reason = {"role": "assistant", "content": "Fixture complete."}, "stop"
        chunks = [
            {"id": f"fixture-{observed}", "object":"chat.completion.chunk", "choices":[{"index":0,"delta":delta,"finish_reason":None}]},
            {"id": f"fixture-{observed}", "object":"chat.completion.chunk", "choices":[{"index":0,"delta":{},"finish_reason":reason}]},
        ]
        payload = "".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type","text/event-stream")
        self.send_header("Content-Length",str(len(payload.encode())))
        self.end_headers()
        self.wfile.write(payload.encode())


def observe_agent(child, pending, server, deadline):
    initial = rpc(child, deadline, "skill-fixture", pending, "prompt", message="/skill:semctx-control Exercise fixture CLI")
    events = []
    with selectors.DefaultSelector() as selector:
        selector.register(child.stdout, selectors.EVENT_READ)
        while True:
            while (end := pending.find(b"\n")) != -1:
                event = json.loads(bytes(pending[:end]))
                del pending[:end+1]
                if event.get("type") == "tool_execution_end":
                    events.append(event)
                if event.get("type") == "agent_end":
                    return {"promptAck": initial, "toolResults": events, "modelRequests": server.requests,
                            "finalMessage": event.get("messages", [])[-1:]}
            duration = deadline-time.monotonic()
            if duration<=0 or not selector.select(duration):
                raise TimeoutError(f"agent deadline ({len(server.requests)} local requests, events={events})")
            data = os.read(child.stdout.fileno(),65536)
            assert data
            pending.extend(data)


HOSTS = {
    ("Darwin", "x86_64"): ("darwin-x64", "a807645d114470a1e2ad72b3646f118532141a36b0de062478fef999a8c3fac3"),
    ("Linux", "x86_64"): ("linux-x64", "2b2c785bbbafd3b43fb6096e4ae63a0342c4d8069de2f875a9b76ea9947c2383"),
    ("Darwin", "arm64"): ("darwin-arm64", "a81b2a98d99d5b34491d25232020d53cb0e5526095ef21c4cb9d4283e6511807"),
    ("Linux", "aarch64"): ("linux-arm64", "20dd6c946dcb61e2f79df83feeea513ae7ee93c71190d1cb8e7f81a82d5e5e13"),
}
TARGET, HOST_SHA256 = HOSTS.get((platform.system(), platform.machine()), ("", ""))


def macos_sandbox(output):
    policy = output / "loopback-only.sb"
    policy.write_text(
        '(version 1)\n(allow default)\n(deny network*)\n'
        '(allow network-bind (local ip "localhost:*"))\n'
        '(allow network-inbound (local ip "localhost:*"))\n'
        '(allow network-outbound (remote ip "localhost:*"))\n'
    )
    launcher = ["/usr/bin/sandbox-exec", "-f", str(policy)]
    check = """
import errno
import socket
with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    with socket.create_connection(listener.getsockname(), timeout=3):
        listener.accept()[0].close()
with socket.socket() as external:
    external.settimeout(3)
    assert external.connect_ex(("192.0.2.1", 443)) in {errno.EACCES, errno.EPERM}
"""
    subprocess.run([*launcher, sys.executable, "-c", check], check=True, timeout=10)
    return launcher


def children_of(pid):
    if TARGET.startswith("linux-"):
        return sorted(int(id) for id in Path(f"/proc/{pid}/task/{pid}/children").read_text().split())
    rows = subprocess.check_output(["/bin/ps", "-axo", "pid=,ppid="], text=True, timeout=5).splitlines()
    return sorted(int(child) for child, parent in (row.split() for row in rows) if int(parent) == pid)


def executable_for(pid):
    if TARGET.startswith("linux-"):
        return (Path("/proc")/str(pid)/"exe").resolve(strict=True)
    path = ctypes.create_string_buffer(4096)
    count = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True).proc_pidpath(pid, path, len(path))
    if count <= 0:
        raise FileNotFoundError(pid)
    return Path(os.fsdecode(path.value)).resolve(strict=True)


def process_exited(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def require_child_exit(pids, handles):
    if handles is None:
        assert all(process_exited(pid) for pid in pids), pids
        return
    deadline = time.monotonic() + 3
    with selectors.DefaultSelector() as selector:
        for pid, handle in zip(pids, handles, strict=True):
            selector.register(handle, selectors.EVENT_READ, pid)
        while selector.get_map():
            remaining = deadline - time.monotonic()
            assert remaining > 0, [key.data for key in selector.get_map().values()]
            for key, _ in selector.select(remaining):
                selector.unregister(key.fileobj)


def startup_snapshot(child):
    if not TARGET.startswith("linux-"):
        return []
    try:
        children = children_of(child.pid)
    except OSError:
        children = []
    processes = []
    for pid in [child.pid, *children[:16]]:
        proc = Path("/proc") / str(pid)
        try:
            state = (proc / "stat").read_text().rsplit(")", 1)[1].split()[0]
            wait_channel = (proc / "wchan").read_text().strip()
        except (OSError, IndexError):
            state, wait_channel = None, None
        try:
            executable = (proc / "exe").readlink().name
        except OSError:
            executable = None
        processes.append({"pid": pid, "state": state, "exec": executable, "wait": wait_channel})
    return processes


def legacy_transport_snapshot(reference_bin, market, project, env, version):
    home = Path(env["HOME"])
    bun = reference_bin / "bun"
    cache = home / ".omp/plugins/cache/plugins" / f"semctx-stable___semctx___{version}"
    bundle = cache / "dist/semctx-mcp.js"
    try:
        if shutil.which("bun", path=env["PATH"]) != str(bun) or bun.resolve(strict=True) != bun:
            return {"status": "unexpected-bun"}
        for path in (cache / "mcp.json", bundle):
            if path.resolve(strict=True) != path:
                return {"status": "linked-cache"}
            source = market / PLUGIN_ROOT / path.relative_to(cache)
            if path.stat().st_size != source.stat().st_size or digest(path) != digest(source):
                return {"status": "cache-bytes-mismatch", "file": path.name}
        if TARGET == "linux-arm64" and digest(bun) != "029ece746ac9f970c76d8f48bdd1b1d0c52f3636b74d19f546f5e7c1165c0abe":
            return {"status": "bun-bytes-mismatch"}
        return read_legacy_transport([bun, "--cwd", cache, bundle], project, env)
    except FileNotFoundError as error:
        return {"status": "missing-cache-or-launcher", "file": Path(error.filename or "unknown").name}
    except Exception as error:
        return {"status": "diagnostic-error", "error": type(error).__name__}


def read_legacy_transport(command, project, env):
    messages = [
        {"id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                    "clientInfo": {"name": "omp-legacy-transport-diagnostic", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list", "params": {}},
    ]
    process = subprocess.Popen(
        command, cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, start_new_session=True,
    )
    deadline = time.monotonic() + 5
    pending = bytearray()
    with process.stdout, process.stdin:
        try:
            for message in messages:
                process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}).encode() + b"\n")
                process.stdin.flush()
                if "id" not in message:
                    continue
                reply = common.read_rpc_reply(process, deadline, message["id"], pending)
                if "result" not in reply:
                    code = reply.get("error", {}).get("code")
                    return {"status": "rpc-error", "method": message["method"], "code": code if isinstance(code, int) else None}
                if message["id"] == 1 and reply["result"]["serverInfo"]["name"] != "semctx":
                    return {"status": "unexpected-server"}
            names = {tool["name"] for tool in reply["result"]["tools"]}
            return {"status": "tools-listed", "count": len(names), "hasControlStatus": "semctx_control_status" in names}
        except (OSError, ValueError, AssertionError, KeyError) as error:
            return {"status": "transport-failed", "error": type(error).__name__}
        finally:
            try:
                process.stdin.close()
            except BrokenPipeError:
                pass
            try:
                process.wait(timeout=1)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=1)



def observe(label, host, reference_bin, native, native_hash, cli_hash, archive, out, commit, version, native_marketplace, sandbox, mode):
    lane = out / label
    home, agent, project, market = (lane / name for name in ("home", "agent", "project", "market"))
    for directory in (home, agent, project, market):
        directory.mkdir(parents=True)
    env = {
        "HOME": str(home), "PI_CODING_AGENT_DIR": str(agent), "PATH": PATH, "NO_COLOR": "1",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_ALLOW_PROTOCOL": "",
    }
    if label == "legacy":
        env["PATH"] = f"{reference_bin}:{PATH}"
    with tarfile.open(archive, "r") as contents:
        assert all(
            (member.isfile() or member.isdir())
            and not Path(member.name).is_absolute()
            and ".." not in Path(member.name).parts
            for member in contents.getmembers()
        )
        contents.extractall(market, filter="data")
    (agent / "config.yml").write_text("disabledProviders: [claude-plugins, claude]\nmarketplace:\n  autoUpdate: off\n")
    model = ThreadingHTTPServer(("127.0.0.1",0), FixtureModel)
    model.requests=[]
    thread=threading.Thread(target=model.serve_forever,daemon=True)
    thread.start()
    (agent / "models.yml").write_text(
        f"providers:\n  offline-fixture:\n    baseUrl: http://127.0.0.1:{model.server_port}/v1\n"
        "    api: openai-completions\n    auth: none\n    models:\n      - id: disconnected\n"
        "        name: Offline inventory fixture\n"
    )
    catalogue = market / MARKETPLACE
    catalog = json.loads(catalogue.read_text())
    assert len(catalog["plugins"]) == 1
    assert catalog["plugins"][0]["name"] == "semctx"
    assert catalog["plugins"][0]["version"] == version
    assert catalog["plugins"][0]["source"]["path"] == PLUGIN_ROOT.as_posix()
    catalog["plugins"][0]["source"] = "./plugins/claude-code"
    catalogue.write_text(json.dumps(catalog))
    mcp = market / PLUGIN_ROOT / "mcp.json"
    manifest = json.loads(mcp.read_text())
    assert manifest["mcpServers"] == {"semctx": {
        "type": "stdio", "command": "bun",
        "args": ["--cwd", "${PLUGIN_ROOT}", "${PLUGIN_ROOT}/dist/semctx-mcp.js"],
    }}
    if label == "native":
        legacy_root = market / PLUGIN_ROOT
        original_guard = digest(legacy_root/"omp/semctx-guard.ts")
        original_policy = (legacy_root/"hooks/semctx-guard.mjs").read_text()
        shutil.copytree(native_marketplace, market, dirs_exist_ok=True)
        assert json.loads(mcp.read_text()) == {"mcpServers":{}}
    elif label == "absolute-refusal":
        shutil.copy2(native, mcp.parent / "semctx-mcp")
        manifest["mcpServers"]["semctx"] = {"type":"stdio","command":str(native),"args":[]}
        manifest["mcpServers"]["readiness"] = {"type":"stdio","command":"./semctx-mcp","args":[]}
        mcp.write_text(json.dumps(manifest))

    def run(program, *args):
        operation = subprocess.run(
            [*sandbox, str(program), *args], env=env, cwd=project, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=30, check=False,
        )
        assert operation.returncode == 0, (args, operation.stdout, operation.stderr)
        assert not operation.stderr, (args, operation.stderr)
        return operation.stdout.strip()

    assert run("/usr/bin/git", "init", "-q") == ""
    assert run(host, "--version") == "omp/18.1.11"
    if label == "legacy":
        assert run(reference_bin / "bun", "--version") == "1.4.3"
    else:
        for command in ("bun", "node", "semctx"):
            assert shutil.which(command, path=env["PATH"]) is None, command
    assert "Added marketplace:" in run(host, "plugin", "marketplace", "add", str(market))
    assert f"Installed semctx from semctx-stable ({version})" in run(host, "plugin", "install", PLUGIN, "--scope", "project")
    assert run(host, "plugin", "list", "--scope", "project").endswith(f"{PLUGIN} ({version}) (project)")
    assert list(project.rglob("omp-plugins.lock.json"))
    env["SEMCTX_GUARD"] = "on"
    env["GIT_OPTIONAL_LOCKS"] = "0"
    with (lane / "rpc.stderr").open("wb") as error_log, ExitStack() as observations:
        child_handles = None
        child = subprocess.Popen(
            [*sandbox, str(host), "--mode", mode, "--no-session", "--model", "offline-fixture/disconnected"],
            env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=error_log, start_new_session=True,
        )
        try:
            pending = bytearray()
            tools, readiness = observe_inventory(child, label, pending)
            children = children_of(child.pid)
            commands, executables = [], []
            for pid in children:
                try:
                    executable = executable_for(pid)
                    if TARGET.startswith("linux-"):
                        argv = (Path("/proc")/str(pid)/"cmdline").read_bytes().split(b"\0")
                        commands.append([part.decode() for part in argv if part])
                    else:
                        command = subprocess.check_output(["/bin/ps", "-ww", "-o", "command=", "-p", str(pid)],
                                                          text=True, timeout=5).strip()
                        commands.append(shlex.split(command))
                    executables.append(executable)
                except FileNotFoundError:
                    pass
            mcp_processes = [executable for executable in executables if executable.name == "semctx-mcp"]
            if label != "legacy":
                assert len(mcp_processes) == 1, (label, commands)
                assert mcp_processes[0].is_relative_to(home)
                assert digest(mcp_processes[0]) == native_hash
            else:
                assert not mcp_processes
            legacy_processes = [executable for executable in executables if executable.name == "bun"]
            cli = {}
            if label == "legacy":
                assert legacy_processes == [reference_bin / "bun"], commands
                argv = commands[executables.index(legacy_processes[0])]
                assert argv[1] == "--cwd"
                assert Path(argv[2]).is_relative_to(home)
                assert Path(argv[3]) == Path(argv[2]) / "dist/semctx-mcp.js"
                shim = Path(argv[2]) / "skills/semctx-control/scripts/omp-cli.mjs"
                cli = observe_filesystem_cli(child, pending, project, market, env, shim, "bun")
            else:
                assert not legacy_processes, commands
                if label == "native":
                    executable = mcp_processes[0].parent / "skills/semctx-control/scripts/semctx"
                    assert digest(executable) == cli_hash
                    cli = observe_filesystem_cli(child, pending, project, market, env, executable)
            agent_receipt = {}
            if label in ("legacy", "native"):
                skill_root = (Path(argv[2]) if label=="legacy" else mcp_processes[0].parent) / "skills/semctx-control"
                skill_command = ("bun skill://semctx-control/scripts/omp-cli.mjs" if label=="legacy"
                                  else "skill://semctx-control/scripts/semctx")
                model.commands = [skill_command + " --version",
                                  skill_command + " status --json --root " + shlex.quote(str(project / "repo with spaces"))]
                before_agent = fixture_bytes(project / "repo with spaces")
                agent_receipt = observe_agent(child, pending, model, time.monotonic()+35)
                assert fixture_bytes(project / "repo with spaces") == before_agent
                assert agent_receipt["promptAck"]["agentInvoked"] is True
                assert len(model.requests) == 3
                (lane / "agent.json").write_text(json.dumps(agent_receipt,indent=2))
                assert len(agent_receipt["toolResults"]) == 2, agent_receipt["finalMessage"]
                assert all(event["toolName"] == "bash" for event in agent_receipt["toolResults"])
                assert skill_command in json.dumps(model.requests[0]), model.requests[0]["messages"][-1]
                assert str(skill_root) in json.dumps(model.requests[0])
            lifecycle = {}
            if label == "native":
                assert len(set(tools)) == 26 and len(mcp_processes) == 1
                cache = mcp_processes[0].parents[2]
                assert digest(cache/"omp/semctx-guard.ts") == original_guard
                installed_policy = (cache/"hooks/semctx-guard.mjs").read_text()
                restored_policy = installed_policy.replace('import { packagedRecovery } from "../omp/native-recovery.mjs";\n',"").replace(
                    '  if (packagedRecovery) return packagedRecovery(ownRoot, required, targetRoot, qualify, shellQuote);\n',"")
                assert restored_policy == original_policy
                assert rpc(child, time.monotonic()+10, "new-session", pending, "new_session") == {"cancelled":False}
                after_session, _ = observe_inventory(child, label, pending)
                assert after_session == tools
                live_children = children_of(child.pid)
                assert live_children == children
                if TARGET.startswith("linux-"):
                    child_handles = []
                    for pid in live_children:
                        handle = os.pidfd_open(pid)
                        observations.callback(os.close, handle)
                        child_handles.append(handle)
                    assert children_of(child.pid) == live_children


                lifecycle = {"sameRpcPid":child.pid,"sameNativeChild":live_children,"toolsAfterNewSession":len(after_session)}
                model.requests = []
                stale = project / "repo with spaces"
                fixture_sql = stale / "migrations/001.sql"
                fixture_sql.parent.mkdir()
                (stale / ".gitignore").write_text(".semctx/\n")
                fixture_sql.write_text("CREATE TABLE account (id integer);\n")
                def seed(argv):
                    result = subprocess.run([*sandbox, *argv], cwd=stale, env=env, capture_output=True, text=True, timeout=30)
                    assert result.returncode == 0, (argv, result.stdout, result.stderr)
                seed(["/usr/bin/git", "add", "-f", ".gitignore", "migrations/001.sql"])
                seed(["/usr/bin/git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                      "-c", "commit.gpgsign=false", "commit", "-qm", "seed"])
                seed([str(reference_bin/"bun"), "--cwd", str(market/PLUGIN_ROOT),
                      str(market/PLUGIN_ROOT/"dist/semctx.js"), "index", "--record", "--json", "--root", str(stale)])
                assert (stale / ".semctx/verification-state.json").is_file()
                fixture_sql.write_text("CREATE TABLE account (id integer, label text);\n")
                model.commands = ["git commit -m unused",
                                  "git -C " + shlex.quote(str(stale)) + " commit -m unused",
                                  "git -C skill://semctx-control/scripts commit -m unused"]
                before_guard = {key:value for key,value in fixture_bytes(project).items() if key.parts[0] != ".omp"}
                guard_receipt = observe_agent(child, pending, model, time.monotonic()+35)
                after_guard = {key:value for key,value in fixture_bytes(project).items() if key.parts[0] != ".omp"}
                assert before_guard == after_guard
                guard_events = guard_receipt["toolResults"]
                assert len(guard_events) == 3 and all(event["isError"] for event in guard_events), guard_events
                text = [event["result"]["content"][0]["text"] for event in guard_events]
                assert "no verification on record" in text[0] and "verify diff --record --root" in text[0], text
                assert "the analyzed content changed" in text[1] and "verify diff --record --root" in text[1], text
                assert "internal URL Git scope" in text[2] and "verify diff --record" not in text[2], text
                stale_text = guard_receipt["toolResults"][1]["result"]["content"][0]["text"]
                proposal = next(line.strip() for line in stale_text.splitlines() if line.startswith("  cd "))
                command = shlex.split(proposal)
                expected_cli = [str(cache/f"native/{TARGET}/skills/semctx-control/scripts/semctx")] if label == "native" else [
                    str(reference_bin/"bun"), "--cwd", str(cache), str(cache/"dist/semctx.js")]
                assert command == ["cd", str(cache), "&&", *expected_cli, "verify", "diff", "--record", "--root", str(stale)], command
                before_recovery = fixture_bytes(stale)
                recovered = subprocess.run([*sandbox, "/bin/sh", "-c", proposal], cwd=stale, env=env, capture_output=True, text=True, timeout=30)
                after_recovery = fixture_bytes(stale)
                touched = [str(key) for key in sorted(before_recovery.keys() | after_recovery.keys())
                           if before_recovery.get(key) != after_recovery.get(key)]
                assert set(touched) <= {".semctx/verification-state.json"}, touched
                (lane/"recovery.json").write_text(json.dumps({"command":command, "exitCode":recovered.returncode,
                    "stdout":recovered.stdout, "stderr":recovered.stderr, "changed":touched}, indent=2))
                assert recovered.returncode == 0 and not recovered.stderr and touched == [".semctx/verification-state.json"]
                lifecycle["guard"] = {"refusals":["missing","stale","scope"],"recoveryExit":recovered.returncode,"changed":touched}
            return {"marketplaceSourceCommit": commit, "lifecycle":lifecycle, "messageCount": 0, "tools": tools,
                    "mcpSha256": native_hash if label == "native" else None,
                    "readiness": readiness, **({"cliFilesystem": cli, "agentTools": agent_receipt["toolResults"]} if cli else {})}
        except Exception as error:
            with (lane / "rpc.stderr").open("rb") as stderr:
                details = stderr.read(4096).decode(errors="replace")
            observation = ""
            if isinstance(error, TimeoutError):
                observation = f"; fixture process state: {startup_snapshot(child)}"
                if label == "legacy" and TARGET.startswith("linux-"):
                    transport = legacy_transport_snapshot(reference_bin, market, project, env, version)
                    observation += f"; direct cached legacy transport: {transport}"
            raise RuntimeError(f"OMP {label}: {error}; fixture RPC stderr: {details!r}{observation}") from error
        finally:
            if child.poll() is None:
                try:
                    os.killpg(child.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            try:
                child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=3)

            if label == "native" and "sameRpcPid" in locals().get("lifecycle", {}):
                assert process_exited(child.pid)
                require_child_exit(live_children, child_handles)
                installed_catalog = json.loads(catalogue.read_text())
                installed_catalog["plugins"][0]["version"] = "0.4.6"
                (market/PLUGIN_ROOT/"fixture-upgrade").write_text("revision 2")
                catalogue.write_text(json.dumps(installed_catalog))
                assert "Updated marketplace:" in run(host, "plugin", "marketplace", "update", "semctx-stable")
                assert "0.4.5 -> 0.4.6" in run(host, "update", "-l")
                cache_next = cache.with_name(cache.name.rsplit("___",1)[0]+"___0.4.6")
                assert not cache.exists() and (cache_next/"fixture-upgrade").read_text() == "revision 2"
                executable = cache_next/f"native/{TARGET}/semctx-mcp"
                assert digest(executable) == native_hash
                def fresh_inventory(case, expected, message=None):
                    with (lane/(case+".stderr")).open("wb") as error_log:
                        with subprocess.Popen([*sandbox, str(host), "--mode", mode, "--no-session", "--model", "offline-fixture/disconnected"],
                                env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=error_log) as fresh:
                            try:
                                if expected:
                                    actual, _ = observe_inventory(fresh, "native", bytearray())
                                    assert actual == tools
                                    pids = children_of(fresh.pid)
                                    assert len(pids) == 1 and executable_for(pids[0]) == executable
                                else:
                                    state = rpc(fresh,time.monotonic()+10,case,bytearray(),"get_state")
                                    assert "semctx_semctx_control_status" not in json.dumps(state["systemPrompt"])
                                    assert not children_of(fresh.pid)
                            finally:
                                fresh.stdin.close()
                                try:
                                    fresh.wait(timeout=5)
                                except subprocess.TimeoutExpired:
                                    fresh.kill()
                                    fresh.wait(timeout=3)
                    if message:
                        assert message in (lane/(case+".stderr")).read_text()
                    return {"tools":len(tools) if expected else 0, "diagnostic":message}
                lifecycle["updated"] = fresh_inventory("updated",True)
                original = executable.read_bytes()
                executable.unlink()
                lifecycle["missing"] = fresh_inventory("missing",False,"ENOENT")
                executable.write_bytes(original+b"fixture")
                executable.chmod(0o755)
                lifecycle["digestMismatch"] = fresh_inventory("digestMismatch",False,"native payload digest or identity mismatch")
                executable.write_bytes(original)
                assert "Uninstalled" in run(host, "plugin", "uninstall", PLUGIN, "--scope", "project")
                assert "No plugins installed" in run(host, "plugin", "list", "--scope", "project")
                assert not cache_next.exists()
                lifecycle["uninstalled"] = fresh_inventory("uninstalled",False)
                assert lifecycle["uninstalled"]["tools"] == 0


def main():
    if not __debug__:
        raise RuntimeError("run the installed OMP witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    for name in ("omp", "reference-bun", "installed-native-package", "marketplace-archive", "native-marketplace", "lock-directory", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--mode", choices=("rpc", "rpc-ui"), default="rpc")
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--lock-sha256", required=True)
    args = parser.parse_args()
    assert TARGET, (platform.system(), platform.machine())
    if TARGET.startswith("linux-"):
        assert {entry.name for entry in Path("/sys/class/net").iterdir()} == {"lo"}
    for command in ("bun", "node", "semctx"):
        assert shutil.which(command, path=PATH) is None, command
    assert digest(args.omp) == HOST_SHA256
    lock_path = args.lock_directory / "package-lock.json"
    assert digest(lock_path) == args.lock_sha256
    with args.marketplace_archive.open("rb") as archive:
        provenance = subprocess.check_output(
            ["/usr/bin/git", "get-tar-commit-id"], stdin=archive, text=True, timeout=30,
        ).strip()
    assert provenance == args.source_commit
    package = args.installed_native_package.resolve(strict=True)
    manifest = json.loads((package / "package.json").read_text())
    name, version = manifest["name"], manifest["version"]
    assert name == f"semctx-native-preview-{TARGET}" and manifest["private"] is True
    payload = package / "semctx-mcp"
    assert payload.is_file() and not payload.is_symlink()
    lock = json.loads(lock_path.read_text())
    entry = lock["packages"][f"node_modules/{name}"]
    filename = f"{name}-{version}.tgz"
    assert entry["resolved"] == f"file:{filename}"
    with tarfile.open(args.lock_directory / filename, "r:gz") as retained:
        actual = retained.extractfile("package/semctx-mcp")
        assert actual is not None
        with actual:
            native_hash = hashlib.file_digest(actual, "sha256").hexdigest()
        actual_cli = retained.extractfile("package/semctx")
        assert actual_cli is not None
        with actual_cli:
            cli_hash = hashlib.file_digest(actual_cli, "sha256").hexdigest()
    assert digest(payload) == native_hash
    assert digest(payload.with_name("semctx")) == cli_hash
    args.out.mkdir(exist_ok=False)
    sandbox = macos_sandbox(args.out) if TARGET.startswith("darwin-") else []
    with tempfile.TemporaryDirectory(prefix="semctx-omp-", dir=args.out.parent) as temporary:
        root = Path(temporary)
        reference_bin = root / "reference-bin"
        reference_bin.mkdir()
        shutil.copy2(args.reference_bun, reference_bin / "bun")
        reports = {
            label: observe(label, args.omp, reference_bin, payload, native_hash, cli_hash, args.marketplace_archive,
                           root, args.source_commit, version, args.native_marketplace, sandbox, args.mode)
            for label in ("legacy", "native", "absolute-refusal")
        }
        assert set(reports["native"]["tools"]) <= set(reports["legacy"]["tools"])
        assert reports["native"]["cliFilesystem"] == reports["legacy"]["cliFilesystem"]
        for label in ("legacy", "native"):
            observed = reports[label]["agentTools"]
            cli = reports[label]["cliFilesystem"]
            for event, operation, tool_id in zip(observed, ("version", "unindexed"), ("tool1", "tool2"), strict=True):
                expected = cli[operation]
                assert event["toolCallId"] == tool_id and event["isError"] == (expected["exitCode"] != 0)
                assert event["result"]["details"].get("exitCode", 0) == expected["exitCode"]
                raw = event["result"]["content"][0]["text"].split("\n\nWall time:", 1)[0]
                assert raw == expected["output"]

        assert reports["native"]["cliFilesystem"]["version"]["output"] == version + "\n"
        native_tools = reports["native"]["tools"]
        assert all(name.startswith("semctx_") for name in native_tools), native_tools
        assert reports["absolute-refusal"]["readiness"] == [name.removeprefix("semctx_") for name in native_tools]
        receipt = {"host": "omp/18.1.11", "mode": args.mode, "platform": TARGET,
                   "lockSha256": args.lock_sha256, "cases": reports}
        (args.out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
        shutil.copyfile(root/"native/recovery.json", args.out/"native-recovery.json")
        for label in reports:
            shutil.copyfile(root / label / "rpc.stderr", args.out / f"{label}.stderr")
            if (root / label / "agent.json").is_file():
                shutil.copyfile(root / label / "agent.json", args.out / f"{label}-agent.json")


if __name__ == "__main__":
    main()
