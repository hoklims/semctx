"""Test the private ordinary contract separately from historical equality.

Run the frozen reference and candidate on every case. The one approved
difference is a syntax error where the old CLI creates an index and reports
PASS. Do not change the historical comparator's match field or exit status.
"""

import json
import sqlite3
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path

from check_mixed_regressions import run_cases
from check_mixed_tasks import run_task_cases
from compare_native import CASES, ROOT, SUFFIX, checker_hashes, compare, digest, environment, git, measure, run, stage, write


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
    if version == 2:
        partial = command(cli, root, env, "index", "--allow-partial", "--json")
        require(partial.returncode == 1 and b"new or explicitly partial store" in partial.stderr
                and digest(db) == saved, "partial mode replaced a complete index")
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


def check_sql_v1_edit(reference, cli, sandbox, env):
    """Observe the same worktree with each CLI's own unrecorded SQL index."""
    root = sandbox / "sql-edit"
    root.mkdir()
    git(root, "init", "-q")
    write(root / ".gitignore", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    source = root / "001.sql"
    migration = "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n"
    write(source, migration)
    git(root, "add", ".")
    git(root, "commit", "-qm", "Initial migration")
    workspace = root / ".semctx"
    db = workspace / "semctx.db"
    for phase in ("initial", "edited", "reindexed"):
        stale = phase == "edited"
        if stale:
            write(source, migration + "-- source edit\n")
        elif phase == "reindexed":
            git(root, "add", "001.sql")
            git(root, "commit", "-qm", "Change migration")
        reasons = ["ANALYSIS_INPUT_MISMATCH", "WORKING_DIFF_MISMATCH"] if stale else []
        inputs = []
        for label, exe in (("published", reference), ("integrated", cli)):
            state = sandbox / ("sql-" + label)
            if phase == "initial":
                write(workspace / "config.json", config)
            else:
                state.rename(workspace)
            if not stale:
                indexed = command(exe, root, env, "index", "--json")
                require(indexed.returncode == 0 and json.loads(indexed.stdout)["indexed"], label + " SQL index failed")
            saved = digest(db)
            result = command(exe, root, env, "status", "--json")
            require(result.returncode == (3 if stale else 0), label + " SQL status failed at " + phase)
            report = json.loads(result.stdout)
            require(report["verdict"] == ("STALE" if stale else "FRESH") and report["reasons"] == reasons
                    and report["canRunHighRiskControl"] is (not stale), label + " SQL freshness mismatch")
            seal = report["freshnessSeal"]
            inputs.append([seal[k] for k in ("headAtCapture", "indexedHeadCommit", "analysisInputHash",
                                             "indexedAnalysisInputHash", "workingDiffHash", "indexedWorkingDiffHash")])
            if label == "integrated":
                trace = command(cli, root, env, "control", "trace", "repo:mig:001.sql", "--json")
                require(trace.returncode == result.returncode, "SQL trace disagrees with status")
                body = json.loads(trace.stdout)
                if stale:
                    require(b"CONTROL_INPUTS_UNSAFE" in trace.stderr
                            and body == {"verdict": "STALE", "reasons": reasons}, "unsafe SQL trace after edit")
                else:
                    require(body["terminalStatus"] == "empty" and body["reasonCode"] == "MAPPING_MISSING"
                            and body["freshnessSeal"]["analysisInputHash"] == seal["analysisInputHash"]
                            and not body["paths"] and not body["proofs"], "unexpected SQL trace")
            require(digest(db) == saved, label + " SQL observation changed the index")
            workspace.rename(state)
        require(inputs[0] == inputs[1], "the two SQL observations differ at " + phase)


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
    readme = root / "README.md"
    write(readme, "---\ncapabilities: [greeting]\n---\n# Greeting\n")
    linked = command(cli, root, env, "index", "--json")
    require(linked.returncode == 0 and json.loads(linked.stdout)["edges"] > observations[1]["index"]["report"]["edges"],
            "a documented capability did not produce its edge")
    saved = digest(db)
    write(readme, "---\ncapabilities: [Greeting]\n---\n# Greeting\n")
    failure = command(cli, root, env, "index", "--json")
    require(failure.returncode == 1 and b"FACT_ID_CONFLICT" in failure.stderr
            and digest(db) == saved, "conflicting document identity replaced the index")
    return row


def booking_tasks(cli, root, env):
    index = command(cli, root, env, "index", "--json")
    require(index.returncode == 0 and json.loads(index.stdout)["indexed"], "initial full booking index failed")
    results = []
    for case in json.loads((root / "semctx-bench.json").read_bytes())["cases"]:
        frame = command(cli, root, env, "task", "create", "--text", case["task"], "--mode", case["mode"], "--json")
        require(frame.returncode == 0, "native task creation failed " + frame.stderr.decode()[:160])
        task_id = json.loads(frame.stdout)["id"]
        packs = []
        for _ in range(2):
            prepared = command(cli, root, env, "context", "prepare", task_id, "--json")
            require(prepared.returncode == 0, "native context preparation failed " + prepared.stderr.decode()[:160])
            pack = json.loads(prepared.stdout)
            require(pack["taskFrame"]["id"] == task_id, "stale task frame")
            del pack["generatedAt"]
            packs.append(pack)
        expected = case["expect"]
        require(not expected["mustBeDeterministic"] or packs[0] == packs[1], "nondeterministic context")
        pack = packs[0]
        reads = [r["path"] for r in pack["recommendedReads"]]
        tests = [t["filePath"] for t in pack["relevantTests"]]
        statuses = [c["verificationStatus"] for c in pack["authoritativeClaims"] + pack["hardConstraints"]]
        require(set(expected["requiredReads"]) <= set(reads), "missing required read")
        require(set(expected["forbiddenReads"]).isdisjoint(reads), "decoy or outdated document recommended")
        require(set(expected["forbiddenAuthoritativeStatuses"]).isdisjoint(statuses), "disputed authority")
        require(set(expected.get("requiredTests", [])) <= set(tests), "missing test")
        impact = expected.get("requiredImpactPathContains", [])
        require(not impact or any(all(name in route["description"] for name in impact)
                                  for route in pack["impactPaths"]), "missing call chain")
        require(all(fragment in json.dumps(pack["contradictions"]).lower()
                    for fragment in expected.get("requiredContradictions", [])), "missing contradiction")
        ids = {ev["id"] for ev in pack["evidence"]}
        require(all(r["evidenceIds"] and set(r["evidenceIds"]) <= ids for r in pack["recommendedReads"]),
                "read without evidence")
        results.append({"case": case["id"], "reads": reads, "tests": tests,
                        "calls": [p["description"] for p in pack["impactPaths"]],
                        "contradictions": [c["id"] for c in pack["contradictions"]],
                        "stableIgnoringGenerationTime": True})
    return results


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
    scenarios = booking_tasks(cli, root, env)
    alternate = command(cli, root, env, "task", "create", "--text",
                        "Fix overbooking when reservations are confirmed concurrently", "--mode", "bugfix", "--json")
    require(alternate.returncode == 0, "alternate booking task failed")
    alternate_pack = command(cli, root, env, "context", "prepare", json.loads(alternate.stdout)["id"], "--json")
    require(alternate_pack.returncode == 0 and any(
        "handleConfirmReservation" in p["description"] and "remainingCapacity" in p["description"]
        for p in json.loads(alternate_pack.stdout)["impactPaths"]), "the direct caller was lost")
    original = root / "src/domain/capacity.ts"
    clean = original.read_bytes()
    try:
        original.write_bytes(clean + b"\n// stale input\n")
        stale = command(cli, root, env, "task", "create", "--text", "Audit capacity accounting", "--json")
        require(stale.returncode != 0 and not stale.stdout, "task creation consumed a stale mixed graph")
    finally:
        original.write_bytes(clean)
    (root / ".semctx").rename(sandbox / "booking-tasks")
    write(root / ".semctx/config.json", config)
    path = "src/domain/capacity.ts"
    src = root / path
    write(src, src.read_text(encoding="utf-8").replace("sum + r.seats", "sum + 1"))
    git(root, "add", path)
    git(root, "commit", "-qm", "count reservations instead of seats")
    head = git(root, "rev-parse", "HEAD")
    full = []
    for label, executable in [("full-public", reference), ("full-native", cli)]:
        destination = sandbox / label
        destination.mkdir()
        full.append(run(executable, root, env, base, head, destination, label == "full-native"))
        (root / ".semctx").rename(destination / "state")
        write(root / ".semctx/config.json", config)
    complete = compare("booking-full", path, base, head, *full)
    require(complete["match"] and complete["candidate"]["verdict"] == "WARN", "full project differs")
    graph = full[1]["observed"]["analysis"]["graph"]
    require(len(graph["nodes"]) == 37 and len(graph["edges"]) == 81, "unexpected full booking facts")
    invariant = next(n for n in graph["nodes"] if n["id"] == "inv:confirmed-never-exceeds-capacity")
    require(len(invariant["evidence"]) == 5 and "statement-divergent" in invariant["tags"]
            and "statement" not in invariant["metadata"], "disagreement lost during composition")
    require(any(e["kind"] == "contradicts" for e in graph["edges"]), "missing contradictory document")
    require(any(n["kind"] == "migration" and n["metadata"]["tables"] == "slots,reservations"
                for n in graph["nodes"]), "missing migration tables")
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
    return row, complete, scenarios


def check_partial(cli, sandbox, env):
    root = sandbox / "partial"
    root.mkdir()
    git(root, "init", "-q")
    write(root / ".git/info/exclude", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    config.update(version=2, selectionMode="globs-v1", include=["**/*.{ts,md,py,sql}"],
                  languages={"typescript": "on", "markdown": "on", "python": "on", "sql": "on"})
    write(root / ".semctx/config.json", config)
    write(root / "package.json", {"private": True, "name": "sample", "workspaces": ["packages/*"]})
    write(root / "packages/a/package.json", {"name": "lib"})
    write(root / "packages/a/src/value.ts", "export function value(){return 1;}\n")
    write(root / "fixture.ts", "export function broken( {\n")
    write(root / "ambient.d.ts", "declare const exists: boolean;\n")
    write(root / "broken.d.ts", "export interface Missing { label: ; }\n")
    write(root / "helper.py", "import sys as s\ns.path.insert(0, 'src')\ndef value():\n    return 1\n")
    write(root / "README.md", "# Partial example\n")
    write(root / "migrations/initial.sql", "CREATE TABLE slots (id TEXT);\n")
    git(root, "add", ".")
    git(root, "commit", "-qm", "partial example")
    db = root / ".semctx/semctx.db"
    refusal = command(cli, root, env, "index", "--json")
    require(refusal.returncode == 1 and not db.exists(), "an incomplete scope was silently admitted")
    outcome = command(cli, root, env, "index", "--allow-partial", "--json")
    require(outcome.returncode == 0, "partial indexing failed " + outcome.stderr.decode()[:250])
    summary = json.loads(outcome.stdout)
    require(summary["partial"] and summary["canRunHighRiskControl"] is False
            and summary["freshnessSeal"] is None and summary["coverage"]["analyzed"] == 5
            and summary["coverage"]["failed"] == 2 and summary["coverage"]["unsupported"] == 0,
            "partial result did not preserve the source inventory")
    with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
        sidecar = json.loads(conn.execute(
            "select value from meta where key='plane_a_index_snapshot_v1'").fetchone()[0])["sidecar"]
        outlines = sidecar["declarationOutlines"]
        require(list(outlines) == ["ambient.d.ts"]
                and outlines["ambient.d.ts"]["digest"] == "sha256:" + digest(root / "ambient.d.ts")
                and outlines["ambient.d.ts"]["statements"][0]["names"] == ["exists"],
                "declaration names or source identity missing")
        for path in ["broken.d.ts", "fixture.ts"]:
            require(any(e["subject"] == "typescript:" + path and e["outcome"] == "failed"
                        and any(r.startswith("SOURCE_PARSE_ERROR:") for r in e["reasons"])
                        for e in summary["limitations"]), "syntax error omitted")
        for key in ("capabilityProfiles", "producerResults", "factBatches"):
            require(all(e["scope"]["selectedPaths"] not in (["fixture.ts"], ["broken.d.ts"])
                        for e in sidecar[key]), "navigation failure published a completed observation in " + key)
        profiles = [p for p in sidecar["capabilityProfiles"] if p["scope"]["selectedPaths"] == ["ambient.d.ts"]]
        require(profiles and all(p["negativeEvidenceEligible"] is False
                and p["completenessClaim"] == "partial" for p in profiles), "declaration overclaim")
    saved = digest(db)
    status = command(cli, root, env, "status", "--json")
    require(status.returncode == 3 and not json.loads(status.stdout)["canRunHighRiskControl"],
            "partial status authorized high-risk use")
    health = command(cli, root, env, "index-health", "--json")
    require(health.returncode == 3 and json.loads(health.stdout)["coverage"] == summary["coverage"],
            "partial index health must preserve counts and remain insufficient")
    report = json.loads(health.stdout)
    require(any(c["language"] == "python" and any(reason.startswith("sys-path-mutation:")
                for reason in c["analysisReasons"]) for c in report["candidates"]),
            "Python runtime limitation lost")
    require(any(e["to"] == "workspace:packages/a" and e["from"] == "mod:packages/a/src/value.ts"
                for e in report["workspace"]["edges"]), "nearest workspace was not bound")
    verify = command(cli, root, env, "verify", "diff", "--format", "json")
    require(verify.returncode == 3 and json.loads(verify.stdout)["verdict"] == "BLOCK",
            "partial observations certified verification")
    record = command(cli, root, env, "index", "--allow-partial", "--record", "--json")
    require(record.returncode and digest(db) == saved, "partial mode wrote verification evidence")
    return summary["coverage"]


def check_mixed_navigation(cli, root, env):
    root.mkdir()
    git(root, "init", "-q")
    write(root / ".git/info/exclude", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    config.update(version=2, selectionMode="globs-v1", include=["**/*.{ts,mjs,rs,py}"], exclude=[],
                  languages={"typescript": "on", "javascript": "on", "rust": "on", "python": "on"})
    write(root / ".semctx/config.json", config)
    write(root / "src/value.ts", "export function value() { return 1; }\n")
    write(root / "src/index.ts", "export {value} from './value';\n")
    write(root / "test/check.test.ts", "import {value} from '../src/index';\nvalue();\n")
    write(root / "extra.mjs", "export const valid = true;\n")
    write(root / "bad/tsconfig.json", {"extends": "./absent.json"})
    write(root / "bad/helper.ts", "export const other = 1;\n")
    write(root / "lib/pyproject.toml", '[project]\nname = "tool"\n')
    write(root / "lib/source.py", "from inputs import *\n")
    write(root / "crate/Cargo.toml", '[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n')
    write(root / "crate/src/lib.rs", "pub mod child;\npub struct Item;\nimpl Item {}\nimpl Item {}\n")
    write(root / "crate/src/child.rs", "pub struct Child;\n#[cfg(test)]\nmod tests { pub struct Hidden; }\n")
    write(root / "crate/orphan.rs", "pub struct Detached;\n")
    git(root, "add", ".")
    git(root, "commit", "-qm", "mixed navigation")
    outcome = command(cli, root, env, "index", "--allow-partial", "--json")
    require(outcome.returncode == 0, "mixed navigation failed " + outcome.stderr.decode()[:250])
    summary = json.loads(outcome.stdout)
    require(summary["partial"] and summary["canRunHighRiskControl"] is False, "mixed control overclaim")
    database = root / ".semctx/semctx.db"
    with closing(sqlite3.connect(database.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
        nodes = {k: (exported, json.loads(refs)) for k, exported, refs in
                 conn.execute("select id, exported, evidence from nodes")}
        edges = set(conn.execute("select kind, from_id, to_id from edges"))
        plane = json.loads(conn.execute("select value from meta where key='plane_a_index_snapshot_v1'").fetchone()[0])
    require(("imports", "mod:src/index.ts", "mod:src/value.ts") in edges, "re-export lost")
    require(("covers", "test:test/check.test.ts", "sym:function:src/value.ts:value") in edges,
            "test through re-export lost")
    require(("imports", "mod:crate/src/lib.rs", "mod:crate/src/child.rs") in edges, "Cargo module lost")
    require(nodes["sym:type:crate/src/child.rs:Child"][0] == 1
            and nodes["sym:type:crate/src/child.rs:tests.Hidden"][0] == 0
            and nodes["sym:type:crate/orphan.rs:Detached"][0] == 0, "unproven Rust export")
    require(len(nodes["sym:symbol:crate/src/lib.rs:impl Item"][1]) == 2, "split impl evidence lost")
    require({n["identity"] for n in plane["workspace"]["nodes"]} == {"tool", "sample"}, "TOML packages lost")
    limits = {r["subject"]: r for r in summary["limitations"]}
    require(limits["typescript:bad/helper.ts"]["outcome"] == "failed"
            and any(s.startswith("SOURCE_CONFIGURATION_INVALID:") for s in limits["typescript:bad/helper.ts"]["reasons"]),
            "unavailable inherited configuration was hidden")
    require(any(s.startswith("star-import:") for s in limits["python:lib/source.py"]["reasons"]),
            "Python wildcard was treated as a complete binding")


def check_ordinary_mixed(cli, root, env):
    """Rebuild the navigation fixture in ordinary mode and challenge the new seal."""
    write(root / "crate/src/conditional.rs", "pub struct Outside;\n")
    write(root / "extra.mjs", "import {value} from './src/value';\nexport const valid = value();\n")
    write(root / "crate/tests/ui/broken.rs", "pub fn broken( {\n")
    write(root / "crate/src/child.rs",
          "// café 😀\npub struct Child;\n#[cfg(feature=\"off\")]\npub struct Conditional;\n")
    write(root / "server/tsconfig.json", {"compilerOptions": {"module": "NodeNext", "moduleResolution": "NodeNext"}})
    write(root / "server/entry.ts", "import {value} from '../src/value.js';\nexport const result = value();\n")
    git(root, "add", ".")
    git(root, "commit", "-qm", "ordinary inventory")
    db = root / ".semctx/semctx.db"

    def run(*args, expected=0):
        proc = command(cli, root, env, *args)
        require(proc.returncode == expected, str(args) + ": " + proc.stderr.decode("utf8", "replace")[:200])
        return json.loads(proc.stdout)

    indexed = run("index", "--json")
    require(indexed["indexed"] and indexed["freshnessSeal"] and not indexed.get("partial"),
            "ordinary capture accidentally used the partial path")
    saved = digest(db)
    with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
        meta = dict(conn.execute("select key, value from meta"))
        require("control_index_snapshot_v1" in meta and "native_partial_index_v1" not in meta,
                "partial store marker or missing control snapshot")
        plane = json.loads(meta["plane_a_index_snapshot_v1"])
        ledger = {e["candidateIdentity"]: e for e in plane["sidecar"]["discoveryLedger"]}
        require(plane["sidecar"]["ordinaryMixed"] and not plane["sidecar"].get("partial")
                and not any(p["negativeEvidenceEligible"] for p in plane["sidecar"]["capabilityProfiles"]),
                "ordinary mixed mode asserted negative evidence")
        require(ledger["rust:crate/tests/ui/broken.rs"]["analysisOutcome"] == "failed"
                and ledger["rust:crate/orphan.rs"]["analysisOutcome"] == "unsupported",
                "failed Rust parse or unproven Cargo membership lost")
        require(ledger["typescript:bad/helper.ts"]["analysisOutcome"] == "failed",
                "missing inherited configuration became a success")
        require("NODE_NEXT_STRUCTURAL_EDGES_MATCHED" in ledger["typescript:server/entry.ts"]["analysisReasons"],
                "configured NodeNext import comparison missing")
        module = json.loads(conn.execute("select metadata from nodes where file_path='extra.mjs' and kind='module'").fetchone()[0])
        require([item["name"] for item in json.loads(module["staticExports"])] == ["valid"]
                and json.loads(module["staticModuleLinks"]) == [{"specifier": "./src/value", "resolution": "resolved"}],
                "ordinary JavaScript exports or links missing")
        nodes = {k: json.loads(m) for k, m in conn.execute("select id, metadata from nodes")}
        require("sym:type:crate/src/child.rs:Conditional" not in nodes
                and "mod:crate/orphan.rs" not in nodes and "mod:crate/tests/ui/broken.rs" not in nodes,
                "ordinary Rust graph contains inactive or unowned facts")
        child = nodes["sym:type:crate/src/child.rs:Child"]
        require(child["startByte"] == len("// café 😀\n".encode()), "non-ASCII source coordinates lost")
    require(run("status", "--json")["verdict"] == "FRESH", "current bytes did not reproduce")
    health = run("index-health", "--json", expected=3)
    require(health["binding"]["status"] == "valid" and health["coverage"]["status"] == "insufficient"
            and all(health["coverage"][k] == v for k, v in indexed["sourceOutcomes"].items()),
            "health and publication disagree")
    require(run("verify", "diff", "--format", "json")["verdict"] == "PASS", "empty diff changed")
    for args in [("index", "--allow-partial", "--json"), ("index", "--record", "--json"),
                 ("verify", "diff", "--record", "--format", "json")]:
        result = command(cli, root, env, *args)
        require(result.returncode and not (root / ".semctx/verification-state.json").exists()
                and digest(db) == saved, "could record an incomplete inventory or replace an ordinary index")
    write(root / "bad/absent.json", {"compilerOptions": {"target": "ES2022"}})
    changed = command(cli, root, env, "status", "--json")
    require(json.loads(changed.stdout)["verdict"] != "FRESH" and digest(db) == saved,
            "new configuration dependency did not withdraw freshness")
    write(root / "src/value.ts", "export function broken( {\n")
    refusal = command(cli, root, env, "index", "--json")
    require(refusal.returncode == 1 and b"SOURCE_PARSE_ERROR:" in refusal.stderr and digest(db) == saved,
            "malformed mixed TypeScript replaced a valid index")


def check_windows_checkout(cli, root, env, version):
    root.mkdir()
    git(root, "init", "-q")
    git(root, "config", "--local", "core.autocrlf", "true")
    write(root / ".git/info/exclude", ".semctx/\n")
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    if version == 2:
        config.update(version=2, selectionMode="globs-v1", include=["**/*.ts"], exclude=[],
                      languages={"typescript": "on"})
    write(root / ".semctx/config.json", config)
    source = root / "value.ts"
    for i in [1, 2]:
        write(source, f"export function value() {{ return {i}; }}\n")
        git(root, "add", "value.ts")
        git(root, "commit", "-qm", "source")
    base, head = git(root, "rev-parse", "HEAD^"), git(root, "rev-parse", "HEAD")
    original = source.read_bytes().replace(b"\n", b"\r\n")
    source.write_bytes(original)
    require(git(root, "ls-files", "--eol", "value.ts").split()[:2] == ["i/lf", "w/crlf"],
            "checkout trial did not produce different line endings")

    def index():
        result = command(cli, root, env, "index", "--json")
        require(result.returncode == 0 and json.loads(result.stdout)["indexed"], "checkout indexing failed")

    def verify(expected):
        response = command(cli, root, env, "verify", "diff", "--base", base, "--head", head, "--format", "json")
        require(json.loads(response.stdout)["verdict"] == expected
                and response.returncode == (3 if expected == "BLOCK" else 0), f"checkout expected {expected}")

    index()
    before = json.loads(command(cli, root, env, "status", "--json").stdout)
    require(before["verdict"] == "DIRTY_KNOWN" and before["reasons"] == ["WORKING_TREE_DIRTY"], "hidden dirty state")
    verify("PASS" if version == 1 else "WARN")
    after = json.loads(command(cli, root, env, "status", "--json").stdout)
    require(before == after and source.read_bytes() == original, "range verification rewrote checkout or status")
    git(root, "config", "--local", "core.autocrlf", "false")
    verify("BLOCK")
    git(root, "config", "--local", "core.autocrlf", "true")
    extra = root / "untracked.txt"
    write(extra, "local edit\n")
    index()
    verify("BLOCK")
    extra.unlink()
    source.write_bytes(original.replace(b"return 2", b"return 3"))
    index()
    verify("BLOCK")
    git(root, "-c", "core.autocrlf=true", "add", "value.ts")
    index()
    verify("BLOCK")
    git(root, "commit", "-qm", "different revision")
    index()
    verify("BLOCK")


def run_mixed_suites(cli, sandbox, env):
    """Share only the read-only CLI bundle. Always join both groups before returning."""
    regressions = sandbox / "regressions"
    tasks = sandbox / "tasks"
    regressions.mkdir()
    tasks.mkdir()
    with ThreadPoolExecutor(max_workers=2) as pool:
        first = pool.submit(run_cases, cli, regressions, env.copy(), command, require)
        second = pool.submit(run_task_cases, cli, tasks, env.copy(), command, require)
    return first.result(), second.result()


def main():
    modules = ("check_ordinary.py", "check_mixed_regressions.py", "check_mixed_tasks.py")
    producers = checker_hashes(*modules)
    expectations = ROOT / "examples/sample-typescript-repo/semctx-bench.json"
    expected_hash = digest(expectations)
    report, output, compiled, reference = measure()
    verify_comparison(report, output)
    with tempfile.TemporaryDirectory(dir=output) as temp:
        sandbox = Path(temp)
        cli = stage(sandbox / "test", compiled, compiled)
        require(all(digest(cli.parent / k) == v for k, v in report["candidateArtifacts"].items()),
                "the application or compiler changed between checks")
        env = environment(sandbox)
        # Keep all timed pairs serial. Run only the independent repositories
        # concurrently, before any of the later checks modify staged assets.
        regressions, tasks = run_mixed_suites(cli, sandbox, env)
        require(all(digest(cli.parent / k) == v for k, v in report["candidateArtifacts"].items()),
                "the application or compiler changed during the mixed suites")
        check_sql_v1_edit(reference, cli, sandbox, env)
        consumer = check_consumer(reference, cli, sandbox, env)
        write(output / "consumer.json", consumer)
        booking, complete, scenarios = check_booking(reference, cli, sandbox, env)
        write(output / "booking-tasks.json", scenarios)
        write(output / "booking.json", booking)
        write(output / "booking-full.json", complete)
        write(output / "partial.json", check_partial(cli, sandbox, env))
        check_mixed_navigation(cli, sandbox / "mixed-navigation", env)
        check_ordinary_mixed(cli, sandbox / "mixed-navigation", env)
        if SUFFIX == ".exe":
            for version in [1, 2]:
                check_windows_checkout(cli, sandbox / f"checkout-v{version}", env, version)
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
    # Bind the actual completed cases and the observations consumed by the
    # usage report. Never create a success receipt on a partial test run.
    observations = ("comparison.json", "consumer.json", "booking.json", "booking-full.json",
                    "booking-tasks.json", "partial.json")
    require(producers == checker_hashes(*modules) and expected_hash == digest(expectations),
            "test sources changed during comparison")
    write(output / "ordinary-contract.json", {
        "source": report["source"], "dirty": report["dirty"], "ordinaryContract": "passed",
        "producers": producers,
        "completed": {"regressions": regressions, "tasks": tasks},
        "observations": {name: digest(output / name) for name in observations},
        "bookingExpectations": expected_hash,
        "historicalDifferences": [r["case"] for r in report["cases"] if not r["match"]],
        "consumer": consumer["match"],
        "bookingTypescript": booking["match"], "bookingFull": complete["match"],
        "qualified": False, "rolloutAuthorized": False,
    })
    print("Ordinary contract checks passed. Historical syntax difference retained.")


if __name__ == "__main__":
    main()
