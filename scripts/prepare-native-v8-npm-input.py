import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat

TARGET = "aarch64-unknown-linux-gnu"
MEMBERS = {
    "semctx": 64 * 1024 * 1024,
    "libexec/v8-overlay": 256 * 1024 * 1024,
    **{f"libexec/v8-inputs/{name}": limit for name, limit in (
        ("analyzer.js", 32 * 1024 * 1024),
        ("sdk.json", 32 * 1024 * 1024),
        ("typescript.js", 32 * 1024 * 1024),
        ("dependency-free-claim-proof.js", 32 * 1024 * 1024),
        ("inventory.json", 1024 * 1024),
    )},
}
REQUIRED_OUTCOMES = (
    "missingWorkerRefusedBeforeWrite", "alteredWorkerRefusedBeforeWrite", "existingIndexPreserved",
    "missingClaimProofRefusedBeforeWrite", "alteredClaimProofRefusedBeforeWrite", "ordinaryRecordMatchesBun",
)


def file(path):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"expected regular file: {path}")
    return path.open("rb")


def bounded_bytes(path):
    with file(path) as stream:
        raw = stream.read(64 * 1024 + 1)
    if len(raw) > 64 * 1024:
        raise ValueError(f"oversized witness input: {path}")
    return raw


def receipt(args):
    if not all(re.fullmatch(r"[a-f0-9]{40}", value) for value in (args.source_head, args.fixture_head)):
        raise ValueError("invalid source or fixture head")
    bundle = args.bundle.absolute()
    directories = {
        bundle: {"semctx", "libexec"},
        bundle / "libexec": {"v8-overlay", "v8-inputs"},
        bundle / "libexec/v8-inputs": {Path(name).name for name in MEMBERS if name.startswith("libexec/v8-inputs/")},
    }
    for path, names in directories.items():
        if not stat.S_ISDIR(path.lstat().st_mode):
            raise ValueError(f"expected ordinary directory: {path}")
        if {member.name for member in path.iterdir()} != names:
            raise ValueError(f"unexpected bundle directory inventory: {path}")
    raw_proof = bounded_bytes(args.record_receipt)
    proof = json.loads(raw_proof)
    if (proof["fixtureHead"], proof["verdict"]) != (args.fixture_head, "PASS") or not all(
        proof.get(outcome) is True for outcome in REQUIRED_OUTCOMES
    ):
        raise ValueError("expected the successful dependency-free record witness")
    for key in ("stockV3Sha256", "nativeV3Sha256"):
        if not re.fullmatch(r"[a-f0-9]{64}", proof[key]):
            raise ValueError(f"invalid record digest: {key}")
    inventory = {}
    raw_checksums = bounded_bytes(args.package_checksums)
    for line in raw_checksums.decode().splitlines():
        match = re.fullmatch(r"([a-f0-9]{64})  (.+)", line)
        if not match or match[2] in inventory:
            raise ValueError("invalid or duplicate witnessed package digest")
        inventory[match[2]] = match[1]
    if set(inventory) != {str(bundle / name) for name in MEMBERS}:
        raise ValueError("unexpected witnessed package inventory")
    measured = {}
    for name, limit in MEMBERS.items():
        path = bundle / name
        with file(path) as stream:
            size = os.fstat(stream.fileno()).st_size
            if not 0 < size <= limit:
                raise ValueError(f"invalid package member size: {name}")
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if digest != inventory[str(path)]:
            raise ValueError(f"witnessed package member digest mismatch: {name}")
        measured[name] = {"size": size, "sha256": digest}
    return {"schemaVersion": 1, "target": TARGET, "sourceHead": args.source_head, "fixtureHead": args.fixture_head,
            "witnessSha256": hashlib.sha256(raw_proof).hexdigest(),
            "witnessPackageChecksumsSha256": hashlib.sha256(raw_checksums).hexdigest(), "members": measured}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("bundle", "record-receipt", "package-checksums", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--source-head", required=True)
    parser.add_argument("--fixture-head", required=True)
    args = parser.parse_args()
    evidence = receipt(args)
    with args.out.open("x", encoding="utf-8") as output:
        json.dump(evidence, output, indent=2)
        output.write("\n")
