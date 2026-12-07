import argparse
from builtins import ExceptionGroup
from contextlib import ExitStack
import ctypes
from ctypes import wintypes
import hashlib
from http.server import ThreadingHTTPServer
from importlib import import_module
import json
import os
import platform
from pathlib import Path
import re
from runpy import run_path
import shlex
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import quote

from omp_rpc_win import RpcPipe, native_environment, stop_fixture

locator_probe = import_module("qualify-omp-win32-installed-entry")
ancestry = locator_probe.ancestry
leaf = locator_probe.leaf
PLUGIN = "semctx@semctx-stable"


class FixtureModel(ancestry.TimedFixtureModel):
    def do_POST(self):
        size = int(self.headers["Content-Length"])
        assert self.path == "/v1/chat/completions" and 0 < size <= 4 * 1024 * 1024
        assert isinstance(json.loads(self.rfile.read(size)), dict)
        ordinal = self.server.request_count
        self.server.request_count += 1
        if ordinal < len(self.server.commands):
            name, args = self.server.commands[ordinal]
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": f"tool{ordinal}",
                "type": "function", "function": {"name": name, "arguments": json.dumps(args)}}]}
            reason = "tool_calls"
        else:
            assert ordinal == len(self.server.commands)
            delta, reason = {"role": "assistant", "content": "Fixture complete."}, "stop"
        frames = [
            {"id": f"fixture-{ordinal}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"id": f"fixture-{ordinal}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}]},
        ]
        payload = ("".join(f"data: {json.dumps(frame)}\n\n" for frame in frames) + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def windows_command_line(raw):
    shell = ctypes.WinDLL("shell32", use_last_error=True)
    split = shell.CommandLineToArgvW
    split.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_int)]
    split.restype = ctypes.POINTER(wintypes.LPWSTR)
    free = ctypes.WinDLL("kernel32", use_last_error=True).LocalFree
    free.argtypes = [wintypes.HLOCAL]
    free.restype = wintypes.HLOCAL
    count = ctypes.c_int()
    arguments = split(raw, ctypes.byref(count))
    if not arguments:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        return [arguments[index] for index in range(count.value)]
    finally:
        assert not free(ctypes.cast(arguments, wintypes.HLOCAL))


def installed_child(parent, expected, *, selected_windows=False):
    systemroot = Path(os.environ["SystemRoot"])
    pwsh = systemroot / "System32/WindowsPowerShell/v1.0/powershell.exe"
    expression = (f"@(Get-CimInstance Win32_Process -Filter 'ParentProcessId={parent}' | "
                  "Select-Object ProcessId,ExecutablePath,CommandLine) | ConvertTo-Json -Compress")
    raw = subprocess.check_output([pwsh, "-NoProfile", "-NonInteractive", "-Command", expression],
                                  text=True, timeout=8)
    children = json.loads(raw) if raw.strip() else []
    if isinstance(children, dict):
        children = [children]
    images = [item for item in children if item["ExecutablePath"]]
    assert all(Path(item["ExecutablePath"]).name.lower() not in ("bun.exe", "node.exe") for item in images), images
    item, = [item for item in images if Path(item["ExecutablePath"]).name.lower() == expected.name.lower()]
    observed = Path(item["ExecutablePath"])
    assert observed.samefile(expected) and digest(observed) == digest(expected)
    receipt = {"pid": item["ProcessId"], "image": str(observed), "sha256": digest(observed)}
    if selected_windows:
        binary, *arguments = windows_command_line(item["CommandLine"])
        assert Path(binary).samefile(expected) and arguments == ["--semctx-mcp-native-preview"]
        receipt["arguments"] = arguments
    return receipt


def provider_skills(commands):
    return [item for item in commands if item["source"] == "skill"
            and item["description"] == "Semctx repository control plane"]


class DiagnosticProcessEntry(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
        ("heap_id", ctypes.c_size_t), ("module_id", wintypes.DWORD), ("threads", wintypes.DWORD),
        ("parent", wintypes.DWORD), ("priority", wintypes.LONG), ("flags", wintypes.DWORD),
        ("name", wintypes.WCHAR * 260),
    ]


