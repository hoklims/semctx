from pathlib import Path
from runpy import run_path
import base64
import hashlib
import json
import os
from queue import Queue
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tarfile
from threading import Thread
import time

assert sys.platform == "win32"
checkout, frozen, host_assets, worker, observe_evidence, git, bun = [
    Path(value).resolve(strict=True) for value in sys.argv[1:8]
]
replay_mode = sys.argv[10] if len(sys.argv) > 10 else None
product_flat = replay_mode == "--installed-product-flat-test"
product_alias = replay_mode == "--installed-product-alias" or product_flat
full_record = replay_mode == "--physical-flat-test-record" or product_flat
recorded_read = product_flat or (
    full_record and os.environ.get("SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_READ_WITNESS") == "1")
private_build = replay_mode is None or replay_mode == "--physical-flat-test-record"
assert len(sys.argv) == {
    None: 10, "--capture-product-reference": 11, "--installed-product-alias": 15,
    "--physical-flat-test-record": 13, "--installed-product-flat-test": 17,
}[replay_mode]
out = Path(sys.argv[8]).resolve()
assert replay_mode is None or not out.is_relative_to(checkout)
out.mkdir()
target = Path(sys.argv[9]).resolve(strict=True)
evidence = (observe_evidence / "physical-flat-first-record" if full_record and not product_flat else
            observe_evidence / "first-record" if replay_mode is None else out / "evidence")
evidence.mkdir()
deadline = time.monotonic() + 480
reference_members = ("bun.stdout", "bun.stderr", "bun.exit", "verification-state.json", "sqlite-rows.json")
def digest(data):
    return hashlib.sha256(data).hexdigest()

def stream_digest(stream, kind):
    result = hashlib.new(kind)
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        result.update(block)
    return result


def run(argv, cwd, env, timeout=45):
    remaining = deadline - time.monotonic()
    assert remaining > 0, "Windows retained V8 first-record deadline exceeded"
    return subprocess.run(argv if isinstance(argv, str) else [str(value) for value in argv], cwd=cwd, env=env,
                          capture_output=True, timeout=min(timeout, remaining))

def save(name, result):
    (evidence / f"{name}.stdout").write_bytes(result.stdout)
    (evidence / f"{name}.stderr").write_bytes(result.stderr)
    (evidence / f"{name}.exit").write_text(f"{result.returncode}\n", encoding="ascii")

def success(argv, cwd, env, *, timeout=45, name=None):
    result = run(argv, cwd, env, timeout)
    if name:
        save(name, result)
    assert result.returncode == 0, (argv, result.stdout[-2000:], result.stderr[-4000:])
    return result

if replay_mode is not None:
    git_env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    source_status = success([git, "status", "--porcelain=v1", "--untracked-files=all", "--ignore-submodules=none"],
                            checkout, git_env)
    assert not source_status.stdout
    source_head = success([git, "--no-replace-objects", "rev-parse", "--verify", "HEAD"], checkout, git_env)
    head = source_head.stdout.decode("ascii").strip()
    assert re.fullmatch(r"[a-f0-9]{40}", head)

physical_head = "3ad702542b620506aef816470dda55973d222e3d"
physical_tree = "1d429160f9c58b1244eb61dad794358ce83c7c51"
physical_ledger_pin = "a2d475bcbd42fb2aadd831ebdaffccc4c565eac5c75a4cea19a3b78b3e33d4ff"
expected_claims = 24 if full_record else 2
if full_record:
    physical_fixture, physical_ledger = [Path(value).absolute() for value in sys.argv[-2:]]
    for path in (physical_fixture, physical_ledger):
        assert path.resolve(strict=True) == path and not path.is_relative_to(checkout)
        assert not path.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
    assert physical_fixture.is_dir() and physical_ledger.is_file()
    assert physical_fixture.parent == observe_evidence.parent == out.parent
    assert physical_ledger.stat().st_size == 111_214
    ledger_bytes = physical_ledger.read_bytes()
    assert len(ledger_bytes) == 111_214 and ledger_bytes.endswith(b"\n")
    assert digest(ledger_bytes) == physical_ledger_pin
    coverage = json.loads((observe_evidence / "physical-flat-test-coverage-receipt.json").read_bytes())
    proof_pin = (checkout / "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256").read_text(
        encoding="ascii").strip()
    assert re.fullmatch(r"[a-f0-9]{64}", proof_pin)
    assert {path.name for path in frozen.iterdir()} == {
        "analyzer.js", "sdk.json", "typescript.js", "flat-test-coverage.js",
    }
    for source_member in frozen.iterdir():
        facts = source_member.lstat()
        assert stat.S_ISREG(facts.st_mode) and not facts.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
        assert 0 < facts.st_size <= 12 * 1024 * 1024
    proof_file = frozen / "flat-test-coverage.js"
    assert digest(proof_file.read_bytes()) == proof_pin
    assert coverage["proof"]["ledgerSha256"] == digest(ledger_bytes[:-1])
    assert coverage["proof"]["proofModuleSha256"] == proof_pin
    assert coverage["proof"]["verdict"] == "direct-types-with-zero-test-coverage"
    assert coverage["platform"] == "Windows x64" and coverage["fixtureMutations"] is False
    assert coverage["workerSha256"] == digest(worker.read_bytes())
    assert all(coverage[flag] is True for flag in (
        "directImportRefused", "siblingPathRefused", "wrongModeLiteralRefused", "wrongProofModuleRefused",
    ))
    coverage_stdout = (observe_evidence / "physical-test-coverage.stdout").read_bytes()
    coverage_stock = (observe_evidence / "physical-test-coverage-bun.stdout").read_bytes()
    assert coverage["nativeStdoutSha256"] == coverage["proof"]["stdoutSha256"] == digest(coverage_stdout)
    assert coverage["stockBunStdoutSha256"] == digest(coverage_stock)
    coverage_dto = json.loads(coverage_stdout)
    assert coverage_dto.pop("claimVerdict") == "direct-types"
    assert coverage_dto == json.loads(coverage_stock)
    assert len(coverage_dto["rows"]["claims"]) == expected_claims
    for found in coverage_dto["discovery"]["files"]:
        assert (physical_fixture / found["relPath"]) == Path(found["absPath"])

