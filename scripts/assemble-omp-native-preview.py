import argparse
import base64
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tarfile
import tempfile


def ordinary(path):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"expected regular file: {path}")
    return path


def json_file(path):
    return json.loads(ordinary(path).read_text())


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
    license_bytes = read_archive_member(bundle, "package/LICENSE", 1024 * 1024)
    if sha256(license_bytes) != receipt["licenseSha256"]:
        raise ValueError("product license digest mismatch")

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
        return executable, executable, {"LICENSE": license_bytes, "NOTICE": notice}

    return meta["version"], read_target


def assemble(source, lock_dir, lock_sha, head, output, *, include_windows_payload=False, windows_provider_fixture=False, windows_recovery_fixture=False, product=None):
    if windows_recovery_fixture and not windows_provider_fixture:
        raise ValueError("Windows recovery fixture requires Windows provider fixture")
    if windows_provider_fixture and not include_windows_payload:
        raise ValueError("Windows provider fixture requires Windows payload inclusion")
    if not re.fullmatch(r"[a-f0-9]{40}", head) or output.exists() or output.is_symlink():
        raise ValueError("invalid source head or occupied destination")
    with ordinary(source).open("rb") as stream:
        actual = subprocess.check_output(["git", "get-tar-commit-id"], stdin=stream, text=True, timeout=10).strip()
    if actual != head:
        raise ValueError("source archive head mismatch")
    if product is None:
        lock_path = ordinary(lock_dir / "package-lock.json")
        if sha256(lock_path.read_bytes()) != lock_sha:
            raise ValueError("lock digest mismatch")
        lock = json_file(lock_path)["packages"]
    with ExitStack() as stack:
        product_input = read_product(*product, head, stack) if product is not None else None
        temporary = stack.enter_context(tempfile.TemporaryDirectory(prefix=".omp-native-preview-", dir=output.parent))
        root = Path(temporary) / "marketplace"
        root.mkdir()
        with tarfile.open(source) as bundle:
            entries = bundle.getmembers()
            if any(not (entry.isfile() or entry.isdir()) or Path(entry.name).is_absolute() or
                   ".." in Path(entry.name).parts for entry in entries):
                raise ValueError("source archive contains unsafe members")
            bundle.extractall(root, filter="data")
        plugin = root / "plugins/claude-code"
        catalogue = root / ".omp-plugin/marketplace.json"
        registry = json_file(catalogue)
        entry, = registry["plugins"]
        version = entry["version"]
        if product_input is not None and product_input[0] != version:
            raise ValueError("product and OMP catalogue versions differ")
        if entry["name"] != "semctx" or entry["source"]["path"] != "plugins/claude-code":
            raise ValueError("unexpected source catalogue")
        entry["source"] = "./plugins/claude-code"
        catalogue.write_text(json.dumps(registry, indent=2) + "\n")
        package = plugin / "package.json"
        metadata = json_file(package)
        if metadata["version"] != version or metadata["omp"]["extensions"] != ["./omp/semctx-guard.ts"]:
            raise ValueError("unexpected plugin metadata or guard")
        metadata["omp"]["extensions"].append("./omp/native-provider.ts")
        package.write_text(json.dumps(metadata, indent=2) + "\n")
        mcp = plugin / "mcp.json"
        if json_file(mcp)["mcpServers"]["semctx"]["command"] != "bun":
            raise ValueError("unexpected MCP manifest")
        mcp.write_text('{"mcpServers":{}}\n')
        original_skill = plugin / "skills/semctx-control"
        payloads = {}
        targets = [("linux", "arm64"), ("linux", "x64"), ("darwin", "arm64"), ("darwin", "x64")]
        if include_windows_payload:
            targets.append(("win32", "x64"))
        for os_name, arch in targets:
            target = f"{os_name}-{arch}"
            suffix = ".exe" if os_name == "win32" else ""
            cli_name, server_name = f"semctx{suffix}", f"semctx-mcp{suffix}"
            if product_input is not None:
                cli, server, notices = product_input[1](target)
            else:
                name = f"semctx-native-preview-{target}"
                filename = f"{name}-{version}.tgz"
                locked = lock[f"node_modules/{name}"]
                package_archive = ordinary(lock_dir / filename)
                if (locked["version"], locked["resolved"], locked["os"], locked["cpu"], locked.get("libc")) != (
                        version, f"file:{filename}", [os_name], [arch], "glibc" if os_name == "linux" else None):
                    raise ValueError(f"lock target mismatch: {target}")
                with package_archive.open("rb") as stream:
                    integrity = "sha512-" + base64.b64encode(hashlib.file_digest(stream, "sha512").digest()).decode()
                if locked["integrity"] != integrity:
                    raise ValueError(f"payload archive digest mismatch: {target}")
                with tarfile.open(package_archive) as bundle:
                    cli = read_archive_member(bundle, f"package/{cli_name}")
                    server = read_archive_member(bundle, f"package/{server_name}")
                    notices = {name: read_archive_member(bundle, "package/" + name, 1024 * 1024)
                               for name in ("LICENSE", "NOTICE")}
            destination = plugin / "native" / target
            skill_root = destination / "skills/semctx-control"
            shutil.copytree(original_skill, skill_root)
            for name, data in notices.items():
                (destination/name).write_bytes(data)
            skill_file = skill_root / "SKILL.md"
            instruction = skill_file.read_text()
            previous = "scripts/omp-cli.mjs"
            previous_invocation = f"bun skill://semctx-control/{previous}"
            if previous_invocation not in instruction or f"`{previous}`" not in instruction:
                raise ValueError("missing standard bundled skill invocation or destination")
            native = f"scripts/{cli_name}"
            instruction = instruction.replace(previous_invocation, f"skill://semctx-control/{native}")
            skill_file.write_text(instruction.replace(f"`{previous}`", f"`{native}`"))
            for path, data in ((destination / server_name, server), (skill_root / native, cli)):
                with path.open("xb") as stream:
                    stream.write(data)
                path.chmod(0o755)
            payloads[target] = {"mcp": sha256(server), "cli": sha256(cli), "skill": sha256(skill_file.read_bytes())}
        shutil.rmtree(original_skill)
        templates = Path(__file__).with_name("omp-native-preview")
        shutil.copyfile(templates / "provider.mjs", plugin / "omp/native-provider.ts")
        shutil.copyfile(templates / "measure.mjs", plugin / "omp/native-measure.mjs")
        if windows_provider_fixture:
            shutil.copyfile(templates / "measure-win32.mjs", plugin / "omp/native-measure-win32.mjs")
        (plugin / "omp/native-payloads.mjs").write_text(
            f"export const windowsRecoveryFixture = {json.dumps(windows_recovery_fixture)};\n"
            f"export const windowsProviderFixture = {json.dumps(windows_provider_fixture)};\n"
            f"export const head = {json.dumps(head)};\nexport const payloads = {json.dumps(payloads, indent=2)};\n"
        )
        guard = plugin / "hooks/semctx-guard.mjs"
        body = ordinary(guard).read_text()
        anchor = '  const bun = pathExecutables("bun", env, exists).find('
        imports = 'import { createHash } from "node:crypto";'
        if body.count(anchor) != 1 or body.count(imports) != 1:
            raise ValueError("unrecognized guard recovery seam")
        recovery = (templates/"recovery.mjs").read_text()
        if windows_recovery_fixture:
            (plugin/"omp/native-recovery-unix.mjs").write_text(
                recovery.replace("__ASSEMBLED_HEAD__", head).replace("__VERSION__", version))
            recovery = (templates/"recovery-win32.mjs").read_text()
        guard.write_text(body.replace(imports, imports + '\nimport { packagedRecovery } from "../omp/native-recovery.mjs";')
                         .replace(anchor, '  if (packagedRecovery) return packagedRecovery(ownRoot, required, targetRoot, qualify, shellQuote);\n' + anchor))
        (plugin/"omp/native-recovery.mjs").write_text(recovery.replace("__ASSEMBLED_HEAD__", head).replace("__VERSION__", version))
        output.mkdir()
        try:
            root.rename(output / "marketplace")
        except OSError:
            output.rmdir()
            raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("source", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--source-head", required=True)
    parser.add_argument("--lock-directory", type=Path)
    parser.add_argument("--lock-sha256")
    parser.add_argument("--product-archive", type=Path)
    parser.add_argument("--product-receipt", type=Path)
    parser.add_argument("--product-archive-sha256")
    parser.add_argument("--product-receipt-sha256")
    parser.add_argument("--include-windows-payload", action="store_true")
    parser.add_argument("--windows-provider-fixture", action="store_true")
    parser.add_argument("--windows-recovery-fixture", action="store_true")
    args = parser.parse_args()
    lock = (args.lock_directory, args.lock_sha256)
    product = (args.product_archive, args.product_receipt, args.product_archive_sha256, args.product_receipt_sha256)
    if not ((all(lock) and not any(product)) or (all(product) and not any(lock))):
        parser.error("provide the lock coordinates or all four private product archive coordinates")
    if all(product) and not args.include_windows_payload:
        parser.error("private product input requires the five-target --include-windows-payload layout")
    assemble(args.source, args.lock_directory, args.lock_sha256, args.source_head, args.output,
             include_windows_payload=args.include_windows_payload,
             windows_provider_fixture=args.windows_provider_fixture,
             windows_recovery_fixture=args.windows_recovery_fixture,
             product=product if all(product) else None)
