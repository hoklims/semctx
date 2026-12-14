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

    def blocked_recording(root, db, label):
        saved = digest(db)
        for args in [("index", "--record", "--json"), ("verify", "diff", "--record", "--format", "json")]:
            result = command(cli, root, env, *args)
            require(result.returncode == 1 and b"incomplete ordinary sources" in result.stderr
                    and not (root / ".semctx/verification-state.json").exists() and digest(db) == saved,
                    label + " recorded an incomplete verification or replaced the database")

    def cjs():
        root = setup("commonjs", {**mixed, "src/cjs.js": "module.exports = { x: 1 };\n"})
        db = index(root)
        health = observe(root, "index-health", "--json", expected=3)
        require("CAPABILITY_MISSING" in health["reasonSummary"] and health["coverage"]["analyzed"] == 3,
                "partial CommonJS capability not observed")
        blocked_recording(root, db, "CommonJS")

    def node_next():
        files = {**mixed, "tsconfig.json": {"compilerOptions": {"module": "NodeNext", "moduleResolution": "NodeNext"}},
                 "package.json": {"type": "module"}, "src/main.ts": "export {value} from './value.js';\n"}
        root = setup("nodenext", files)
        db = index(root)
        health = observe(root, "index-health", "--json", expected=3)
        require("CAPABILITY_MISSING" in health["reasonSummary"] and any(
                "NODE_NEXT_STRUCTURAL_EDGES_MATCHED" in c["analysisReasons"] for c in health["candidates"]),
                "NodeNext structural-only fixture not observed")
        blocked_recording(root, db, "NodeNext")

    def stale_baseline():
        root = setup("stale-baseline", mixed)
        recorded = observe(root, "index", "--record", "--json")
        require(recorded["verification"]["recorded"], "ordinary mixed positive record lost")
        write(root / "src/value.ts", value.replace("1", "2"))
        db = index(root)
        saved = digest(db)
        health = observe(root, "index-health", "--json", expected=3)
        require(health["freshness"]["verdict"] == "UNSEALED"
                and "SEMANTIC_LIFECYCLE_INVALID" in health["freshness"]["reasons"]
                and observe(root, "status", "--json", expected=3)["explanation"][0]["code"] == "EVIDENCE_BASELINE_STALE",
                "stale baseline not observed")
        require(health["binding"]["status"] == "valid" and health["coverage"]["analyzed"] == 2
                and "BINDING_INVALID" not in health["reasonSummary"]
                and "CURRENT_STATE_UNSEALED" in health["reasonSummary"]
                and not any(x["negativeEvidenceEligible"] for x in health["candidates"]),
                "stale verification baseline erased historical binding")
        require(observe(root, "verify", "diff", "--format", "json", expected=3)["verdict"] == "BLOCK"
                and digest(db) == saved, "stale baseline authorized verification")
        with closing(sqlite3.connect(db)) as conn:
            plane = snapshot(db)
            plane["repositoryGraphHash"] = "sha256:" + "0" * 64
            conn.execute("update meta set value=? where key='plane_a_index_snapshot_v1'", (json.dumps(plane),))
            conn.commit()
        health = observe(root, "index-health", "--json", expected=3)
        require(health["binding"]["status"] == "invalid" and "BINDING_INVALID" in health["reasonSummary"],
                "corrupt graph accepted as historical")

    def failed_files():
        root = setup("isolated", {**mixed, "bad/tsconfig.json": {"extends": "./absent.json"},
                                 "bad/helper.ts": "export function hidden() { return 1; }\n",
                                 "src/other.ts": "import {hidden} from '../bad/helper';\nexport const x = hidden();\n"})
        db = index(root)
        plane = snapshot(db)
        ledger = plane["sidecar"]["discoveryLedger"]
        require(any(e["candidateIdentity"] == "typescript:bad/helper.ts" and e["analysisOutcome"] == "failed"
                    and "PRODUCER_FAILED" in e["analysisReasons"] for e in ledger), "configuration failure lost")
        for key in ("capabilityProfiles", "producerResults", "factBatches"):
            require(all(entry["scope"]["selectedPaths"] != ["bad/helper.ts"] for entry in plane["sidecar"][key]),
                    "failed source still publishes " + key)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            ids = {row[0] for row in conn.execute("select id from nodes")}
            links = set(conn.execute("select kind, from_id, to_id from edges"))
        require("sym:function:src/value.ts:value" in ids and "mod:bad/helper.ts" in ids
                and not any("bad/helper.ts" in name and name != "mod:bad/helper.ts" for name in ids),
                "failed source exported declarations or a valid file disappeared")
        require(not any("bad/helper.ts" in (src + dst) and kind not in ("belongs_to", "contained_in_workspace")
                        for kind, src, dst in links), "failed source connected to semantic graph")
        blocked_recording(root, db, "failed TS")

    def workspace():
        files = {"package.json": {"name": "root", "workspaces": ["packages/*"]},
                 "packages/lib/package.json": {"name": "lib"}, "packages/lib/index.ts": value,
                 "crate/Cargo.toml": '[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n',
                 "crate/src/lib.rs": "pub fn example() {}\n", "lib/pyproject.toml": '[project]\nname="libpy"\n',
                 "lib/service.py": mixed["src/tool.py"]}
        expected = {"packages/lib/index.ts": "workspace:packages/lib", "crate/src/lib.rs": "workspace:crate",
                    "lib/service.py": "workspace:lib"}
        for partial in (False, True):
            root = setup("units-" + str(partial), files)
            db = index(root, partial)
            plane = snapshot(db)
            health = observe(root, "index-health", "--json", expected=3 if partial else 2)
            for path, unit in expected.items():
                require(any(e["from"] == "mod:" + path and e["to"] == unit for e in plane["workspace"]["edges"]),
                        "ownership fixture is missing a workspace edge for " + path)
                require(any(c["path"] == path and c.get("workspaceUnitId") == unit for c in health["candidates"]),
                        "health scope disagrees with workspace " + path)
                for key in ("discoveryLedger", "capabilityProfiles", "producerResults", "factBatches"):
                    scopes = [e["scope"] for e in plane["sidecar"][key] if e["scope"]["selectedPaths"] == [path]]
                    require(scopes and all(s.get("workspaceUnitId") == unit for s in scopes),
                            "missing unit in " + key + " for " + path)

    def task_scope():
        root = setup("task-scope", {**mixed, "README.md": "# Mixed example\n"})
        cfg_file = root / ".semctx/config.json"
        cfg = json.loads(cfg_file.read_bytes())
        cfg["languages"]["markdown"] = "on"
        cfg["include"].append("**/*.md")
        write(cfg_file, cfg)
        db = index(root)
        before = digest(db)
        task = command(cli, root, env, "task", "create", "--text", "Review the value function", "--json")
        if task.returncode == 0:
            prepared = command(cli, root, env, "context", "prepare", json.loads(task.stdout)["id"], "--json")
            require(prepared.returncode == 0, "task creation accepted a scope unavailable to context preparation")
        else:
            require(task.returncode == 2 and digest(db) == before, "unsupported task creation changed the database")



    def unsupported_rust():
        root = setup("orphan", {**mixed, "loose.rs": "pub fn orphan() {}\n"})
        sidecar = snapshot(index(root))["sidecar"]
        row = next(e for e in sidecar["discoveryLedger"] if e["candidateIdentity"] == "rust:loose.rs")
        require(row["analysisOutcome"] == "unsupported" and "selectedProducer" not in row,
                "unsupported Rust declared a producer")



    for case in (history, dirty, navigation, declarations, excluded, inline_rust, cjs, node_next,
                 stale_baseline, failed_files, workspace, unsupported_rust, task_scope):
        if cases is None or case.__name__ in cases:
            case()
            print("Passed mixed regression", case.__name__, flush=True)
