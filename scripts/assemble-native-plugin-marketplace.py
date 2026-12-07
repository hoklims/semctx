import argparse
import base64
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
from runpy import run_path
import subprocess
import tarfile
import tempfile

TARGETS = ("darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64")
HOSTS = {
    "codex": (
        "plugins/semctx-control", ".agents/plugins/marketplace.json", ".codex-plugin/plugin.json",
        {"command": "bun", "args": ["./dist/semctx-mcp.js"], "cwd": ".", "default_tools_approval_mode": "writes"},
        "./dist/semctx-native-mcp.mjs",
    ),
    "claude": (
        "plugins/claude-code", ".claude-plugin/marketplace.json", ".claude-plugin/plugin.json",
        {"command": "bun", "args": ["--cwd", "${CLAUDE_PLUGIN_ROOT}", "${CLAUDE_PLUGIN_ROOT}/dist/semctx-mcp.js"],
         "env": {"SEMCTX_ROOT": "${CLAUDE_PROJECT_DIR}"}},
        "${CLAUDE_PLUGIN_ROOT}/dist/semctx-native-mcp.mjs",
    ),
}


def digest(path):
    if not path.is_file() or path.is_symlink():
        raise ValueError(f"ordinary file expected: {path}")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def member(archive, name, size_limit):
    entries = [item for item in archive.getmembers() if item.name == "package/" + name]
    if len(entries) != 1 or not entries[0].isfile() or not 0 < entries[0].size <= size_limit:
        raise ValueError(f"invalid package member: {name}")
    return archive.extractfile(entries[0]).read()


def run_git(checkout, *argv, **kwargs):
    return subprocess.run(["git", "-C", checkout, *argv], timeout=30, check=True, **kwargs)


PRODUCT_HOST = "darwin-arm64"
PRODUCT_MEMBER = "dist/native/darwin-arm64/semctx"
PRODUCT_COORDINATE = "node_modules/semctx-native-preview-darwin-arm64"


def product_metadata(args, receipt, meta):
    if args.host != "codex" or args.claude_cli_recovery_fixture:
        raise ValueError("the single-target product fixture requires Codex")
    if (receipt["head"], receipt["target"], receipt["npmLockSha256"], digest(args.product_lock)) != (
        args.head, "aarch64-apple-darwin", args.lock_sha256, args.lock_sha256
    ):
        raise ValueError("product package coordinates mismatch")
    if meta["name"] != PRODUCT_COORDINATE.split("/")[1] or meta["private"] is not True:
        raise ValueError("expected private macOS ARM64 product package")
    if meta["os"] != ["darwin"] or meta["cpu"] != ["arm64"] or meta["bin"] != {"semctx": "semctx", "semctx-mcp": "semctx-mcp"}:
        raise ValueError("invalid product package platform or aliases")
    expected = {key: receipt[key] for key in ("head", "target", "cargoLockSha256", "rustVersion", "features", "artifactSha256")}
    if meta["semctxProductPreview"] != expected or not re.fullmatch(r"[a-f0-9]{64}", expected["artifactSha256"]):
        raise ValueError("product build and installed receipts disagree")
    lock = json.loads(args.product_lock.read_text(encoding="utf-8"))
    if lock["lockfileVersion"] != 3 or set(lock["packages"]) != {"", PRODUCT_COORDINATE}:
        raise ValueError("installed product npm lock mismatch")
    entry = lock["packages"][PRODUCT_COORDINATE]
    if (entry.get("version"), entry.get("resolved"), entry.get("integrity")) != (
        meta["version"], "file:" + args.package.name, receipt["npmIntegrity"],
    ):
        raise ValueError("installed product npm lock entry mismatch")