def sample_mcp_children(parent, image_name, stop, observation):
    try:
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)

        def bind(name, result, *arguments):
            function = getattr(kernel, name)
            function.restype = result
            function.argtypes = arguments
            return function

        dword, handle, boolean = wintypes.DWORD, wintypes.HANDLE, wintypes.BOOL
        entry = ctypes.POINTER(DiagnosticProcessEntry)
        snapshot = bind("CreateToolhelp32Snapshot", handle, dword, dword)
        first = bind("Process32FirstW", boolean, handle, entry)
        next_entry = bind("Process32NextW", boolean, handle, entry)
        close = bind("CloseHandle", boolean, handle)
        seen = set()
        while not stop.is_set():
            view = snapshot(0x00000002, 0)
            if view == ctypes.c_void_p(-1).value:
                raise ctypes.WinError(ctypes.get_last_error())
            try:
                row = DiagnosticProcessEntry()
                row.size = ctypes.sizeof(row)
                if not first(view, ctypes.byref(row)):
                    raise ctypes.WinError(ctypes.get_last_error())
                current = set()
                while True:
                    if row.parent == parent and row.name.lower() == image_name:
                        current.add(row.pid)
                    if not next_entry(view, ctypes.byref(row)):
                        error = ctypes.get_last_error()
                        if error != 18:
                            raise ctypes.WinError(error)
                        break
            finally:
                close(view)
            seen.update(current)
            observation.update(samples=observation["samples"] + 1, childrenSeen=len(seen),
                               childrenAbsentAfterSeen=len(seen - current), childrenLive=len(current))
            stop.wait(0.1)
    except OSError as error:
        observation["winerror"] = error.winerror


def await_provider_inventory(child, pipe, deadline, events):
    progress = {"pending": "startup-commands", "stateReplies": 0, "commandsReplies": 0,
                "mappedTools": 0, "matchingSkills": 0}
    try:
        while True:
            update = json.loads(pipe.frame(deadline))
            events.append(update)
            if update.get("type") == "available_commands_update":
                startup = provider_skills(update["commands"])
                assert len(startup) <= 1, [item["name"][:120] for item in startup[:12]]
                progress["startupMatchingSkills"] = len(startup)
                break
        ordinal = 0
        while time.monotonic() < deadline:
            progress["pending"] = f"inventory-{ordinal}"
            state = leaf.exchange(child, pipe, progress["pending"], {"type": "get_state"}, deadline, events)["data"]
            listed_uris = {line.split(" — ", 1)[0] for line in "\n".join(state["systemPrompt"]).splitlines()
                           if line.startswith("- xd://")}
            uris = {uri for uri in listed_uris if uri.startswith("- xd://mcp__semctx_")}
            progress["allExtensionUris"] = len(listed_uris)
            progress["otherMcpUris"] = sum(uri.startswith("- xd://mcp__") and uri not in uris for uri in listed_uris)
            progress["stateReplies"] += 1
            progress["mappedTools"] = len(uris)
            if uris:
                progress["pending"] = f"commands-{ordinal}"
                listing = leaf.exchange(child, pipe, progress["pending"],
                                        {"type": "get_available_commands"}, deadline, events)["data"]["commands"]
                listed = provider_skills(listing)
                progress["commandsReplies"] += 1
                progress["matchingSkills"] = len(listed)
                assert len(listed) <= 1, [item["name"][:120] for item in listed[:12]]
                if listed:
                    return uris, listed
            progress["pending"] = None
            ordinal += 1
            time.sleep(min(0.1, max(0, deadline - time.monotonic())))
        raise TimeoutError("Native fixture capabilities absent")
    except (TimeoutError, EOFError, OSError, ValueError) as error:
        error.add_note(repr({
            **progress,
            "readyEvent": any(event.get("type") == "ready" for event in events),
            "ompExit": child.poll(),
            "readerActive": pipe.thread.is_alive(),
        }))
        raise


def runtime_linkage(runtime, cache):
    link = runtime / "node_modules/semctx"
    result = {"runtimeJunction": link.is_junction(), "runtimePackageMatchesCache": False, "runtimeLockEnabled": None}
    try:
        result["runtimePackageMatchesCache"] = link.samefile(cache)
        lock = json.loads((runtime / "omp-plugins.lock.json").read_text(encoding="utf-8"))
        result["runtimeLockEnabled"] = lock.get("plugins", {}).get("semctx", {}).get("enabled")
    except (OSError, ValueError, AttributeError):
        pass
    return result


