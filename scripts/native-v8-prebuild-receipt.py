import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess

MIB = 1024 * 1024
WORKER = "libexec/v8-overlay"
RUNTIME = {
    WORKER: 64 * MIB,
    **{f"libexec/v8-inputs/{name}": 32 * MIB for name in (
        "analyzer.js", "sdk.json", "typescript.js", "dependency-free-claim-proof.js",
    )},
    "libexec/v8-inputs/inventory.json": MIB,
}
ARM64_TEST_PROOF = "libexec/v8-inputs/flat-test-coverage.js"
ARM64_TEST_HEAD = "3ad702542b620506aef816470dda55973d222e3d"
ARM64_TEST_TREE = "1d429160f9c58b1244eb61dad794358ce83c7c51"
BUN_PROTOCOL = {"bun-version.stdout": b"1.4.3\n", "stock-index.exit": b"0\n", "stock-index.stderr": b""}
REFERENCE = {
    "stock-index.stdout": 4 * MIB,
    "stock.db": 64 * MIB,
    "stock-v3.json": MIB,
    "receipt.json": 64 * 1024,
    **{name: 64 for name in BUN_PROTOCOL},
}


def canonical(value):
    return (json.dumps(value, sort_keys=True, indent=2) + "\n").encode()


def inspect_file(path, limit, *, executable=False, retain=False, empty=False):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"expected ordinary file: {path}")
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        metadata = os.fstat(stream.fileno())
        if not stat.S_ISREG(metadata.st_mode) or not (0 if empty else 1) <= metadata.st_size <= limit:
            raise ValueError(f"invalid size or file type: {path}")
        if executable and not metadata.st_mode & stat.S_IXUSR:
            raise ValueError(f"expected owner-executable worker: {path}")
        digest = hashlib.sha256()
        size = 0
        retained = bytearray()
        while block := stream.read(min(MIB, limit + 1 - size)):
            size += len(block)
            if size > limit:
                raise ValueError(f"invalid size: {path}")
            digest.update(block)
            if retain:
                retained.extend(block)
        if size != metadata.st_size:
            raise ValueError(f"file size changed during measurement: {path}")
    return {"size": size, "sha256": digest.hexdigest()}, bytes(retained)


def ordinary_directory(path, names=None):
    if not stat.S_ISDIR(path.lstat().st_mode):
        raise ValueError(f"expected ordinary directory: {path}")
    if names is not None and {entry.name for entry in path.iterdir()} != names:
        raise ValueError(f"unexpected runtime inventory: {path}")


def git(root, *command):
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    return subprocess.check_output(
        ["git", "-C", root, *command], env={**env, "GIT_OPTIONAL_LOCKS": "0"},
        text=True, timeout=30,
    ).strip()


def repository(root, label, expected_head, expected_tree=None):
    ordinary_directory(root)
    if git(root, "rev-parse", "--show-prefix"):
        raise ValueError(f"expected {label} repository root")
    if git(root, "rev-parse", "--verify", "HEAD") != expected_head:
        raise ValueError(f"{label} HEAD mismatch")
    tree = git(root, "rev-parse", "--verify", "HEAD^{tree}")
    if expected_tree is not None and tree != expected_tree:
        raise ValueError(f"{label} tree mismatch")
    if git(root, "status", "--porcelain", "--untracked-files=" + ("all" if label == "fixture" else "no"),
           "--ignore-submodules=none"):
        raise ValueError(f"{label} has changed Git inputs")
    return tree


def observe(args):
    source_tree = repository(args.source, "source", args.source_head)
    repository(args.fixture, "fixture", args.fixture_head, args.fixture_tree)
    workspace = args.fixture / ".semctx"
    ordinary_directory(workspace, {"config.json"})
    config, _ = inspect_file(workspace / "config.json", MIB)
    if config["sha256"] != args.fixture_config_sha256:
        raise ValueError("fixture configuration digest mismatch")
    selected = args.ts_extras_fixture is not None
    limits = {**RUNTIME, ARM64_TEST_PROOF: 32 * MIB} if selected else RUNTIME
    ordinary_directory(args.assets, {"libexec"})
    ordinary_directory(args.assets / "libexec", {"v8-overlay", "v8-inputs"})
    ordinary_directory(args.assets / "libexec/v8-inputs", {
        Path(name).name for name in limits if name != WORKER
    })
    ordinary_directory(args.reference)
    runtime = {
        name: inspect_file(args.assets / name, limit, executable=name == WORKER)[0]
        for name, limit in limits.items()
    }
    if runtime[WORKER]["sha256"] != args.worker_sha256:
        raise ValueError("worker digest mismatch")
    reference = {}
    for name, limit in REFERENCE.items():
        reference[name], raw = inspect_file(
            args.reference / name, limit, retain=name in BUN_PROTOCOL or name == "receipt.json",
            empty=name == "stock-index.stderr",
        )
        if name in BUN_PROTOCOL and raw != BUN_PROTOCOL[name]:
            raise ValueError(f"unexpected Bun reference output: {name}")
        if name == "receipt.json":
            observed = json.loads(raw)
    if (observed["fixtureHead"], observed["fixtureTree"], observed["workerSha256"]) != (
        args.fixture_head, args.fixture_tree, args.worker_sha256,
    ):
        raise ValueError("Bun reference identity mismatch")
    receipt = {
        "schemaVersion": 2, "profile": "gnu-arm64-v8-prebuild", "workerTarget": "aarch64-unknown-linux-musl",
        "sourceHead": args.source_head, "sourceTree": source_tree,
        "fixtureHead": args.fixture_head, "fixtureTree": args.fixture_tree, "fixtureConfig": config,
        "runtime": runtime, "bunReference": reference,
    }

    if selected:
        receipt.update(schemaVersion=3, profile="gnu-arm64-v8-flat-test-prebuild",
                       tsExtras=observe_ts_extras(args, runtime))
        if args.ts_extras_ordinary:
            receipt["tsExtrasRecordMode"] = "ordinary"
    return receipt


