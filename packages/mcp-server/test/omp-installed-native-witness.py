import argparse
import hashlib
import json
import os
import platform
import selectors
import shutil
import signal
import subprocess
import tarfile
import tempfile
import time
from pathlib import Path

PLUGIN = "semctx@semctx-stable"
PLUGIN_ROOT = Path("plugins/claude-code")
MARKETPLACE = Path(".omp-plugin/marketplace.json")
PATH = "/usr/bin:/bin"
TOOL_PREFIX = "- xd://mcp__semctx_"


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def read_state(process, deadline, request_id, pending):
    process.stdin.write(json.dumps({"id": request_id, "type": "get_state"}).encode() + b"\n")
    process.stdin.flush()
    with selectors.DefaultSelector() as selector:
        selector.register(process.stdout, selectors.EVENT_READ)
        while True:
            while (end := pending.find(b"\n")) != -1:
                assert end <= 4 * 1024 * 1024, "OMP RPC frame exceeds fixture budget"
                line = bytes(pending[:end])
                del pending[:end + 1]
                response = json.loads(line)
                if response.get("id") == request_id:
                    assert response["success"] is True, response
                    return response["data"]
            assert len(pending) <= 4 * 1024 * 1024, "OMP RPC frame exceeds fixture budget"
            timeout = deadline - time.monotonic()
            if timeout <= 0 or not selector.select(timeout):
                raise TimeoutError("OMP inventory deadline exceeded")
            chunk = os.read(process.stdout.fileno(), 65536)
            assert chunk, "OMP closed RPC stdout"
            pending.extend(chunk)


def observe_inventory(child, label):
    deadline = time.monotonic() + 30
    expected = {"legacy": 39, "native": 26, "absolute-refusal": 0}
    ordinal = 0
    counts = None
    pending = bytearray()
    while time.monotonic() < deadline:
        request_id = f"inventory-{ordinal}"
        try:
            state = read_state(child, deadline, request_id, pending)
        except TimeoutError as error:
            raise TimeoutError(f"{label}: last tool counts {counts}") from error
        prompt = state["systemPrompt"]
        prompt = "\n".join(prompt) if isinstance(prompt, list) else prompt
        inventory = sorted(line.split(" — ", 1)[0].removeprefix(TOOL_PREFIX)
                           for line in prompt.splitlines() if line.startswith(TOOL_PREFIX))
        readiness = [name.removeprefix("readiness_") for name in inventory if name.startswith("readiness_")]
        tools = [name for name in inventory if not name.startswith("readiness_")]
        counts = {"semctx": len(tools), "readiness": len(readiness)}
        assert state["messageCount"] == 0, (label, state["messageCount"])
        assert len(set(inventory)) == len(inventory), (label, inventory)
        if label == "absolute-refusal":
            assert not tools, (label, tools)
            if readiness:
                assert len(readiness) == expected["native"], (label, readiness)
                return tools, readiness
        else:
            assert not readiness, (label, readiness)
            if tools:
                assert len(tools) == expected[label], (label, tools)
                assert "semctx_semctx_control_status" in tools, (label, tools)
                return tools, readiness
        ordinal += 1
        time.sleep(min(0.05, max(0, deadline - time.monotonic())))
    raise TimeoutError(f"{label}: inventory not ready; last tool counts {counts}")