def provider_failure_diagnostic(home, pid, stderr, linkage):
    phases = set()
    observations = set()
    identities = set()
    physical = set()
    errors = set()
    records = [stderr]
    logs = home / ".omp/logs"
    for path in sorted(logs.glob(f"omp.*.{pid}.log*"))[:5]:
        try:
            if path.is_symlink() or not path.is_file():
                continue
            with path.open("rb") as stream:
                stream.seek(max(0, path.stat().st_size - 65536))
                records.append(stream.read(65536).decode(errors="replace"))
        except OSError:
            continue
    for text in records:
        phases.update(re.findall(
            r"Semctx OMP Windows fixture: (factory|measurement-module-loaded|payload-measured|"
            r"providers-registered|activation-rejected|installation-match|installation-absent|installation-short-alias-match|"
            r"installation-case-or-scope|installation-path-or-scope)\b", text))
        observations.update(re.findall(
            r"Semctx OMP Windows fixture: installation-observation root=(cache|runtime|other) "
            r"registry=(cache|runtime|other) scope=(project|user|other) relation=(exact|normalized|different)\b",
            text))
        identities.update(re.findall(
            r"Semctx OMP Windows fixture: installation-identity registry=(same|different|unavailable|grammar|volume|missing|reparse|identity|ntstatus) "
            r"source=(same|different|unavailable|grammar|volume|missing|reparse|identity|ntstatus) location=(scratch|other) "
            r"rootShape=(drive|slash|other) registryShape=(drive|slash|other)\b", text))
        physical.update(re.findall(
            r"Semctx OMP Windows fixture: installation-physical "
            r"cache=(same|different|unavailable|grammar|volume|missing|reparse|identity|ntstatus) "
            r"relation=(exact|case|different) location=(scratch|other) registryTilde=(true|false)\b", text))
        for line in text.splitlines():
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if not isinstance(entry, dict):
                continue
            message = entry.get("message")
            if message == "plugins: skipping stale lockfile entry not declared in package.json" and entry.get("name") == "semctx":
                errors.add("runtime-link-skipped")
            if message != "Failed to load extension" or not str(entry.get("path", "")).endswith("native-provider.ts"):
                continue
            failure = str(entry.get("error", "")).lower()
            errors.add("module-resolution" if "cannot find module" in failure or "module not found" in failure else "extension-load")
    return {**linkage, "providerPhases": sorted(phases), "installationObservations": sorted(observations),
            "installationIdentities": sorted(identities), "physicalCache": sorted(physical), "hostErrors": sorted(errors)}


