import hashlib
import json
from pathlib import Path
import re
from runpy import run_path
import shutil
import stat
import subprocess
import sys

inputs = run_path(str(Path(__file__).with_name("prepare-native-v8-npm-input.py")))
members = inputs["MEMBERS"]
package_name = "semctx-private-legacy-typescript-v8-record"


def verify_tree(directory, expected, metadata=(), *, limits=members):
    if not stat.S_ISDIR(directory.lstat().st_mode):
        raise ValueError(f"expected ordinary bundle directory: {directory}")
    entries = {*expected, *metadata}
    directories = {parent.as_posix() for name in entries for parent in Path(name).parents if parent != Path(".")}
    if {path.relative_to(directory).as_posix() for path in directory.rglob("*")} != entries | directories:
        raise ValueError("unexpected bundle tree")
    for item in directories:
        if not stat.S_ISDIR((directory / item).lstat().st_mode):
            raise ValueError(f"expected ordinary directory: {item}")
    for item in metadata:
        if not stat.S_ISREG((directory / item).lstat().st_mode):
            raise ValueError(f"expected ordinary file: {item}")
    for name, measurement in expected.items():
        path = directory / name
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limits[name]:
            raise ValueError(f"invalid package member: {name}")
        if name in {"semctx", "libexec/v8-overlay"} and not info.st_mode & stat.S_IXUSR:
            raise ValueError(f"package member lacks execute permission: {name}")
        with path.open("rb") as stream:
            actual = {"size": info.st_size, "sha256": hashlib.file_digest(stream, "sha256").hexdigest()}
        if actual != measurement:
            raise ValueError(f"package member digest mismatch: {name}")


