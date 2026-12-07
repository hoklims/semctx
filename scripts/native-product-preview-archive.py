import base64
import hashlib
import io
import json
import platform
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
    target = {("Darwin", "arm64"): "darwin-arm64", ("Darwin", "x86_64"): "darwin-x64"}.get(
        (platform.system(), platform.machine())
    )
    if target is None:
        raise ValueError("Darwin V8 product requires a supported native host")
    name = f"semctx-native-preview-{target}"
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
import { darwinIntelV8ProductReceiptSchema, darwinV8ProductReceiptSchema, productSource } from "./scripts/native-product-preview";
assert.equal(Bun.version, "1.4.3");
const [receipt, receiptSha, installed, archive, archiveSha, head, target] = process.argv.slice(1);
const sha = value => new Bun.CryptoHasher("sha256").update(value).digest("hex");
const receiptBytes = readFileSync(receipt);
assert.equal(sha(receiptBytes), receiptSha);
const { npmLockSha256, npmIntegrity, ...fields } = JSON.parse(receiptBytes.toString());
assert.equal(process.platform + "-" + process.arch, target);
const schema = target === "darwin-x64" ? darwinIntelV8ProductReceiptSchema : darwinV8ProductReceiptSchema;
const build = schema.parse(fields);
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
         str(archive_path), sha256(archive_bytes), head, target],
        cwd=checkout, timeout=60, check=True, stdout=subprocess.PIPE,
    )
    facts = json.loads(validation.stdout)
    build = {key: value for key, value in json.loads(raw).items() if key not in {"npmLockSha256", "npmIntegrity"}}
    return target, read_selected_v8_archive(archive_bytes, target, version, build, facts)


def read_windows_v8_consumer(consumer, receipt_sha, checkout, head):
    if platform.system() != "Windows" or platform.machine().lower() not in {"amd64", "x86_64"}:
        raise ValueError("Windows V8 product requires a native Windows x64 host")
    target = "win32-x64"
    name = f"semctx-native-preview-{target}"
    if not consumer.is_absolute() or not re.fullmatch(r"[a-zA-Z]:", consumer.drive) or ".." in consumer.parts:
        raise ValueError("expected an ordinary absolute Windows V8 consumer")

    def measure(path, limit, directory=False):
        for parent in reversed(path.parents):
            info = parent.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError(f"unexpected Windows V8 parent: {parent}")
        info = path.lstat()
        if info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"unexpected Windows V8 reparse point: {path}")
        if directory and stat.S_ISDIR(info.st_mode):
            return None
        if directory or not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > limit:
            raise ValueError(f"unexpected Windows V8 file: {path}")
        with path.open("rb") as stream:
            data = stream.read(limit + 1)
        after = path.lstat()
        if len(data) != info.st_size or any(getattr(after, field) != getattr(info, field) for field in (
            "st_dev", "st_ino", "st_mode", "st_nlink", "st_size", "st_mtime_ns", "st_file_attributes"
        )):
            raise ValueError(f"Windows V8 member changed: {path}")
        return data

    measure(consumer, 0, directory=True)
    receipt = consumer / "product.json"
    raw = measure(receipt, 64 * 1024)
    if sha256(raw) != receipt_sha:
        raise ValueError("Windows V8 product receipt differs")
    measure(consumer / "package-lock.json", 64 * 1024)
    archive_path, version, expected_sri = darwin_archive_coordinate(consumer, raw, name)
    archive_bytes = measure(archive_path, 64 * 1024 * 1024)
    if "sha512-" + base64.b64encode(hashlib.sha512(archive_bytes).digest()).decode() != expected_sri:
        raise ValueError("Windows V8 leaf archive SRI differs")
    installed = consumer / "node_modules" / name
    measure(installed, 0, directory=True)
    validation = subprocess.run(
        ["bun", "-e", """
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { openWindowsMeasurement } from "./scripts/omp-native-preview/measure-win32.mjs";
import { productSource, windowsV8ProductReceiptSchema } from "./scripts/native-product-preview";
import { verifyWindowsV8ProductAssets } from "./scripts/native-windows-v8-product";
assert.equal(Bun.version, "1.4.3");
assert.equal(process.platform + "-" + process.arch, "win32-x64");
const [receipt, receiptSha, installed, head] = process.argv.slice(1);
const bytes = readFileSync(receipt);
assert.equal(new Bun.CryptoHasher("sha256").update(bytes).digest("hex"), receiptSha);
const { npmLockSha256, npmIntegrity, ...fields } = JSON.parse(bytes.toString());
const build = windowsV8ProductReceiptSchema.parse(fields);
assert.equal(build.head, head);
assert.deepEqual(productSource(process.cwd()), {head, cargoLockSha256:build.cargoLockSha256});
const physical = await openWindowsMeasurement();
try {
  for (const [member, entry] of Object.entries(build.v8.runtime)) {
    assert.equal(physical.measure(join(installed, member), entry.sha256, entry.size).bytes.length, entry.size);
  }
  for (const member of ["semctx.exe", "semctx-mcp.exe"]) {
    physical.measure(join(installed, member), build.artifactSha256, 64 * 1024 * 1024);
  }
} finally {
  physical.close();
}
verifyWindowsV8ProductAssets(installed, build.v8, process.cwd());
console.log(JSON.stringify({artifact:build.artifactSha256, runtime:build.v8.runtime}));
""", str(receipt), receipt_sha, str(installed), head],
        cwd=checkout, timeout=60, check=True, stdout=subprocess.PIPE,
    )
    facts = json.loads(validation.stdout)
    build = {key: value for key, value in json.loads(raw).items() if key not in {"npmLockSha256", "npmIntegrity"}}
    _, executable, notices, runtime = read_selected_v8_archive(archive_bytes, target, version, build, facts)
    expected = {"semctx.exe": executable, "semctx-mcp.exe": executable, **notices,
                **{path: data for path, (_, data) in runtime.items()}}
    for path, data in expected.items():
        if measure(installed / path, len(data)) != data:
            raise ValueError(f"installed Windows V8 member differs: {path}")
    return version, executable, notices, runtime