def assemble(args):
    if args.claude_cli_recovery_fixture and args.host != "claude":
        raise ValueError("the private CLI and recovery fixture requires Claude")
    plugin_path, catalogue, manifest_path, legacy_mcp, script_path = HOSTS[args.host]
    product = args.product_lock is not None
    monotar = args.product_receipt_sha256 is not None
    if monotar and (args.lock_sha256 is not None or product):
        raise ValueError("the five-target product fixture requires no selector lock")
    if args.native_consumer and (not monotar or args.claude_cli_recovery_fixture):
        raise ValueError("the private native consumer requires the five-target product archive without another CLI fixture")
    if not monotar and args.lock_sha256 is None:
        raise ValueError("a selector lock digest is required")
    if not monotar:
        digest(args.receipt)
        receipt = json.loads(args.receipt.read_text(encoding="utf-8"))
        if not all(re.fullmatch(r"[a-f0-9]{64}", digest_value)
                   for digest_value in (args.lock_sha256, args.archive_sha256)):
            raise ValueError("invalid input digest")
        if product and digest(args.package) != args.archive_sha256:
            raise ValueError("product archive SHA-256 mismatch")
        if not product and (receipt["payloadHead"], receipt["selectorLockSha256"], receipt["archiveSha256"], digest(args.package)) != (
            args.head, args.lock_sha256, args.archive_sha256, args.archive_sha256
        ):
            raise ValueError("embedded archive coordinates mismatch")
    if not re.fullmatch(r"[a-f0-9]{40}", args.head) or args.output.exists() or args.output.is_symlink():
        raise ValueError("invalid source head or occupied destination")
    if run_git(args.checkout, "rev-parse", "--verify", "HEAD", stdout=subprocess.PIPE, text=True).stdout.strip() != args.head:
        raise ValueError("checkout does not match the candidate head")
    if not monotar:
        with args.package.open("rb") as stream:
            integrity = "sha512-" + base64.b64encode(hashlib.file_digest(stream, "sha512").digest()).decode()
        if integrity != receipt["npmIntegrity" if product else "integrity"]:
            raise ValueError("embedded archive integrity mismatch")
    with ExitStack() as stack:
        temp = stack.enter_context(tempfile.TemporaryDirectory(prefix=".private-native-market-", dir=args.output.parent))
        dist_product = None
        if monotar:
            reader = run_path(str(Path(__file__).with_name("native-product-preview-archive.py")))["read_product"]
            dist_product = reader(args.package, args.receipt, args.archive_sha256, args.product_receipt_sha256, args.head, stack)
        stage = Path(temp)
        source = stage / "source.tar"
        run_git(args.checkout, "archive", "--format=tar", f"--output={source}", args.head, "--",
                catalogue, "compatibility.json",
                plugin_path, "packages/core/src/config-defaults-v1.json")
        with source.open("rb") as stream:
            observed = run_git(args.checkout, "get-tar-commit-id", stdin=stream, stdout=subprocess.PIPE, text=True)
        if observed.stdout.strip() != args.head:
            raise ValueError("marketplace archive head mismatch")
        market = stage / "marketplace"
        market.mkdir()
        with tarfile.open(source) as bundle:
            bundle.extractall(market, filter="data")
        runtime = {}
        plugin = market / plugin_path
        dist = plugin / "dist"
        if dist_product is None:
            targets = {PRODUCT_HOST: {"path": PRODUCT_MEMBER, "sha256": receipt["artifactSha256"]}} if product else {
                entry["host"]: entry for entry in receipt["payloads"]
            }
            if not product and (len(receipt["payloads"]) != len(TARGETS) or set(targets) != set(TARGETS)):
                raise ValueError("incomplete or duplicate embedded targets")
            with tarfile.open(args.package, "r:gz") as archive:
                meta = json.loads(member(archive, "package.json", 128 * 1024))
                if product:
                    product_metadata(args, receipt, meta)
                    alias = member(archive, "semctx-mcp", 64 * 1024 * 1024)
                    if hashlib.sha256(alias).hexdigest() != receipt["artifactSha256"]:
                        raise ValueError("wrong installed MCP alias digest")
                    del alias
                elif meta["name"] != "semctx" or meta["private"] is not True or meta["gitHead"] != args.head:
                    raise ValueError("expected private rehearsal package")
                retained_launcher = run_git(args.checkout, "show", f"{args.head}:scripts/native-preview-selector.mjs",
                                            stdout=subprocess.PIPE).stdout
                launch = retained_launcher if product else member(archive, "dist/launch.mjs", 128 * 1024)
                if not product:
                    if hashlib.sha256(launch).hexdigest() != receipt["launcherSha256"] or launch != retained_launcher:
                        raise ValueError("wrong embedded launcher")
                    for notice, key in (("LICENSE", "licenseSha256"), ("NOTICE", "noticeSha256")):
                        if hashlib.sha256(member(archive, notice, 1024 * 1024)).hexdigest() != receipt[key]:
                            raise ValueError("embedded package notice mismatch")
                for target in (PRODUCT_HOST,) if product else TARGETS:
                    executable = "semctx.exe" if target == "win32-x64" else "semctx"
                    path = f"native/{target}/{executable}"
                    expected = targets[target]
                    if expected["path"] != "dist/" + path:
                        raise ValueError("wrong embedded payload path")
                    data = member(archive, executable if product else expected["path"], 64 * 1024 * 1024)
                    if hashlib.sha256(data).hexdigest() != expected["sha256"]:
                        raise ValueError("embedded executable digest mismatch")
                    store_payload(dist, runtime, target, path, data, expected["sha256"])
            version = meta["version"]
        else:
            version, read_target, launch = dist_product
            retained_launcher = run_git(args.checkout, "show", f"{args.head}:scripts/native-preview-selector.mjs",
                                        stdout=subprocess.PIPE).stdout
            if launch != retained_launcher:
                raise ValueError("product launcher does not match the candidate head")
            for target in TARGETS:
                executable = "semctx.exe" if target == "win32-x64" else "semctx"
                path = f"native/{target}/{executable}"
                data, notices = read_target(target)
                store_payload(dist, runtime, target, path, data, hashlib.sha256(data).hexdigest())
                for name, notice in notices.items():
                    with (dist / path).with_name(name).open("xb") as output:
                        output.write(notice)
        if json.loads((plugin / manifest_path).read_text(encoding="utf-8"))["version"] != version:
            raise ValueError("plugin/package version mismatch")
        manifest = plugin / ".mcp.json"
        if json.loads(manifest.read_text(encoding="utf-8")) != {"mcpServers": {"semctx": legacy_mcp}}:
            raise ValueError("unexpected existing MCP manifest")
        manifest.write_text(json.dumps({"mcpServers": {"semctx": {**legacy_mcp, "command": "node",
                            "args": [script_path]}}}, indent=2) + "\n", encoding="utf-8")
        wrapper = run_git(args.checkout, "show", f"{args.head}:scripts/embedded-native-plugin-mcp.mjs",
                          stdout=subprocess.PIPE).stdout
        measure = run_git(args.checkout, "show", f"{args.head}:scripts/embedded-native-plugin-measure.mjs",
                          stdout=subprocess.PIPE).stdout
        for name, data in (("launch.mjs", launch), ("semctx-native-mcp.mjs", wrapper), ("native-measure.mjs", measure),
                           ("native-payloads.json", (json.dumps(runtime) + "\n").encode())):
            with (dist / name).open("xb") as output:
                output.write(data)
        if args.claude_cli_recovery_fixture:
            add_claude_cli_recovery_fixture(args, plugin, version)
        if args.native_consumer:
            add_native_consumer(args, plugin, version)
        args.output.mkdir()
        try:
            market.rename(args.output / "marketplace")
        except OSError:
            args.output.rmdir()
            raise


