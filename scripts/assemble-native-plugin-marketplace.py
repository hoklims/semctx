import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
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


def assemble(args):
    if args.claude_cli_recovery_fixture and args.host != "claude":
        raise ValueError("the private CLI and recovery fixture requires Claude")
    plugin_path, catalogue, manifest_path, legacy_mcp, script_path = HOSTS[args.host]
    digest(args.receipt)
    receipt = json.loads(args.receipt.read_text(encoding="utf-8"))
    if not all(re.fullmatch(r"[a-f0-9]{64}", digest_value)
               for digest_value in (args.lock_sha256, args.archive_sha256)):
        raise ValueError("invalid input digest")
    if (receipt["payloadHead"], receipt["selectorLockSha256"], receipt["archiveSha256"], digest(args.package)) != (
        args.head, args.lock_sha256, args.archive_sha256, args.archive_sha256
    ):
        raise ValueError("embedded archive coordinates mismatch")
    if not re.fullmatch(r"[a-f0-9]{40}", args.head) or args.output.exists() or args.output.is_symlink():
        raise ValueError("invalid source head or occupied destination")
    if run_git(args.checkout, "rev-parse", "--verify", "HEAD", stdout=subprocess.PIPE, text=True).stdout.strip() != args.head:
        raise ValueError("checkout does not match the candidate head")
    with args.package.open("rb") as stream:
        integrity = "sha512-" + base64.b64encode(hashlib.file_digest(stream, "sha512").digest()).decode()
    if integrity != receipt["integrity"]:
        raise ValueError("embedded archive integrity mismatch")
    with tempfile.TemporaryDirectory(prefix=".private-native-market-", dir=args.output.parent) as temp:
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
        targets = {entry["host"]: entry for entry in receipt["payloads"]}
        if len(receipt["payloads"]) != len(TARGETS) or set(targets) != set(TARGETS):
            raise ValueError("incomplete or duplicate embedded targets")
        runtime = {}
        plugin = market / plugin_path
        dist = plugin / "dist"
        with tarfile.open(args.package, "r:gz") as archive:
            meta = json.loads(member(archive, "package.json", 128 * 1024))
            if meta["name"] != "semctx" or meta["private"] is not True or meta["gitHead"] != args.head:
                raise ValueError("expected private rehearsal package")
            launch = member(archive, "dist/launch.mjs", 128 * 1024)
            retained_launcher = run_git(args.checkout, "show", f"{args.head}:scripts/native-preview-selector.mjs",
                                        stdout=subprocess.PIPE).stdout
            if hashlib.sha256(launch).hexdigest() != receipt["launcherSha256"] or launch != retained_launcher:
                raise ValueError("wrong embedded launcher")
            for notice, key in (("LICENSE", "licenseSha256"), ("NOTICE", "noticeSha256")):
                if hashlib.sha256(member(archive, notice, 1024 * 1024)).hexdigest() != receipt[key]:
                    raise ValueError("embedded package notice mismatch")
            for target in TARGETS:
                executable = "semctx.exe" if target == "win32-x64" else "semctx"
                path = f"native/{target}/{executable}"
                expected = targets[target]
                if expected["path"] != "dist/" + path:
                    raise ValueError("wrong embedded payload path")
                data = member(archive, expected["path"], 64 * 1024 * 1024)
                if hashlib.sha256(data).hexdigest() != expected["sha256"]:
                    raise ValueError("embedded executable digest mismatch")
                original = dist / path
                original.parent.mkdir(parents=True, exist_ok=True)
                with original.open("xb") as output:
                    output.write(data)
                original.chmod(0o755)
                runtime[target] = {"path": path, "sha256": expected["sha256"]}
        if json.loads((plugin / manifest_path).read_text(encoding="utf-8"))["version"] != meta["version"]:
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
            add_claude_cli_recovery_fixture(args, plugin, meta["version"])
        args.output.mkdir()
        try:
            market.rename(args.output / "marketplace")
        except OSError:
            args.output.rmdir()
            raise


def add_claude_cli_recovery_fixture(args, plugin, version):
    for suffix in ("cli", "recovery"):
        template = run_git(args.checkout, "show", f"{args.head}:scripts/embedded-native-plugin-{suffix}.mjs",
                           stdout=subprocess.PIPE).stdout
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
    for value in ("head", "lock-sha256", "archive-sha256"):
        parser.add_argument("--" + value, required=True)
    parser.add_argument("--host", choices=HOSTS, default="codex")
    parser.add_argument("--claude-cli-recovery-fixture", action="store_true")
    assemble(parser.parse_args())
