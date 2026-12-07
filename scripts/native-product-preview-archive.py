import base64
import hashlib
import io
import json
import re
import stat
import subprocess
import tarfile


def ordinary(path):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"expected regular file: {path}")
    return path


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read_archive_member(archive, name, limit=64 * 1024 * 1024):
    members = [member for member in archive.getmembers() if member.name == name]
    if len(members) != 1 or not members[0].isfile() or not 0 < members[0].size <= limit:
        raise ValueError(f"invalid package member: {name}")
    with archive.extractfile(members[0]) as source:
        return source.read()


PRODUCT_TARGETS = ("darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64")


def read_product(archive_path, receipt_path, archive_sha, receipt_sha, head, stack):
    if not all(re.fullmatch(r"[a-f0-9]{64}", value) for value in (archive_sha, receipt_sha)):
        raise ValueError("invalid product SHA-256")
    with ordinary(receipt_path).open("rb") as source:
        raw = source.read(64 * 1024 + 1)
    if len(raw) > 64 * 1024 or sha256(raw) != receipt_sha:
        raise ValueError("product receipt size or SHA-256 mismatch")
    receipt = json.loads(raw)
    if (receipt["payloadHead"], receipt["archiveSha256"]) != (head, archive_sha):
        raise ValueError("product head or archive coordinate mismatch")
    stream = stack.enter_context(ordinary(archive_path).open("rb"))
    if hashlib.file_digest(stream, "sha256").hexdigest() != archive_sha:
        raise ValueError("product archive SHA-256 mismatch")
    stream.seek(0)
    integrity = "sha512-" + base64.b64encode(hashlib.file_digest(stream, "sha512").digest()).decode()
    if integrity != receipt["integrity"]:
        raise ValueError("product archive SRI mismatch")
    stream.seek(0)
    bundle = stack.enter_context(tarfile.open(fileobj=stream, mode="r:gz"))
    meta = json.loads(read_archive_member(bundle, "package/package.json", 128 * 1024))
    if (meta["name"], meta["private"], meta["gitHead"]) != ("semctx", True, head):
        raise ValueError("expected private same-head product manifest")
    payloads = {row["host"]: row for row in receipt["payloads"]}
    inputs = {row["host"]: row for row in receipt["productInputs"]}
    if (len(receipt["payloads"]) != len(PRODUCT_TARGETS) or len(receipt["productInputs"]) != len(PRODUCT_TARGETS)
            or set(payloads) != set(PRODUCT_TARGETS) or set(inputs) != set(PRODUCT_TARGETS)):
        raise ValueError("incomplete or duplicate product targets")
    def verified_member(name, digest_key, size_limit):
        data = read_archive_member(bundle, "package/" + name, size_limit)
        if sha256(data) != receipt[digest_key]:
            raise ValueError(f"product member digest mismatch: {name}")
        return data

    license_bytes = verified_member("LICENSE", "licenseSha256", 1024 * 1024)
    verified_member("NOTICE", "noticeSha256", 1024 * 1024)
    launcher = verified_member("dist/launch.mjs", "launcherSha256", 128 * 1024)

    def read_target(target):
        payload, source = payloads[target], inputs[target]
        server_name = "semctx.exe" if target == "win32-x64" else "semctx"
        prefix = f"dist/native/{target}"
        if (payload["path"], payload["sha256"], payload["platformArchiveIntegrity"], source["head"], source["noticePath"]) != (
            f"{prefix}/{server_name}", source["artifactSha256"], source["npmIntegrity"], head, f"{prefix}/NOTICE",
        ):
            raise ValueError(f"product input binding mismatch: {target}")
        executable = read_archive_member(bundle, "package/" + payload["path"])
        notice = read_archive_member(bundle, "package/" + source["noticePath"], 1024 * 1024)
        if sha256(executable) != payload["sha256"] or sha256(notice) != source["noticeSha256"]:
            raise ValueError(f"product member digest mismatch: {target}")
        return executable, {"LICENSE": license_bytes, "NOTICE": notice}

    return meta["version"], read_target, launcher


