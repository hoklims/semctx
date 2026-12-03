import argparse
import hashlib
import json
import os
import platform
import queue
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import tarfile
import threading
import time
from pathlib import Path, PureWindowsPath


TIMEOUT = 45
MAX_LINE = 4 * 1024 * 1024
PATH = "/usr/bin:/bin"
PLUGIN = "semctx-control@semctx-stable"
PLUGIN_ROOT = Path("plugins/semctx-control")
MARKETPLACE = Path(".agents/plugins/marketplace.json")
POLICY = Path("packages/core/src/config-defaults-v1.json")
COMPATIBILITY = Path("compatibility.json")


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            result.update(chunk)
    return result.hexdigest()


def windows_marketplace_origin_problem(observed, marketplace):
    if not isinstance(observed, str):
        return "source is not a string"

    verbatim_prefix = "\\\\?\\"
    path_kind = "verbatim" if observed.startswith(verbatim_prefix) else "unprefixed"
    lexical = PureWindowsPath(observed.removeprefix(verbatim_prefix))
    drive = lexical.drive
    if not (
        len(drive) == 2 and drive[0].isascii() and drive[0].isalpha()
        and drive[1] == ":" and lexical.is_absolute()
    ):
        return f"{path_kind} source is outside the local drive path namespace"
    if lexical != PureWindowsPath(marketplace):
        return f"{path_kind} source has a different fixture path"
    try:
        if not Path(observed).samefile(marketplace):
            return f"{path_kind} source is a different filesystem entry"
    except OSError:
        return f"{path_kind} source could not be statted"
    return None


def rpc(command, cwd, env, messages, *, observe_process=None):
    windows = os.name == "nt"
    with tempfile.TemporaryFile(dir=env["TMPDIR"]) as diagnostics:
        process = subprocess.Popen(
            command, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=diagnostics, start_new_session=not windows,
        )
        responses = queue.Queue(128)

        def read():
            try:
                while line := process.stdout.readline(MAX_LINE + 1):
                    if len(line) > MAX_LINE:
                        raise ValueError("RPC response exceeds fixture limit")
                    responses.put(json.loads(line), timeout=1)
                responses.put(EOFError("RPC process closed stdout"), timeout=1)
            except Exception as error:
                try:
                    responses.put(error, timeout=1)
                except queue.Full:
                    pass

        reader = threading.Thread(target=read, daemon=True)
        reader.start()
        results = {}
        deadline = time.monotonic() + TIMEOUT
        confirm_exit = None
        try:
            for message in messages:
                if callable(message):
                    message = message(results)
                process.stdin.write(json.dumps(message).encode() + b"\n")
                process.stdin.flush()
                if "id" not in message:
                    continue
                while True:
                    item = responses.get(timeout=max(0.01, deadline - time.monotonic()))
                    if isinstance(item, Exception):
                        raise item
                    if item.get("id") != message["id"]:
                        if time.monotonic() >= deadline:
                            raise TimeoutError("RPC fixture deadline reached")
                        continue
                    assert "result" in item, item
                    results[message["id"]] = item["result"]
                    break
            if observe_process is not None:
                confirm_exit = observe_process(process.pid)
            return results
        except Exception:
            diagnostics.seek(0)
            print(diagnostics.read(MAX_LINE).decode(errors="replace"), file=sys.stderr)
            raise
        finally:
            try:
                process.stdin.close()
            except BrokenPipeError:
                pass
            try:
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired as error:
                    if not windows:
                        os.killpg(process.pid, signal.SIGKILL)
                        process.wait(timeout=3)
                    else:
                        taskkill = Path(env["SystemRoot"]) / "System32/taskkill.exe"
                        cleanup_diagnostics = "RPC root exited before its tree could be enumerated"
                        tree_terminated = False
                        try:
                            if process.poll() is None:
                                result = subprocess.run(
                                    [str(taskkill), "/PID", str(process.pid), "/T", "/F"],
                                    env=env, capture_output=True, timeout=5,
                                )
                                cleanup_diagnostics = (result.stdout + result.stderr).decode(errors="replace").strip()
                                tree_terminated = result.returncode == 0
                        except (OSError, subprocess.TimeoutExpired) as cleanup_error:
                            cleanup_diagnostics = str(cleanup_error)
                        finally:
                            if process.poll() is None:
                                process.kill()
                            process.wait(timeout=3)
                        if not tree_terminated:
                            raise RuntimeError(f"Could not terminate the Windows RPC process tree: {cleanup_diagnostics}") from error
                    if confirm_exit is not None:
                        confirm_exit()
                        raise RuntimeError("RPC root needed forced termination after stdin EOF") from error
                if confirm_exit is not None:
                    confirm_exit()
                    if process.returncode != 0:
                        raise RuntimeError(f"Observed RPC root exited with {process.returncode} after stdin EOF")
            finally:
                reader.join(timeout=1)
                if not reader.is_alive():
                    process.stdout.close()
                elif windows and sys.exc_info()[0] is None:
                    raise RuntimeError("Windows RPC stdout remained open after the root process exited")


