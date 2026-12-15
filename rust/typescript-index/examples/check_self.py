"""Compare the two real databases on a disposable clone, retaining every difference."""

import argparse
import ast
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

from compare_native import ROOT, SUFFIX, checker_hashes, digest, environment, git, stage, write
from check_ordinary import require


def read_store(path):
    records = {}
    # A connection's own context manager ends the transaction but leaves
    # the handle open. Windows requires the handle closed before the move.
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        require(db.execute("pragma integrity_check").fetchall() == [("ok",)], "SQLite integrity")
        for table in ("nodes", "edges", "evidence", "claims"):
            rows = {}
            cursor = db.execute(f"select * from {table} order by id")
            encoded = {"evidence", "metadata", "tags", "subject_node_ids", "evidence_ids"}
            for row in cursor:
                cells = [json.loads(c) if field[0] in encoded else c
                         for field, c in zip(cursor.description, row, strict=True)]
                rows[row[0]] = hashlib.sha256(json.dumps(cells, sort_keys=True).encode()).hexdigest()
            records[table] = rows
        meta = dict(db.execute("select key, value from meta"))
    plane = json.loads(meta["plane_a_index_snapshot_v1"])
    records["graph"] = plane["repositoryGraphHash"]
    records["control"] = "control_index_snapshot_v1" in meta
    records["workspace"] = plane["workspace"]
    records["ledger"] = {entry["candidateIdentity"]: {k: entry[k] for k in (
        "selectionDecision", "analysisOutcome", "selectionReasons", "analysisReasons")}
        for entry in plane["sidecar"]["discoveryLedger"]}
    records["references"] = json.loads(meta["plane_a_unresolved_reference_index_v1"])["references"]
    records["outlines"] = plane["sidecar"].get("declarationOutlines", {})
    records["rustProfiles"] = [p for p in plane["sidecar"]["capabilityProfiles"]
                               if p["scope"]["language"] == "rust"]
    return records


def compare_stores(before, after):
    result = {}
    for table in ("nodes", "edges", "evidence", "claims", "ledger"):
        left = before[table]
        right = after[table]
        result[table] = {
            "reference": len(left), "native": len(right),
            "missing": sorted(left.keys() - right.keys()),
            "extra": sorted(right.keys() - left.keys()),
            "changed": sorted(k for k in left.keys() & right.keys() if left[k] != right[k]),
        }
    for key in ("workspace", "graph", "references"):
        result[key] = before[key] == after[key]
    result["ledgerDifferences"] = [{"id": k, "reference": before["ledger"][k], "native": after["ledger"][k]}
                                   for k in result["ledger"]["changed"]]
    return result


def launch(binary, root, env, *args):
    start = time.monotonic()
    p = subprocess.run([binary, *args], cwd=root, env=env, stdin=subprocess.DEVNULL,
                       capture_output=True, timeout=360)
    print(binary.parent.name, args[0], p.returncode, round(time.monotonic() - start, 2), flush=True)
    require(p.stdout.strip(), p.stderr.decode("utf-8", "replace")[:320])
    return p.returncode, json.loads(p.stdout), round(time.monotonic() - start, 3)