def read_darwin_v8_consumer(consumer, receipt_sha, checkout, head):
    name = "semctx-native-preview-darwin-arm64"
    receipt = ordinary(consumer / "product.json")
    with receipt.open("rb") as source:
        raw = source.read(64 * 1024 + 1)
    if len(raw) > 64 * 1024 or sha256(raw) != receipt_sha:
        raise ValueError("Darwin V8 product receipt differs")
    archive_path, version, expected_sri = darwin_archive_coordinate(consumer, raw, name)
    archive_bytes = bounded_archive_bytes(archive_path)
    actual_sri = "sha512-" + base64.b64encode(hashlib.sha512(archive_bytes).digest()).decode()
    if actual_sri != expected_sri:
        raise ValueError("Darwin V8 leaf archive SRI differs")
    validation = subprocess.run(
        ["bun", "-e", """
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { hybridFiles } from "./scripts/hybrid-product-archive";
import { verifyDarwinV8ProductAssets } from "./scripts/native-darwin-v8-product";
import { darwinV8ProductReceiptSchema, productSource } from "./scripts/native-product-preview";
assert.equal(Bun.version, "1.4.3");
assert.equal(process.platform + "-" + process.arch, "darwin-arm64");
const [receipt, receiptSha, installed, archive, archiveSha, head] = process.argv.slice(1);
const sha = value => new Bun.CryptoHasher("sha256").update(value).digest("hex");
const receiptBytes = readFileSync(receipt);
assert.equal(sha(receiptBytes), receiptSha);
const { npmLockSha256, npmIntegrity, ...fields } = JSON.parse(receiptBytes.toString());
const build = darwinV8ProductReceiptSchema.parse(fields);
assert.equal(build.head, head);
assert.deepEqual(productSource(process.cwd()), {head, cargoLockSha256:build.cargoLockSha256});
verifyDarwinV8ProductAssets(installed, build.v8, process.cwd());
const archiveBytes = readFileSync(archive);
assert.equal(sha(archiveBytes), archiveSha);
const files = await hybridFiles(archiveBytes);
const binary = await files.get("package/semctx").bytes();
assert.equal(sha(binary), build.artifactSha256);
console.log(JSON.stringify({artifact:build.artifactSha256, runtime:build.v8.runtime}));
""", str(receipt), receipt_sha, str(consumer / "node_modules" / name),
         str(archive_path), sha256(archive_bytes), head],
        cwd=checkout, timeout=60, check=True, stdout=subprocess.PIPE,
    )
    facts = json.loads(validation.stdout)
    with tarfile.open(fileobj=io.BytesIO(archive_bytes), mode="r:gz") as archive:
        manifest = json.loads(read_archive_member(archive, "package/package.json", 128 * 1024))
        expected = ["semctx", "semctx-mcp", "semctx-mcp-config.mjs", "LICENSE", "NOTICE", *facts["runtime"]]
        if (manifest["name"], manifest["version"], manifest["private"], manifest["os"], manifest["cpu"]) != (
                name, version, True, ["darwin"], ["arm64"]):
            raise ValueError("unexpected Darwin V8 leaf manifest")
        if sorted(manifest["files"]) != sorted(expected) or sorted(entry.name for entry in archive.getmembers()) != sorted(
                "package/" + member for member in [*expected, "package.json"]):
            raise ValueError("unexpected Darwin V8 leaf members")
        build = {key: value for key, value in json.loads(raw).items() if key not in {"npmLockSha256", "npmIntegrity"}}
        if manifest["semctxDarwinV8ProductPreview"] != build:
            raise ValueError("Darwin V8 leaf product receipt differs")
        executable = read_archive_member(archive, "package/semctx")
        if sha256(executable) != facts["artifact"] or sha256(read_archive_member(archive, "package/semctx-mcp")) != facts["artifact"]:
            raise ValueError("Darwin V8 leaf executable differs")
        notices = {key: read_archive_member(archive, "package/" + key, 1024 * 1024) for key in ("LICENSE", "NOTICE")}
        runtime = {}
        for path, entry in facts["runtime"].items():
            data = read_archive_member(archive, "package/" + path, entry["size"])
            if len(data) != entry["size"] or sha256(data) != entry["sha256"]:
                raise ValueError(f"Darwin V8 leaf runtime member differs: {path}")
            runtime[path] = (entry["sha256"], data)
    return version, executable, notices, runtime


def bounded_archive_bytes(path):
    with ordinary(path).open("rb") as source:
        data = source.read(64 * 1024 * 1024 + 1)
    if len(data) > 64 * 1024 * 1024:
        raise ValueError("Darwin V8 leaf archive exceeds the existing packed limit")
    return data


def darwin_archive_coordinate(consumer, raw, name):
    lock = ordinary(consumer / "package-lock.json")
    with lock.open("rb") as source:
        lock_bytes = source.read(64 * 1024 + 1)
    metadata = json.loads(raw)
    if len(lock_bytes) > 64 * 1024 or sha256(lock_bytes) != metadata["npmLockSha256"]:
        raise ValueError("Darwin V8 baseline npm lock differs")
    decoded = json.loads(lock_bytes)
    packages = decoded["packages"]
    coordinate = "node_modules/" + name
    if decoded["lockfileVersion"] != 3 or set(packages) != {"", coordinate}:
        raise ValueError("unexpected Darwin V8 baseline npm lock")
    entry = packages[coordinate]
    version = entry["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("unexpected Darwin V8 leaf version")
    filename = f"{name}-{version}.tgz"
    if (entry["resolved"], entry["integrity"]) != ("file:" + filename, metadata["npmIntegrity"]):
        raise ValueError("unexpected Darwin V8 baseline npm entry")
    return consumer / filename, version, entry["integrity"]
