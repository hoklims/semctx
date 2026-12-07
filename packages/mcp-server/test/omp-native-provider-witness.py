import argparse
import ctypes
from contextlib import ExitStack
import hashlib
from importlib import import_module
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import platform
import re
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


def observe(label, host, reference_bin, native, native_hash, cli_hash, archive, out, commit, version, native_marketplace, sandbox, mode, native_tool_count, selected_v8=None):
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
    native_cache = home / ".omp/plugins/cache/plugins" / f"semctx-stable___semctx___{version}"
    selected_relative = Path(f"native/{TARGET}/skills/semctx-control/scripts/semctx") if selected_v8 else None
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
            tools, readiness = observe_inventory(child, label, pending, native_tool_count)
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
            if selected_relative and label == "native":
                mcp_processes = [executable for executable in executables if executable == native_cache / selected_relative]
                assert len(mcp_processes) == 1
                assert commands[executables.index(mcp_processes[0])][1:] == ["--semctx-mcp-native-preview"], commands
            else:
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
                assert not legacy_processes and all(executable.name != "node" for executable in executables), commands
                if label == "native":
                    executable = native_cache / selected_relative if selected_relative else (
                        mcp_processes[0].parent / "skills/semctx-control/scripts/semctx")
                    assert digest(executable) == cli_hash
                    cli = observe_filesystem_cli(child, pending, project, market, env, executable)
            agent_receipt = {}
            if label in ("legacy", "native"):
                if label == "native" and selected_relative:
                    skill_root = (native_cache / selected_relative).parent.parent
                else:
                    skill_root = (Path(argv[2]) if label == "legacy" else mcp_processes[0].parent) / "skills/semctx-control"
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
                assert len(set(tools)) == native_tool_count and len(mcp_processes) == 1
                cache = native_cache if selected_relative else mcp_processes[0].parents[2]
                assert digest(cache/"omp/semctx-guard.ts") == original_guard
                installed_policy = (cache/"hooks/semctx-guard.mjs").read_text()
                restored_policy = installed_policy.replace('import { packagedRecovery } from "../omp/native-recovery.mjs";\n',"").replace(
                    '  if (packagedRecovery) return packagedRecovery(ownRoot, required, targetRoot, qualify, shellQuote);\n',"")
                assert restored_policy == original_policy
                assert rpc(child, time.monotonic()+10, "new-session", pending, "new_session") == {"cancelled":False}
                after_session, _ = observe_inventory(child, label, pending, native_tool_count)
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
                if selected_relative and TARGET in {"linux-x64", "linux-arm64"}:
                    lifecycle["selectedV8Mcp"] = {"pathFromCache": selected_relative.as_posix(),
                                                  "args": commands[executables.index(mcp_processes[0])][1:]}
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
                if selected_relative:
                    runtime, fixture, reference, witness, inventory, inventory_sha, ordinary_checkout = selected_v8
                    cli_bundle = (cache / selected_relative).parent
                    verify_selected_runtime(cli_bundle, runtime)
                    record = lane / "selected-v8-record"
                    record.mkdir()
                    gnu = TARGET in {"linux-x64", "linux-arm64"}
                    flags = ["--closed-auto", "claimless", "--darwin-suspended"]
                    command = ["-"]
                    oracle_env = env
                    if gnu:
                        cli_path = cache / selected_relative
                        assert digest(cli_path) == cli_hash == native_hash
                        flags = ["--dependency-free", "--omp-cache-cli", str(cli_path)] if TARGET == "linux-arm64" else [
                            "--flat-dependency", "--flat-test-coverage", "--flat-test-ts-extras",
                            "--linux-x64-flat-verdict", "direct-types", "--omp-cache-cli", str(cli_path),
                        ]
                        if ordinary_checkout:
                            flags += ["--flat-test-ordinary", "--recorded-linux-flat-reader"]
                            path = ordinary_checkout / "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/record-cli-witness.py"
                            command = ["-c", 'import sys; path = sys.argv.pop(1); globals()["__file__"] = str(path); '
                                        'exec(compile(sys.stdin.buffer.read(), path, "exec"))', str(path)]
                            oracle_env = {**env, "PATH": f"{reference_bin}:{env['PATH']}"}
                        fixture_before = fixture_bytes(fixture)
                    verify_stock_reference(inventory, inventory_sha, fixture, reference, include_bun_version=gnu)
                    try:
                        subprocess.run([*sandbox, sys.executable, "-I", "-B", *command, str(cli_bundle), str(fixture),
                                        str(reference), str(record), *flags],
                                       input=witness, env=oracle_env, cwd=project, check=True, timeout=300 if ordinary_checkout else 180 if gnu else 120)
                    finally:
                        verify_stock_reference(inventory, inventory_sha, fixture, reference, include_bun_version=gnu)
                        if gnu:
                            assert fixture_bytes(fixture) == fixture_before
                    verify_selected_runtime(cli_bundle, runtime)
                    observation = json.loads((record / "receipt.json").read_bytes())
                    if TARGET == "linux-arm64":
                        for key in ("ompCachedCliExercised", "ordinaryRecordMatchesBun", "existingIndexPreserved",
                                    "fixtureRestored", "missingClaimProofRefusedBeforeWrite", "alteredClaimProofRefusedBeforeWrite"):
                            assert observation[key] is True, key
                        lifecycle["selectedV8CliRecord"] = {**observation, "cachedCliSha256": cli_hash,
                                                            "fixture": "zod-validation-error"}
                    elif gnu:
                        assert observation["ompCachedCliExercised"] and observation["fullTsExtrasRecordMatchesBun"]
                        assert observation["fixtureRestored"] and observation["linuxX64FlatClaimVerdict"] == "direct-types"
                        if ordinary_checkout:
                            assert observation["ordinaryTsExtrasRecordMatchesBun"] and observation["ordinaryTsExtrasTextRecordMatchesBun"]
                            assert observation["linuxX64OrdinarySelectedAssetsRequiredBeforeWrite"]
                        else:
                            assert observation["ordinaryTsExtrasScopeRefusalPreserved"]
                        lifecycle["selectedV8CliRecord"] = {**observation, "cachedCliSha256": cli_hash,
                                                            "tsExtrasRecordMode": "ordinary" if ordinary_checkout else "explicit"}
                    else:
                        assert observation["ordinaryClosedV8RecordMatchesBun"] and observation["selectedProof"] == "claimless"
                        lifecycle["selectedV8Record"] = observation

            return {"marketplaceSourceCommit": commit, "lifecycle":lifecycle, "messageCount": 0, "tools": tools,
                    "mcpSha256": native_hash if label == "native" else None,
                    "readiness": readiness, **({"cliFilesystem": cli, "agentTools": agent_receipt["toolResults"]} if cli else {})}
        except Exception as error:
            with (lane / "rpc.stderr").open("rb") as stderr:
                details = stderr.read(4096).decode(errors="replace")
            observation = ""
            if isinstance(error, TimeoutError) and TARGET.startswith("linux-"):
                observation = f"; fixture process state: {common.startup_snapshot(child)}"
                if label == "legacy":
                    transport = common.legacy_transport_snapshot(reference_bin, market, project, env, version, TARGET)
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
                executable = cache_next / (selected_relative or f"native/{TARGET}/semctx-mcp")
                assert digest(executable) == native_hash
                def fresh_inventory(case, expected, message=None):
                    with (lane/(case+".stderr")).open("wb") as error_log:
                        with subprocess.Popen([*sandbox, str(host), "--mode", mode, "--no-session", "--model", "offline-fixture/disconnected"],
                                env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=error_log) as fresh:
                            try:
                                if expected:
                                    actual, _ = observe_inventory(fresh, "native", bytearray(), native_tool_count)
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
                if selected_relative:
                    worker = executable.parent / "libexec/v8-overlay"
                    retained = worker.read_bytes()
                    worker_mode = worker.stat().st_mode & 0o777
                    worker.unlink()
                    lifecycle["missingWorker"] = fresh_inventory("missingWorker", False, "ENOENT")
                    if TARGET in {"linux-x64", "linux-arm64"}:
                        worker.write_bytes(bytes([retained[0] ^ 1]) + retained[1:])
                        altered_diagnostic = "native payload digest or identity mismatch"
                    else:
                        worker.write_bytes(retained + b"fixture")
                        altered_diagnostic = "invalid native payload"
                    worker.chmod(worker_mode)
                    lifecycle["alteredWorker"] = fresh_inventory("alteredWorker", False, altered_diagnostic)
                    worker.write_bytes(retained)
                    worker.chmod(worker_mode & ~0o111)
                    mode_diagnostic = ("selected GNU V8 member mode differs" if TARGET in {"linux-x64", "linux-arm64"}
                                       else "expected executable Darwin worker")
                    lifecycle["workerModeRefused"] = fresh_inventory("workerModeRefused", False, mode_diagnostic)
                    worker.chmod(worker_mode)
                    extra = executable.parent / "libexec/v8-inputs/flat-test-coverage.js"
                    if TARGET == "linux-arm64" and extra.is_file():
                        raw = extra.read_bytes()
                        try:
                            extra.write_bytes(bytes([raw[0] ^ 1]) + raw[1:])
                            lifecycle["alteredAdditionalProof"] = fresh_inventory(
                                "alteredAdditionalProof", False, "native payload digest or identity mismatch",
                            )
                        finally:
                            extra.write_bytes(raw)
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


