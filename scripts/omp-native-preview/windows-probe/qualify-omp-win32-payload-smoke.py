import argparse
import hashlib
from http.server import ThreadingHTTPServer
from importlib import import_module
import json
import os
import platform
import shutil
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time
from urllib.parse import quote

from omp_rpc_win import RpcPipe, native_environment, stop_fixture

locator_probe = import_module("qualify-omp-win32-installed-entry")
ancestry = locator_probe.ancestry
leaf = locator_probe.leaf
MARKER = locator_probe.MARKER
SKILL = locator_probe.SKILL
PLUGIN = locator_probe.PLUGIN
DESCRIPTION = locator_probe.DESCRIPTION


def fixture(root, args, project):
    market, source = locator_probe.fixture(root)
    source.write_bytes(Path(__file__).with_name("register-fixture-payload.mjs").read_bytes())
    package = source.parent.parent
    skill = package / "skills" / SKILL
    (skill / "scripts" / "sentinel.exe").unlink()
    for installed_name, destination in (
        ("semctx.exe", skill / "scripts" / "semctx.exe"),
        ("semctx-mcp.exe", package / "semctx-mcp.exe"),
    ):
        from_payload = args.payload / ("skills/semctx-control/scripts/semctx.exe" if installed_name == "semctx.exe"
                                       else installed_name)
        from_npm = args.installed_npm / installed_name
        assert from_payload.read_bytes() == from_npm.read_bytes(), installed_name
        shutil.copyfile(from_payload, destination)
    locator_probe.json_file(source.with_name("expected-fixture.json"), {
        "mcp": digest(package / "semctx-mcp.exe"), "cli": digest(skill / "scripts" / "semctx.exe"),
        "project": str(project.resolve(strict=True)),
    })
    return market, source


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def installed_child(parent, expected):
    systemroot = Path(os.environ["SystemRoot"])
    pwsh = systemroot / "System32/WindowsPowerShell/v1.0/powershell.exe"
    expression = (f"@(Get-CimInstance Win32_Process -Filter 'ParentProcessId={parent}' | "
                  "Select-Object ProcessId,ExecutablePath) | ConvertTo-Json -Compress")
    raw = subprocess.check_output([pwsh, "-NoProfile", "-NonInteractive", "-Command", expression],
                                  text=True, timeout=8)
    children = json.loads(raw) if raw.strip() else []
    if isinstance(children, dict):
        children = [children]
    images = [item for item in children if item["ExecutablePath"]]
    assert all(Path(item["ExecutablePath"]).name.lower() not in ("bun.exe", "node.exe") for item in images), images
    item, = [item for item in images if Path(item["ExecutablePath"]).name.lower() == "semctx-mcp.exe"]
    observed = Path(item["ExecutablePath"])
    assert observed.samefile(expected) and digest(observed) == digest(expected)
    return {"pid": item["ProcessId"], "image": str(observed), "sha256": digest(observed)}


