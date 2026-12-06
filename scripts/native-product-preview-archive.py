import base64
import hashlib
import json
import re
import stat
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
