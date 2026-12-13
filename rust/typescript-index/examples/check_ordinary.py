"""Test the private ordinary contract separately from historical equality.

Run the frozen reference and candidate on every case. The one approved
difference is a syntax error where the old CLI creates an index and reports
PASS. Do not change the historical comparator's match field or exit status.
"""

import json
import subprocess
import tempfile
from pathlib import Path

from compare_native import CASES, ROOT, SUFFIX, compare, digest, environment, git, measure, run, stage, write


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def verify_comparison(report, output):
    require(report["integrated"], "an integrated native build is required")
    require("semctx-typescript-indexer" + SUFFIX not in report["candidateArtifacts"], "external analyzer in candidate")
    rows = report["cases"]
    expected = list(CASES)
    if len(rows) > len(expected):
        expected.extend(f"volume-{x}" for x in range(1, 5))
    require([row["case"] for row in rows] == expected, "incomplete comparison")
    for row in rows:
        name = row["case"]
        if name != "syntax":
            require(row["match"], f"{name}: ordinary report or analysis mismatch")
            if name in ("javascript", "mixed", "paths"):
                require(row["candidate"]["verdict"] == "WARN", f"{name}: coverage warning lost")
                result = json.loads((output / name / "native/verify.stdout").read_bytes())
                require(any(f["rule"] == "analysis_scope_incomplete" and f["severity"] == "warn"
                            for f in result["findings"]), f"{name}: missing partial-coverage finding")
            continue
        require(not row["match"] and row["reference"]["verdict"] == "PASS"
                and row["reference"]["exits"] == [0, 0, 0], "unexpected reference behavior")
        require(row["candidate"]["exits"] == [1, None, None] and row["candidate"]["graph"] is None,
                "malformed source must fail before producing an index")
        folder = output / name / "native"
        error = (folder / "index.stderr").read_text(encoding="utf-8")
        require("invalid source syntax in src/broken.ts" in error and "SOURCE_PARSE_ERROR" in error,
                "an infrastructure failure cannot stand in for a compiler diagnostic")
        require(not (folder / "index.stdout").read_bytes() and not (folder / "state/semctx.db").exists(),
                "unexpected partial index on syntax error")


def command(cli, root, env, *args):
    return subprocess.run([cli, *args], cwd=root, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=300)


