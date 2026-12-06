import argparse
import base64
import hashlib
import json
from pathlib import Path
import platform
import re
import shlex
import shutil
import subprocess
import sys


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_receipt(args):
    if args.product_archive is None:
        receipt = json.loads(args.archive_receipt.read_text(encoding="utf-8"))
        return receipt, {"lockSha256": receipt["selectorLockSha256"]}
    for path in (args.product_archive, args.archive_receipt):
        if not path.is_file() or path.is_symlink():
            raise ValueError(f"expected regular product input: {path}")
    if not all(re.fullmatch(r"[a-f0-9]{64}", digest_value)
               for digest_value in (args.product_receipt_sha256, args.product_archive_sha256)):
        raise ValueError("invalid product input digest")
    with args.archive_receipt.open("rb") as stream:
        raw = stream.read(64 * 1024 + 1)
    if len(raw) > 64 * 1024 or hashlib.sha256(raw).hexdigest() != args.product_receipt_sha256:
        raise ValueError("product receipt size or digest mismatch")
    receipt = json.loads(raw)
    if (receipt["archiveSha256"], receipt["payloadHead"]) != (args.product_archive_sha256, args.source_head):
        raise ValueError("product receipt archive or head mismatch")
    if digest(args.product_archive) != args.product_archive_sha256:
        raise ValueError("product archive digest mismatch")
    return receipt, {"productReceiptSha256": args.product_receipt_sha256}