receipt = json.loads((observe_evidence / "receipt.json").read_bytes())
reference_dto = (observe_evidence / "direct-types-bun.stdout").read_bytes()
assert receipt["directTypesRustCaptureParity"] is True
assert receipt["directTypesStdoutSha256"] == digest(reference_dto)
assert receipt["peSha256"] == digest(worker.read_bytes())
observed = json.loads(reference_dto)
assert observed["claimVerdict"] == "direct-types" and len(observed["rows"]["claims"]) == 2
(source,) = observed["discovery"]["files"]
assert source["relPath"] == "hello-world.ts" and source["role"] == "source"

package = out / "package"
libexec = package / "libexec"
libexec.mkdir(parents=True)
member = libexec / "semctx-v8-diagnostic.exe"
shutil.copyfile(worker, member)
assert digest(member.read_bytes()) == receipt["peSha256"]
assets = libexec / "v8-host-assets"
shutil.copytree(host_assets, assets)
hosts = sorted(path.name for path in assets.iterdir())
assert hosts == ["builtin-modules.json", "compiler.js", "crypto.js", "fs.js",
                 "globals.js", "posix.js", "runtime-setup.js", "win32.js"]
manifest = "".join(f"{digest((assets / name).read_bytes())} {name}\n" for name in hosts)
shutil.copytree(frozen, libexec / "v8-inputs")
if full_record:
    ledger_member = libexec / "v8-inputs/physical-inventory.json"
    with ledger_member.open("xb") as stream:
        stream.write(ledger_bytes)
build_env = dict(os.environ, SEMCTX_LEGACY_TS_BUILD_INPUT=str(frozen),
                 SEMCTX_PRIVATE_V8_WORKER_SHA256=receipt["peSha256"],
                 SEMCTX_PRIVATE_V8_WORKER_LENGTH=str(member.stat().st_size),
                 SEMCTX_PRIVATE_WINDOWS_V8_ASSETS_SHA256=digest(manifest.encode("ascii")))
native = package / "semctx.exe"
if private_build:
    cargo = shutil.which("cargo")
    assert cargo
    app = checkout / "rust/app/Cargo.toml"
    triple = "x86_64-pc-windows-msvc"
    success([cargo, "fetch", "--locked", "--manifest-path", app, "--target", triple],
            checkout, build_env, timeout=120, name="cargo-fetch")
    app_features = ["typescript-v8-windows-flat-test-record-preview" if full_record else
                    "typescript-v8-windows-direct-record-preview"]
    if recorded_read:
        app_features.append("typescript-v8-windows-flat-test-read-preview")
    success([cargo, "build", "--release", "--offline", "--locked", "-j", "2",
             "--manifest-path", app, "--target", triple, "--target-dir", target,
             "--no-default-features", "--features", ",".join(app_features), "--bin", "semctx"],
            checkout, build_env, timeout=360, name="cargo-build")
    native = package / "semctx.exe"
    shutil.copyfile(target / "x86_64-pc-windows-msvc/release/semctx.exe", native)