def exercise(root, output, reference, native, env, sha):
    producers = checker_hashes("check_self.py", "check_ordinary.py", "check_mixed_tasks.py",
                               "check_mixed_regressions.py")
    require(git(root, "rev-parse", "HEAD") == sha and not git(root, "status", "--porcelain"),
            "wrong or dirty checkout")
    db = root / ".semctx/semctx.db"
    require(not db.exists(), "an existing database would contaminate the comparison")
    tracked = git(root, "ls-files").splitlines()
    report = {"revision": sha, "tracked": len(tracked), "configuration": digest(root / ".semctx/config.json"),
              "reference": digest(reference), "candidate": digest(native),
              "compiler": digest(native.with_name("semctx-r0-probe" + SUFFIX))}
    code, summary, duration = launch(reference, root, env, "index", "--json", "--workers", "1")
    require(code == 0 and summary.get("indexed"), "published indexing failed")
    published = read_store(db)
    report["referenceSeconds"] = duration
    require(published["control"], "missing reference control snapshot")
    baseline = root.parent / "published-store"
    baseline.mkdir()
    for path in db.parent.glob("semctx.db*"):
        path.rename(baseline / path.name)
    require(not git(root, "status", "--porcelain"), "reference changed the checkout")
    code, summary, duration = launch(native, root, env, "index", "--allow-partial", "--workers", "1", "--json")
    require(code == 0 and summary["indexed"] and summary["partial"]
            and summary["canRunHighRiskControl"] is False and summary["freshnessSeal"] is None,
            "partial indexing did not disclose its limits")
    candidate = read_store(db)
    require(not candidate["control"], "partial index produced a control snapshot")
    report.update(nativeSeconds=duration, coverage=summary["coverage"], limits=summary["limitations"],
                  differences=compare_stores(published, candidate), graphHash=candidate["graph"],
                  referenceGraphHash=published["graph"], workspaceDiagnostics=summary["workspaceDiagnostics"])
    write(output / "self.json", report)
    print("differences", {k: (len(v["missing"]), len(v["extra"]), len(v["changed"])) if isinstance(v, dict)
                          else v for k, v in report["differences"].items() if k != "ledgerDifferences"}, flush=True)
    saved = digest(db)
    for name, args in [("status", ["status", "--json"]), ("health", ["index-health", "--json"]),
                       ("semantic", ["semantic", "check", "--json"]),
                       ("verify", ["verify", "diff", "--format", "json"])]:
        code, result, duration = launch(native, root, env, *args)
        report[name] = {"exit": code, "seconds": duration, "verdict": result.get("verdict"),
                        "reasons": result.get("reasons"), "coverage": result.get("coverage")}
        write(output / "self.json", report)
        if name == "status":
            require(code == 3 and result["verdict"] == "UNSEALED" and not result["canRunHighRiskControl"],
                    "partial status authorized high-risk use")
        if name == "health":
            require(code == 3 and result["coverage"] == summary["coverage"], "partial coverage changed")
        if name == "verify":
            require(code == 3 and result["verdict"] == "BLOCK", "partial verification did not block")
    require(digest(db) == saved and not git(root, "status", "--porcelain"), "read-only operation wrote state")
    report["unchanged"] = True
    report["admitted"] = False
    write(output / "self.json", report)
    differences = report["differences"]
    for key in ["nodes", "edges", "evidence", "claims"]:
        require(not any(differences[key][field] for field in ("missing", "extra", "changed")),
                f"stored {key} differ")
    require(differences["workspace"] and differences["graph"] and differences["references"],
            "workspace, graph or unresolved references differ")
    require(not differences["ledger"]["missing"] and not differences["ledger"]["extra"],
            "inventory changed")
    declarations = {p for p in tracked if p.endswith((".d.ts", ".d.mts", ".d.cts"))
                    and published["ledger"].get("typescript:" + p, {}).get("selectionDecision") == "selected"}
    require(declarations and declarations == set(candidate["outlines"]), "declaration inventory changed")
    checked = set()
    for item in differences["ledgerDifferences"]:
        left, right = item["reference"], item["native"]
        if item["id"].startswith("typescript:") and item["id"].removeprefix("typescript:") in declarations:
            path = item["id"].removeprefix("typescript:")
            outline = candidate["outlines"][path]
            require(left["analysisOutcome"] == "unsupported"
                    and left["analysisReasons"] == ["SOURCE_DECLARATION_FILE_UNSUPPORTED"]
                    and right["analysisOutcome"] == "analyzed"
                    and right["analysisReasons"] == ["DECLARATION_STRUCTURE_ONLY"]
                    and left["selectionDecision"] == right["selectionDecision"] == "selected"
                    and left["selectionReasons"] == right["selectionReasons"]
                    and outline["digest"] == "sha256:" + digest(root / path)
                    and isinstance(outline["statements"], list), "unbound declaration observation")
            checked.add(path)
            continue
        require(all(left[k] == right[k] for k in ("selectionDecision", "analysisOutcome", "selectionReasons")),
                "changed selection or outcome")
        removed = set(left["analysisReasons"]) - set(right["analysisReasons"])
        require(item["id"].startswith("python:") and removed
                and all(r.startswith("parse-error:") for r in removed)
                and not (set(right["analysisReasons"]) - set(left["analysisReasons"])),
                "unexpected diagnostic change")
        # Check the repository's Python grammar separately. Keep the
        # reference's diagnostics verbatim even if that grammar parses.
        path = item["id"].removeprefix("python:")
        require(path in tracked, "unexpected untracked parser difference")
        ast.parse((root / path).read_bytes(), filename=path, feature_version=(3, 12))
        item["python312Grammar"] = "parsed"
    require(checked == declarations, "missing declaration evidence")
    report["declarations"] = {
        "files": len(checked), "statements": sum(len(o["statements"]) for o in candidate["outlines"].values()),
        "names": sum(len(s["names"]) for o in candidate["outlines"].values() for s in o["statements"]),
    }
    require(report["declarations"]["names"] > 0, "empty declaration inventory")
    write(output / "self.json", report)
    print("Stored graph compared. Historical diagnostic differences:", len(differences["ledgerDifferences"]))
    exercise_rust(root, output, native, env, report, candidate, tracked)
    require(producers == checker_hashes("check_self.py", "check_ordinary.py", "check_mixed_tasks.py",
                                        "check_mixed_regressions.py"), "self checker changed during replay")
    report.update(producers=producers, cleanSource=True, completed=True)
    write(output / "self.json", report)


