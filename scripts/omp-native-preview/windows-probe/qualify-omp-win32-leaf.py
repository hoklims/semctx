import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import platform
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from omp_rpc_win import RpcPipe, native_environment, stop_fixture

OMP_SHA256 = "1d79871ab1aa0dea517ef8ecb7b4d9170c6ce24e0c54ef8319b58de824f6a66f"
RECEIPT = "SEMCTX_OMP_WIN32_MEASURE "


class FixtureModel(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers["Content-Length"])
        assert 0 < size <= 4 * 1024 * 1024
        assert self.path == "/v1/chat/completions"
        assert isinstance(json.loads(self.rfile.read(size)), dict)
        self.server.request_count += 1
        if self.server.request_count == 1:
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": "tool1",
                "type": "function", "function": {"name": "bash", "arguments": '{"command":"git --version"}'}}]}
            reason = "tool_calls"
        else:
            assert self.server.request_count == 2
            delta, reason = {"role": "assistant", "content": "Fixture complete."}, "stop"
        chunks = [
            {"id": "fixture-local", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"id": "fixture-local", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}]},
        ]
        payload = ("".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def exchange(child, pipe, request_id, request, deadline, events):
    wire = {"id": request_id, **request}
    child.stdin.write(json.dumps(wire).encode() + b"\n")
    child.stdin.flush()
    while True:
        response = json.loads(pipe.frame(deadline))
        if response.get("type") == "response" and response.get("id") == request_id:
            assert response["command"] == request["type"] and response["success"] is True, response
            return response
        events.append(response)


def exercise(args, workspace, server):
    home, agent, project, files = (workspace / x for x in ("home", "agent", "project", "leaf fixtures"))
    for directory in (home, agent, project, files):
        directory.mkdir()
    contents = b"ordinary Semctx OMP measurement fixture\n"
    for leaf in ("ordinary", "equal"):
        (files / leaf).write_bytes(contents)
    (files / "live").symlink_to(files / "ordinary")
    (files / "dangling").symlink_to(files / "absent")
    assert (files / "live").is_symlink() and (files / "dangling").is_symlink()
    assert not (files / "absent").exists()
    env = native_environment(args.git, home, agent, workspace)
    env.update(SEMCTX_OMP_WIN32_FIXTURE=str(files), SEMCTX_OMP_WIN32_SHA256=hashlib.sha256(contents).hexdigest())
    (agent / "config.yml").write_text("disabledProviders: [claude-plugins, claude]\nmarketplace:\n  autoUpdate: off\n")
    (agent / "models.yml").write_text(
        f"providers:\n  offline-fixture:\n    baseUrl: http://127.0.0.1:{server.server_port}/v1\n"
        "    api: openai-completions\n    auth: none\n    models:\n      - id: disconnected\n"
        "        name: Windows loopback fixture\n"
    )
    version = subprocess.run([args.omp, "--version"], env=env, cwd=project, check=True, timeout=15, capture_output=True)
    assert version.stdout.strip() == b"omp/18.1.11", version.stdout
    extension = Path(__file__).with_name("probe-win32-final-file.mjs").resolve(strict=True)
    log = workspace / "omp.stderr"
    with log.open("wb") as error_log:
        child = subprocess.Popen(
            [args.omp, "--mode", "rpc", "--no-session", "--model", "offline-fixture/disconnected",
             "--trusted-extension", extension],
            env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=error_log,
        )
        pipe = RpcPipe(child)
        try:
            events = []
            deadline = time.monotonic() + 35
            state = exchange(child, pipe, "state", {"type": "get_state"}, deadline, events)
            assert state["data"]["messageCount"] == 0, state
            ack = exchange(child, pipe, "fixture", {
                "type": "prompt", "message": "Run the fixture command through bash.",
            }, deadline, events)
            assert "data" not in ack, ack
            next_event = 0
            while True:
                if next_event == len(events):
                    events.append(json.loads(pipe.frame(deadline)))
                event = events[next_event]
                next_event += 1
                if event.get("id") == "fixture":
                    assert event.get("success") is not False and event.get("agentInvoked") is not False, event
                if event.get("type") == "agent_end":
                    break
            result, = [event for event in events if event.get("type") == "tool_execution_end"]
            assert result["toolName"] == "bash" and not result["isError"] and server.request_count == 2
            assert "git version " in result["result"]["content"][0]["text"]
        finally:
            try: stop_fixture(child, env)
            finally: pipe.close()
    records = [json.loads(line[len(RECEIPT):]) for line in log.read_text(encoding="utf-8").splitlines() if line.startswith(RECEIPT)]
    assert len(records) == 1, log.read_text(encoding="utf-8")
    measured, = records
    assert measured["arch"] == "x64" and measured["sha256"] == env["SEMCTX_OMP_WIN32_SHA256"]
    assert all(measured[key] is True for key in ("distinctEqualBytesIdentity", "liveLeafRefused", "danglingLeafRefused", "bounded"))
    assert (files / "ordinary").read_bytes() == (files / "equal").read_bytes() == contents
    assert not (files / "absent").exists()
    return {"host": "omp/18.1.11", "assetSha256": OMP_SHA256, "leaf": measured,
            "loopbackRequests": server.request_count, "bashGitObserved": True}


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
        assert hashlib.file_digest(source, "sha256").hexdigest() == OMP_SHA256
    with tempfile.TemporaryDirectory(prefix="semctx-omp-win32-") as directory, ThreadingHTTPServer(("127.0.0.1", 0), FixtureModel) as server:
        server.request_count = 0
        serving = threading.Thread(target=server.serve_forever)
        serving.start()
        try:
            report = exercise(args, Path(directory), server)
        finally:
            server.shutdown()
            serving.join()
    args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