if product_alias:
    installed, alias, expected_cli_sha, input_receipt = sys.argv[11:15]
    installed_cli = Path(installed).resolve(strict=True)
    installed = installed_cli.parent
    alias = Path(alias).resolve(strict=True)
    assert alias.name == "semctx.cmd" and alias.parent.name == ".bin"
    assert installed_cli.name == "semctx.exe" and alias.parent.parent == installed.parent
    assert not re.search(r'["%!?&|<>^\r\n]', str(alias))
    assert re.fullmatch(r"[a-f0-9]{64}", expected_cli_sha)
    assert digest(installed_cli.read_bytes()) == expected_cli_sha
    package_facts = json.loads((installed / "package.json").read_bytes())
    product = package_facts["semctxWindowsV8ProductPreview"]
    input_path = Path(input_receipt).absolute()
    assert stat.S_ISREG(input_path.lstat().st_mode)
    prebuild = json.loads(input_path.read_bytes())
    assert product["head"] == prebuild["sourceHead"] == head
    assert product["artifactSha256"] == expected_cli_sha and product["v8"] == prebuild
    assert prebuild["runtime"]["libexec/semctx-v8-diagnostic.exe"]["sha256"] == receipt["peSha256"]
    assert prebuild["hostAssetManifestSha256"] == digest(manifest.encode("ascii"))
    installed_libexec = installed / "libexec"
    for source_member in libexec.rglob("*"):
        if source_member.is_file():
            assert digest((installed_libexec / source_member.relative_to(libexec)).read_bytes()) == digest(source_member.read_bytes())
    if product_flat:
        profile = prebuild["physicalFlatTest"]
        assert (profile["fixtureHead"], profile["fixtureTree"]) == (physical_head, physical_tree)
        assert product["features"].split(",")[-1] == "typescript-v8-windows-flat-test-read-preview"
        coverage_file = input_path.parent / "physical-flat-test-coverage-receipt.json"
        coverage_bytes = coverage_file.read_bytes()
        assert coverage_bytes == (observe_evidence / coverage_file.name).read_bytes()
        assert profile["coverage"] == {"sha256": digest(coverage_bytes), "size": len(coverage_bytes)}
        for path, facts in prebuild["runtime"].items():
            parts = path.split("/")
            assert parts[0] == "libexec" and len(parts) >= 2
            assert all(re.fullmatch(r"[A-Za-z0-9._-]+", name) and name not in {".", ".."} for name in parts)
            candidate_file = installed / path
            metadata = candidate_file.lstat()
            assert stat.S_ISREG(metadata.st_mode) and not metadata.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
            assert metadata.st_size == facts["size"]
            with candidate_file.open("rb") as stream:
                assert stream_digest(stream, "sha256").hexdigest() == facts["sha256"]
        consumer = installed.parent.parent
        published = json.loads((consumer / "product.json").read_bytes())
        integrity = published.pop("npmIntegrity")
        lock_sha = published.pop("npmLockSha256")
        assert published == product
        lock_bytes = (consumer / "package-lock.json").read_bytes()
        assert digest(lock_bytes) == lock_sha
        name, version = package_facts["name"], package_facts["version"]
        assert name == "semctx-native-preview-win32-x64" and re.fullmatch(r"[0-9A-Za-z.+-]+", version)
        archive_name = f"{name}-{version}.tgz"
        lock = json.loads(lock_bytes)
        coordinate = f"node_modules/{name}"
        assert lock["lockfileVersion"] == 3 and set(lock["packages"]) == {"", coordinate}
        locked = lock["packages"][coordinate]
        assert (locked["version"], locked["resolved"], locked["integrity"]) == (version, f"file:{archive_name}", integrity)
        with (consumer / archive_name).open("rb") as stream:
            assert integrity == "sha512-" + base64.b64encode(stream_digest(stream, "sha512").digest()).decode("ascii")
    native = installed_cli

gitconfig = out / "empty.gitconfig"
gitconfig.touch()
env = {name: value for name, value in os.environ.items()
       if name.upper() in ("SYSTEMROOT", "SYSTEMDRIVE", "TMP", "TEMP")}
temp = out / "temp"
temp.mkdir()
env.update(PATH=str(git.parent), GIT_CONFIG_GLOBAL=str(gitconfig),
           GIT_CONFIG_NOSYSTEM="1", GIT_OPTIONAL_LOCKS="0", NO_COLOR="1",
           TEMP=str(temp), TMP=str(temp), BUN_RUNTIME_TRANSPILER_CACHE_PATH="0")
assert shutil.which("bun", path=env["PATH"]) is None
assert shutil.which("node", path=env["PATH"]) is None

def fixture(name, text):
    root = out / name
    root.mkdir()
    def git_do(*args):
        return success([git, "-c", "maintenance.auto=false", *args], root, env).stdout
    git_do("init", "--quiet", "--template=")
    git_do("config", "core.autocrlf", "false")
    (root / ".git/info").mkdir(exist_ok=True)
    (root / ".git/info/exclude").write_bytes(b"/.semctx/\n")
    (root / ".semctx").mkdir()
    shutil.copyfile(checkout / "packages/core/src/config-defaults-v1.json", root / ".semctx/config.json")
    (root / "hello-world.ts").write_bytes(text.encode("utf-8"))
    git_do("add", "--", "hello-world.ts")
    git_do("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
           "commit", "-qm", "Win32 V8 fixture")
    assert git_do("status", "--porcelain", "--untracked-files=all") == b""
    return root

def physical_snapshot(root):
    pending = [root]
    files = {}
    total = 0
    while pending:
        path = pending.pop()
        assert len(files) < 4096
        attributes = path.lstat()
        assert not attributes.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
        if stat.S_ISDIR(attributes.st_mode):
            pending.extend(path.iterdir())
            checksum = None
        else:
            assert stat.S_ISREG(attributes.st_mode)
            total += attributes.st_size
            assert total <= 64 * 1024 * 1024
            with path.open("rb") as stream:
                checksum = stream_digest(stream, "sha256").hexdigest()
        files[path.relative_to(root).as_posix()] = (attributes.st_mode, checksum)
    return files


def tree(root):
    if full_record:
        return physical_snapshot(root)
    values = {}
    for path in root.rglob("*"):
        mode = path.lstat().st_mode
        assert stat.S_ISDIR(mode) or stat.S_ISREG(mode)
        values[path.relative_to(root).as_posix()] = (
            mode, digest(path.read_bytes()) if stat.S_ISREG(mode) else None)
    return values

def record_flags():
    return ["index", "--record", "--json",
            "--legacy-typescript-v8-flat-test-record-preview" if full_record else
            "--legacy-typescript-v8-record-preview"]


def alias_command(alias, args):
    assert not re.search(r'["%!?&|<>^\r\n]', str(alias))
    cmd = Path(os.environ["SystemRoot"]) / "System32/cmd.exe"
    return subprocess.list2cmdline([str(cmd)]) + f' /d /s /c ""{alias}" {" ".join(args)}"'


def receive_mcp(pending, request_id):
    response = pending.get(timeout=min(20, max(1, deadline - time.monotonic())))
    assert response is not None and response.get("id") == request_id, request_id
    return response["result"]


