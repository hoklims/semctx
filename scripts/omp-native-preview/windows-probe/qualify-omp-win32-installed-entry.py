import argparse
import hashlib
from http.server import ThreadingHTTPServer
from importlib import import_module
import json
import platform
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time
from urllib.parse import quote, urlsplit

from omp_rpc_win import RpcPipe, native_environment, stop_fixture

ancestry = import_module("qualify-omp-win32-ancestry")
leaf = ancestry.leaf_probe
MARKER = "SEMCTX_OMP_INSTALLED_ENTRY "
SKILL = "semctx-locator-fixture"
PLUGIN = "semctx-locator@semctx-locator-fixture"
DESCRIPTION = "Discover only the fixture locator"
INERT = b"fixture intentionally has no executable image\n"


class LocatorModel(ancestry.TimedFixtureModel):
    def do_POST(self):
        size = int(self.headers["Content-Length"])
        assert 0 < size <= 4 * 1024 * 1024
        assert self.path == "/v1/chat/completions"
        assert isinstance(json.loads(self.rfile.read(size)), dict)
        ordinal = self.server.request_count
        self.server.request_count += 1
        if ordinal < len(self.server.commands):
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": f"tool{ordinal}",
                "type": "function", "function": {"name": "bash",
                "arguments": json.dumps({"command": self.server.commands[ordinal]})}}]}
            reason = "tool_calls"
        else:
            assert ordinal == len(self.server.commands)
            delta, reason = {"role": "assistant", "content": "Fixture complete."}, "stop"
        chunks = [
            {"id": f"fixture-{ordinal}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"id": f"fixture-{ordinal}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}]},
        ]
        payload = ("".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def json_file(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value) + "\n", encoding="utf-8")


def fixture(root):
    market = root / "local catalogue"
    package = market / "plugin"
    source = package / "omp" / "semctx-locator.ts"
    source.parent.mkdir(parents=True)
    source.write_bytes(Path(__file__).with_name("observe-installed-entry.mjs").read_bytes())
    json_file(market / ".omp-plugin" / "marketplace.json", {
        "name": "semctx-locator-fixture", "description": "Owned local fixture catalogue",
        "owner": {"name": "Fixture", "email": "fixture@example.invalid"},
        "plugins": [{"name": "semctx-locator", "source": "./plugin", "version": "0.0.1",
                     "description": "Fixture observation only"}],
    })
    json_file(package / ".claude-plugin" / "plugin.json", {"name": "semctx-locator", "version": "0.0.1",
              "description": "Fixture observation only"})
    json_file(package / "plugin.json", {
        "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
        "name": "semctx-locator", "version": "0.0.1", "description": "Fixture observation only",
    })
    json_file(package / "package.json", {"name": "semctx-locator", "version": "0.0.1", "private": True,
                                       "omp": {"extensions": ["./omp/semctx-locator.ts"]}})
    json_file(package / "mcp.json", {"$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json", "mcpServers": {}})
    skill = package / "skills" / SKILL
    (skill / "scripts").mkdir(parents=True)
    (skill / "SKILL.md").write_text(f"---\nname: {SKILL}\ndescription: {DESCRIPTION}\n---\n\nObserve only the locator.\n",
                                    encoding="utf-8")
    (skill / "scripts" / "sentinel.exe").write_bytes(INERT)
    return market, source