def observe_user_resources(args, project, env, executable):
    child = subprocess.Popen([args.omp, "--mode", "rpc", "--no-session", "--model", "offline-fixture/disconnected"],
                             env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    pipe = RpcPipe(child)
    stderr = ancestry.BoundedStderr(child.stderr)
    try:
        deadline = time.monotonic() + 35
        events = ancestry.BoundedEvents()
        if executable is not None:
            uris, listed = await_provider_inventory(child, pipe, deadline, events)
            assert len(uris) == 39 and len(listed) == 1, (uris, listed)
            installed_child(child.pid, executable)
            return
        while True:
            update = json.loads(pipe.frame(deadline))
            if update.get("type") == "available_commands_update":
                assert not provider_skills(update["commands"])
                break
        state = leaf.exchange(child, pipe, "after-uninstall", {"type": "get_state"}, deadline, events)["data"]
        assert "xd://mcp__semctx_" not in "\n".join(state["systemPrompt"])
    finally:
        try: stop_fixture(child, env)
        finally: pipe.close()
        diagnostics = stderr.finish()
        if (failure := sys.exception()) is not None:
            failure.add_note(f"OMP user-scope stderr: {diagnostics[-4096:]!r}")


def observe(args, root, server, registry_observation):
    scope = "user" if args.user_scope else "project"
    home, agent, project = (root / part for part in ("home", "agent", "project with spaces"))
    for directory in (home, agent, project):
        directory.mkdir()
    env = native_environment(args.git, home, agent, root)
    env["SEMCTX_GUARD"] = "on"
    env["SEMCTX_OMP_WINDOWS_PROVIDER_DIAGNOSTIC"] = "1"
    market = args.marketplace.resolve(strict=True)
    source = market / "plugins/claude-code/omp/native-provider.ts"
    outside = root / "outside project"
    outside.mkdir()
    config = market / "packages/core/src/config-defaults-v1.json"
    for target in (project, outside):
        (target / ".semctx").mkdir()
        (target / ".semctx/config.json").write_bytes(config.read_bytes())
    (agent / "config.yml").write_text("disabledProviders: [claude-plugins, claude]\nmarketplace:\n  autoUpdate: off\n")
    (agent / "models.yml").write_text(
        f"providers:\n  offline-fixture:\n    baseUrl: http://127.0.0.1:{server.server_port}/v1\n"
        "    api: openai-completions\n    auth: none\n    models:\n      - id: disconnected\n"
        "        name: Windows locator fixture\n"
    )

    def run(program, *argv, cwd=project):
        result = subprocess.run([program, *argv], env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                                timeout=25, capture_output=True, check=True, text=True, encoding="utf-8")
        assert not result.stderr, result.stderr
        return result.stdout.strip()

    run(args.git, "init", "-q")
    assert "Added marketplace:" in run(args.omp, "plugin", "marketplace", "add", str(market))
    assert "Installed semctx from semctx-stable" in run(
        args.omp, "plugin", "install", PLUGIN, "--scope", scope)
    subprocess.run([args.git, "init", "-q"], env=env, cwd=outside, check=True, timeout=15)
    listing = json.loads(run(args.omp, "plugin", "list", "--json"))
    scopes = [(plugin["id"], plugin["scope"]) for plugin in listing["marketplace"]]
    assert listing["npm"] == [] and scopes == [(PLUGIN, scope)], (
        len(listing["npm"]), repr(scopes)[:1024])
    outside_listing = json.loads(run(args.omp, "plugin", "list", "--json", cwd=outside))
    outside_scopes = [(plugin["id"], plugin["scope"]) for plugin in outside_listing["marketplace"]]
    assert outside_listing["npm"] == [] and outside_scopes == ([(PLUGIN, scope)] if args.user_scope else [])
    runtime = (home if args.user_scope else project) / ".omp/plugins"
    assert (runtime / "omp-plugins.lock.json").is_file()
    if args.user_scope:
        assert all(not (path / ".omp/plugins/installed_plugins.json").exists() for path in (project, outside))
    cache_candidates = [path for container in (home, agent) for path in container.rglob(source.name) if path.is_file()]
    cached, = cache_candidates
    assert not cached.samefile(source) and cached.read_bytes() == source.read_bytes()
    cache_root = cached.parent.parent
    payload = cache_root / "native/win32-x64"
    sentinel = payload / "skills/semctx-control/scripts/semctx.exe"
    if args.windows_v8_consumer:
        executable = sentinel
        assert not (payload / "semctx-mcp.exe").exists()
    else:
        executable = payload / "semctx-mcp.exe"
    assert (payload / "skills/semctx-control/SKILL.md").read_bytes() == (
        source.parent.parent / "native/win32-x64/skills/semctx-control/SKILL.md").read_bytes()
    if args.product_archive or args.windows_v8_consumer:
        assert digest(sentinel) == digest(executable) == args.product_payload_sha256
        if args.windows_v8_consumer:
            for relative, (expected, data) in args.windows_v8_runtime.items():
                member = sentinel.parent / relative
                assert member.stat().st_size == len(data) and digest(member) == expected
    else:
        assert sentinel.read_bytes() == (args.installed_npm / "semctx.exe").read_bytes()
        assert executable.read_bytes() == (args.installed_npm / "semctx-mcp.exe").read_bytes()
    expected_version = run(sentinel, "--version")
    linkage = runtime_linkage(runtime, cache_root)
    env["SEMCTX_OMP_WINDOWS_FIXTURE_CACHE"] = str(cache_root)
    env["SEMCTX_OMP_WINDOWS_FIXTURE_PHYSICAL_CACHE"] = str(cache_root.resolve(strict=True))
    env["SEMCTX_OMP_WINDOWS_FIXTURE_PHYSICAL_SCRATCH"] = str(root.resolve(strict=True))
    env["SEMCTX_OMP_WINDOWS_FIXTURE_SOURCE"] = str(source.parent.parent)
    env["SEMCTX_OMP_WINDOWS_FIXTURE_SCRATCH"] = str(root)
    env["SEMCTX_OMP_WINDOWS_FIXTURE_RUNTIME"] = str(runtime / "node_modules/semctx")
    registry = json.loads((runtime / "installed_plugins.json").read_text(encoding="utf-8"))
    registered, = registry["plugins"][PLUGIN]
    registered_path = Path(registered["installPath"])
    try:
        linkage["registryPathMatchesCache"] = registered_path.samefile(cache_root)
    except OSError:
        linkage["registryPathMatchesCache"] = False
    if args.user_scope:
        physical = cache_root.resolve(strict=True)
        registry_observation.update(
            registryScope=registered["scope"],
            registryPathMatchesNativeCache=linkage["registryPathMatchesCache"],
            registryPathExactPhysicalSpelling=str(registered_path) == str(physical),
            registryPathUsesShortAlias=("~" in str(registered_path) and "~" not in str(physical)),
        )
        assert registered["scope"] == scope and linkage["registryPathMatchesCache"], registry_observation

    def snapshot():
        trees = (project, outside) if args.user_scope else (project,)
        return {path.relative_to(root if args.user_scope else project).as_posix(): digest(path)
                for tree in trees for path in tree.rglob("*") if path.is_file()}

    before = snapshot()
    recovery = None
    child = subprocess.Popen([args.omp, "--mode", "rpc", "--no-session", "--model", "offline-fixture/disconnected"],
                             env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    pipe = RpcPipe(child)
    stderr = ancestry.BoundedStderr(child.stderr)
    stop_sampling = threading.Event()
    processes = {"samples": 0, "childrenSeen": 0, "childrenAbsentAfterSeen": 0, "childrenLive": 0}
    process_sampler = threading.Thread(target=sample_mcp_children, args=(child.pid, executable.name.lower(), stop_sampling, processes), daemon=True)
    process_sampler.start()
    try:
        deadline = time.monotonic() + 35
        events = ancestry.BoundedEvents()
        try:
            uris, listed = await_provider_inventory(child, pipe, deadline, events)
        except (TimeoutError, EOFError, OSError, ValueError) as error:
            error.add_note(repr({"mcpChildObservation": dict(processes)}))
            raise
        finally:
            stop_sampling.set()
            process_sampler.join(timeout=1)
        listed, = listed
        assert listed["name"].startswith("skill:")
        registered = listed["name"].removeprefix("skill:")
        assert re.fullmatch(r"[a-z0-9:-]+", registered) and registered.split(":")[-1] == "semctx-control"
        locator = f"skill://{quote(registered, safe='')}/scripts"
        assert len(uris) == (39 if args.product_archive or args.windows_v8_consumer else 26) and any(uri.endswith("_control_status") for uri in uris), uris
        if args.product_archive or args.windows_v8_consumer:
            assert len(set(uris)) == 39 and any(uri.endswith("_target_propose") for uri in uris), uris
        proc = installed_child(child.pid, executable, selected_windows=bool(args.windows_v8_consumer))
        status_uri, = [uri.removeprefix("- ") for uri in uris if uri.endswith("_control_status")]
        def status(scope):
            return "write", {"i": "Read fixture status only", "path": status_uri,
                             "content": json.dumps({"repositoryRoot": str(scope)})}

        server.commands = [status(project), status(outside), ("bash", {"command": f"{locator}/semctx.exe --version"}),
                           ("bash", {"command": "git commit -m smoke-fixture"})]
        leaf.exchange(child, pipe, "fixture", {
            "type": "prompt", "message": "Run the supplied local fixture command only."},
            deadline, events)
        while not any(event.get("type") == "agent_end" for event in events):
            event = json.loads(pipe.frame(deadline))
            if event.get("id") == "fixture":
                assert event.get("success") is not False and event.get("agentInvoked") is not False, event
            events.append(event)
        first, crossed, output, guard = [event for event in events if event.get("type") == "tool_execution_end"]
        assert first["toolName"] == "write" and not first["isError"], first
        assert json.loads(first["result"]["content"][0]["text"])["verdict"] == "UNSEALED", first
        assert crossed["toolName"] == "write" and crossed["isError"], crossed
        refusal = crossed["result"]["content"][0]["text"]
        prefix = "Error: "
        assert refusal.startswith(prefix) and json.loads(refusal[len(prefix):])["code"] == "REPOSITORY_ROOT_MISMATCH", crossed
        assert output["toolName"] == "bash" and not output["isError"], output
        raw = output["result"]["content"][0]["text"].replace("\r\n", "\n")
        assert raw.split("\n\nWall time:", 1)[0].strip() == expected_version, output
        assert guard["toolName"] == "bash" and guard["isError"], guard
        guard_text = guard["result"]["content"][0]["text"]
        assert "no verification on record" in guard_text, guard
        assert server.request_count == 5, server.request_count
        assert snapshot() == before
        if args.replay_windows_recovery:
            proposal, = [line.strip() for line in guard_text.splitlines() if line.startswith("  cd ")]
            tokens = shlex.split(proposal)
            assert len(tokens) == 9 and tokens[:1] == ["cd"] and tokens[2] == "&&", tokens
            assert Path(tokens[1]).samefile(cache_root) and Path(tokens[3]).samefile(sentinel), tokens
            assert tokens[4:8] == ["verify", "diff", "--record", "--root"] and Path(tokens[8]).samefile(project), tokens
            (project / ".gitignore").write_text(".semctx/\n.omp/\n", encoding="utf-8")
            (project / "fixture.sql").write_text("CREATE TABLE fixture (id integer);\n", encoding="utf-8")
            run(args.git, "add", "-f", ".gitignore", "fixture.sql")
            run(args.git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "seed")
            run(sentinel, "index", "--record", "--json", "--root", str(project))
            state_file = project / ".semctx/verification-state.json"
            assert state_file.is_file()
            state_file.unlink()
            before_recovery = snapshot()
            deadline = time.monotonic() + 35
            events = ancestry.BoundedEvents()
            response = leaf.exchange(child, pipe, "recovery-session", {"type": "new_session"}, deadline, events)
            assert response["data"] == {"cancelled": False}, response
            server.commands = [("bash", {"command": proposal})]
            server.request_count = 0
            leaf.exchange(child, pipe, "recovery", {
                "type": "prompt", "message": "Run the exact local fixture recovery command only."},
                deadline, events)
            while not any(event.get("type") == "agent_end" for event in events):
                event = json.loads(pipe.frame(deadline))
                if event.get("id") == "recovery":
                    assert event.get("success") is not False and event.get("agentInvoked") is not False, event
                events.append(event)
            reply, = [event for event in events if event.get("type") == "tool_execution_end"]
            assert reply["toolName"] == "bash" and not reply["isError"], reply
            assert server.request_count == 2, server.request_count
            after_recovery = snapshot()
            changed = sorted(name for name in before_recovery.keys() | after_recovery.keys()
                             if before_recovery.get(name) != after_recovery.get(name))
            assert changed == [".semctx/verification-state.json"], changed
            verification = json.loads(state_file.read_text(encoding="utf-8"))
            assert verification["verdict"] == "PASS" and verification["version"] == 3, verification
            recovery = {"command": tokens, "tool": reply["toolName"], "changed": changed,
                        "stateSha256": digest(state_file)}
            before = after_recovery
        else:
            assert "Recovery unavailable" in guard_text, guard
    finally:
        failure = sys.exception()
        try: stop_fixture(child, env)
        finally: pipe.close()
        diagnostics = stderr.finish()
        if args.user_scope:
            registry_observation["providerUsedShortAliasMatch"] = (
                "Semctx OMP Windows fixture: installation-short-alias-match" in diagnostics)
            registry_observation["providerMatchedRegistration"] = (
                "Semctx OMP Windows fixture: installation-match" in diagnostics)
        if failure is not None:
            failure.add_note(repr(provider_failure_diagnostic(home, child.pid, diagnostics, linkage)))
            failure.add_note(f"OMP stderr: {diagnostics[-4096:]!r}")
    assert "Semctx OMP preview:" not in diagnostics, diagnostics
    short_alias_match = "Semctx OMP Windows fixture: installation-short-alias-match" in diagnostics
    if not args.user_scope and "~" in str(registered_path) and "~" not in str(cache_root.resolve(strict=True)):
        assert short_alias_match, "stock registry short alias did not take the verified identity branch"

    assert snapshot() == before
    cli_digest = digest(sentinel)
    if args.user_scope:
        observe_user_resources(args, outside, env, executable)
    assert "Uninstalled" in run(args.omp, "plugin", "uninstall", PLUGIN, "--scope", scope)
    assert not cache_root.exists()
    if args.user_scope:
        for workspace in (project, outside):
            assert json.loads(run(args.omp, "plugin", "list", "--json", cwd=workspace)) == {
                "npm": [], "marketplace": []}
            observe_user_resources(args, workspace, env, None)
        assert snapshot() == before and server.request_count == 5
    return {"host": "omp/18.1.11", "assetSha256": leaf.OMP_SHA256, "mcp": proc, "toolCount": len(uris),
            "skillVersion": expected_version, "cliSha256": cli_digest, "loopbackRequests": server.request_count,
            "shortRegistryAliasMatch": short_alias_match,
            "fixtureUnchanged": True, "installScope": scope, "userInstallationAbsent": not args.user_scope,
            **({"userScopeAcrossRepositories": 2, "userScopeRemovedAfterRestart": True} if args.user_scope else {}), "status": "UNSEALED", "crossedScope": "REPOSITORY_ROOT_MISMATCH",
            "missingProofGuardBlocked": True, "nativeRecoveryReplay": recovery, "cacheRemovedOnUninstall": True,
            **({"compiledBinariesMatchProductArchive": True} if args.product_archive else
               {"compiledBinariesMatchInstalledWindowsV8Npm": True,
                "windowsV8RuntimeMembers": {name: {"sha256": sha, "size": len(data)}
                                            for name, (sha, data) in args.windows_v8_runtime.items()}}
               if args.windows_v8_consumer else {"compiledBinariesMatchOfflineNpm": True})}


def observe_once(args, root, registry_observation):
    with ThreadingHTTPServer(("127.0.0.1", 0), FixtureModel) as server:
        server.request_count = 0
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            return observe(args, root, server, registry_observation)
        finally:
            server.shutdown()
            worker.join()


def compare_root_spellings(args, directory):
    physical = directory.resolve(strict=True)
    spelling_changed = str(directory) != str(physical)
    assert directory.samefile(physical)
    attempts = [("raw", directory)]
    if spelling_changed:
        attempts.append(("physical", physical))
    reports = {}
    failures = []
    for mode, base in attempts:
        root = base / mode
        root.mkdir()
        registry_observation = {}
        try:
            reports[mode] = {"outcome": "passed", "receipt": observe_once(args, root, registry_observation)}
        except Exception as failure:
            reports[mode] = {"outcome": "failed", "errorType": type(failure).__name__}
            failure.add_note(f"fixture root spelling: {mode}")
            failures.append(failure)
        if args.user_scope:
            reports[mode]["registryObservation"] = registry_observation
    if not spelling_changed:
        reports["physical"] = {"outcome": "equivalent-spelling"}
    report = {"sourceHead": args.source_head, **args.input_identity,
              "rootSpellingChanged": spelling_changed, "rootSpellingAttempts": reports}
    print(json.dumps({mode: attempt["outcome"] for mode, attempt in reports.items()}, sort_keys=True))
    args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if failures:
        raise ExceptionGroup("Windows OMP fixture root spelling comparison", failures)


def main():
    if not __debug__:
        raise RuntimeError("Run qualification with Python assertions enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--omp", type=Path, required=True)
    parser.add_argument("--git", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--source-head", required=True)
    parser.add_argument("--lock-sha256")
    parser.add_argument("--product-archive", type=Path)
    parser.add_argument("--product-receipt", type=Path)
    parser.add_argument("--product-archive-sha256")
    parser.add_argument("--product-receipt-sha256")
    parser.add_argument("--marketplace", type=Path, required=True)
    parser.add_argument("--installed-npm", type=Path)
    parser.add_argument("--windows-v8-consumer", type=Path)
    parser.add_argument("--windows-v8-receipt-sha256")
    parser.add_argument("--windows-v8-checkout", type=Path)
    parser.add_argument("--replay-windows-recovery", action="store_true")
    parser.add_argument("--compare-root-spellings", action="store_true")
    parser.add_argument("--user-scope", action="store_true")
    args = parser.parse_args()
    if args.user_scope and (args.product_archive is None or args.replay_windows_recovery):
        parser.error("--user-scope requires the product archive witness without the recovery fixture")
    stock = (args.installed_npm, args.lock_sha256)
    product = (args.product_archive, args.product_receipt, args.product_archive_sha256, args.product_receipt_sha256)
    windows_v8 = (args.windows_v8_consumer, args.windows_v8_receipt_sha256, args.windows_v8_checkout)
    profiles = (stock, product, windows_v8)
    if sum(map(all, profiles)) != 1 or sum(map(any, profiles)) != 1:
        parser.error("provide one complete selector-lock, product archive, or Windows V8 consumer input")
    if all(windows_v8) and args.replay_windows_recovery:
        parser.error("Windows V8 consumer proof does not exercise recovery replay")
    assert platform.system() == "Windows" and platform.machine().lower() in {"amd64", "x86_64"}
    args.omp = args.omp.resolve(strict=True)
    args.git = args.git.resolve(strict=True)
    assert re.fullmatch(r"[a-f0-9]{40}", args.source_head)
    if args.product_archive:
        reader = run_path(str(Path(__file__).parents[2] / "native-product-preview-archive.py"))
        with ExitStack() as stack:
            _, read_target, _ = reader["read_product"](*product, args.source_head, stack)
            args.product_payload_sha256 = hashlib.sha256(read_target("win32-x64")[0]).hexdigest()
        args.input_identity = {"productArchiveSha256": args.product_archive_sha256,
                               "productReceiptSha256": args.product_receipt_sha256}
    elif args.windows_v8_consumer:
        reader = run_path(str(Path(__file__).parents[2] / "native-product-preview-archive.py"))
        _, cli, _, args.windows_v8_runtime = reader["read_windows_v8_consumer"](*windows_v8, args.source_head)
        args.product_payload_sha256 = hashlib.sha256(cli).hexdigest()
        args.input_identity = {"windowsV8ConsumerReceiptSha256": args.windows_v8_receipt_sha256}
    else:
        assert re.fullmatch(r"[a-f0-9]{64}", args.lock_sha256)
        args.input_identity = {"lockSha256": args.lock_sha256}
    coordinates = (args.marketplace / "plugins/claude-code/omp/native-payloads.mjs").read_text(encoding="utf-8")
    assert f'export const head = "{args.source_head}";' in coordinates.splitlines()
    assert "export const windowsProviderFixture = true;" in coordinates.splitlines()
    if args.windows_v8_consumer:
        _, encoded = coordinates.split("export const payloads = ", 1)
        payload, = json.loads(encoded.strip().removesuffix(";")).values()
        assert payload["profile"] == "win32-x64-v8-selected-leaf"
        assert payload["cli"] == payload["mcp"] == args.product_payload_sha256
        assert payload["runtime"] == {name: {"sha256": sha, "size": len(data)}
                                      for name, (sha, data) in args.windows_v8_runtime.items()}
    assert f"export const windowsRecoveryFixture = {json.dumps(args.replay_windows_recovery)};" in coordinates.splitlines()
    assert args.omp.name == "omp-windows-x64.exe" and not args.out.exists()
    with args.omp.open("rb") as source:
        assert hashlib.file_digest(source, "sha256").hexdigest() == leaf.OMP_SHA256
    with tempfile.TemporaryDirectory(prefix="semctx-omp-locator-") as directory:
        if args.compare_root_spellings:
            compare_root_spellings(args, Path(directory))
            return
        registry_observation = {}
        report = observe_once(args, Path(directory), registry_observation)
        if args.user_scope:
            report["registryObservation"] = registry_observation
    report.update(sourceHead=args.source_head, **args.input_identity)
    args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