def recorded_mcp_reports(invocation, root, read_env, modern, cancelled_worker=None):
    pending = Queue()

    def read_frames(stream):
        for line in stream:
            pending.put(json.loads(line))
        pending.put(None)

    with subprocess.Popen(
        invocation, cwd=root, env={**read_env, "SEMCTX_ROOT": str(root)},
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    ) as process:
        reader = Thread(target=read_frames, args=(process.stdout,), daemon=True)
        reader.start()

        def send(message):
            process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}).encode() + b"\n")
            process.stdin.flush()

        def request(message):
            send(message)
            return receive_mcp(pending, message["id"]) if "id" in message else None

        metadata = {}
        if modern:
            metadata = {"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                                  "io.modelcontextprotocol/clientCapabilities": {}}}
        try:
            if modern:
                request({"id": 1, "method": "server/discover", "params": metadata})
            else:
                request({"id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": {"name": "typescript-windows-mcp-witness", "version": "1"},
                }})
                request({"method": "notifications/initialized"})
            results = {}
            elapsed = {}
            if cancelled_worker is None:
                for identifier, name in enumerate(("semctx_control_status", "semctx_index_health"), 2):
                    start = time.monotonic()
                    results[name] = request({"id": identifier, "method": "tools/call", "params": {
                        **metadata, "name": name, "arguments": {"repositoryRoot": str(root)},
                    }})
                    elapsed[name] = round((time.monotonic() - start) * 1000)
            else:
                send({"id": 2, "method": "tools/call", "params": {
                    **metadata, "name": "semctx_control_status", "arguments": {"repositoryRoot": str(root)},
                }})
                with cancelled_worker(process.pid) as worker_processes:
                    send({"method": "notifications/cancelled", "params": {"requestId": 2}})
                    request({"id": 3, "method": "tools/call", "params": {
                        **metadata, "name": "semctx_control_authority",
                        "arguments": {"repositoryRoot": str(root), "requiredAltitude": 1},
                    }})
                    assert process.poll() is None
                    for worker_process in worker_processes:
                        worker_process.require_exited()
                assert not list(Path(read_env["TEMP"]).iterdir())
                assert not list(Path(read_env["TMP"]).iterdir())
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
            reader.join(timeout=2)
        assert process.returncode == 0 and pending.get(timeout=2) is None
        return results, elapsed


def compare_recorded_mcp(stock, native, stock_times, native_times, modern):
    safe_keys = {
        "_meta", "analyzed", "binding", "budget", "budgetMs", "candidates", "code", "content",
        "coverage", "details", "digest", "elapsedMs", "error", "fingerprint", "freshness",
        "graph", "headCommit", "isError", "nextCursor", "page", "reason", "reasons", "remedy",
        "repositoryRoot", "schemaVersion", "seal", "status", "structuredContent", "summary",
        "text", "toolVersion", "type", "verdict",
    }
    missing = object()

    def value_class(value):
        if value is missing:
            return "missing"
        if isinstance(value, str):
            if not value:
                return "empty-string"
            if "\\" in value:
                return "string-with-backslash"
            return "string"
        return type(value).__name__

    def first_difference(stock_value, native_value, path=(), depth=0):
        if stock_value == native_value:
            return None
        if depth < 8 and isinstance(stock_value, dict) and isinstance(native_value, dict):
            keys = sorted(stock_value.keys() | native_value.keys(), key=lambda key: (key not in safe_keys, key))
            for key in keys:
                if stock_value.get(key, missing) != native_value.get(key, missing):
                    return first_difference(
                        stock_value.get(key, missing), native_value.get(key, missing),
                        (*path, key if key in safe_keys else "<key>"), depth + 1,
                    )
        if depth < 8 and isinstance(stock_value, list) and isinstance(native_value, list):
            for expected, actual in zip(stock_value, native_value, strict=False):
                if expected != actual:
                    return first_difference(expected, actual, (*path, "[]"), depth + 1)
            return {"path": path, "stock": "list", "native": "list", "class": "length"}
        return {"path": path, "stock": value_class(stock_value), "native": value_class(native_value)}

    def describe(result):
        data = result.get("structuredContent")
        observed = {"isError": result.get("isError") is True, "structured": isinstance(data, dict)}
        if isinstance(data, dict):
            for field, allowed in (
                ("verdict", ("FRESH", "STALE", "DIRTY_KNOWN", "UNKNOWN", "NOT_INDEXED", "UNSEALED", "TIMEOUT")),
                ("status", ("healthy", "degraded", "blocked", "unavailable", "timeout")),
            ):
                if field in data:
                    observed[field] = data[field] if data[field] in allowed else "other"
        if observed["isError"]:
            content = result.get("content")
            first = content[0] if isinstance(content, list) and content else None
            message = first.get("text") if isinstance(first, dict) else None
            code = None
            if isinstance(message, str) and len(message) <= 1024:
                try:
                    error = json.loads(message)
                    if isinstance(error, dict):
                        code = error.get("code")
                except ValueError:
                    pass
            observed["toolCode"] = code if code in (
                "INTERNAL_ERROR", "INVALID_OUTPUT", "CONFIG_NOT_FOUND", "REPO_NOT_INDEXED",
                "UNSUPPORTED", "INDEX_HEALTH_RESPONSE_TOO_LARGE", "INVALID_TASK_INPUT",
            ) else "other"
        return observed

    return {
        "protocol": "modern" if modern else "legacy",
        "tools": {
            name: {
                "firstDifference": next(
                    (diff for field in ("structuredContent", "content", "_meta")
                     if (diff := first_difference(stock[name].get(field, missing),
                                                  native[name].get(field, missing), (field,))) is not None),
                    {"path": ("<envelope>",)},
                ),
                "stock": describe(stock[name]),
                "native": describe(native[name]),
                "stockMs": stock_times[name],
                "nativeMs": native_times[name],
                "sameStructured": stock[name].get("structuredContent")
                == native[name].get("structuredContent"),
                "sameContent": stock[name].get("content")
                == native[name].get("content"),
                "sameMetadata": stock[name].get("_meta")
                == native[name].get("_meta"),
            }
            for name in stock
            if stock[name] != native[name]
        },
    }