def observe(label, host, reference_bin, native, native_hash, archive, out, commit, version):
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
    (agent / "models.yml").write_text(
        "providers:\n  offline-fixture:\n    baseUrl: http://127.0.0.1:1/v1\n"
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
    if label != "legacy":
        shutil.copy2(native, mcp.parent / "semctx-mcp")
        accepted = {"type": "stdio", "command": "./semctx-mcp", "args": []}
        if label == "native":
            manifest["mcpServers"]["semctx"] = accepted
        else:
            manifest["mcpServers"]["semctx"] = {"type": "stdio", "command": str(native), "args": []}
            manifest["mcpServers"]["readiness"] = accepted
        mcp.write_text(json.dumps(manifest))

    def run(program, *args):
        operation = subprocess.run(
            [str(program), *args], env=env, cwd=project, stdin=subprocess.DEVNULL,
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
        assert shutil.which("bun", path=env["PATH"]) is None
    assert "Added marketplace:" in run(host, "plugin", "marketplace", "add", str(market))
    assert f"Installed semctx from semctx-stable ({version})" in run(host, "plugin", "install", PLUGIN, "--scope", "project")
    assert run(host, "plugin", "list", "--scope", "project").endswith(f"{PLUGIN} ({version}) (project)")
    assert list(project.rglob("omp-plugins.lock.json"))
    with (lane / "rpc.stderr").open("wb") as error_log:
        child = subprocess.Popen(
            [str(host), "--mode", "rpc", "--no-session", "--model", "offline-fixture/disconnected"],
            env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=error_log, start_new_session=True,
        )
        try:
            tools, readiness = observe_inventory(child, label)
            children = Path(f"/proc/{child.pid}/task/{child.pid}/children").read_text().split()
            commands, executables = [], []
            for pid in children:
                process = Path("/proc") / pid
                try:
                    argv = (process / "cmdline").read_bytes().split(b"\0")
                    executable = (process / "exe").resolve(strict=True)
                    commands.append([part.decode() for part in argv if part])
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
            if label == "legacy":
                assert legacy_processes == [reference_bin / "bun"], commands
                argv = commands[executables.index(legacy_processes[0])]
                assert argv[1] == "--cwd"
                assert Path(argv[2]).is_relative_to(home)
                assert Path(argv[3]) == Path(argv[2]) / "dist/semctx-mcp.js"
            else:
                assert not legacy_processes, commands
            return {"marketplaceSourceCommit": commit, "messageCount": 0, "tools": tools,
                    "mcpSha256": native_hash if label == "native" else None,
                    "readiness": readiness}
        except Exception as error:
            with (lane / "rpc.stderr").open("rb") as stderr:
                details = stderr.read(4096).decode(errors="replace")
            raise RuntimeError(f"OMP {label}: {error}; fixture RPC stderr: {details!r}") from error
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


def main():
    if not __debug__:
        raise RuntimeError("run the installed OMP witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    for name in ("omp", "reference-bun", "installed-native-package", "marketplace-archive", "lock-directory", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--lock-sha256", required=True)
    args = parser.parse_args()
    assert platform.system() == "Linux" and platform.machine() == "aarch64"
    assert {entry.name for entry in Path("/sys/class/net").iterdir()} == {"lo"}
    assert shutil.which("bun", path=PATH) is None
    assert digest(args.omp) == "20dd6c946dcb61e2f79df83feeea513ae7ee93c71190d1cb8e7f81a82d5e5e13"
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
    assert name == "semctx-native-preview-linux-arm64" and manifest["private"] is True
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
    assert digest(payload) == native_hash
    args.out.mkdir(exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="semctx-omp-") as temporary:
        root = Path(temporary)
        reference_bin = root / "reference-bin"
        reference_bin.mkdir()
        shutil.copy2(args.reference_bun, reference_bin / "bun")
        reports = {
            label: observe(label, args.omp, reference_bin, payload, native_hash, args.marketplace_archive,
                           root, args.source_commit, version)
            for label in ("legacy", "native", "absolute-refusal")
        }
        assert set(reports["native"]["tools"]) <= set(reports["legacy"]["tools"])
        native_tools = reports["native"]["tools"]
        assert all(name.startswith("semctx_") for name in native_tools), native_tools
        assert reports["absolute-refusal"]["readiness"] == [name.removeprefix("semctx_") for name in native_tools]
        receipt = {"host": "omp/18.1.11", "platform": "linux-arm64",
                   "lockSha256": args.lock_sha256, "cases": reports}
        (args.out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
        for label in reports:
            shutil.copyfile(root / label / "rpc.stderr", args.out / f"{label}.stderr")


if __name__ == "__main__":
    main()