def observe(args, root, server):
    home, agent, project = (root / part for part in ("home", "agent", "project"))
    for directory in (home, agent, project):
        directory.mkdir()
    env = native_environment(args.git, home, agent, root)
    market, source = fixture(root)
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
    sentinel = cache_root / "skills" / SKILL / "scripts" / "sentinel.exe"
    assert sentinel.read_bytes() == INERT
    outside = root / "outside-cache-sentinel.exe"
    outside.write_bytes(INERT)
    linked = sentinel.with_name("outside.exe")
    linked.symlink_to(outside)
    assert linked.is_symlink() and linked.samefile(outside)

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
        server.commands = [f"printf '%s\\n' {locator}/{name}.exe" for name in ("sentinel", "absent", "outside")]
        ack = leaf.exchange(child, pipe, "fixture", {
            "type": "prompt", "message": "Print the fixture locator values supplied by the test. Do not execute them.",
        }, deadline, events)
        assert "data" not in ack, ack
        while not any(event.get("type") == "agent_end" for event in events):
            event = json.loads(pipe.frame(deadline))
            if event.get("id") == "fixture":
                assert event.get("success") is not False and event.get("agentInvoked") is not False, event
            events.append(event)
        results = [event for event in events if event.get("type") == "tool_execution_end"]
        assert len(results) == 3, f"expected three locator tool results, got {len(results)}"
        observed = {}
        for case, event in zip(("sentinel", "absent", "outside"), results, strict=True):
            raw = event["result"]["content"][0]["text"].replace("\r\n", "\n")
            output = raw.split("\n\nWall time:", 1)[0].strip()
            observed[case] = {"tool": event["toolName"], "error": event["isError"], "output": output[:512]}
            assert len(output) <= 512, observed
            assert event["toolName"] == "bash" and event["isError"] is False, observed
            if case == "sentinel":
                resolved = Path(output)
                assert resolved.is_absolute() and resolved.exists() and resolved.samefile(sentinel), observed
            else:
                assert output == f"{locator}/{case}.exe", observed
        assert server.request_count == 4
    finally:
        try: stop_fixture(child, env)
        finally: pipe.close()
    diagnostics = stderr.finish()
    markers = [json.loads(line[len(MARKER):]) for line in diagnostics.splitlines() if line.startswith(MARKER)]
    entry, = markers
    url = urlsplit(entry["url"])
    assert url.scheme == "file" and not url.netloc and not url.query and not url.fragment
    assert Path(entry["source"]).samefile(cached)
    assert Path(entry["physicalSource"]).samefile(cached)
    assert Path(entry["cacheRoot"]).samefile(cache_root)
    assert Path(entry["physicalCwd"]).samefile(project)
    assert not Path(entry["source"]).samefile(source)
    assert selected_bytes(cached, sentinel) == selected_bytes(source, source.parent.parent / "skills" / SKILL / "scripts" / "sentinel.exe")
    assert not sentinel.with_name("absent.exe").exists()
    assert linked.is_symlink() and linked.samefile(outside) and outside.read_bytes() == INERT
    return {"host": "omp/18.1.11", "assetSha256": leaf.OMP_SHA256,
            "cacheEntry": cached.relative_to(cache_root).as_posix(), "fileUrlSameIdentity": True,
            "urlLexicallyPhysical": entry["source"] == entry["physicalSource"],
            "cacheContentMatchesCatalogue": True, "registeredSkill": listed["name"],
            "locatorSameIdentity": True, "missingLocatorUnexpanded": True, "outsideLocatorUnexpanded": True,
            "payloadExecuted": False, "loopbackRequests": server.request_count}


def selected_bytes(extension, sentinel):
    return extension.read_bytes(), sentinel.read_bytes()


def main():
    if not __debug__:
        raise RuntimeError("Run qualification with Python assertions enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--omp", type=Path, required=True)
    parser.add_argument("--git", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    assert platform.system() == "Windows" and platform.machine().lower() in {"amd64", "x86_64"}
    args.omp = args.omp.resolve(strict=True)
    args.git = args.git.resolve(strict=True)
    assert args.omp.name == "omp-windows-x64.exe" and not args.out.exists()
    with args.omp.open("rb") as source:
        assert hashlib.file_digest(source, "sha256").hexdigest() == leaf.OMP_SHA256
    with tempfile.TemporaryDirectory(prefix="semctx-omp-locator-") as directory, ThreadingHTTPServer(("127.0.0.1", 0), LocatorModel) as server:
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