def recorded_read_result(name, invocation, root, read_env, expected_exit):
    before = physical_snapshot(root)
    result = run(invocation, root, read_env)
    save(name, result)
    assert physical_snapshot(root) == before, f"{name} changed the recorded workspace"
    assert result.returncode == expected_exit, (name, result.returncode, digest(result.stdout), result.stderr[:1024])
    return result


def recorded_read_flags(command):
    return ["verify", "diff", "--json"] if command == "verify-diff" else [command, "--json"]


def refuse_recorded_reads(alias, root, read_env, state, database, state_bytes):
    anchored = physical_snapshot(root)
    state.unlink()
    try:
        cases = ["missing-state", "malformed-state", "forged-state", "wal"]
        for case in cases:
            if case == "malformed-state":
                state.write_bytes(b"{")
            if case == "forged-state":
                head = json.loads(state_bytes)["headCommit"].encode("ascii")
                assert state_bytes.count(head) == 1
                state.write_bytes(state_bytes.replace(head, b"0" * len(head)))
            if case == "wal":
                state.write_bytes(state_bytes)
                wal = database.with_name(f"{database.name}-wal")
                with wal.open("xb") as stream:
                    stream.write(b"unexpected WAL")
            for command in ("status", "index-health", "verify-diff"):
                result = recorded_read_result(f"recorded-read-{case}-{command}",
                                              alias_command(alias, recorded_read_flags(command)),
                                              root, read_env, 2)
                assert not result.stdout and result.stderr, (case, command, result.stdout, result.stderr)
    finally:
        database.with_name(f"{database.name}-wal").unlink(missing_ok=True)
        state.write_bytes(state_bytes)
    assert physical_snapshot(root) == anchored
    assert not list(Path(read_env["TEMP"]).iterdir())


def candidate():
    flags = record_flags()
    if not product_alias:
        return [native, *flags]
    return alias_command(alias, flags)



def refuse(name, root, message):
    before = tree(root)
    result = run(candidate(), root, env)
    save(name, result)
    assert result.returncode == 1 and not result.stdout and result.stderr, result.stderr
    assert message is None or message in result.stderr, result.stderr
    assert tree(root) == before
    assert not list(temp.iterdir())

