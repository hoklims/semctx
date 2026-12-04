import os
import queue
import shutil
import subprocess
import threading
import time
from pathlib import Path


class RpcPipe:
    def __init__(self, process):
        self.queue = queue.Queue(maxsize=32)
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.read, args=(process.stdout,), daemon=True)
        self.thread.start()

    def read(self, stream):
        while not self.stop.is_set():
            try:
                line = stream.readline(4 * 1024 * 1024 + 1)
                if not line:
                    line = EOFError("OMP RPC stdout closed before response")
            except OSError:
                line = OSError("OMP RPC stdout read failed")
            while not self.stop.is_set():
                try:
                    self.queue.put(line, timeout=0.1)
                    break
                except queue.Full:
                    continue
            if isinstance(line, Exception):
                return

    def frame(self, deadline):
        try:
            frame = self.queue.get(timeout=max(0, deadline - time.monotonic()))
        except queue.Empty as error:
            raise TimeoutError("OMP RPC stdout frame deadline exceeded") from error
        if isinstance(frame, Exception):
            raise frame
        if not frame.endswith(b"\n") or len(frame) > 4 * 1024 * 1024:
            raise ValueError("Invalid or oversized OMP RPC frame")
        return frame

    def close(self):
        self.stop.set()
        self.thread.join(timeout=3)
        if self.thread.is_alive():
            raise TimeoutError("OMP RPC reader still owns stdout after child exit")


def native_environment(git, home, agent, directory):
    required = {"systemroot", "systemdrive", "temp", "tmp"}
    env = {key: value for key, value in os.environ.items() if key.lower() in required}
    empty_git_config = directory / "empty.gitconfig"
    empty_git_config.touch(exist_ok=True)
    env.update({
        "HOME": str(home), "USERPROFILE": str(home), "PI_CODING_AGENT_DIR": str(agent),
        "PATH": str(git.parent), "NO_COLOR": "1", "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": str(empty_git_config), "GIT_ALLOW_PROTOCOL": "file",
        "GIT_OPTIONAL_LOCKS": "0",
    })
    for name in ("bun", "bun.exe", "node", "node.exe", "semctx", "semctx.exe"):
        if shutil.which(name, path=env["PATH"]):
            raise RuntimeError(f"Native PATH unexpectedly resolves {name}")
    return env


def stop_fixture(process, env):
    try:
        process.stdin.close()
    except BrokenPipeError:
        pass
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        systemroot = next(value for key, value in env.items() if key.lower() == "systemroot")
        taskkill = Path(systemroot) / "System32" / "taskkill.exe"
        cleanup = subprocess.run([taskkill, "/PID", str(process.pid), "/T", "/F"], env=env, timeout=10,
                                 stdin=subprocess.DEVNULL, capture_output=True, check=False)
        if cleanup.returncode and process.poll() is None:
            cleanup.check_returncode()
        process.wait(timeout=3)