def observe(args):
    assert __debug__ and platform.system() == "Darwin" and platform.machine() == "arm64"
    scratch = args.scratch.resolve(strict=True)
    market = args.marketplace.resolve(strict=True)
    node = args.node.resolve(strict=True)
    bun = args.reference_bun.resolve(strict=True)
    git = args.git.resolve(strict=True)
    assert scratch.is_relative_to(Path("/private/tmp")) and all(
        path.is_relative_to(scratch) for path in (market, node, bun)
    )
    receipt, input_identity = read_receipt(args)
    plugin = market / "plugins/claude-code"
    target = plugin / "dist/native/darwin-arm64/semctx"
    payload, = [item for item in receipt["payloads"] if item["host"] == "darwin-arm64"]
    assert plugin / payload["path"] == target and digest(target) == payload["sha256"]
    project = scratch / "SQL project with spaces"
    home = scratch / "isolated-home"
    temporary = scratch / "temporary"
    home.mkdir()
    temporary.mkdir()
    tools = scratch / "tools"
    tools.mkdir()
    (tools / "git").symlink_to(git)
    workspace = project / ".semctx"
    workspace.mkdir(parents=True)
    (workspace / "config.json").write_bytes((market / "packages/core/src/config-defaults-v1.json").read_bytes())
    (project / ".gitignore").write_text(".semctx/\n", encoding="utf-8")
    (project / "schema.sql").write_text("CREATE TABLE fixture (id integer);\n", encoding="utf-8")
    environment = {
        "PATH": f"{tools}:{node.parent}:/usr/bin:/bin", "HOME": str(home), "TMPDIR": str(temporary),
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_OPTIONAL_LOCKS": "0",
        "GIT_ALLOW_PROTOCOL": "", "NO_COLOR": "1", "SEMCTX_GUARD": "on",
    }
    assert not shutil.which("bun", path=environment["PATH"]) and not shutil.which("semctx", path=environment["PATH"])
    policy = scratch / "offline.sb"
    policy.write_text('(version 1)\n(allow default)\n(deny network*)\n(deny file-read* (subpath "/Users"))\n'
                      f'(deny file-write*)\n(allow file-write* (subpath {json.dumps(str(scratch))}))\n'
                      '(allow file-write-data (literal "/dev/null"))\n', encoding="utf-8")

    def run(*argv, expected=0, input_data=None, env=environment):
        result = subprocess.run(["/usr/bin/sandbox-exec", "-f", policy, *argv], cwd=project, env=env,
                                input=input_data, capture_output=True, timeout=30)
        assert result.returncode == expected, (argv, result.returncode, result.stdout, result.stderr)
        return result

    def snapshot():
        return {path.relative_to(project).as_posix(): ("symlink", str(path.readlink())) if path.is_symlink() else
                ("file", digest(path)) if path.is_file() else ("directory", None) for path in project.rglob("*")}

    assert run(node, "--version").stdout == b"v22.12.0\n"
    assert run(bun, "--version").stdout == b"1.4.3\n"
    git_version = run(git, "--version").stdout.decode().strip()
    print(f"Claude cache recovery fixture Git: {git_version}", file=sys.stderr)
    run(git, "init", "-q")
    run(git, "add", "-f", ".gitignore", "schema.sql")
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "seed")
    assert run(git, "status", "--porcelain=v1", "--untracked-files=all").stdout == b""
    initial_index = json.loads(run(target, "index", "--record", "--json").stdout)
    assert initial_index["verification"]["recorded"] and initial_index["verification"]["report"]["verdict"] == "PASS"
    state = workspace / "verification-state.json"
    initial_state_sha = digest(state)
    state.unlink()
    before = snapshot()

    cli = plugin / "dist/semctx-native-cli.mjs"
    bundle = plugin / "dist/semctx.js"
    assert run(node, cli, "--version").stdout == run(bun, "--cwd", plugin, bundle, "--version").stdout
    status = json.loads(run(node, cli, "status", "--json").stdout)
    reference = json.loads(run(bun, "--cwd", plugin, bundle, "status", "--json", "--root", project).stdout)
    assert status == reference
    refusal = run(node, cli, "change", "close", expected=2)
    assert not refusal.stdout and b"outside the private Claude CLI fixture" in refusal.stderr
    assert snapshot() == before

    guard = plugin / "hooks/semctx-guard.mjs"
    legacy_guard = plugin / "hooks/reference-semctx-guard.mjs"
    shutil.copyfile(args.reference_guard, legacy_guard)
    legacy_env = {**environment, "PATH": f"{bun.parent}:{environment['PATH']}"}
    assert Path(shutil.which("bun", path=legacy_env["PATH"])).samefile(bun)
    invocation = json.dumps({"cwd": str(project), "tool_name": "Bash",
                             "tool_input": {"command": "git commit -m fixture"}}).encode()

    def guard_result(guard_path, env, code):
        result = run(node, guard_path, expected=code, input_data=invocation, env=env)
        assert not result.stdout
        return result.stderr.decode()

    diagnostic = guard_result(guard, environment, 2)
    assert "no verification on record" in diagnostic
    assert "no verification on record" in guard_result(legacy_guard, legacy_env, 2)
    proposal, = [line.strip() for line in diagnostic.splitlines() if line.startswith("  cd ")]
    command = shlex.split(proposal)
    assert command == ["cd", str(plugin), "&&", str(target), "verify", "diff", "--record", "--root", str(project)]
    backup = target.with_suffix(".witness-backup")
    assert not backup.exists()
    target.rename(backup)
    try:
        missing = guard_result(guard, environment, 2)
        assert "no verification on record" in missing and "Recovery unavailable" in missing
        assert "verify diff --record" not in missing
        assert not run(node, cli, "status", "--json", expected=1).stdout
    finally:
        backup.rename(target)
    assert snapshot() == before

    replay = run("/bin/sh", "-c", proposal)
    assert b"recorded verification state" in replay.stdout and not replay.stderr
    after = snapshot()
    changes = sorted(key for key in before.keys() | after.keys() if before.get(key) != after.get(key))
    verification = json.loads(state.read_bytes())
    assert changes == [".semctx/verification-state.json"] and verification["version"] == 3 and verification["verdict"] == "PASS"
    assert guard_result(guard, environment, 0) == guard_result(legacy_guard, legacy_env, 0) == ""
    assert snapshot() == after

    (project / "schema.sql").write_text("CREATE TABLE fixture (id integer, label text);\n", encoding="utf-8")
    stale_before = snapshot()
    for implementation, evaluator_env in ((guard, environment), (legacy_guard, legacy_env)):
        refusal_text = guard_result(implementation, evaluator_env, 2)
        assert "the analyzed content changed" in refusal_text and "verify diff --record" in refusal_text
    assert snapshot() == stale_before
    return {"scope": "private-cache-layout-guard-and-cli", "platform": "darwin-arm64",
            "gitVersion": git_version, "gitSha256": digest(git),
            "sourceHead": receipt["payloadHead"], **input_identity,
            "archiveSha256": receipt["archiveSha256"], "payloadSha256": payload["sha256"],
            "guardStatesEqualBun": ["missing", "current", "stale"], "cliVersionAndStatusEqualBun": True,
            "unsupportedCliExit": 2, "missingBinaryRefuses": True, "recoveryCommand": command,
            "recoveryChanges": changes, "initialProofSha256": initial_state_sha, "proofSha256": digest(state),
            "recordedStateBase64": base64.b64encode(state.read_bytes()).decode("ascii"),
            "verificationVersion": 3, "verificationVerdict": "PASS"}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("scratch", "marketplace", "node", "git", "reference-bun", "reference-guard", "archive-receipt", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--product-archive", type=Path)
    for name in ("product-archive-sha256", "product-receipt-sha256", "source-head"):
        parser.add_argument("--" + name)
    arguments = parser.parse_args()
    product = (arguments.product_archive, arguments.product_archive_sha256, arguments.product_receipt_sha256, arguments.source_head)
    if any(value is not None for value in product) and not all(product):
        parser.error("provide the product archive, both digests and source head together")
    evidence = observe(arguments)
    with arguments.out.open("x", encoding="utf-8") as output:
        json.dump(evidence, output, indent=2)
        output.write("\n")