def store_payload(dist, runtime, target, path, data, digest_value):
    original = dist / path
    original.parent.mkdir(parents=True, exist_ok=True)
    with original.open("xb") as output:
        output.write(data)
    original.chmod(0o755)
    runtime[target] = {"path": path, "sha256": digest_value}


def add_native_consumer(args, plugin, version):
    host = "claude-code" if args.host == "claude" else "semctx-control"
    expected = {"semctx-control", "semctx-semantic", "semctx-verify"} if args.host == "claude" else {"semctx-control"}
    projection = "scripts/build-private-native-plugin-skills.ts"
    run_git(args.checkout, "cat-file", "-e", f"{args.head}:{projection}")
    run_git(args.checkout, "diff", "--quiet", args.head, "--",
            "scripts/build-plugin-runtime.ts", projection,
            "plugins/shared/skills/semctx-control/SKILL.md",
            "plugins/claude-code/skills/semctx-semantic/SKILL.md", "plugins/claude-code/skills/semctx-verify/SKILL.md",
            "packages/control-model", "bun.lock")
    rendered = subprocess.run(
        ["bun", projection, host],
        cwd=args.checkout, timeout=30, check=True, stdout=subprocess.PIPE,
    )
    skills = json.loads(rendered.stdout)
    if set(skills) != expected or not all(isinstance(source, str) and source for source in skills.values()):
        raise ValueError("invalid private native consumer skill projection")
    for name, source in skills.items():
        (plugin / "skills" / name / "SKILL.md").write_text(source, encoding="utf-8")
    if args.host == "claude":
        add_claude_cli_recovery_fixture(args, plugin, version, native_consumer=True)


