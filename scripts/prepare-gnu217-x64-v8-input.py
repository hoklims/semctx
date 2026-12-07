import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys

source, worker, worker_bytes, worker_sha, frozen, hello, sort, stock, output, head, *test_workspace = sys.argv[1:]
ordinary_ts_extras = bool(test_workspace and test_workspace[-1] == "--ordinary-ts-extras")
if ordinary_ts_extras:
    test_workspace.pop()
    assert len(test_workspace) == 1, "ordinary GNU x64 record requires the measured ts-extras fixture"
assert len(test_workspace) <= 1
source, worker, frozen, stock, output = map(Path, (source, worker, frozen, stock, output))
assert sys.platform == "linux"
assert re.fullmatch(r"[a-f0-9]{40}", head)


def git(root, *args):
    return subprocess.check_output(
        ["git", "--no-replace-objects", "-C", str(root), *args], text=True, timeout=30,
        env={key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")},
    ).strip()


def measure(path):
    return {"size": path.stat().st_size, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}


def staged_copy(origin, target, limit):
    facts = origin.lstat()
    assert stat.S_ISREG(facts.st_mode) and facts.st_size <= limit, origin
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(origin, target)
    actual = measure(target)
    assert actual["size"] == facts.st_size
    return actual


def fixture_reference(name, fixture):
    origin = stock / (name + "-stock")
    observed = json.loads((origin / "receipt.json").read_bytes())
    fixture_head = git(fixture, "rev-parse", "--verify", "HEAD")
    fixture_tree = git(fixture, "rev-parse", "--verify", "HEAD^{tree}")
    assert observed["fixtureHead"] == fixture_head and observed["fixtureTree"] == fixture_tree
    assert observed["stockInstalledDependencies"] is True and observed["stockVerdict"] == "PASS"
    members = {
        "stock-index.stdout": 4 * 1024 * 1024,
        "stock.db": 64 * 1024 * 1024,
        "stock-v3.json": 1024 * 1024,
        "receipt.json": 64 * 1024,
        "bun-version.stdout": 64,
        "stock-index.exit": 64,
        "stock-index.stderr": 0,
    }
    reference = {
        member: staged_copy(origin / member, output / "reference" / name / member, limit)
        for member, limit in members.items()
    }
    return {
        "fixtureHead": fixture_head,
        "fixtureTree": fixture_tree,
        "fixtureConfig": measure(fixture / ".semctx/config.json"),
        "bunReference": reference,
    }


assert git(source, "rev-parse", "--verify", "HEAD") == head
assert git(source, "status", "--porcelain", "--untracked-files=all") == ""
tree = git(source, "rev-parse", "--verify", "HEAD^{tree}")
output.mkdir()
try:
    assets = output / "assets"
    observed_worker = staged_copy(worker, assets / "libexec/v8-overlay", 64 * 1024 * 1024)
    assert observed_worker == {"size": int(worker_bytes), "sha256": worker_sha}
    runtime = {"libexec/v8-overlay": observed_worker}
    for name in ("analyzer.js", "sdk.json", "typescript.js", "flat-claims-proof.js"):
        member = "libexec/v8-inputs/" + name
        runtime[member] = staged_copy(frozen / name, assets / member, 32 * 1024 * 1024)
    fixtures = {"hello": fixture_reference("hello", Path(hello)), "sort": fixture_reference("sort", Path(sort))}
    if test_workspace:
        fixtures["ts-extras"] = fixture_reference("ts-extras", Path(test_workspace[0]))
        member = "libexec/v8-inputs/flat-test-coverage.js"
        runtime[member] = staged_copy(frozen / "flat-test-coverage.js", assets / member, 32 * 1024 * 1024)
    receipt = output / "receipt.json"
    receipt.write_text(json.dumps({
        "schemaVersion": 1,
        "profile": "gnu-x64-flat-v8-prebuild",
        "sourceHead": head,
        "sourceTree": tree,
        "workerTarget": "x86_64-unknown-linux-musl",
        **({"tsExtrasRecordMode": "ordinary"} if ordinary_ts_extras else {}),
        "fixtures": fixtures,
        "runtime": runtime,
    }) + "\n", encoding="utf-8")
    assert git(source, "rev-parse", "--verify", "HEAD") == head
    assert git(source, "status", "--porcelain", "--untracked-files=all") == ""
    print(measure(receipt)["sha256"])
except BaseException:
    shutil.rmtree(output)
    raise