def observe(args, root, server):
    home, agent, project = (root / part for part in ("home", "agent", "project with spaces"))
    for directory in (home, agent, project):
        directory.mkdir()
    env = native_environment(args.git, home, agent, root)
    market, source = fixture(root, args, project)
    (agent / "config.yml").write_text("disabledProviders: [claude-plugins, claude]\nmarketplace:\n  autoUpdate: off\n")
    (agent / "models.yml").write_text(
        f"providers:\n  offline-fixture:\n    baseUrl: http://127.0.0.1:{server.server_port}/v1\n"
        "    api: openai-completions\n    auth: none\n    models:\n      - id: disconnected\n"
        "        name: Windows locator fixture\n"
    )

    def run(program, *argv):
        result = subprocess.run([program, *argv], env=env, cwd=project, stdin=subprocess.DEVNULL,
                                timeout=25, capture_output=True, check=True, text=True, encoding="utf-8")
        assert not result.stderr, result.stderr
        return result.stdout.strip()

    run(args.git, "init", "-q")
    assert "Added marketplace:" in run(args.omp, "plugin", "marketplace", "add", str(market))
    assert "Installed semctx-locator from semctx-locator-fixture (0.0.1)" in run(
        args.omp, "plugin", "install", PLUGIN, "--scope", "project")
    assert list(project.rglob("omp-plugins.lock.json"))
    cache_candidates = [path for container in (home, agent) for path in container.rglob(source.name) if path.is_file()]
    cached, = cache_candidates
    assert not cached.samefile(source) and cached.read_bytes() == source.read_bytes()
    cache_root = cached.parent.parent
    sentinel = cache_root / "skills" / SKILL / "scripts" / "semctx.exe"
    executable = cache_root / "semctx-mcp.exe"
    assert sentinel.read_bytes() == (args.installed_npm / "semctx.exe").read_bytes()
    assert executable.read_bytes() == (args.installed_npm / "semctx-mcp.exe").read_bytes()
    expected_version = run(sentinel, "--version")
    before = {path.relative_to(project).as_posix():digest(path) for path in project.rglob("*") if path.is_file()}
    child = subprocess.Popen([args.omp, "--mode", "rpc", "--no-session", "--model", "offline-fixture/disconnected"],
                             env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    pipe = RpcPipe(child)
    stderr = ancestry.BoundedStderr(child.stderr)
    try:
        deadline = time.monotonic() + 35
        events = ancestry.BoundedEvents()
        listing = leaf.exchange(child, pipe, "commands", {"type": "get_available_commands"}, deadline, events)["data"]["commands"]
        listed, = [item for item in listing if item["source"] == "skill" and item["description"] == DESCRIPTION]
        assert listed["name"].startswith("skill:")
        registered = listed["name"].removeprefix("skill:")
        assert re.fullmatch(r"[a-z0-9:-]+", registered) and registered.split(":")[-1] == SKILL
        locator = f"skill://{quote(registered, safe='')}/scripts"
        while True:
            state = leaf.exchange(child, pipe, "inventory", {"type": "get_state"}, deadline, events)["data"]
            uris = {line.split(" — ", 1)[0] for line in "\n".join(state["systemPrompt"]).splitlines()
                    if line.startswith("- xd://mcp__semctx_")}
            if uris:
                break
            if time.monotonic() >= deadline:
                raise TimeoutError("Native fixture MCP inventory absent")
            time.sleep(0.1)
        assert len(uris) == 26 and any(uri.endswith("_control_status") for uri in uris), uris
        proc = installed_child(child.pid, executable)
        server.commands = [f"{locator}/semctx.exe --version"]
        leaf.exchange(child, pipe, "fixture", {
            "type": "prompt", "message": "Run the supplied local fixture command only."},
            deadline, events)
        while not any(event.get("type") == "agent_end" for event in events):
            event = json.loads(pipe.frame(deadline))
            if event.get("id") == "fixture":
                assert event.get("success") is not False and event.get("agentInvoked") is not False, event
            events.append(event)
        output, = [event for event in events if event.get("type") == "tool_execution_end"]
        assert output["toolName"] == "bash" and not output["isError"], output
        raw = output["result"]["content"][0]["text"].replace("\r\n", "\n")
        assert raw.split("\n\nWall time:", 1)[0].strip() == expected_version, output
        assert server.request_count == 2, server.request_count
    finally:
        try: stop_fixture(child, env)
        finally: pipe.close()
    diagnostics = stderr.finish()
    markers = [json.loads(line[len(MARKER):]) for line in diagnostics.splitlines() if line.startswith(MARKER)]
    entry, = markers
    assert Path(entry["source"]).samefile(cached) and not Path(entry["source"]).samefile(source)
    assert Path(entry["cacheRoot"]).samefile(cache_root) and Path(entry["physicalCwd"]).samefile(project)
    after = {path.relative_to(project).as_posix():digest(path) for path in project.rglob("*") if path.is_file()}
    assert after == before
    cli_digest = digest(sentinel)
    assert "Uninstalled" in run(args.omp, "plugin", "uninstall", PLUGIN, "--scope", "project")
    assert not cache_root.exists()
    return {"host": "omp/18.1.11", "assetSha256": leaf.OMP_SHA256, "mcp": proc, "toolCount": len(uris),
            "skillVersion": expected_version, "cliSha256": cli_digest, "loopbackRequests": server.request_count,
            "fixtureUnchanged": True, "cacheRemovedOnUninstall": True, "compiledBinariesMatchOfflineNpm": True}


def main():
    if not __debug__:
        raise RuntimeError("Run qualification with Python assertions enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--omp", type=Path, required=True)
    parser.add_argument("--git", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--payload", type=Path, required=True)
    parser.add_argument("--installed-npm", type=Path, required=True)
    args = parser.parse_args()
    assert platform.system() == "Windows" and platform.machine().lower() in {"amd64", "x86_64"}
    args.omp = args.omp.resolve(strict=True)
    args.git = args.git.resolve(strict=True)
    assert args.omp.name == "omp-windows-x64.exe" and not args.out.exists()
    with args.omp.open("rb") as source:
        assert hashlib.file_digest(source, "sha256").hexdigest() == leaf.OMP_SHA256
    with tempfile.TemporaryDirectory(prefix="semctx-omp-locator-") as directory, ThreadingHTTPServer(("127.0.0.1", 0), locator_probe.LocatorModel) as server:
        server.request_count = 0
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            report = observe(args, Path(directory), server)
        finally:
            server.shutdown()
            worker.join()
    args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