def check_edits(cli, root, env, version, extension):
    root.mkdir()
    git(root, "init", "-q")
    write(root / ".gitignore", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    if version == 2:
        config.update(version=2, selectionMode="globs-v1", include=["**/*.ts", "**/*.js"],
                      languages={"typescript": "on", "javascript": "on"}, exclude=[])
    write(root / ".semctx/config.json", config)
    source = root / ("source." + extension)
    good = "export function value(){ return 1; }\n"
    bad = "export function broken( {\n"
    write(source, good)
    git(root, "add", ".")
    git(root, "commit", "-qm", "valid base")
    db = root / ".semctx/semctx.db"
    initial = command(cli, root, env, "index", "--json")
    require(initial.returncode == 0 and json.loads(initial.stdout)["indexed"], "initial indexing failed")
    saved = digest(db)
    write(source, bad)
    result = command(cli, root, env, "index", "--json")
    require(result.returncode == 1 and not result.stdout and digest(db) == saved,
            "a rejected edit changed the previous database")
    require(("invalid source syntax in " + source.name).encode() in result.stderr,
            "missing file-specific parse failure")
    check = command(cli, root, env, "verify", "diff", "--format", "json")
    require(check.returncode == 3 and json.loads(check.stdout)["verdict"] == "BLOCK",
            "a prior good index hid an invalid edit")
    git(root, "add", ".")
    write(source, good)
    check = command(cli, root, env, "verify", "diff", "--staged", "--format", "json")
    require(check.returncode == 3 and json.loads(check.stdout)["verdict"] == "BLOCK",
            "an unstaged repair masked the staged source")
    git(root, "add", ".")
    status = command(cli, root, env, "status", "--json")
    require(status.returncode == 0 and json.loads(status.stdout)["verdict"] == "FRESH"
            and digest(db) == saved, "restoring the clean input did not restore freshness")
    return root


def reject_changed_assets(cli, root, env):
    db = root / ".semctx/semctx.db"
    saved = digest(db)
    for path, diagnostic in [(cli.with_name("semctx-r0-probe" + SUFFIX), b"does not match the CLI build"),
                             (cli.parent / "typescript-sdk/sdk-input.json", b"SDK digest mismatch")]:
        original = path.read_bytes()
        try:
            path.write_bytes(b"invalid local fixture")
            result = command(cli, root, env, "index", "--json")
            require(result.returncode == 1 and diagnostic in result.stderr
                    and not result.stdout and digest(db) == saved, "invalid asset accepted: " + path.name)
        finally:
            path.write_bytes(original)


def check_consumer(reference, cli, sandbox, env):
    root = sandbox / "consumer"
    example = ROOT / "examples/consumer-typescript-repo"
    for path in ("README.md", "package.json", "src/index.ts"):
        write(root / path, (example / path).read_text(encoding="utf-8"))
    git(root, "init", "-q")
    write(root / ".git/info/exclude", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    write(root / ".semctx/config.json", config)
    git(root, "add", ".")
    git(root, "commit", "-qm", "original consumer")
    base = git(root, "rev-parse", "HEAD")
    src = root / "src/index.ts"
    write(src, src.read_text(encoding="utf-8").replace("Hello, ", "Welcome, "))
    git(root, "add", "src/index.ts")
    git(root, "commit", "-qm", "change greeting")
    head = git(root, "rev-parse", "HEAD")
    observations = []
    for label, executable in [("published", reference), ("integrated", cli)]:
        destination = sandbox / label
        destination.mkdir()
        observations.append(run(executable, root, env, base, head, destination, label == "integrated"))
        if label == "published":
            (root / ".semctx").rename(destination / "state")
            write(root / ".semctx/config.json", config)
    row = compare("consumer", "src/index.ts", base, head, *observations)
    require(row["match"] and row["candidate"]["verdict"] == "BLOCK", "consumer report changed")
    nodes = observations[1]["observed"]["analysis"]["graph"]["nodes"]
    require(any(n["id"] == "doc:README.md" for n in nodes), "the README was dropped")
    db = root / ".semctx/semctx.db"
    saved = digest(db)
    readme = root / "README.md"
    write(readme, "---\ncapabilities: [greeting]\n---\n# Greeting\n")
    failure = command(cli, root, env, "index", "--json")
    require(failure.returncode == 1 and b"unsupported native document relations" in failure.stderr
            and digest(db) == saved, "unsupported document relation was silently dropped")
    return row


def check_booking(reference, cli, sandbox, env):
    root = sandbox / "booking"
    example = ROOT / "examples/sample-typescript-repo"
    for path in git(example, "ls-files").splitlines():
        write(root / path, (example / path).read_text(encoding="utf-8"))
    git(root, "init", "-q")
    write(root / ".git/info/exclude", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    write(root / ".semctx/config.json", config)
    git(root, "add", ".")
    git(root, "commit", "-qm", "booking example")
    base = git(root, "rev-parse", "HEAD")
    path = "src/domain/capacity.ts"
    src = root / path
    write(src, src.read_text(encoding="utf-8").replace("sum + r.seats", "sum + 1"))
    git(root, "add", path)
    git(root, "commit", "-qm", "count reservations instead of seats")
    head = git(root, "rev-parse", "HEAD")
    # Keep every file on disk. Check the original scope separately.
    full = command(cli, root, env, "index", "--json")
    require(full.returncode == 1 and b"unsupported native subject: migrations/" in full.stderr
            and not (root / ".semctx/semctx.db").exists(), "unexpected full booking result")
    config.update(version=2, selectionMode="globs-v1", languages={"typescript": "on"}, include=["**/*.ts"])
    write(root / ".semctx/config.json", config)
    observations = []
    for label, executable in [("booking-public", reference), ("booking-native", cli)]:
        destination = sandbox / label
        destination.mkdir()
        observations.append(run(executable, root, env, base, head, destination, label == "booking-native"))
        if label == "booking-public":
            (root / ".semctx").rename(destination / "state")
            write(root / ".semctx/config.json", config)
    row = compare("booking-typescript", path, base, head, *observations)
    print("booking-typescript", row["match"], row["candidate"]["verdict"], flush=True)
    require(row["match"], "booking reports differ")
    def declarations(label):
        extract = json.loads((sandbox / label / "extract.stdout").read_bytes())
        return sorted((fact["evidence"][0]["filePath"], fact["metadata"]["statement"])
                      for batch in extract["sidecar"]["factBatches"] for fact in batch["facts"]
                      if fact.get("id") == "inv:confirmed-never-exceeds-capacity")
    original, native = declarations("booking-public"), declarations("booking-native")
    require(original == native and len(native) == 2 and native[0][1] != native[1][1],
            "distinct local booking statements were lost")
    return row


def main():
    report, output, compiled, reference = measure()
    verify_comparison(report, output)
    with tempfile.TemporaryDirectory(dir=output) as temp:
        sandbox = Path(temp)
        cli = stage(sandbox / "test", compiled, compiled)
        require(all(digest(cli.parent / k) == v for k, v in report["candidateArtifacts"].items()),
                "the application or compiler changed between checks")
        env = environment(sandbox)
        consumer = check_consumer(reference, cli, sandbox, env)
        write(output / "consumer.json", consumer)
        booking = check_booking(reference, cli, sandbox, env)
        write(output / "booking.json", booking)
        for version, extension in [(1, "ts"), (2, "ts"), (2, "js")]:
            root = check_edits(cli, sandbox / f"{version}-{extension}", env, version, extension)
        reject_changed_assets(cli, root, env)
        cfg = json.loads((root / ".semctx/config.json").read_bytes())
        cfg.update(selectionMode="qualified-static-v1", analysisProfile="public-monorepo-static-v1")
        write(root / ".semctx/config.json", cfg)
        db = root / ".semctx/semctx.db"
        saved = digest(db)
        refusal = command(cli, root, env, "index", "--json")
        require(refusal.returncode == 1 and b"qualified analysis is unavailable" in refusal.stderr
                and digest(db) == saved, "private compiler must not publish qualified indexes")
    write(output / "ordinary-contract.json", {
        "source": report["source"], "dirty": report["dirty"], "ordinaryContract": "passed",
        "historicalDifferences": [r["case"] for r in report["cases"] if not r["match"]],
        "consumer": consumer["match"],
        "bookingTypescript": booking["match"], "bookingFull": "unsupported",
        "qualified": False, "rolloutAuthorized": False,
    })
    print("Ordinary contract checks passed. Historical syntax difference retained.")


if __name__ == "__main__":
    main()