def observe_ts_extras(args, runtime):
    fixture, reference = args.ts_extras_fixture, args.ts_extras_reference
    checkout = args.source
    repository(fixture, "fixture", ARM64_TEST_HEAD, ARM64_TEST_TREE)
    ordinary_directory(fixture / "node_modules")
    ordinary_directory(fixture / ".semctx", {"config.json"})
    config = fixture / ".semctx/config.json"
    measured_config, _ = inspect_file(config, MIB)
    expected_config = git(checkout, "rev-parse", args.source_head + ":packages/core/src/config-defaults-v1.json")
    if git(checkout, "hash-object", "--no-filters", "--", config) != expected_config:
        raise ValueError("ts-extras config differs from the committed source")
    proof_pin = git(checkout, "show", args.source_head
                    + ":rust/legacy-typescript-preview/tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256")
    if runtime[ARM64_TEST_PROOF]["sha256"] != proof_pin:
        raise ValueError("ARM64 flat test proof differs from committed pin")
    ordinary_directory(reference, set(REFERENCE))
    measurements = {}
    for name, limit in REFERENCE.items():
        measurements[name], raw = inspect_file(
            reference / name, limit, retain=name in BUN_PROTOCOL or name == "receipt.json",
            empty=name == "stock-index.stderr",
        )
        if name in BUN_PROTOCOL and raw != BUN_PROTOCOL[name]:
            raise ValueError(f"unexpected ts-extras stock output: {name}")
        if name == "receipt.json":
            observed = json.loads(raw)
    if (observed["fixtureHead"], observed["fixtureTree"], observed["stockVerdict"],
            observed["stockInstalledDependencies"]) != (ARM64_TEST_HEAD, ARM64_TEST_TREE, "PASS", True):
        raise ValueError("ts-extras stock reference identity differs")
    return {"fixtureHead": ARM64_TEST_HEAD, "fixtureTree": ARM64_TEST_TREE,
            "fixtureConfig": measured_config, "bunReference": measurements}


def hexadecimal(length):
    def parse(value):
        if not re.fullmatch(rf"[0-9a-f]{{{length}}}", value):
            raise argparse.ArgumentTypeError(f"expected lowercase hexadecimal value of length {length}")
        return value

    return parse


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("operation", choices=("observe", "verify"))
    for name in ("source", "fixture", "assets", "reference", "receipt"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("source-head", "fixture-head", "fixture-tree"):
        parser.add_argument("--" + name, type=hexadecimal(40), required=True)
    parser.add_argument("--fixture-config-sha256", type=hexadecimal(64), required=True)
    parser.add_argument("--worker-sha256", type=hexadecimal(64), required=True)
    parser.add_argument("--receipt-sha256", type=hexadecimal(64))
    parser.add_argument("--ts-extras-fixture", type=Path)
    parser.add_argument("--ts-extras-reference", type=Path)
    parser.add_argument("--ts-extras-ordinary", action="store_true")
    args = parser.parse_args()
    if (args.ts_extras_fixture is None) != (args.ts_extras_reference is None):
        parser.error("ts-extras fixture and raw reference are required together")
    if args.ts_extras_ordinary and (args.operation != "observe" or args.ts_extras_fixture is None):
        parser.error("--ts-extras-ordinary requires observe and both measured ts-extras inputs")
    if (args.operation == "verify") != (args.receipt_sha256 is not None):
        parser.error("--receipt-sha256 is required for verify only")
    if args.operation == "observe":
        raw = canonical(observe(args))
        with args.receipt.open("xb") as output:
            output.write(raw)
        print(hashlib.sha256(raw).hexdigest())
    else:
        measurement, raw = inspect_file(args.receipt, 64 * 1024, retain=True)
        if measurement["sha256"] != args.receipt_sha256:
            raise ValueError("receipt digest mismatch")
        args.ts_extras_ordinary = json.loads(raw).get("tsExtrasRecordMode") == "ordinary"
        if args.ts_extras_ordinary and args.ts_extras_fixture is None:
            raise ValueError("ordinary receipt requires both measured ts-extras inputs")
        if raw != canonical(observe(args)):
            raise ValueError("retained input observations differ")
        print(args.receipt_sha256)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        raise SystemExit(f"V8 prebuild receipt: {error}") from None
