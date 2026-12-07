import hashlib
import json
from pathlib import Path, PureWindowsPath
import re
import sys

ARCHIVES = ("libcmt", "libcpmt", "libucrt", "libvcruntime")
MAP_HEADER = re.compile(r"^\s*Address\s+Publics by Value\s+Rva\+Base\s+Lib:Object\s*$", re.MULTILINE)
MAP_OBJECT = re.compile(
    r"^\s*[0-9a-f]{4}:[0-9a-f]+\s+\S+\s+[0-9a-f]+\s+(?:[fi]\s+)*"
    r"(libcmt|libcpmt|libucrt|libvcruntime)(?:\.lib)?:([\w.$@?+-]+\.obj)\s*$",
    re.IGNORECASE | re.MULTILINE | re.ASCII,
)
RSP_INPUT = re.compile(r'^"([^"\r\n]+)"$')
SOURCE_ID = re.compile(r"^[0-9a-f]{40}$")
VERSION = r"[0-9]+(?:\.[0-9]+){1,3}"


def trace(path, limit):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("link trace exceeds its bound")
    encoding = "utf-16" if data.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8-sig"
    return data.decode(encoding).replace("\r\n", "\n")


def measure(path):
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            size += len(chunk)
            digest.update(chunk)
    return {"size": size, "sha256": digest.hexdigest()}


def runtime_archives(map_text, rsp_text, measure_archive=measure):
    if not MAP_HEADER.search(map_text):
        raise ValueError("unrecognized MSVC public symbol map")
    members = {name: set() for name in ARCHIVES}
    for archive, member in MAP_OBJECT.findall(map_text):
        members[archive.lower()].add(member)
    if not any(members.values()):
        raise ValueError("MSVC map has no supported runtime public symbols")

    inputs = {name: set() for name in ARCHIVES}
    for line in rsp_text.splitlines():
        match = RSP_INPUT.fullmatch(line.strip())
        if match is None:
            continue
        path = PureWindowsPath(match[1])
        name = path.stem.lower()
        if path.suffix.lower() == ".lib" and name in inputs:
            if not path.is_absolute() or path.root != "\\" or not re.fullmatch(r"[a-z]:", path.drive.lower()) or ".." in path.parts:
                raise ValueError("unexpected MSVC runtime input coordinate")
            inputs[name].add(path)

    observation = {}
    for name in ARCHIVES:
        if not members[name]:
            observation[name] = {"status": "input-only" if inputs[name] else "not-observed"}
            continue
        if len(inputs[name]) != 1:
            raise ValueError(f"{name} public symbols have no unique link input")
        path = inputs[name].pop()
        origin = "windows-sdk-ucrt" if name == "libucrt" else "msvc-tools"
        suffix = (rf"\\windows kits\\10\\lib\\({VERSION})\\ucrt\\x64\\{name}\.lib$" if name == "libucrt" else
                  rf"\\vc\\tools\\msvc\\({VERSION})\\lib\\x64\\{name}\.lib$")
        version = re.search(suffix, str(path).lower())
        if version is None:
            raise ValueError(f"{name} link input has no known toolset coordinate")
        observation[name] = {
            "status": "public-symbol-members",
            "source": origin,
            "version": version[1],
            "archive": measure_archive(Path(path)),
            "members": sorted(members[name]),
        }
    return observation


def main(args):
    map_path, rsp_path, worker, output = map(Path, args[:4])
    head, tree, rust_commit = args[4:7]
    lock, archive, crate, icu = map(Path, args[7:])
    if not all(SOURCE_ID.fullmatch(value) for value in (head, tree, rust_commit)):
        raise ValueError("invalid Semctx source coordinates")
    receipt = {
        "schemaVersion": 1,
        "scope": "msvc-runtime-public-symbol-members",
        "target": "x86_64-pc-windows-msvc",
        "source": {"head": head, "tree": tree},
        "worker": measure(worker),
        "rustCommit": rust_commit,
        "inputs": {
            "driverCargoLock": measure(lock),
            "rustyV8Archive": measure(archive),
            "rustyV8Crate": measure(crate),
            "icuData": measure(icu),
        },
        "runtime": runtime_archives(trace(map_path, 64 * 1024 * 1024), trace(rsp_path, 1024 * 1024)),
    }
    with output.open("x", encoding="utf-8", newline="\n") as stream:
        stream.write(json.dumps(receipt, sort_keys=True, separators=(",", ":")) + "\n")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except OSError:
        sys.exit("Windows V8 linker receipt input or destination unavailable")
    except (ValueError, UnicodeError) as error:
        sys.exit(str(error))
