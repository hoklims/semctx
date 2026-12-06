import hashlib
import json
from pathlib import Path
import re
from runpy import run_path
import shutil
import stat
import sys

inputs = run_path(str(Path(__file__).with_name("prepare-native-v8-npm-input.py")))
members = inputs["MEMBERS"]
package_name = "semctx-private-legacy-typescript-v8-record"


def verify_tree(directory, expected, metadata=()):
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
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= members[name]:
            raise ValueError(f"invalid package member: {name}")
        if name in {"semctx", "libexec/v8-overlay"} and not info.st_mode & stat.S_IXUSR:
            raise ValueError(f"package member lacks execute permission: {name}")
        with path.open("rb") as stream:
            actual = {"size": info.st_size, "sha256": hashlib.file_digest(stream, "sha256").hexdigest()}
        if actual != measurement:
            raise ValueError(f"package member digest mismatch: {name}")


def copy_bundle(bundle, evidence, license_path, version, destination):
    verify_tree(bundle, evidence["members"])
    manifest = {"name": package_name, "version": version, "private": True, "license": "Apache-2.0",
                "os": ["linux"], "cpu": ["arm64"], "libc": "glibc", "bin": {"semctx": "semctx"},
                "files": [*members, "LICENSE"],
                "description": "Local V8 record replay with no complete dependency notice inventory"}
    license_bytes = inputs["bounded_bytes"](license_path)
    destination.mkdir(mode=0o700)
    try:
        for name in members:
            output = destination / name
            output.parent.mkdir(exist_ok=True, parents=True)
            output.hardlink_to(bundle / name)
        (destination / "LICENSE").write_bytes(license_bytes)
        (destination / "package.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    except Exception:
        shutil.rmtree(destination)
        raise


def main():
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
