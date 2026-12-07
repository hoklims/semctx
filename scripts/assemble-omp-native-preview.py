import argparse
import base64
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
from runpy import run_path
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


def assemble(source, lock_dir, lock_sha, head, output, *, include_windows_payload=False, windows_provider_fixture=False, windows_recovery_fixture=False, product=None, darwin_v8=None, gnu_v8=None, windows_v8=None):
    if windows_v8 and (not windows_provider_fixture or windows_recovery_fixture or any((product, darwin_v8, gnu_v8))):
        raise ValueError("Windows V8 selected leaf requires the Windows provider fixture without recovery")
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
    if gnu_v8 and any((product, darwin_v8, include_windows_payload, windows_provider_fixture, windows_recovery_fixture)):
        raise ValueError("GNU V8 selected leaf must be a single Linux profile")
    if not any((product, darwin_v8, gnu_v8, windows_v8)):
        lock_path = ordinary(lock_dir / "package-lock.json")
        if sha256(lock_path.read_bytes()) != lock_sha:
            raise ValueError("lock digest mismatch")
        lock = json_file(lock_path)["packages"]
    with ExitStack() as stack:
        readers = run_path(str(Path(__file__).with_name("native-product-preview-archive.py"))) if any((product, darwin_v8, gnu_v8, windows_v8)) else {}
        product_input = readers["read_product"](*product, head, stack) if product else None
        darwin_target, darwin_input = readers["read_darwin_v8_consumer"](*darwin_v8, head) if darwin_v8 else (None, None)
        gnu_input = readers["read_gnu_v8_consumer"](*gnu_v8, head) if gnu_v8 else None
        windows_input = readers["read_windows_v8_consumer"](*windows_v8, head) if windows_v8 else None
        selected = darwin_input or gnu_input or windows_input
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
        if any(data and data[0] != version for data in (product_input, selected)):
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
        if darwin_input:
            targets = [tuple(darwin_target.split("-"))]
        if gnu_input:
            targets = [tuple(gnu_v8[0].split("-"))]
        if windows_input:
            targets = []
        if include_windows_payload:
            targets.append(("win32", "x64"))
        for os_name, arch in targets:
            target = f"{os_name}-{arch}"
            suffix = ".exe" if os_name == "win32" else ""
            cli_name, server_name = f"semctx{suffix}", f"semctx-mcp{suffix}"
            if selected:
                _, cli, notices, runtime = selected[:4]
                server = cli
            elif product_input is not None:
                cli, notices = product_input[1](target)
                server = cli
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
            entries = [(skill_root / native, cli)]
            if not selected:
                entries.append((destination / server_name, server))
            for path, data in entries:
                with path.open("xb") as stream:
                    stream.write(data)
                path.chmod(gnu_input[4][cli_name] if gnu_input else 0o755)
            payloads[target] = {"mcp": sha256(server), "cli": sha256(cli), "skill": sha256(skill_file.read_bytes())}
            if selected:
                payloads[target]["profile"] = f"{target}-v8-selected-leaf"
                if gnu_input:
                    payloads[target]["cliMode"] = gnu_input[4][cli_name]
                payloads[target]["runtime"] = {}
                for relative, (expected, data) in runtime.items():
                    path = skill_root / "scripts" / relative
                    path.parent.mkdir(parents=True, exist_ok=True)
                    with path.open("xb") as f:
                        f.write(data)
                    if gnu_input:
                        path.chmod(gnu_input[4][relative])
                    elif relative == "libexec/v8-overlay":
                        path.chmod(0o755)
                    if sha256(path.read_bytes()) != expected:
                        label = f"GNU {arch}" if gnu_input else os_name
                        raise ValueError(f"copied {label} V8 leaf member differs: {relative}")
                    entry = {"sha256": expected, "size": len(data)}
                    if gnu_input:
                        entry["mode"] = gnu_input[4][relative]
                    payloads[target]["runtime"][relative] = entry
                if sha256((skill_root / native).read_bytes()) != payloads[target]["cli"]:
                    raise ValueError(f"copied GNU {arch} V8 CLI differs" if gnu_input else "copied Darwin V8 CLI differs")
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
    parser.add_argument("--windows-v8-consumer", type=Path)
    parser.add_argument("--windows-v8-receipt-sha256")
    parser.add_argument("--windows-v8-checkout", type=Path)
    parser.add_argument("--darwin-v8-consumer", type=Path)
    parser.add_argument("--darwin-v8-receipt-sha256")
    parser.add_argument("--darwin-v8-checkout", type=Path)
    for arch in ("x64", "arm64"):
        for name in ("consumer", "producer", "prebuild", "checkout"):
            parser.add_argument(f"--gnu-{arch}-v8-{name}", type=Path)
        for name in ("producer-sha256", "lock-sha256", "prebuild-sha256"):
            parser.add_argument(f"--gnu-{arch}-v8-{name}")
    args = parser.parse_args()
    lock = (args.lock_directory, args.lock_sha256)
    product = (args.product_archive, args.product_receipt, args.product_archive_sha256, args.product_receipt_sha256)
    darwin_v8 = (args.darwin_v8_consumer, args.darwin_v8_receipt_sha256, args.darwin_v8_checkout)
    gnu_arguments = ("consumer", "producer", "producer_sha256", "lock_sha256", "prebuild", "prebuild_sha256", "checkout")
    gnu_x64 = tuple(getattr(args, "gnu_x64_v8_" + name) for name in gnu_arguments)
    gnu_arm64 = tuple(getattr(args, "gnu_arm64_v8_" + name) for name in gnu_arguments)
    windows_v8 = (args.windows_v8_consumer, args.windows_v8_receipt_sha256, args.windows_v8_checkout)
    profiles = (lock, product, darwin_v8, gnu_x64, gnu_arm64, windows_v8)
    if sum(map(all, profiles)) != 1 or sum(map(any, profiles)) != 1:
        parser.error("provide one complete private input profile: selector lock, product archive, or one V8 selected leaf")
    if (all(darwin_v8) or all(gnu_x64) or all(gnu_arm64)) and (args.include_windows_payload or args.windows_provider_fixture or args.windows_recovery_fixture):
        parser.error("the selected V8 leaf requires a single Unix target")
    if all(windows_v8) and (not args.include_windows_payload or not args.windows_provider_fixture or args.windows_recovery_fixture):
        parser.error("Windows V8 requires Windows payload and provider fixture without recovery")
    if all(product) and not args.include_windows_payload:
        parser.error("private product input requires the five-target --include-windows-payload layout")
    target, selected_gnu = ("linux-arm64", gnu_arm64) if all(gnu_arm64) else ("linux-x64", gnu_x64)
    assemble(args.source, args.lock_directory, args.lock_sha256, args.source_head, args.output,
             include_windows_payload=args.include_windows_payload,
             windows_provider_fixture=args.windows_provider_fixture,
             windows_recovery_fixture=args.windows_recovery_fixture,
             product=product if all(product) else None,
             darwin_v8=(args.darwin_v8_consumer.resolve(strict=True), args.darwin_v8_receipt_sha256,
                        args.darwin_v8_checkout.resolve(strict=True)) if all(darwin_v8) else None,
             windows_v8=windows_v8 if all(windows_v8) else None,
             gnu_v8=(target, *(part.resolve(strict=True) if isinstance(part, Path) else part
                               for part in selected_gnu)) if all(selected_gnu) else None)