def main(*, windows_offline_proxy=None):
    if not __debug__:
        raise RuntimeError("run the installed Codex witness with Python assertions enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--codex", required=True, type=Path)
    parser.add_argument("--node", required=True, type=Path)
    parser.add_argument("--embedded-manifest", action="store_true")
    parser.add_argument("--windows-git", type=Path)
    parser.add_argument("--windows-mode", choices=("github-runner", "offline-guest"))
    parser.add_argument("--installed-native-package", required=True, type=Path)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--repository", type=Path)
    source.add_argument("--marketplace-archive", type=Path)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--out", required=True, type=Path)
    options = parser.parse_args()
    host_platform = platform.system()
    linux = host_platform == "Linux"
    assert not options.embedded_manifest or host_platform in ("Linux", "Darwin"), "embedded manifest witness requires Unix ARM64"
    windows = host_platform == "Windows"
    if windows:
        assert platform.machine().lower() in {"amd64", "x86_64"}
        assert options.marketplace_archive is not None
        assert options.windows_git is not None
        system_root = Path(os.environ["SystemRoot"]).resolve(strict=True)
        assert options.windows_mode is not None
        if options.windows_mode == "offline-guest":
            powershell = system_root / "System32/WindowsPowerShell/v1.0/powershell.exe"
            active_adapters = subprocess.check_output(
                [str(powershell), "-NoProfile", "-NonInteractive", "-Command",
                 "$ErrorActionPreference = 'Stop'; "
                 "@(Get-NetIPInterface | Where-Object { $_.ConnectionState -eq 'Connected' "
                 "-and $_.InterfaceIndex -ne 1 }).Count"],
                text=True, timeout=TIMEOUT,
            ).strip()
            assert active_adapters == "0", "run in an isolated Windows guest without a connected network adapter"
        platform_name = "win32-x64"
    else:
        assert options.windows_git is None and options.windows_mode is None
    if linux:
        assert platform.machine() == "aarch64"
        assert {entry.name for entry in Path("/sys/class/net").iterdir()} == {"lo"}
        assert options.marketplace_archive is not None
        platform_name = "linux-arm64"
    elif not windows:
        assert host_platform == "Darwin" and platform.machine() == "arm64"
        assert options.repository is not None
        platform_name = "darwin-arm64"
    assert windows or shutil.which("bun", path=PATH) is None
    assert len(options.source_commit) == 40 and all(c in "0123456789abcdef" for c in options.source_commit)
    out = options.out.resolve()
    temporary_root = Path(tempfile.gettempdir()).resolve() if windows else Path("/tmp" if linux else "/private/tmp")
    assert out.is_relative_to(temporary_root) and out != temporary_root
    out.mkdir()
    suffix = ".exe" if windows else ""
    if windows:
        host = options.codex.resolve(strict=True)
        assert host.name.lower() == "codex.exe"
        node = options.node.resolve(strict=True)
    else:
        host = Path(shutil.copy2(options.codex.resolve(strict=True), out / "codex"))
        node = Path(shutil.copy2(options.node.resolve(strict=True), out / "node"))
    installed = out / "native-package"
    package = options.installed_native_package.resolve(strict=True)
    package_entries = list(package.rglob("*"))
    assert all(not path.is_symlink() and (path.is_file() or path.is_dir()) for path in package_entries)
    package_manifest = json.loads((package / "package.json").read_text(encoding="utf-8"))
    assert package_manifest["name"] == f"semctx-native-preview-{platform_name}"
    assert package_manifest["private"] is True
    assert sorted(path.relative_to(package).as_posix() for path in package_entries if path.is_file()) == sorted(
        ["package.json", *package_manifest["files"]]
    )
    shutil.copytree(package, installed)
    native = installed / f"semctx-mcp{suffix}"
    assert digest(native) == digest(package / native.name)
    offline = (
        '(version 1)\n(allow default)\n(deny network*)\n(deny file-write*)\n'
        f'(allow file-write* (subpath {json.dumps(str(out))}))\n'
        '(allow file-write-data (literal "/dev/null"))\n'
    )
    sandbox = []
    git = Path("/usr/bin/git")
    path = PATH
    if windows:
        git = options.windows_git.resolve(strict=True)
        assert git.is_file() and git.name.lower() == "git.exe"
        path = str(git.parent)
    elif not linux:
        policy = out / "offline.sb"
        policy.write_text(offline + '(deny file-read* (subpath "/Users"))\n', encoding="utf-8")
        sandbox = ["/usr/bin/sandbox-exec", "-f", str(policy)]
        git = Path(subprocess.check_output(
            ["/usr/bin/xcrun", "--no-cache", "--find", "git"], text=True, timeout=TIMEOUT,
        ).strip()).resolve(strict=True)
        assert git.is_file() and git != Path("/usr/bin/git")
        tools = out / "tools"
        tools.mkdir()
        (tools / "git").symlink_to(git)
        path = f"{tools}:{PATH}"
    temporary = out / "temp"
    temporary.mkdir()
    assert shutil.which("bun", path=path) is None

    def environment(home):
        result = {"PATH": path, "HOME": str(home), "CODEX_HOME": str(home), "TMPDIR": str(temporary)}
        if windows:
            result.update({
                "SystemRoot": str(system_root), "WINDIR": str(system_root),
                "ComSpec": str(system_root / "System32/cmd.exe"), "PATHEXT": ".EXE",
                "USERPROFILE": str(home), "APPDATA": str(home / "appdata"),
                "LOCALAPPDATA": str(home / "localappdata"),
                "TEMP": str(temporary), "TMP": str(temporary), "NoDefaultCurrentDirectoryInExePath": "1",
                "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "NUL",
                "GIT_ALLOW_PROTOCOL": "file",
                "HTTP_PROXY": windows_offline_proxy, "HTTPS_PROXY": windows_offline_proxy,
                "SEMCTX_FIXTURE_CODEX_API_KEY": "semctx-synthetic-unused-key",
            })
        return result

    def run(program, home, *args):
        try:
            return subprocess.run(
                sandbox + [str(program), *args], cwd=out, env=environment(home),
                capture_output=True, check=True, timeout=TIMEOUT,
            ).stdout
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
            raise RuntimeError(f"{error}\nstdout: {error.stdout!r}\nstderr: {error.stderr!r}") from error

    legacy_home = out / "legacy-home"
    native_home = out / "native-home"
    legacy_home.mkdir()
    native_home.mkdir()
    if windows:
        settings = (
            'model_provider = "semctx_fixture"\n'
            'chatgpt_base_url = "http://127.0.0.1:1/backend-api/"\n'
            'cli_auth_credentials_store = "ephemeral"\n'
            'check_for_update_on_startup = false\n'
            '[analytics]\nenabled = false\n'
            '[feedback]\nenabled = false\n'
            '[features]\nrespect_system_proxy = false\n'
            '[otel]\nexporter = "none"\ntrace_exporter = "none"\nmetrics_exporter = "none"\n'
            '[model_providers.semctx_fixture]\nname = "Semctx offline model fixture"\n'
            'base_url = "http://127.0.0.1:1/v1"\nwire_api = "responses"\n'
            'env_key = "SEMCTX_FIXTURE_CODEX_API_KEY"\n'
        )
        for home in (legacy_home, native_home):
            (home / "config.toml").write_text(settings, encoding="utf-8")
    legacy_market = out / "legacy-marketplace"
    legacy_market.mkdir()
    archive = out / "marketplace.tar"
    git_env = {**environment(legacy_home), "GIT_ALLOW_PROTOCOL": "", "GIT_NO_LAZY_FETCH": "1"}
    if linux or windows:
        archive = options.marketplace_archive.resolve(strict=True)
        with archive.open("rb") as source:
            archived_commit = subprocess.check_output(
                [str(git), "get-tar-commit-id"], stdin=source, env=git_env, timeout=TIMEOUT,
            ).decode().strip()
        assert archived_commit == options.source_commit
    else:
        archive_policy = out / "archive-offline.sb"
        archive_policy.write_text(offline, encoding="utf-8")
        subprocess.run(["/usr/bin/sandbox-exec", "-f", str(archive_policy), str(git),
                        "--no-optional-locks", "-C", str(options.repository.resolve(strict=True)),
                        "archive", "--format=tar", f"--output={archive}", options.source_commit,
                        str(MARKETPLACE), str(PLUGIN_ROOT), str(POLICY), str(COMPATIBILITY)],
                       env=git_env, check=True, timeout=TIMEOUT)
    with tarfile.open(archive, "r") as contents:
        assert all(
            (member.isfile() or member.isdir())
            and not Path(member.name).is_absolute()
            and ".." not in Path(member.name).parts
            for member in contents.getmembers()
        )
        contents.extractall(legacy_market)
    compatibility = json.loads((legacy_market / COMPATIBILITY).read_text(encoding="utf-8"))
    host_version = f"codex-cli {compatibility['hosts']['codex']['version']}"
    assert run(host, native_home, "--version").decode().strip() == host_version
    native_market = out / "native-marketplace"
    shutil.copytree(legacy_market, native_market)
    node_version = run(node, native_home, "--version").decode().strip()
    git_version = run(git, native_home, "--version").decode().strip()
    plugin_dir = native_market / PLUGIN_ROOT
    if options.embedded_manifest:
        manifest = plugin_dir / ".mcp.json"
        fragment = json.loads(manifest.read_text(encoding="utf-8"))
        transport = fragment["mcpServers"]["semctx"]
        transport["command"] = "./dist/semctx-mcp"
        transport["args"] = []
        write_json(manifest, fragment)
        source_binary = plugin_dir / "dist/semctx-mcp"
        shutil.copy2(native, source_binary)
    else:
        fragment = json.loads(run(node, native_home, str(installed / "semctx-mcp-config.mjs"), "codex"))
        command = fragment["mcpServers"]["semctx"]["command"]
        assert Path(command).resolve(strict=True) == native.resolve(strict=True) if windows else command == str(native)
        write_json(native_market / PLUGIN_ROOT / ".mcp.json", fragment)

    def same_path(observed, expected):
        if windows:
            return Path(observed).resolve(strict=True) == Path(expected).resolve(strict=True)
        return observed == str(expected)

    def install(home, marketplace):
        added = json.loads(run(host, home, "plugin", "marketplace", "add", str(marketplace), "--json"))
        assert same_path(added.pop("installedRoot"), marketplace)
        assert added == {"marketplaceName": "semctx-stable", "alreadyAdded": False}
        plugin = json.loads(run(host, home, "plugin", "add", PLUGIN, "--json"))
        assert plugin["pluginId"] == PLUGIN
        cache = Path(plugin.pop("installedPath")).resolve(strict=True)
        assert cache.is_relative_to(home)
        assert cache.name == plugin["version"]
        inventory = json.loads(run(host, home, "plugin", "list", "--json"))
        assert len(inventory["installed"]) == 1 and not inventory["available"]
        entry = inventory["installed"][0]
        assert entry["installed"] and entry["enabled"]
        source = entry.pop("source")
        assert same_path(source.pop("path"), marketplace / PLUGIN_ROOT)
        assert source == {"source": "local"}
        origin = entry.pop("marketplaceSource")
        assert (
            isinstance(origin, dict) and origin.keys() == {"sourceType", "source"}
            and origin["sourceType"] == "local"
        ), "marketplace origin is not the expected local record"
        if windows:
            problem = windows_marketplace_origin_problem(origin["source"], marketplace)
            assert problem is None, f"{marketplace.name} marketplace origin: {problem}"
        else:
            assert same_path(origin["source"], marketplace)
        servers = json.loads(run(host, home, "mcp", "list", "--json"))
        assert len(servers) == 1
        server = servers[0]
        assert server["name"] == "semctx" and server["enabled"]
        transport = server.pop("transport")
        assert transport["type"] == "stdio"
        return plugin, entry, server, transport, cache

    legacy = install(legacy_home, legacy_market)
    candidate = install(native_home, native_market)
    assert legacy[:3] == candidate[:3]
    assert legacy[3]["command"] == "bun" and legacy[3]["args"] == ["./dist/semctx-mcp.js"]
    assert Path(legacy[3]["cwd"]).resolve() == legacy[4]
    if options.embedded_manifest:
        assert candidate[3]["command"] == "./dist/semctx-mcp" and not candidate[3]["args"]
        assert Path(candidate[3]["cwd"]).resolve() == candidate[4]
        cached_binary = candidate[4] / "dist/semctx-mcp"
        assert not cached_binary.samefile(source_binary)
        assert digest(cached_binary) == digest(native) == digest(source_binary)
        assert (candidate[4] / ".mcp.json").read_bytes() == (plugin_dir / ".mcp.json").read_bytes()
        source_binary.chmod((source_binary.stat().st_mode & 0o777) & ~0o111)
        native = cached_binary
    else:
        assert same_path(candidate[3]["command"], native) and not candidate[3]["args"]
        assert same_path(candidate[3]["cwd"], installed)

    fixture = out / "configured-sql"
    fixture.mkdir()
    run(git, native_home, "-C", str(fixture), "init", "-q")
    workspace = fixture / ".semctx"
    workspace.mkdir()
    shutil.copyfile(legacy_market / POLICY, workspace / "config.json")
    (fixture / ".gitignore").write_text(".semctx/\n", encoding="utf-8")
    (fixture / "schema.sql").write_text(
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
        encoding="utf-8",
    )
    run(git, native_home, "-C", str(fixture), "config", "core.autocrlf", "false")
    run(git, native_home, "-C", str(fixture), "add", "-f", ".gitignore", "schema.sql")
    run(git, native_home, "-C", str(fixture),
        "-c", "user.name=Semctx fixture", "-c", "user.email=fixture@example.test",
        "-c", "maintenance.auto=false", "commit", "-qm", "Ordinary SQL fixture")

    def snapshot():
        return {
            path.relative_to(fixture).as_posix(): digest(path) if path.is_file() else None
            for path in fixture.rglob("*")
        }

    def compare_status(verdict, reasons):
        before = snapshot()
        client = {"name": "semctx-installed-native-witness", "version": "1"}
        direct = rpc(sandbox + [str(native)], installed, environment(native_home), [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": client}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
             "params": {"name": "semctx_control_status", "arguments": {"repositoryRoot": str(fixture)}}},
        ])
        assert snapshot() == before
        through_host = rpc(sandbox + [str(host), "app-server", "--stdio"], out, environment(native_home), [
            {"id": 1, "method": "initialize", "params": {"clientInfo": client}},
            {"method": "initialized"},
            {"id": 2, "method": "mcpServerStatus/list", "params": {}},
            {"id": 3, "method": "thread/start", "params": {"cwd": str(fixture), "ephemeral": True}},
            lambda results: {"id": 4, "method": "mcpServer/tool/call",
                             "params": {"threadId": results[3]["thread"]["id"], "server": "semctx",
                                        "tool": "semctx_control_status", "arguments": {"repositoryRoot": str(fixture)}}},
        ])
        assert snapshot() == before
        assert through_host[2]["nextCursor"] is None
        servers = through_host[2]["data"]
        assert len(servers) == 1 and servers[0]["name"] == "semctx"
        tool_names = sorted(tool["name"] for tool in direct[2]["tools"])
        assert "semctx_control_status" in tool_names
        assert sorted(servers[0]["tools"]) == tool_names
        assert not direct[3].get("isError") and not through_host[4].get("isError")
        assert through_host[4]["content"] == direct[3]["content"]
        status = through_host[4]["structuredContent"]
        assert status == direct[3]["structuredContent"]
        assert status["verdict"] == verdict
        assert status["reasons"] == reasons
        assert status["canRunHighRiskControl"] is (verdict == "FRESH")
        return status, tool_names

    unsealed, tool_names = compare_status("UNSEALED", ["REPOSITORY_NOT_INDEXED"])
    recorded = json.loads(run(installed / f"semctx{suffix}", native_home, "index", "--record", "--json",
                              "--root", str(fixture)))
    assert recorded["verification"]["recorded"] is True
    assert recorded["verification"]["report"]["verdict"] == "PASS"
    baseline = json.loads((workspace / "verification-state.json").read_text(encoding="utf-8"))
    assert baseline["version"] == 3 and baseline["verdict"] == "PASS"
    indexed, indexed_tool_names = compare_status("FRESH", [])
    assert indexed_tool_names == tool_names
    if options.embedded_manifest:
        assert len(tool_names) == 26
        before = snapshot()
        mode = native.stat().st_mode & 0o777
        native.chmod(mode & ~0o111)
        try:
            denied = rpc(sandbox + [str(host), "app-server", "--stdio"], out, environment(native_home), [
                {"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "cache-denial", "version": "1"}}},
                {"method": "initialized"},
                {"id": 2, "method": "mcpServerStatus/list", "params": {}},
            ])[2]
        finally:
            native.chmod(mode)
        assert denied["nextCursor"] is None
        assert [row["name"] for row in denied["data"]] == ["semctx"]
        assert denied["data"][0]["serverInfo"] is None and not denied["data"][0]["tools"]
        assert snapshot() == before

    recorded_files = snapshot()
    indexes = {path: recorded_files[path] for path in (
        ".git/index", ".semctx/semctx.db", ".semctx/verification-state.json"
    )}
    write_json(out / "receipt.json", {
        "host": host_version,
        "codexSha256": digest(host),
        "platform": platform_name,
        **({"executionMode": options.windows_mode,
            "networkIsolation": "external-offline-guest" if options.windows_mode == "offline-guest"
            else "network-accessible-runner"} if windows else {}),
        "nodeVersion": node_version,
        "gitVersion": git_version,
        "marketplaceSourceCommit": options.source_commit,
        "marketplaceMode": ("embedded-native-private-manifest" if options.embedded_manifest
                            else "local-installed-preview-config-override"),
        **({"cachedManifestTransport": candidate[3], "cacheDenial": denied,
            "sourceExecutableDeniedDuringRpc": True} if options.embedded_manifest else {}),
        "plugin": candidate[0],
        "installedInventory": candidate[1],
        "legacyTransport": {"command": legacy[3]["command"], "args": legacy[3]["args"]},
        "nativeTransport": {"command": native.name, "args": candidate[3]["args"]},
        "nativeMcpSha256": digest(native),
        "tools": tool_names,
        "recorded": {"verdict": recorded["verification"]["report"]["verdict"], "artifactSha256": indexes},
        "controlStatus": {"unindexed": unsealed, "indexed": indexed},
    })
    print(out / "receipt.json")


if __name__ == "__main__":
    if os.name == "nt":
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as closed_proxy:
            closed_proxy.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
            closed_proxy.bind(("127.0.0.1", 0))
            main(windows_offline_proxy=f"http://127.0.0.1:{closed_proxy.getsockname()[1]}")
    else:
        main()