def product_payload(args):
    assert TARGET in {"linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64"} and args.mode == "rpc"
    assert digest(args.product_archive) == args.product_archive_sha256
    assert digest(args.product_receipt) == args.product_receipt_sha256
    receipt = json.loads(args.product_receipt.read_bytes())
    assert (receipt["payloadHead"], receipt["archiveSha256"]) == (args.source_commit, args.product_archive_sha256)
    member, = [payload for payload in receipt["payloads"] if payload["host"] == TARGET]
    with tarfile.open(args.product_archive, "r:gz") as archive:
        manifest = archive.extractfile("package/package.json")
        assert manifest is not None
        with manifest:
            version = json.load(manifest)["version"]
    root = args.native_marketplace / PLUGIN_ROOT / "native" / TARGET
    payload = root / "semctx-mcp"
    cli = root / "skills/semctx-control/scripts/semctx"
    for executable in (payload, cli):
        assert executable.is_file() and not executable.is_symlink()
        assert digest(executable) == member["sha256"]
    return payload, member["sha256"], member["sha256"], version


def lock_payload(args):
    lock_path = args.lock_directory / "package-lock.json"
    assert digest(lock_path) == args.lock_sha256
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
    return payload, native_hash, cli_hash, version


def verify_selected_runtime(bundle, runtime):
    root = bundle / "libexec"
    assert root.is_dir() and not root.is_symlink()
    assert {path.relative_to(bundle).as_posix() for path in root.rglob("*") if not path.is_dir()} == set(runtime)
    for name, measurement in runtime.items():
        path = bundle / name
        assert path.is_file() and not path.is_symlink()
        assert path.stat().st_size == measurement["size"] and digest(path) == measurement["sha256"], name
        if "mode" in measurement:
            assert path.stat().st_mode & 0o777 == measurement["mode"], name


