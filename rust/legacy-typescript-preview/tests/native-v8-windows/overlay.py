from pathlib import Path, PurePosixPath
from urllib.request import urlopen
from urllib.parse import quote, urlparse
import base64, hashlib, io, json, re, sys, tarfile

root = Path(__file__).parent
records_file = root / "vendor-archives.json"
records_bytes = records_file.read_bytes()
assert hashlib.sha256(records_bytes).hexdigest() == "c256747a95f4ce1db4e74bd360c6fcbb760f064cbec131db780df156b7051840"
records = json.loads(records_bytes)
assert len(records) == 7
materialize = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) == 3 and sys.argv[1] == "--materialize" else None
if materialize is not None:
    assert not (materialize / "node_modules").exists()
physical_files = {}
archives = root / "archives"
archives.mkdir(exist_ok=True)
directories = {"node_modules"}
files = {}
inventory = {}
casefold = {}

def register(path):
    if path.lower() in casefold:
        assert casefold[path.lower()] == path, path
    casefold[path.lower()] = path

for package, pin in records.items():
    leaf = package.split("/")[-1]
    version = pin["version"]
    archive = archives / f"{leaf}-{version}.tgz"
    digest = base64.b64decode(pin["integrity"].removeprefix("sha512-"), validate=True)
    if archive.is_file():
        blob = archive.read_bytes()
    else:
        assert sys.argv[1:] == ["--acquire"], archive
        url = f"https://registry.npmjs.org/{quote(package, safe='/@')}/-/{leaf}-{version}.tgz"
        with urlopen(url, timeout=30) as reply:
            assert urlparse(reply.geturl()).hostname == "registry.npmjs.org"
            assert urlparse(reply.geturl()).scheme == "https"
            blob = reply.read(12 * 1024 * 1024 + 1)
        assert len(blob) <= 12 * 1024 * 1024
        assert hashlib.sha512(blob).digest() == digest
        with archive.open('xb') as f:
            f.write(blob)
        archive.chmod(0o400)
    assert hashlib.sha512(blob).digest() == digest, archive
    total = 0
    prefix = "node" if package == "@types/node" else "package"
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:gz") as reader:
        for member in reader:
            name = PurePosixPath(member.name)
            parts = name.parts
            assert not name.is_absolute() and parts and parts[0] == prefix and ".." not in parts, member.name
            assert "\\" not in member.name and (member.isfile() or member.isdir()), member.name
            path = PurePosixPath("node_modules", package, *parts[1:])
            virtual = path.as_posix()
            register(virtual)
            for parent in path.parents:
                if parent.as_posix() != ".":
                    register(parent.as_posix())
                    directories.add(parent.as_posix())
            if member.isdir():
                assert virtual not in inventory, virtual
                directories.add(virtual)
                continue
            assert virtual not in inventory and virtual not in directories, virtual
            assert 0 <= member.size <= 12 * 1024 * 1024
            total += member.size
            assert total <= pin["bytes"], archive
            data = reader.extractfile(member).read()
            assert len(data) == member.size
            inventory[virtual] = [len(data), hashlib.sha256(data).hexdigest()]
            if materialize is not None:
                physical_files[virtual] = data
            if virtual.endswith((".ts", ".mts", ".cts", ".json")):
                files[virtual] = base64.b64encode(data).decode("ascii")
    assert total == pin["bytes"], (total, pin["bytes"], archive)
    manifest = json.loads(base64.b64decode(files[f"node_modules/{package}/package.json"]))
    assert manifest["name"] == package and manifest["version"] == version
    assert manifest.get("dependencies", {}) == pin["dependencies"]
    assert manifest.get("peerDependencies", {}) == pin["peerDependencies"]
    print(f"{package}@{version} {total} verified archive bytes", file=sys.stderr)

assert not set(inventory).intersection(directories)
receipt = {"archives": records, "files": inventory, "directories": sorted(directories), "readable": sorted(files)}
canonical = json.dumps(receipt, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
assert hashlib.sha256((canonical+"\n").encode()).hexdigest()=="a2d475bcbd42fb2aadd831ebdaffccc4c565eac5c75a4cea19a3b78b3e33d4ff"
if materialize is not None:
    assert (root / "inventory.json").read_bytes() == (canonical + "\n").encode("ascii")
    for path in sorted(directories, key=lambda value: (value.count("/"), value)):
        (materialize / path).mkdir()
    for path, data in physical_files.items():
        with (materialize / path).open("xb") as member:
            member.write(data)
elif sys.argv[1:] == ["--acquire"]:
    (root / "inventory.json").write_bytes((canonical + "\n").encode("ascii"))
else:
    assert sys.argv[1:] in ([], ["--declarations"], ["--rust"]) and (root / "inventory.json").read_bytes() == (canonical + "\n").encode("ascii")
    if sys.argv[1:] in (["--declarations"], ["--rust"]):
        files = {path: content for path, content in files.items() if re.search(r"(?:\.d\.[cm]?ts|/(?:package|tsconfig)\.json)$", path)}
    if sys.argv[1:] == ["--rust"]:
        files = {path: base64.b64decode(content).decode("utf-8") for path, content in files.items()}
        json.dump({"metadata": canonical, "contents": files}, sys.stdout, separators=(",", ":"))
    else:
        json.dump({**receipt,"contents":files}, sys.stdout, separators=(",", ":"))