def read_gnu_v8_consumer(target, consumer, producer, producer_sha, lock_sha, prebuild, prebuild_sha, checkout, head):
    machine = {"linux-x64": "x86_64", "linux-arm64": "aarch64"}[target]
    if (platform.system(), platform.machine()) != ("Linux", machine):
        raise ValueError(f"GNU V8 selected leaf requires a {target} host")
    name = "semctx-native-preview-" + target
    with ordinary(producer).open("rb") as source:
        raw = source.read(64 * 1024 + 1)
    if len(raw) > 64 * 1024 or sha256(raw) != producer_sha:
        raise ValueError("GNU x64 V8 producer receipt differs")
    lock_path = consumer / "package-lock.json"
    with ordinary(lock_path).open("rb") as source:
        lock_bytes = source.read(64 * 1024 + 1)
    if len(lock_bytes) > 64 * 1024 or sha256(lock_bytes) != lock_sha:
        raise ValueError("GNU x64 baseline npm lock differs")
    sri = json.loads(lock_bytes)["packages"]["node_modules/" + name]["integrity"]
    coordinate = json.dumps({"npmLockSha256": lock_sha, "npmIntegrity": sri}).encode()
    archive_path, version, expected_sri = darwin_archive_coordinate(consumer, coordinate, name)
    archive_bytes = bounded_archive_bytes(archive_path)
    if "sha512-" + base64.b64encode(hashlib.sha512(archive_bytes).digest()).decode() != expected_sri:
        raise ValueError("GNU x64 V8 leaf archive SRI differs")
    validation = subprocess.run(
        ["bun", "-e", """
import assert from "node:assert/strict";
import { readFileSync, lstatSync, realpathSync } from "node:fs";
import { join } from "node:path";
import { hybridFiles } from "./scripts/hybrid-product-archive";
import { gnu217ProductReceiptSchema, gnu217X64V8ProductReceiptSchema, gnu217ProductPreviewFlag, gnu217ProductSource, readGnuV8Input, verifyGnuV8Assets } from "./scripts/native-product-preview";
assert.equal(Bun.version, "1.4.3");
const [receipt, receiptSha, installed, archive, archiveSha, prebuild, prebuildSha, head, target] = process.argv.slice(1);
assert.equal(process.platform + "-" + process.arch, target);
const x64 = target === "linux-x64";
const sha = value => new Bun.CryptoHasher("sha256").update(value).digest("hex");
const receiptBytes = readFileSync(receipt);
assert.equal(sha(receiptBytes), receiptSha);
const handoff = JSON.parse(receiptBytes.toString());
assert.equal(handoff.profile, "cargo-release-locked-full-product-gnu217");
const build = (x64 ? gnu217X64V8ProductReceiptSchema : gnu217ProductReceiptSchema).parse(handoff.product);
assert(build.v8);
if (x64) {
  assert(build.v8.fixtures["ts-extras"], "expected the GNU x64 V8 ts-extras pilot");
} else {
  assert(["gnu-arm64-v8-prebuild", "gnu-arm64-v8-flat-test-prebuild"].includes(build.v8.profile));
}
process.env.SEMCTX_GNU217_PRODUCT_HEAD = head;
const input = join(prebuild, "receipt.json");
const checked = await readGnuV8Input({directory:join(prebuild, "assets"), receipt:input, digest:prebuildSha, x64},
  gnu217ProductPreviewFlag, build.target, process.cwd());
assert.deepEqual(checked.receipt, build.v8);
const source = gnu217ProductSource(process.cwd(), head);
for (const name of ["head", "tree", "cargoLockSha256", "bunLockSha256", "producerLibc"]) assert.equal(build[name], source[name]);
if (!x64) {
  const producer = "rust/legacy-typescript-preview";
  const blob = path => {
    const result = Bun.spawnSync(["git", "show", head + ":" + path]);
    assert.equal(result.exitCode, 0);
    return result.stdout.toString().trim();
  };
  const pins = blob(producer + "/producer-inputs").split(/\r?\n/u);
  for (const name of ["analyzer.js", "sdk.json", "typescript.js"]) {
    assert(pins.includes(build.v8.runtime["libexec/v8-inputs/" + name].sha256 + " " + name));
  }
  assert.equal(build.v8.runtime["libexec/v8-inputs/dependency-free-claim-proof.js"].sha256,
    blob(producer + "/tests/native-v8-musl-arm64/driver/dependency-free-claim-proof.sha256"));
}
const archiveBytes = readFileSync(archive);
assert.equal(sha(archiveBytes), archiveSha);
const files = await hybridFiles(archiveBytes);
assert.equal(realpathSync(installed), installed);
await verifyGnuV8Assets(installed, build.v8);
const required = ["package.json", "semctx", "semctx-mcp", "semctx-mcp-config.mjs", "LICENSE", "NOTICE", ...(x64 ? ["README.md"] : []),
  ...Object.keys(build.v8.runtime)].sort();
assert.deepEqual(Object.keys(handoff.files).sort(), required);
const modes = {};
for (const [member, digest] of Object.entries(handoff.files)) {
  const blob = files.get("package/" + member);
  assert(blob);
  assert.equal(sha(await blob.bytes()), digest);
  const local = join(installed, member);
  assert.equal(realpathSync(local), local);
  const entry = lstatSync(local);
  assert(entry.isFile() && entry.size === blob.size);
  assert.equal(sha(readFileSync(local)), digest);
  modes[member] = entry.mode & 0o777;
  if (["semctx", "semctx-mcp", "libexec/v8-overlay"].includes(member)) assert(entry.mode & 0o100);
}
assert.equal(handoff.files.semctx, build.artifactSha256);
assert.equal(handoff.files["semctx-mcp"], build.artifactSha256);
assert.deepEqual([...files.keys()].sort(), [...Object.keys(handoff.files).map(member => "package/" + member)].sort());
console.log(JSON.stringify({artifact:build.artifactSha256, runtime:build.v8.runtime, build, modes}));
""", str(producer), producer_sha, str(consumer / "node_modules" / name), str(archive_path),
         sha256(archive_bytes), str(prebuild), prebuild_sha, head, target],
        cwd=checkout, timeout=60, check=True, stdout=subprocess.PIPE,
    )
    facts = json.loads(validation.stdout)
    return (*read_selected_v8_archive(archive_bytes, target, version, facts["build"], facts), facts["modes"])