def verify_stock_reference(inventory, expected_sha, fixture, reference, *, include_bun_version=False):
    assert inventory.is_file() and not inventory.is_symlink() and inventory.stat().st_size <= 16 * 1024
    raw = inventory.read_bytes()
    assert hashlib.sha256(raw).hexdigest() == expected_sha, "Darwin V8 stock reference inventory digest differs"
    expected = {fixture / ".git/index", fixture / ".semctx/config.json"}
    expected.update(reference / name for name in (
        "receipt.json", "stock.db", "stock-v3.json", "stock-index.stdout", "stock-index.stderr", "stock-index.exit",
    ))
    if include_bun_version:
        expected.add(reference / "bun-version.stdout")
    measured = set()
    for line in raw.decode("utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  (/[^\r\n]+)", line)
        assert match, "invalid Darwin V8 stock reference inventory row"
        checksum, name = match.groups()
        path = Path(name)
        assert path.is_file() and not path.is_symlink()
        path = path.resolve(strict=True)
        assert path in expected and path not in measured, "unexpected Darwin V8 stock reference inventory path"
        assert digest(path) == checksum, "Darwin V8 stock reference member digest differs"
        measured.add(path)
    assert measured == expected, "incomplete Darwin V8 stock reference inventory"


def committed_record_witness(checkout, head):
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null")
    command = ["/usr/bin/git", "--no-replace-objects", "-C", str(checkout)]
    assert subprocess.check_output(
        [*command, "rev-parse", "--verify", "HEAD"], env=env, text=True, timeout=10,
    ).strip() == head
    path = "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/record-cli-witness.py"
    witness = subprocess.check_output([*command, "cat-file", "blob", f"{head}:{path}"], env=env, timeout=10)
    assert 0 < len(witness) <= 1024 * 1024
    return witness