def copy_bundle(bundle, evidence, license_path, version, destination, *, limits=members, darwin=False):
    verify_tree(bundle, evidence["members"], limits=limits)
    manifest = {"name": package_name, "version": version, "private": True, "license": "Apache-2.0",
                "os": ["darwin" if darwin else "linux"], "cpu": ["arm64"],
                **({} if darwin else {"libc": "glibc"}), "bin": {"semctx": "semctx"},
                "files": [*limits, "LICENSE"],
                "description": "Local V8 record replay with no complete dependency notice inventory"}
    license_bytes = inputs["bounded_bytes"](license_path)
    destination.mkdir(mode=0o700)
    try:
        for name in limits:
            output = destination / name
            output.parent.mkdir(exist_ok=True, parents=True)
            output.hardlink_to(bundle / name)
        (destination / "LICENSE").write_bytes(license_bytes)
        (destination / "package.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    except Exception:
        shutil.rmtree(destination)
        raise


DARWIN_TARGET = "aarch64-apple-darwin"
DARWIN_WORKER = "libexec/v8-overlay"
DARWIN_MEMBERS = {
    "semctx": 64 * 1024 * 1024,
    DARWIN_WORKER: 64 * 1024 * 1024,
    **{f"libexec/v8-inputs/{name}": 32 * 1024 * 1024 for name in (
        "analyzer.js", "sdk.json", "typescript.js", "closed-claimless-proof.js", "closed-direct-types-proof.js",
    )},
}


def darwin_cdhash(worker):
    if subprocess.check_output(["/usr/bin/lipo", "-archs", worker], timeout=15).strip() != b"arm64":
        raise ValueError("expected an ARM64 Darwin worker")
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", worker], check=True, timeout=15)
    status = subprocess.run(["/usr/bin/codesign", "-d", "--verbose=4", worker],
                            check=True, capture_output=True, timeout=15)
    cdhash = re.findall(rb"^CDHash=([a-f0-9]{40})$", status.stderr, re.MULTILINE)
    if len(cdhash) != 1:
        raise ValueError("expected one signed worker CDHash")
    return cdhash[0].decode()


def measure_darwin(bundle, receipt, head, size, sha, cdhash):
    if not re.fullmatch(r"[a-f0-9]{40}", head) or not re.fullmatch(r"[a-f0-9]{40}", cdhash) \
            or not re.fullmatch(r"[a-f0-9]{64}", sha) or not size.isdecimal():
        raise ValueError("invalid Darwin worker coordinates")
    measured = {}
    for name, limit in DARWIN_MEMBERS.items():
        path = bundle / name
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= limit:
            raise ValueError(f"invalid package member: {name}")
        with path.open("rb") as stream:
            measured[name] = {"size": info.st_size, "sha256": hashlib.file_digest(stream, "sha256").hexdigest()}
    verify_tree(bundle, measured, limits=DARWIN_MEMBERS)
    if measured[DARWIN_WORKER] != {"size": int(size), "sha256": sha} or darwin_cdhash(bundle / DARWIN_WORKER) != cdhash:
        raise ValueError("Darwin worker differs from the app build inputs")
    with receipt.open("x", encoding="utf-8") as output:
        json.dump({"schemaVersion": 1, "profile": "darwin-closed-ordinary", "sourceHead": head,
                   "target": DARWIN_TARGET, "workerCdHash": cdhash, "members": measured}, output, indent=2)
        output.write("\n")


def replay_darwin(mode, bundle, receipt, head, license_path, version, package):
    if not re.fullmatch(r"[a-f0-9]{40}", head) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("invalid Darwin replay coordinates")
    evidence = json.loads(inputs["bounded_bytes"](receipt))
    if (set(evidence) != {"schemaVersion", "profile", "sourceHead", "target", "workerCdHash", "members"}
            or (evidence["schemaVersion"], evidence["profile"], evidence["sourceHead"], evidence["target"])
            != (1, "darwin-closed-ordinary", head, DARWIN_TARGET)
            or set(evidence["members"]) != set(DARWIN_MEMBERS)):
        raise ValueError("unexpected Darwin V8 handoff receipt")
    tree = bundle if mode == "stage-darwin-closed" else package
    metadata = () if mode == "stage-darwin-closed" else ("LICENSE", "package.json")
    verify_tree(tree, evidence["members"], metadata, limits=DARWIN_MEMBERS)
    if darwin_cdhash(tree / DARWIN_WORKER) != evidence["workerCdHash"]:
        raise ValueError("Darwin worker CDHash differs from the receipt")
    if mode == "stage-darwin-closed":
        copy_bundle(bundle, evidence, license_path, version, package, limits=DARWIN_MEMBERS, darwin=True)
    else:
        if (package / "LICENSE").read_bytes() != inputs["bounded_bytes"](license_path):
            raise ValueError("installed license differs from the project license")
        if (package / "package.json").read_bytes() != (bundle / "package.json").read_bytes():
            raise ValueError("installed manifest differs from the staged manifest")


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "measure-darwin-closed":
        _, _, bundle, receipt, head, size, sha, cdhash = sys.argv
        measure_darwin(Path(bundle), Path(receipt), head, size, sha, cdhash)
        return
    if len(sys.argv) > 1 and sys.argv[1] in {"stage-darwin-closed", "verify-installed-darwin-closed"}:
        _, mode, bundle, receipt, head, license_path, version, package = sys.argv
        replay_darwin(mode, Path(bundle), Path(receipt), head, Path(license_path), version, Path(package))
        return
    mode, bundle, receipt, head, fixture, license_path, version, package = sys.argv[1:]
    bundle, receipt, license_path, package = map(Path, (bundle, receipt, license_path, package))
    if mode not in {"stage", "verify-installed"}:
        raise ValueError("expected stage or verify-installed")
    if not all(re.fullmatch(r"[a-f0-9]{40}", value) for value in (head, fixture)) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("invalid private replay coordinates")
    evidence = json.loads(inputs["bounded_bytes"](receipt))
    if (evidence["schemaVersion"], evidence["target"], evidence["sourceHead"], evidence["fixtureHead"]) != (
        1, inputs["TARGET"], head, fixture,
    ) or set(evidence["members"]) != set(members):
        raise ValueError("unexpected V8 handoff receipt")
    if mode == "stage":
        copy_bundle(bundle, evidence, license_path, version, package)
    else:
        verify_tree(package, evidence["members"], ("LICENSE", "package.json"))
        if (package / "LICENSE").read_bytes() != inputs["bounded_bytes"](license_path):
            raise ValueError("installed license differs from the project license")


if __name__ == "__main__":
    main()