tables = ["claims", "context_packs", "edges", "evidence", "meta", "nodes", "task_frames"]
def rows(path):
    db = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
    try:
        assert [row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")] == tables
        return {name: db.execute(f'SELECT * FROM "{name}" ORDER BY 1').fetchall() for name in tables}
    finally:
        db.close()

read_exits = {"status": 0, "index-health": 2, "verify-diff": 0}


def installed_recorded_reads(alias, installed_cli, record_root, read_env, state, database, installed_state):
    read_temp = Path(read_env["TEMP"])
    installed = installed_cli.parent
    native_reads = {
        command: recorded_read_result(f"recorded-read-native-{command}",
                                      alias_command(alias, recorded_read_flags(command)),
                                      record_root, read_env, expected_exit)
        for command, expected_exit in read_exits.items()
    }
    assert json.loads(native_reads["index-health"].stdout)["coverage"]["status"] == "partial"
    assert json.loads(native_reads["verify-diff"].stdout)["verdict"] == "PASS"
    assert not list(read_temp.iterdir())
    before_mcp = physical_snapshot(record_root)
    mcp_times = {}
    for modern in (False, True):
        stock, stock_times = recorded_mcp_reports(
            [str(bun), "--no-install", str(checkout / "packages/mcp-server/src/index.ts")],
            record_root, read_env, modern,
        )
        actual_mcp, native_times = recorded_mcp_reports(
            alias_command(alias, ["--semctx-mcp-native-preview"]), record_root, read_env, modern,
        )
        assert actual_mcp == stock, compare_recorded_mcp(stock, actual_mcp, stock_times, native_times, modern)
        assert stock["semctx_control_status"]["structuredContent"]["verdict"] == "FRESH"
        health_report = stock["semctx_index_health"]["structuredContent"]
        assert health_report["status"] == "degraded" and health_report["coverage"]["status"] == "partial"
        assert physical_snapshot(record_root) == before_mcp and not list(read_temp.iterdir())
        mcp_times["modern" if modern else "legacy"] = {"bunMs": stock_times, "nativeMs": native_times}
    observe_worker = run_path(str(Path(__file__).with_name("mcp_worker_custody.py")))["observe_worker"]

    installed_worker = installed / "libexec/semctx-v8-diagnostic.exe"
    assert installed_worker.is_file() and digest(installed_worker.read_bytes()) == receipt["peSha256"]
    recorded_mcp_reports(
        alias_command(alias, ["--semctx-mcp-native-preview"]), record_root, read_env, True,
        lambda shell: observe_worker(shell, installed_cli, installed_worker),
    )
    assert physical_snapshot(record_root) == before_mcp
    mcp_times["cancelAfterObservingWorker"] = {
        "cancelledResponseSuppressed": True,
        "observedProcessesExited": True,
        "tempEmpty": True,
    }
    (evidence / "recorded-mcp-read-receipt.json").write_text(json.dumps(mcp_times) + "\n", encoding="utf-8")
    refuse_recorded_reads(alias, record_root, read_env, state, database, installed_state)
    return native_reads


def compare_installed_recorded_reads(native_reads, bun_base, record_root, installed_at, installed_state, integrity):
    for command, native_result in native_reads.items():
        bun_result = recorded_read_result(f"recorded-read-bun-{command}", [*bun_base, *recorded_read_flags(command)],
                                          record_root, dict(env, SEMCTX_FIXTURE_CAPTURED_AT=installed_at), read_exits[command])
        assert (native_result.stdout, native_result.stderr) == (bun_result.stdout, bun_result.stderr)
    (evidence / "recorded-read-receipt.json").write_text(json.dumps({
        "platform": "Windows x64",
        "profile": "physical-flat-tests",
        "fixtureHead": physical_head,
        "fixtureTree": physical_tree,
        "packageIntegrity": integrity,
        "verificationStateSha256": digest(installed_state),
        "statusStdoutSha256": digest(native_reads["status"].stdout),
        "indexHealthStdoutSha256": digest(native_reads["index-health"].stdout),
        "verifyDiffStdoutSha256": digest(native_reads["verify-diff"].stdout),
        "exitCodes": read_exits,
        "bunStreamParity": True,
        "readWorkspaceUnchanged": True,
        "nativeRefusals": ["missing-state", "malformed-state", "forged-state", "wal"],
    }, indent=2) + "\n", encoding="utf-8")


if replay_mode == "--capture-product-reference":
    direct = fixture("direct-types", source["content"])
    cli = checkout / "apps/cli/src/index.ts"
    clock = checkout / "rust/rust-extract/sealed-reader/tests/clock.mjs"
    expected = success([bun, "--preload", clock, cli, "index", "--record", "--json"], direct,
                       dict(env, SEMCTX_FIXTURE_CAPTURED_AT="2026-01-01T00:00:00.000Z"), name="bun")
    assert not expected.stderr and json.loads(expected.stdout)["claims"] == 2
    state = direct / ".semctx/verification-state.json"
    assert json.loads(state.read_bytes())["verdict"] == "PASS"
    (evidence / "verification-state.json").write_bytes(state.read_bytes())
    (evidence / "sqlite-rows.json").write_text(json.dumps(rows(direct / ".semctx/semctx.db"),
                                                           ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps({"sourceHead": head, "workerBytes": worker.stat().st_size, "workerSha256": receipt["peSha256"],
                      "hostAssetManifestSha256": digest(manifest.encode("ascii")),
                      "referenceSha256": digest("".join(
                          f"{digest((evidence / key).read_bytes())} {key}\n" for key in reference_members).encode("ascii"))}))
    sys.exit(0)

if full_record:
    record_root = physical_fixture
    assert success([git, "rev-parse", "--verify", "HEAD"], record_root, env).stdout.decode("ascii").strip() == physical_head
    assert success([git, "rev-parse", "--verify", "HEAD^{tree}"], record_root, env).stdout.decode("ascii").strip() == physical_tree
    assert not success([git, "status", "--porcelain=v1", "--untracked-files=all", "--ignore-submodules=none"],
                       record_root, env).stdout
    assert {path.name for path in (record_root / ".semctx").iterdir()} == {"config.json"}
    assert (record_root / ".semctx/config.json").read_bytes() == (
        checkout / "packages/core/src/config-defaults-v1.json").read_bytes()
    assert (record_root / "node_modules").is_dir()
    assert not (record_root / "distribution").exists()
else:
    wrong = fixture("unsupported-ordinary-source", "export const sentinel = 1;\n")
    refuse("unsupported-source", wrong, b"expected exact Windows V8 direct-type source")
    record_root = fixture("direct-types", source["content"])

if replay_mode is None:
    worker_backup = libexec / "original-member"
    member.rename(worker_backup)
    try:
        refuse("missing-worker", record_root, b"missing Windows V8 worker member")
    finally:
        worker_backup.rename(member)
    original = member.read_bytes()
    member.write_bytes(bytes([original[0] ^ 1]) + original[1:])
    try:
        refuse("modified-worker", record_root, b"V8 package member digest mismatch")
    finally:
        member.write_bytes(original)
    shim = assets / "runtime-setup.js"
    original_shim = shim.read_bytes()
    shim.write_bytes(original_shim + b"\n")
    try:
        refuse("modified-shim", record_root, b"Windows V8 host asset digest mismatch")
    finally:
        shim.write_bytes(original_shim)
if full_record and not product_flat:
    installed_proof_source = libexec / "v8-inputs/flat-test-coverage.js"
    proof_bytes = installed_proof_source.read_bytes()
    installed_proof_source.unlink()
    try:
        refuse("missing-proof", record_root, None)
    finally:
        installed_proof_source.write_bytes(proof_bytes)
    for name, path, diagnostic in (
        ("modified-proof", installed_proof_source, b"pinned producer digest mismatch: flat-test-coverage.js"),
        ("modified-ledger", ledger_member, b"pinned producer digest mismatch"),
        ("modified-dependency", record_root / "node_modules/@sindresorhus/tsconfig/tsconfig.json",
         b"dependency bytes differ:"),
    ):
        original_data = path.read_bytes()
        path.write_bytes(bytes([original_data[0] ^ 1]) + original_data[1:])
        try:
            refuse(name, record_root, diagnostic)
        finally:
            path.write_bytes(original_data)
    assert digest(installed_proof_source.read_bytes()) == proof_pin
    assert digest(ledger_member.read_bytes()) == physical_ledger_pin

state = record_root / ".semctx/verification-state.json"
database = record_root / ".semctx/semctx.db"
before = tree(record_root)
actual = success(candidate(),
                 record_root, env, name="native")
assert not actual.stderr and not list(temp.iterdir())
actual_payload = json.loads(actual.stdout)
assert actual_payload["claims"] == expected_claims and actual_payload["verification"]["report"]["verdict"] == "PASS"
actual_state = state.read_bytes()
at = actual_payload["freshnessSeal"]["indexedAt"]
assert json.loads(actual_state)["recordedAt"] == at
assert before == {name: item for name, item in tree(record_root).items()
                  if name not in (".semctx/semctx.db", ".semctx/verification-state.json")}
refuse("incumbent", record_root, b"first index requires .semctx/config.json alone")

actual_rows = rows(database)
assert len(actual_rows["meta"]) == 10 and len(actual_rows["claims"]) == expected_claims
if product_flat:
    native_reads = installed_recorded_reads(alias, installed_cli, record_root, env, state, database, actual_state)
database.rename(out / "native.db")
state.rename(out / "native-state.json")
cli = checkout / "apps/cli/src/index.ts"
clock = checkout / "rust/rust-extract/sealed-reader/tests/clock.mjs"
if product_alias:
    retained = input_path.parent / "reference"
    directory_facts = retained.lstat()
    assert stat.S_ISDIR(directory_facts.st_mode)
    assert not directory_facts.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
    assert {path.name for path in retained.iterdir()} == set(prebuild["reference"]) == set(reference_members)
    for name in reference_members:
        member = retained / name
        facts = member.lstat()
        measurement = prebuild["reference"][name]
        assert stat.S_ISREG(facts.st_mode)
        assert not facts.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
        assert facts.st_size == measurement["size"] <= 32 * 1024 * 1024
        with member.open("rb") as stream:
            assert digest(stream.read(measurement["size"] + 1)) == measurement["sha256"], name

bun_flags = ["index", "--record", "--json", *(["--workers", "1"] if full_record else [])]
bun_base = [bun, *(["--no-install"] if full_record else []), "--preload", clock, cli]
expected = success([*bun_base, *bun_flags], record_root,
                   dict(env, SEMCTX_FIXTURE_CAPTURED_AT=at), name="installed-clock-bun" if replay_mode else "bun")
assert actual.stdout == expected.stdout and actual.stderr == expected.stderr
assert rows(database) == actual_rows
assert state.read_bytes() == actual_state
(evidence / "verification-state.json").write_bytes(actual_state)
(evidence / "sqlite-rows.json").write_text(
    json.dumps(actual_rows, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
(evidence / "receipt.json").write_text(json.dumps({
    "platform": "Windows x64",
    **({"profile": "physical-flat-tests", "fixtureHead": physical_head, "fixtureTree": physical_tree}
       if full_record else {}),
    "workerSha256": receipt["peSha256"],
    "cliSha256": digest(native.read_bytes()),
    "assetManifestSha256": digest(manifest.encode("ascii")),
    "observationStdoutSha256": coverage["nativeStdoutSha256"] if full_record else receipt["directTypesStdoutSha256"],
    "recordStdoutSha256": digest(actual.stdout),
    "verificationStateSha256": digest(actual_state),
    "sqliteTables": tables,
    "metadataCount": len(actual_rows["meta"]),
    "verdict": actual_payload["verification"]["report"]["verdict"],
}, indent=2) + "\n", encoding="utf-8")
print("Windows x64 retained V8 first record agrees with Bun on stdout, seven SQLite tables and v3")
if product_alias:
    if product_flat:
        compare_installed_recorded_reads(native_reads, bun_base, record_root, at, actual_state, integrity)
        database.unlink()
        state.unlink()
        assert tree(record_root) == before
    assert digest(native.read_bytes()) == expected_cli_sha
    sys.exit(0)


name = "semctx-private-windows-v8-flat-test-record" if full_record else "semctx-private-windows-v8-direct-record"
version = json.loads((checkout / "apps/cli/package.json").read_bytes())["version"]
assert re.fullmatch(r"[0-9A-Za-z.+-]+", version)
for filename in ("LICENSE", "NOTICE"):
    shutil.copyfile(checkout / filename, package / filename)
shutil.copytree(observe_evidence / "notices", package / "v8-notices")
shutil.copyfile(observe_evidence / "notice-sources.json", package / "v8-notice-sources.json")
package_manifest = {
    "name": name,
    "version": version,
    "private": True,
    "os": ["win32"],
    "cpu": ["x64"],
    "bin": {"semctx": "semctx.exe"},
    "files": ["semctx.exe", "libexec", "LICENSE", "NOTICE", "v8-notices", "v8-notice-sources.json"],
}
(package / "package.json").write_text(json.dumps(package_manifest) + "\n", encoding="utf-8")
members = {path.relative_to(package).as_posix(): digest(path.read_bytes())
           for path in package.rglob("*") if path.is_file()}

node = shutil.which("node.exe")
assert node
npm = Path(node).parent / "node_modules/npm/bin/npm-cli.js"
assert npm.is_file()
consumer = out / "npm-consumer"
consumer.mkdir()
(consumer / "package.json").write_text('{"name":"semctx-windows-v8-proof","version":"0.0.0","private":true}\n',
                                         encoding="utf-8")
npm_env = {key: value for key, value in os.environ.items() if not key.lower().startswith("npm_config_")}
for scope in ("user", "global"):
    config_path = out / f"empty-{scope}.npmrc"
    config_path.touch()
    npm_env[f"npm_config_{scope}config"] = str(config_path)
npm_env["npm_config_cache"] = str(out / "npm-cache")
archive_name = f"{name}-{version}.tgz"
(packed,) = json.loads(success([node, npm, "pack", "--offline", "--ignore-scripts", "--json",
                               "--pack-destination", consumer, package], consumer, npm_env,
                              name="npm-pack").stdout)
assert (packed["name"], packed["version"], packed["filename"]) == (name, version, archive_name)
archive = consumer / archive_name
with archive.open("rb") as stream:
    integrity = "sha512-" + base64.b64encode(stream_digest(stream, "sha512").digest()).decode("ascii")
assert packed["integrity"] == integrity
with tarfile.open(archive, "r:gz") as bundle:
    entries = bundle.getmembers()
    assert len(entries) == len(members)
    assert {entry.name for entry in entries} == {f"package/{path}" for path in members}
    for entry in entries:
        assert entry.isfile()
        stream = bundle.extractfile(entry)
        assert stream is not None
        with stream:
            assert stream_digest(stream, "sha256").hexdigest() == members[entry.name[8:]]

success([node, npm, "install", "--offline", "--ignore-scripts", "--no-audit", "--no-fund",
         "--save-exact", "./" + archive_name], consumer, npm_env, name="npm-install")
coordinate = f"node_modules/{name}"
lock = json.loads((consumer / "package-lock.json").read_bytes())
assert lock["lockfileVersion"] == 3 and set(lock["packages"]) == {"", coordinate}
locked = lock["packages"][coordinate]
assert (locked["version"], locked["resolved"], locked["integrity"]) == (version, f"file:{archive_name}", integrity)
installed = consumer / coordinate
assert {path.relative_to(installed).as_posix(): digest(path.read_bytes())
        for path in installed.rglob("*") if path.is_file()} == members
assert members["semctx.exe"] == digest(native.read_bytes())
assert members["libexec/semctx-v8-diagnostic.exe"] == receipt["peSha256"]

installed_cli = installed / "semctx.exe"
alias = consumer / "node_modules/.bin/semctx.cmd"
cmd = Path(os.environ["SystemRoot"]) / "System32/cmd.exe"
npm_temp = out / "npm-native-temp"
npm_temp.mkdir()
npm_run_env = dict(env, TEMP=str(npm_temp), TMP=str(npm_temp))
direct_version = success([installed_cli, "--version"], record_root, npm_run_env, name="npm-executable-version")
alias_version = success([node, checkout / "scripts/check-native-selector-windows-alias.mjs",
                         cmd, alias, "--version"], record_root, npm_run_env, name="npm-alias-version")
assert (direct_version.stdout, direct_version.stderr) == (alias_version.stdout, alias_version.stderr)
assert direct_version.stdout.strip().decode("utf-8") == version and not direct_version.stderr

database.rename(out / "bun.db")
state.rename(out / "bun-state.json")
npm_before = tree(record_root)
installed_invocation = (alias_command(alias, record_flags()) if full_record else [installed_cli, *record_flags()])
installed_record = success(installed_invocation, record_root, npm_run_env, name="npm-record")
installed_payload = json.loads(installed_record.stdout)
installed_rows = rows(database)
installed_state = state.read_bytes()
installed_at = installed_payload["freshnessSeal"]["indexedAt"]
assert installed_payload["claims"] == expected_claims and installed_payload["verification"]["report"]["verdict"] == "PASS"
assert json.loads(installed_state)["recordedAt"] == installed_at
assert not installed_record.stderr and not list(npm_temp.iterdir())
assert npm_before == {path: facts for path, facts in tree(record_root).items()
                      if path not in (".semctx/semctx.db", ".semctx/verification-state.json")}
if recorded_read:
    native_reads = installed_recorded_reads(alias, installed_cli, record_root, npm_run_env, state, database, installed_state)
database.rename(out / "installed.db")
state.rename(out / "installed-state.json")
npm_reference = success([*bun_base, *bun_flags], record_root,
                        dict(env, SEMCTX_FIXTURE_CAPTURED_AT=installed_at), name="npm-bun-reference")
assert (installed_record.stdout, installed_record.stderr) == (npm_reference.stdout, npm_reference.stderr)
assert rows(database) == installed_rows and state.read_bytes() == installed_state
(evidence / "npm-receipt.json").write_text(json.dumps({
    "platform": "Windows x64",
    **({"profile": "physical-flat-tests", "fixtureHead": physical_head, "fixtureTree": physical_tree,
        "proofModuleSha256": proof_pin, "inventorySha256": physical_ledger_pin,
        "explicitInstalledAliasExercised": True} if full_record else {}),
    "package": name,
    "version": version,
    "integrity": integrity,
    "memberSha256": members,
    "recordStdoutSha256": digest(installed_record.stdout),
    "verificationStateSha256": digest(installed_state),
    "sqliteRowsSha256": digest(json.dumps(installed_rows, sort_keys=True).encode("utf-8")),
    "aliasVersionSha256": digest(alias_version.stdout),
}, indent=2) + "\n", encoding="utf-8")
if recorded_read:
    compare_installed_recorded_reads(native_reads, bun_base, record_root, installed_at, installed_state, integrity)
if full_record:
    assert len(installed_rows["meta"]) == 10 and len(installed_rows["claims"]) == expected_claims
    database.unlink()
    state.unlink()
    assert tree(record_root) == before
print("Installed private Windows V8 first record agrees with Bun on stdout, SQLite and v3")