def selected_darwin_payload(args):
    receipt = args.darwin_v8_consumer / "product.json"
    assert digest(receipt) == args.darwin_v8_receipt_sha256
    build = json.loads(receipt.read_bytes())
    assert build["head"] == build["v8"]["sourceHead"] == args.source_commit
    assert build["v8"]["profile"] == f"{TARGET}-v8-prebuild"
    package = args.darwin_v8_consumer / "node_modules" / f"semctx-native-preview-{TARGET}"
    manifest = json.loads((package / "package.json").read_bytes())
    root = args.native_marketplace / PLUGIN_ROOT / "native" / TARGET
    assert not (root / "semctx-mcp").exists()
    executable = root / "skills/semctx-control/scripts/semctx"
    assert digest(executable) == build["artifactSha256"]
    runtime = build["v8"]["runtime"]
    verify_selected_runtime(executable.parent, runtime)
    return executable, build["artifactSha256"], build["artifactSha256"], manifest["version"], runtime


def selected_gnu_payload(args, choice):
    producer = choice("producer")
    assert producer.is_file() and not producer.is_symlink() and producer.stat().st_size <= 64 * 1024
    raw = producer.read_bytes()
    assert hashlib.sha256(raw).hexdigest() == choice("producer_sha256")
    handoff = json.loads(raw)
    build = handoff["product"]
    v8 = build["v8"]
    assert handoff["profile"] == "cargo-release-locked-full-product-gnu217"
    arm64 = TARGET == "linux-arm64"
    target = "aarch64-unknown-linux-gnu" if arm64 else "x86_64-unknown-linux-gnu"
    profiles = {"gnu-arm64-v8-prebuild", "gnu-arm64-v8-flat-test-prebuild"} if arm64 else {"gnu-x64-flat-v8-prebuild"}
    assert v8["profile"] in profiles
    if arm64:
        coverage = "libexec/v8-inputs/flat-test-coverage.js"
        test_profile = v8["profile"] == "gnu-arm64-v8-flat-test-prebuild"
        assert ("tsExtras" in v8) == (coverage in v8["runtime"]) == test_profile
    assert (build["head"], build["tree"], build["target"], v8["sourceHead"], v8["sourceTree"]) == (
        args.source_commit, choice("tree"), target,
        args.source_commit, choice("tree"),
    )
    mode = v8.get("tsExtrasRecordMode")
    assert not arm64 or "tsExtrasRecordMode" not in v8
    assert "tsExtrasRecordMode" not in v8 or (mode == "ordinary"
        and "libexec/v8-inputs/flat-test-coverage.js" in v8["runtime"])
    fixture = choice("fixture").resolve(strict=True)
    reference = choice("reference").resolve(strict=True)
    assert fixture == choice("fixture") and reference == choice("reference")
    stock = v8 if arm64 else v8["fixtures"]["ts-extras"]
    config = fixture / ".semctx/config.json"
    assert config.stat().st_size == stock["fixtureConfig"]["size"] and digest(config) == stock["fixtureConfig"]["sha256"]
    names = {path.name for path in reference.iterdir()}
    if arm64:
        assert set(stock["bunReference"]) <= names
    else:
        assert set(stock["bunReference"]) == names
    for member, measurement in stock["bunReference"].items():
        path = reference / member
        assert path.is_file() and not path.is_symlink()
        assert path.stat().st_size == measurement["size"] and digest(path) == measurement["sha256"]
    git_env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    git_env.update(GIT_OPTIONAL_LOCKS="0", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null")
    command = ["/usr/bin/git", "--no-replace-objects", "-C", str(fixture), "rev-parse", "HEAD", "HEAD^{tree}"]
    coordinates = subprocess.check_output(command, env=git_env, text=True, timeout=10).splitlines()
    assert coordinates == [stock["fixtureHead"], stock["fixtureTree"]]
    root = args.native_marketplace / PLUGIN_ROOT / "native"
    assert {path.name for path in root.iterdir()} == {TARGET}
    assert not (root / TARGET / "semctx-mcp").exists()
    executable = root / TARGET / "skills/semctx-control/scripts/semctx"
    assert digest(executable) == build["artifactSha256"] == handoff["files"]["semctx"] == handoff["files"]["semctx-mcp"]
    runtime = v8["runtime"]
    verify_selected_runtime(executable.parent, runtime)
    version = json.loads((args.native_marketplace / MARKETPLACE).read_bytes())["plugins"][0]["version"]
    return executable, build["artifactSha256"], build["artifactSha256"], version, runtime, mode


def main():
    if not __debug__:
        raise RuntimeError("run the installed OMP witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    for name in ("omp", "reference-bun", "marketplace-archive", "native-marketplace", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--mode", choices=("rpc", "rpc-ui"), default="rpc")
    parser.add_argument("--source-commit", required=True)
    for name in ("installed-native-package", "lock-directory", "product-archive", "product-receipt"):
        parser.add_argument(f"--{name}", type=Path)
    for name in ("lock-sha256", "product-archive-sha256", "product-receipt-sha256"):
        parser.add_argument(f"--{name}")
    for name in ("darwin-v8-consumer", "darwin-v8-fixture", "darwin-v8-reference", "darwin-v8-checkout",
                 "darwin-v8-reference-inventory"):
        parser.add_argument(f"--{name}", type=Path)
    parser.add_argument("--darwin-v8-receipt-sha256")
    parser.add_argument("--darwin-v8-reference-inventory-sha256")
    for arch in ("x64", "arm64"):
        for name in ("producer", "checkout", "fixture", "reference", "reference-inventory"):
            parser.add_argument(f"--gnu-{arch}-v8-{name}", type=Path)
        for name in ("producer-sha256", "tree", "reference-inventory-sha256"):
            parser.add_argument(f"--gnu-{arch}-v8-{name}")
    args = parser.parse_args()
    lock = (args.installed_native_package, args.lock_directory, args.lock_sha256)
    product = (args.product_archive, args.product_receipt, args.product_archive_sha256, args.product_receipt_sha256)
    selected = (args.darwin_v8_consumer, args.darwin_v8_fixture, args.darwin_v8_reference,
                args.darwin_v8_checkout, args.darwin_v8_receipt_sha256,
                args.darwin_v8_reference_inventory, args.darwin_v8_reference_inventory_sha256)
    gnu_fields = ("producer", "checkout", "fixture", "reference", "reference_inventory", "producer_sha256",
                  "tree", "reference_inventory_sha256")
    gnu_x64 = tuple(getattr(args, "gnu_x64_v8_" + name) for name in gnu_fields)
    gnu_arm64 = tuple(getattr(args, "gnu_arm64_v8_" + name) for name in gnu_fields)
    profiles = (lock, product, selected, gnu_x64, gnu_arm64)
    if sum(map(all, profiles)) != 1 or sum(map(any, profiles)) != 1:
        parser.error("provide one complete source profile: selector lock, product archive, or Darwin V8 selected leaf")
    if all(selected) and (TARGET not in {"darwin-arm64", "darwin-x64"} or args.mode != "rpc"):
        parser.error("Darwin V8 selected leaf requires a native Darwin RPC witness")
    for arch, inputs in (("x64", gnu_x64), ("arm64", gnu_arm64)):
        if all(inputs) and (TARGET != "linux-" + arch or args.mode != "rpc"):
            parser.error(f"GNU {arch} V8 selected leaf requires a native Linux {arch} RPC witness")
    selected_v8 = None
    assert TARGET, (platform.system(), platform.machine())
    if TARGET.startswith("linux-"):
        assert {entry.name for entry in Path("/sys/class/net").iterdir()} == {"lo"}
    for command in ("bun", "node", "semctx"):
        assert shutil.which(command, path=PATH) is None, command
    assert digest(args.omp) == HOST_SHA256
    with args.marketplace_archive.open("rb") as archive:
        provenance = subprocess.check_output(
            ["/usr/bin/git", "get-tar-commit-id"], stdin=archive, text=True, timeout=30,
        ).strip()
    assert provenance == args.source_commit
    if all(selected):
        payload, native_hash, cli_hash, version, runtime = selected_darwin_payload(args)
        witness = committed_record_witness(args.darwin_v8_checkout, args.source_commit)
        fixture = args.darwin_v8_fixture.resolve(strict=True)
        reference = args.darwin_v8_reference.resolve(strict=True)
        inventory, inventory_sha = args.darwin_v8_reference_inventory, args.darwin_v8_reference_inventory_sha256
        verify_stock_reference(inventory, inventory_sha, fixture, reference)
        selected_v8 = (runtime, fixture, reference, witness, inventory, inventory_sha, None)
        native_tool_count = 39
        inputs = {"darwinV8ProductReceiptSha256": args.darwin_v8_receipt_sha256,
                  "darwinV8ReferenceInventorySha256": inventory_sha,
                  "darwinV8CommittedWitnessSha256": hashlib.sha256(witness).hexdigest()}
    elif all(gnu_x64) or all(gnu_arm64):
        gnu_prefix = "gnu_arm64_v8_" if TARGET == "linux-arm64" else "gnu_x64_v8_"
        def choice(name):
            return getattr(args, gnu_prefix + name)

        receipt_prefix = "gnuArm64" if TARGET == "linux-arm64" else "gnuX64"
        payload, native_hash, cli_hash, version, runtime, mode = selected_gnu_payload(args, choice)
        witness = committed_record_witness(choice("checkout"), args.source_commit)
        fixture = choice("fixture").resolve(strict=True)
        reference = choice("reference").resolve(strict=True)
        inventory, inventory_sha = choice("reference_inventory"), choice("reference_inventory_sha256")
        verify_stock_reference(inventory, inventory_sha, fixture, reference, include_bun_version=True)
        ordinary_checkout = choice("checkout").resolve(strict=True) if mode == "ordinary" else None
        selected_v8 = (runtime, fixture, reference, witness, inventory, inventory_sha, ordinary_checkout)
        native_tool_count = 39
        inputs = {receipt_prefix + "V8ProducerSha256": choice("producer_sha256"), "sourceTree": choice("tree"),
                  receipt_prefix + "V8ReferenceInventorySha256": inventory_sha,
                  receipt_prefix + "V8CommittedWitnessSha256": hashlib.sha256(witness).hexdigest()}
    elif args.product_archive:
        payload, native_hash, cli_hash, version = product_payload(args)
        native_tool_count = 39
        inputs = {"productArchiveSha256": args.product_archive_sha256,
                  "productReceiptSha256": args.product_receipt_sha256}
    else:
        payload, native_hash, cli_hash, version = lock_payload(args)
        native_tool_count = 26
        inputs = {"lockSha256": args.lock_sha256}
    args.out.mkdir(exist_ok=False)
    sandbox = macos_sandbox(args.out) if TARGET.startswith("darwin-") else []
    with tempfile.TemporaryDirectory(prefix="semctx-omp-", dir=args.out.parent) as temporary:
        root = Path(temporary)
        reference_bin = root / "reference-bin"
        reference_bin.mkdir()
        shutil.copy2(args.reference_bun, reference_bin / "bun")
        reports = {
            label: observe(label, args.omp, reference_bin, payload, native_hash, cli_hash, args.marketplace_archive,
                           root, args.source_commit, version, args.native_marketplace, sandbox, args.mode, native_tool_count, selected_v8)
            for label in ("legacy", "native", "absolute-refusal")
        }
        assert set(reports["native"]["tools"]) <= set(reports["legacy"]["tools"])
        if args.product_archive or selected_v8:
            assert set(reports["native"]["tools"]) == set(reports["legacy"]["tools"])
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
                   **inputs, "cases": reports}
        (args.out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
        shutil.copyfile(root/"native/recovery.json", args.out/"native-recovery.json")
        for label in reports:
            shutil.copyfile(root / label / "rpc.stderr", args.out / f"{label}.stderr")
            if (root / label / "agent.json").is_file():
                shutil.copyfile(root / label / "agent.json", args.out / f"{label}-agent.json")


if __name__ == "__main__":
    main()