def read_selected_v8_archive(archive_bytes, target, version, build, facts):
    os_name, arch = target.split("-")
    receipt_field = {"darwin-arm64": "semctxDarwinV8ProductPreview",
                     "darwin-x64": "semctxDarwinIntelV8ProductPreview",
                     "win32-x64": "semctxWindowsV8ProductPreview",
                     "linux-x64": "semctxGnu217X64V8ProductPreview", "linux-arm64": "semctxGnu217ProductPreview"}[target]
    extras = ["README.md"] if target == "linux-x64" else []
    suffix = ".exe" if os_name == "win32" else ""
    with tarfile.open(fileobj=io.BytesIO(archive_bytes), mode="r:gz") as archive:
        manifest = json.loads(read_archive_member(archive, "package/package.json", 128 * 1024))
        expected = [f"semctx{suffix}", f"semctx-mcp{suffix}", "semctx-mcp-config.mjs", "LICENSE", "NOTICE", *extras, *facts["runtime"]]
        if (manifest["name"], manifest["version"], manifest["private"], manifest["os"], manifest["cpu"]) != (
                "semctx-native-preview-" + target, version, True, [os_name], [arch]):
            raise ValueError(f"unexpected selected V8 leaf manifest: {target}")
        if os_name == "linux" and (manifest["libc"], manifest["bin"]) != (
                "glibc", {"semctx": "semctx", "semctx-mcp": "semctx-mcp"}):
            raise ValueError("unexpected GNU x64 V8 libc or alias metadata")
        if sorted(manifest["files"]) != sorted(expected) or sorted(entry.name for entry in archive.getmembers()) != sorted(
                "package/" + member for member in [*expected, "package.json"]):
            raise ValueError("unexpected selected V8 leaf members")
        if manifest[receipt_field] != build:
            raise ValueError("selected V8 leaf product receipt differs")
        if os_name == "win32" and manifest["bin"] != {"semctx": "semctx.exe", "semctx-mcp": "semctx-mcp.exe"}:
            raise ValueError("unexpected Windows V8 alias metadata")
        executable = read_archive_member(archive, f"package/semctx{suffix}")
        if sha256(executable) != facts["artifact"] or sha256(read_archive_member(archive, f"package/semctx-mcp{suffix}")) != facts["artifact"]:
            raise ValueError("selected V8 leaf executable differs")
        notices = {key: read_archive_member(archive, "package/" + key, 1024 * 1024) for key in ("LICENSE", "NOTICE")}
        runtime = {}
        for path, entry in facts["runtime"].items():
            data = read_archive_member(archive, "package/" + path, entry["size"])
            if len(data) != entry["size"] or sha256(data) != entry["sha256"]:
                raise ValueError(f"selected V8 leaf runtime member differs: {path}")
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