def exercise_rust(root, output, native, env, report, original, tracked):
    """Extend only the disposable clone. Keep the unmodified comparison and all previous rows."""
    config = root / ".semctx/config.json"
    cfg = json.loads(config.read_bytes())
    cfg["include"].append("**/*.rs")
    cfg["languages"]["rust"] = "on"
    write(config, cfg)
    git(root, "add", "--", ".semctx/config.json")
    git(root, "commit", "-qm", "Select Rust in the private navigation trial")
    require(not git(root, "status", "--porcelain"), "unclean extended selection")
    code, summary, duration = launch(native, root, env, "index", "--allow-partial", "--workers", "1", "--json")
    require(code == 0 and summary["indexed"] and summary["partial"]
            and summary["canRunHighRiskControl"] is False and summary["freshnessSeal"] is None,
            "mixed Rust indexing did not disclose its limits")
    database = root / ".semctx/semctx.db"
    current = read_store(database)
    require(not current["control"] and original["outlines"] == current["outlines"],
            "mixed capture changed declaration outlines or issued control evidence")
    for key in ["nodes", "edges", "claims", "evidence"]:
        require(original[key].items() <= current[key].items(), f"Rust extension displaced existing {key}")
    expected = {"rust:" + p for p in tracked if p.endswith(".rs")}
    rust = {k: v for k, v in current["ledger"].items()
            if k.startswith("rust:") and v["selectionDecision"] == "selected"}
    require(expected and expected == set(rust), "missing or extra Rust files")
    require(all(v["analysisOutcome"] in ("analyzed", "failed") and "RUST_STRUCTURE_ONLY" in v["analysisReasons"]
                for v in rust.values()), "unbounded Rust per-file result")
    failures = [k for k, v in rust.items() if v["analysisOutcome"] == "failed"]
    require(failures == ["rust:docs/research/rust-indexing/fixture/negative/malformed.rs"]
            and "parse-error:1" in rust[failures[0]]["analysisReasons"], "unexpected Rust parse results")
    require(all(current["ledger"][k] == v for k, v in original["ledger"].items() if k not in rust),
            "non-Rust selection changed")
    profiles = current["rustProfiles"]
    require(profiles and all(p["negativeEvidenceEligible"] is False and p["completenessClaim"] == "partial"
            and p["resolutionSemantics"] == "rust-structural-v1" for p in profiles), "Rust scope overclaim")
    symbols = sum(k.startswith("sym:") and k.split(":", 3)[2].endswith(".rs") for k in current["nodes"])
    require(symbols and all(any(prefix + k.removeprefix("rust:") in current["nodes"]
                                for prefix in ("mod:", "test:"))
                            for k, v in rust.items() if v["analysisOutcome"] == "analyzed"),
            "missing Rust source nodes")
    require("sym:function:rust/rust-extract/src/extractor.rs:extract_rust" in current["nodes"],
            "missing extract_rust declaration")
    saved = digest(database)
    for name, args in [("status", ["status", "--json"]), ("health", ["index-health", "--json"]),
                       ("verify", ["verify", "diff", "--format", "json"])]:
        rc, result, _ = launch(native, root, env, *args)
        require(rc == 3, "mixed result unexpectedly admitted")
        if name == "status":
            require(result["verdict"] == "UNSEALED" and not result["canRunHighRiskControl"], "mixed status")
        elif name == "health":
            require(result["coverage"] == summary["coverage"], "mixed health")
        else:
            require(result["verdict"] == "BLOCK", "mixed verification")
    require(saved == digest(database) and not git(root, "status", "--porcelain"), "mixed reads changed state")
    report["extendedRust"] = {"config": digest(config), "seconds": duration, "coverage": summary["coverage"],
                              "files": len(rust), "failures": failures, "symbols": symbols, "admitted": False,
                              "graph": current["graph"], "nodes": len(current["nodes"]), "edges": len(current["edges"]),
                              "originalRowsPreserved": True, "status": "UNSEALED", "verify": "BLOCK"}
    write(output / "self.json", report)
    print("Extended Rust selection", len(rust), "files", symbols, "symbols")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    output = args.output.resolve()
    require(not output.is_relative_to(ROOT), "store the results outside the checkout")
    output.mkdir(parents=True)
    sha = git(ROOT, "rev-parse", "HEAD")
    require(not git(ROOT, "status", "--porcelain"), "commit the candidate before measuring")
    with tempfile.TemporaryDirectory(prefix="sx-") as temp:
        sandbox = Path(temp).resolve()
        root = sandbox / "semctx"
        subprocess.run(["git", "-c", "core.autocrlf=false", "clone", "--no-hardlinks", "--no-checkout",
                        "--quiet", str(ROOT), str(root)], check=True, timeout=120)
        git(root, "checkout", "--detach", "-q", sha)
        native = stage(sandbox / "native", args.reference, args.candidate)
        exercise(root, output, args.reference.resolve(), native, environment(sandbox), sha)


if __name__ == "__main__":
    main()