def add_claude_cli_recovery_fixture(args, plugin, version, *, native_consumer=False):
    for suffix in ("cli", "recovery"):
        template = run_git(args.checkout, "show", f"{args.head}:scripts/embedded-native-plugin-{suffix}.mjs",
                           stdout=subprocess.PIPE).stdout
        if suffix == "cli" and native_consumer:
            template = (
                b'import { launchEmbeddedCli } from "./launch.mjs";\n'
                b'import { measureEmbeddedPluginExecutable } from "./native-measure.mjs";\n\n'
                b'try {\n'
                b'  measureEmbeddedPluginExecutable();\n'
                b'  launchEmbeddedCli();\n'
                b'} catch (error) {\n'
                b'  process.stderr.write(`semctx: ${error.message}\\n`);\n'
                b'  process.exitCode = 1;\n'
                b'}\n'
            )
        with (plugin / f"dist/semctx-native-{suffix}.mjs").open("xb") as output:
            output.write(template.replace(b"__PLUGIN_VERSION__", version.encode("ascii")))
    guard = plugin / "hooks/semctx-guard.mjs"
    body = guard.read_text(encoding="utf-8")
    imports = 'import { createHash } from "node:crypto";'
    anchor = '  const bun = pathExecutables("bun", env, exists).find('
    if body.count(imports) != 1 or body.count(anchor) != 1:
        raise ValueError("unrecognized Claude guard recovery seam")
    guard.write_text(body.replace(imports, imports + '\nimport { packagedRecovery } from "../dist/semctx-native-recovery.mjs";')
                     .replace(anchor, "  if (packagedRecovery) return packagedRecovery(ownRoot, required, targetRoot, qualify, shellQuote);\n" + anchor),
                     encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for path in ("checkout", "package", "receipt", "output"):
        parser.add_argument("--" + path, type=Path, required=True)
    for value in ("head", "archive-sha256"):
        parser.add_argument("--" + value, required=True)
    parser.add_argument("--lock-sha256")
    parser.add_argument("--product-lock", type=Path)
    parser.add_argument("--product-receipt-sha256")
    parser.add_argument("--host", choices=HOSTS, default="codex")
    parser.add_argument("--claude-cli-recovery-fixture", action="store_true")
    parser.add_argument("--native-consumer", action="store_true")
    assemble(parser.parse_args())
