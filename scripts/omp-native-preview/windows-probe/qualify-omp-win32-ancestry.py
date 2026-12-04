import argparse
import hashlib
from http.server import ThreadingHTTPServer
from importlib import import_module
import json
import os
import platform
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from omp_rpc_win import RpcPipe, native_environment, stop_fixture

leaf_probe = import_module("qualify-omp-win32-leaf")
OMP_SHA256 = leaf_probe.OMP_SHA256
RECEIPT = leaf_probe.RECEIPT


class TimedFixtureModel(leaf_probe.FixtureModel):
    def setup(self):
        super().setup()
        self.connection.settimeout(5)


class BoundedEvents(list):
    def __init__(self):
        super().__init__()
        self.bytes = 0

    def append(self, event):
        self.bytes += len(json.dumps(event, ensure_ascii=False).encode("utf-8"))
        if self.bytes > 1024 * 1024 or len(self) >= 128:
            raise ValueError("OMP RPC events exceeded the ancestry fixture budget")
        super().append(event)


class BoundedStderr:
    def __init__(self, stream):
        self.data = bytearray()
        self.bytes = 0
        self.limit = 64 * 1024
        self.reader = threading.Thread(target=self.drain, args=(stream,), daemon=True)
        self.reader.start()

    def drain(self, stream):
        while chunk := stream.read1(4096):
            self.bytes += len(chunk)
            self.data.extend(chunk[:max(0, self.limit - len(self.data))])

    def finish(self):
        self.reader.join(timeout=3)
        if self.reader.is_alive():
            raise TimeoutError("OMP stderr reader did not finish")
        if self.bytes > self.limit:
            raise ValueError("OMP stderr exceeded the ancestry fixture budget")
        return self.data.decode("utf-8")


def exercise(args, workspace, server):
    home, agent, project, files = (workspace / x for x in ("home", "agent", "project", "leaf fixtures"))
    for directory in (home, agent, project, files):
        directory.mkdir()
    files = files.resolve(strict=True)
    contents = b"ordinary Semctx OMP measurement fixture\n"
    ordinary, alternate, removed = (files / name for name in ("ordinary", "alternate", "removed"))
    for directory in (ordinary, alternate, removed):
        directory.mkdir()
    unrelated = files / "OTHER~1"
    unrelated.mkdir()
    for directory in (ordinary, alternate, unrelated):
        (directory / "payload").write_bytes(contents)
    cache = files / "native" / "win32-x64"
    skill = cache / "skills" / "semctx-control"
    (skill / "scripts").mkdir(parents=True)
    payloads = (cache / "semctx-mcp.exe", skill / "scripts" / "semctx.exe", skill / "SKILL.md")
    for path in payloads:
        path.write_bytes(contents)
    (ordinary / "live").symlink_to(ordinary / "payload")
    (ordinary / "dangling").symlink_to(ordinary / "absent")
    assert (ordinary / "live").is_symlink() and (ordinary / "dangling").is_symlink()
    cmd = Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe"
    for name, target in (("junction-live", ordinary), ("junction-dangling", removed), ("LINKED~1", ordinary)):
        result = subprocess.run([cmd, "/d", "/c", "mklink", "/J", files / name, target],
                                cwd=files, timeout=10, capture_output=True)
        assert result.returncode == 0, (name, result.stdout, result.stderr)
        assert (files / name).is_junction()
    removed.rmdir()
    assert not (files / "junction-dangling").exists()
    env = native_environment(args.git, home, agent, workspace)
    env.update(SEMCTX_OMP_WIN32_FIXTURE=str(files), SEMCTX_OMP_WIN32_SHA256=hashlib.sha256(contents).hexdigest())
    (agent / "config.yml").write_text("disabledProviders: [claude-plugins, claude]\nmarketplace:\n  autoUpdate: off\n")
    (agent / "models.yml").write_text(
        f"providers:\n  offline-fixture:\n    baseUrl: http://127.0.0.1:{server.server_port}/v1\n"
        "    api: openai-completions\n    auth: none\n    models:\n      - id: disconnected\n"
        "        name: Windows loopback fixture\n"
    )
    extension = Path(__file__).with_name("probe-win32-ancestry.mjs").resolve(strict=True)
    child = subprocess.Popen(
        [args.omp, "--mode", "rpc", "--no-session", "--model", "offline-fixture/disconnected",
         "--trusted-extension", extension],
        env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    pipe = RpcPipe(child)
    stderr = BoundedStderr(child.stderr)
    try:
        events = BoundedEvents()
        deadline = time.monotonic() + 35
        state = leaf_probe.exchange(child, pipe, "state", {"type": "get_state"}, deadline, events)
        assert state["data"]["messageCount"] == 0, state
        ack = leaf_probe.exchange(child, pipe, "fixture", {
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
        prior = sys.exception()
        try:
            stop_fixture(child, env)
            pipe.close()
            diagnostics = stderr.finish()
        except (OSError, ValueError, TimeoutError, subprocess.SubprocessError) as cleanup:
            if prior is None:
                raise
            prior.add_note(str(cleanup))
    records = [json.loads(line[len(RECEIPT):]) for line in diagnostics.splitlines() if line.startswith(RECEIPT)]
    assert len(records) == 1, diagnostics
    measured, = records
    assert measured["arch"] == "x64" and measured["sha256"] == env["SEMCTX_OMP_WIN32_SHA256"]
    assert all(measured[key] is True for key in (
        "cachePayloadsMeasured", "ancestryReobserved", "heldRenameRefused", "distinctAncestorRefused", "distinctAbsencesObserved",
        "liveJunctionRefused", "danglingJunctionRefused", "liveLeafRefused", "danglingLeafRefused", "bounded",
    ))
    assert (ordinary / "payload").read_bytes() == (alternate / "payload").read_bytes() == contents
    assert (files / "junction-live").is_junction() and (files / "junction-dangling").is_junction()
    assert (ordinary / "live").is_symlink() and (ordinary / "dangling").is_symlink()
    assert not (ordinary / "absent").exists() and not (files / "renamed").exists()
    assert all(path.read_bytes() == contents for path in payloads)
    return {"host": "omp/18.1.11", "assetSha256": OMP_SHA256, "ancestry": measured,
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
    with tempfile.TemporaryDirectory(prefix="semctx-omp-win32-") as directory, ThreadingHTTPServer(("127.0.0.1", 0), TimedFixtureModel) as server:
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
