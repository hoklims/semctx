"""CLI regressions for the private mixed index. Exercise the binary under test."""

import json
import sqlite3
from contextlib import closing

from compare_native import ROOT, digest, git, write


def run_cases(cli, sandbox, env, command, require, cases=None):
    """Use one independent Git repository per scenario and preserve all refusals."""
    value = "export function value() { return 1; }\n"
    mixed = {"src/value.ts": value, "src/tool.py": "def answer():\n    return 42\n"}

    def setup(name, files, exclude=()):
        root = sandbox / name
        root.mkdir()
        git(root, "init", "-q")
        write(root / ".git/info/exclude", ".semctx/\n")
        config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
        config.update(version=2, selectionMode="globs-v1", include=["**/*.{ts,mts,cts,py,js,rs}"],
                      languages={"typescript": "on", "javascript": "on", "rust": "on", "python": "on"},
                      exclude=list(exclude))
        write(root / ".semctx/config.json", config)
        for path, contents in files.items():
            write(root / path, contents)
        git(root, "add", ".")
        git(root, "commit", "-qm", "base")
        return root

    def observe(root, *args, expected=0):
        proc = command(cli, root, env, *args)
        require(proc.returncode == expected, f"{root.name} {args} exit {proc.returncode}: {proc.stderr[:200]}")
        return json.loads(proc.stdout)

    def index(root, partial=False):
        report = observe(root, "index", *(["--allow-partial"] if partial else []), "--json")
        require(report["indexed"] and bool(report.get("partial")) == partial, f"{root.name} index mode")
        return root / ".semctx/semctx.db"

    def snapshot(db):
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            return json.loads(conn.execute("select value from meta where key='plane_a_index_snapshot_v1'").fetchone()[0])

    def history():
        root = setup("history", mixed)
        db = index(root)
        before = observe(root, "index-health", "--json", expected=2)
        saved = digest(db)
        write(root / "src/value.ts", value.replace("1", "2"))
        after = observe(root, "index-health", "--json", expected=3)
        require(before["binding"]["status"] == "valid" and before["coverage"]["analyzed"] == 2
                and after["binding"] == before["binding"] and after["candidates"] == before["candidates"]
                and after["freshness"]["verdict"] == "STALE" and after["coverage"]["status"] == "insufficient"
                and "CURRENT_STATE_STALE" in after["reasonSummary"] and "BINDING_INVALID" not in after["reasonSummary"]
                and not any(row["negativeEvidenceEligible"] for row in after["candidates"]), "historical binding lost")
        result = observe(root, "verify", "diff", "--format", "json", expected=3)
        require(result["verdict"] == "BLOCK" and digest(db) == saved, "stale history authorized a change")

    def dirty():
        root = setup("dirty", mixed)
        write(root / "src/value.ts", value.replace("1", "2"))
        index(root)
        health = observe(root, "index-health", "--json", expected=2)
        require(health["freshness"]["verdict"] == "DIRTY_KNOWN" and health["binding"]["status"] == "valid",
                "exact reindexed edit not reproduced")
        result = observe(root, "verify", "diff", "--format", "json")
        require(result["verdict"] == "WARN" and any(f["rule"] == "analysis_scope_incomplete"
                and f["severity"] == "warn" for f in result["findings"]), "missing negative coverage warning")
        write(root / "src/value.ts", value.replace("1", "3"))
        require(observe(root, "verify", "diff", "--format", "json", expected=3)["verdict"] == "BLOCK",
                "second edit reused the first one")

    def navigation():
        root = setup("navigation", {**mixed, "src/types.d.ts": "export declare const amount: number;\n"})
        db = index(root, partial=True)
        require(snapshot(db)["sidecar"]["declarationOutlines"], "navigation dropped declarations")
        for changed in (False, True):
            if changed:
                write(root / "src/value.ts", value.replace("1", "2"))
            health = observe(root, "index-health", "--json", expected=3)
            require(health["freshness"]["verdict"] == "UNSEALED" and health["binding"]["status"] == "absent"
                    and health["reasonSummary"] == ["BINDING_UNSEALED", "CURRENT_STATE_UNSEALED",
                                                   "NEGATIVE_COMPLETENESS_MISSING", "POLICY_DENIED"],
                    "navigation dropped freshness or changed reason order")

    def declarations():
        paths = {f"src/types.d.{ext}": "export declare const amount: number;\n" for ext in ("ts", "mts", "cts")}
        root = setup("declarations", {**mixed, **paths})
        db = index(root)
        saved = digest(db)
        health = observe(root, "index-health", "--json", expected=3)
        sidecar = snapshot(db)["sidecar"]
        unsupported = {c["path"] for c in health["candidates"] if c["analysisOutcome"] == "unsupported"
                       and c["analysisReasons"] == ["SOURCE_DECLARATION_FILE_UNSUPPORTED"]}
        require(unsupported == set(paths) and "declarationOutlines" not in sidecar
                and health["coverage"]["analyzed"] == 2, "ordinary declarations claimed analyzed")
        for key in ("capabilityProfiles", "producerResults", "factBatches"):
            require(all(not set(entry["scope"]["selectedPaths"]).intersection(paths) for entry in sidecar[key]),
                    "ordinary declaration facts escaped through " + key)
        for args in [("index", "--record", "--json"), ("verify", "diff", "--record", "--format", "json")]:
            result = command(cli, root, env, *args)
            require(result.returncode and b"incomplete ordinary sources" in result.stderr
                    and not (root / ".semctx/verification-state.json").exists() and digest(db) == saved,
                    "declaration-only scope recorded or replaced the index")
        write(root / "src/types.d.ts", "export declare const broken: ;\n")
        failure = command(cli, root, env, "index", "--json")
        require(failure.returncode and b"SOURCE_PARSE_ERROR" in failure.stderr and digest(db) == saved,
                "invalid declarations escaped syntax validation")

    def excluded():
        files = {"packages/app/package.json": {"name": "app"}, "packages/app/src/value.ts": value,
                 "excluded/dup/package.json": {"name": "app"}, "excluded/pyproject.toml": "[project]\nname='app'\n",
                 "excluded/Cargo.toml": "[package]\nname='app'\n"}
        root = setup("excluded", files, ["excluded/**"])
        plane = snapshot(index(root, partial=True))
        workspace = plane["workspace"]
        require([node["identity"] for node in workspace["nodes"]] == ["app"] and not workspace["diagnostics"],
                "excluded manifest revoked a visible workspace")
        health = observe(root, "index-health", "--json", expected=3)
        require({c["path"] for c in health["candidates"] if c["selectionDecision"] == "excluded"
                 and "EXCLUDE_MATCH" in c["selectionReasons"]} == {p for p in files if p.startswith("excluded/")},
                "the excluded inventory disappeared")

    def inline_rust():
        files = {"Cargo.toml": '[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n',
                 "src/lib.rs": "pub mod outer { pub mod inner; }\n", "src/outer/inner.rs": "pub fn value() {}\n",
                 "src/value.ts": value}
        for mode in (False, True):
            root = setup("inline-" + str(mode), files)
            db = index(root, partial=mode)
            with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
                nodes = dict(conn.execute("select id, exported from nodes"))
                imports = set(conn.execute("select from_id,to_id from edges where kind='imports'"))
            require(nodes.get("sym:function:src/outer/inner.rs:value") == 1
                    and ("mod:src/lib.rs", "mod:src/outer/inner.rs") in imports, "unresolved inline Rust module")
            rows = snapshot(db)["sidecar"]["discoveryLedger"]
            require(any(e["scope"]["selectedPaths"] == ["src/outer/inner.rs"] and e["analysisOutcome"] == "analyzed"
                        for e in rows), "inline Rust member was not analyzed")

    for case in (history, dirty, navigation, declarations, excluded, inline_rust):
        if cases is None or case.__name__ in cases:
            case()
            print("Passed mixed regression", case.__name__, flush=True)
