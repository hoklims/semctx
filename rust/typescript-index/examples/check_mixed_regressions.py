"""CLI regressions for the private mixed index. Exercise the binary under test."""

import hashlib
import json
import os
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

    def identity_collisions():
        # Three edge collisions (including a cross-language pair) and one
        # claim collision in the historical UTF-16 FNV-1a keys.
        modules = ["src/f7am8in.ts", "src/f10hpgyc.ts"]
        cross = ["src/f3h1c8t.py", "src/fc5yhig.ts"]
        interfaces = ["src/f1a0jv2k.ts", "src/f1hp5s0z.ts"]
        # Reuse the import graph exercised by the Python extractor. Pin
        # its bytes independently of the expected edge IDs below.
        fixture = ROOT / "rust/python-extract/tests/fixtures/graph/python-graph-import-collision.stdin"
        raw = fixture.read_bytes()
        require(hashlib.sha256(raw).hexdigest() == "a7eda4d1142c291286e2aa4afc6b7cb29e315f44edcb3d81289ac040f20b7d27",
                "Python import collision fixture changed")
        imports = {f["relPath"]: f["content"] for f in json.loads(raw)["files"]}
        root = setup("identity-collisions", {
            **{name: value for name in modules}, "src/plain.ts": value,
            **{name: "export interface Shared { value: number; }\n" for name in interfaces},
            cross[0]: mixed["src/tool.py"], cross[1]: value,
            **imports,
        })

        def suffix(identity):
            return ":sha256:" + hashlib.sha256(json.dumps(identity, separators=(",", ":")).encode()).hexdigest()

        def records(db):
            with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
                edges = conn.execute("select id, from_id, to_id, evidence from edges where kind='belongs_to' "
                                     "order by id").fetchall()
                claims = conn.execute("select id, subject_node_ids, evidence_ids from claims where kind='contract' "
                                      "order by id").fetchall()
                links = conn.execute("select id, from_id, to_id from edges where kind='imports' order by id").fetchall()
                return edges, claims, links

        edges, claims, links = records(index(root))
        targets = ["mod:" + path for path in imports if path != "source.py"]
        require(len(targets) == 2, "expected two distinct Python import targets")
        require(links == sorted(("edge:imports:174fde48" + suffix(["edge-v1", "imports", "mod:source.py", target]),
                                 "mod:source.py", target) for target in targets), "lost or misbound Python imports")
        require(len(claims) == 2, "one exported contract overwrote another")
        for path in modules + cross + ["src/plain.ts"]:
            source, target = "mod:" + path, "repo:identity-collisions"
            ident = "edge:belongs_to:38460f9e"
            if path in modules or path in cross:
                short = "948be796" if path in modules else "867d290b"
                ident = "edge:belongs_to:" + short + suffix(["edge-v1", "belongs_to", source, target])
            require([(key, to, json.loads(ev)) for key, start, to, ev in edges if start == source] ==
                    [(ident, target, [{"filePath": path, "sourceKind": "code"}])], "lost or misbound module edge")
        for path in interfaces:
            subjects = ["sym:interface:" + path + ":Shared"]
            statement = 'Exported interface "Shared" is a public, compiler-enforced contract.'
            ident = "claim:contract:exported-interface-shared-is-a-public-co-a4c95190" + suffix(
                ["claim-v1", "contract", subjects, statement])
            require([(json.loads(s), json.loads(e)) for key, s, e in claims if key == ident] ==
                    [(subjects, ["ev:code:" + path + ":1:1"])], "lost or misbound contract")
        require(records(index(root)) == (edges, claims, links), "collision identities changed on replay")
        require(observe(root, "status", "--json")["verdict"] == "FRESH", "replayed index is not fresh")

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

        # A Git deletion has no candidate at HEAD. The old source must actually
        # have been analyzed, and its own blocking rules must still apply.
        guarded = "/** @invariant limit: keep values positive */\n" + value
        root = setup("removed-history", {"src/keep.ts": value, "src/value.ts": guarded})
        index(root)
        git(root, "rm", "-q", "src/value.ts")
        git(root, "commit", "-qm", "remove guarded code")
        db = index(root)
        saved = digest(db)
        result = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json", expected=3)
        require(result["verdict"] == "BLOCK" and result["changedFiles"] == ["src/value.ts"]
                and [f["rule"] for f in result["findings"] if f["severity"] == "block"]
                == ["invariant_touched_without_test"] and digest(db) == saved,
                "a base guard was lost or the deleted file was required at HEAD")

        root = setup("staged-history", {"src/keep.ts": value, "src/value.ts": guarded})
        write(root / ".semctx/config.json", json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
        index(root)
        git(root, "rm", "-q", "src/value.ts")
        db = index(root)
        saved = digest(db)
        staged = observe(root, "verify", "diff", "--staged", "--format", "json", expected=3)
        require(staged["verdict"] == "BLOCK" and digest(db) == saved and any(
            f["rule"] == "invariant_touched_without_test" and f["severity"] == "block"
            and f["locations"] == [{"file": "src/value.ts"}] for f in staged["findings"]),
            "staged v1 deletion bypassed base invariant")
        # A fresh index may include a non-tracked replacement that Git will
        # not commit. The usual unstaged-diff check does not see this case.
        write(root / "src/value.ts", guarded)
        index(root)
        conflict = observe(root, "verify", "diff", "--staged", "--format", "json", expected=3)
        require(conflict["verdict"] == "BLOCK"
                and any(f["rule"] == "index_binding_stale" for f in conflict["findings"]),
                "an untracked replacement was mistaken for a staged source")

        test = "import { value } from './value';\nvalue();\n"
        root = setup("renamed-history", {"src/value.ts": value, "src/value.test.ts": test})
        index(root)
        git(root, "mv", "src/value.ts", "src/moved.ts")
        write(root / "src/value.test.ts", test.replace("./value", "./moved"))
        git(root, "add", "src/value.test.ts")
        for args in (["--staged"], ["--base", "HEAD^", "--head", "HEAD"]):
            if "--base" in args:
                git(root, "commit", "-qm", "move a tested export")
            db = index(root)
            saved = digest(db)
            moved = observe(root, "verify", "diff", *args, "--format", "json")
            require(moved["verdict"] == "WARN" and moved["changedFiles"] ==
                    ["src/moved.ts", "src/value.test.ts", "src/value.ts"]
                    and [t["file"] for t in moved["recommendedTests"]] == ["src/value.test.ts"]
                    and not any(other["file"] in moved["changedFiles"]
                                for row in moved.get("coChangedFiles", []) for other in row["coChanged"])
                    and any(f["rule"] == "analysis_scope_incomplete" and f["severity"] == "warn"
                            and {"file": "src/value.ts"} in f["locations"] for f in moved["findings"])
                    and digest(db) == saved, "rename lost Git paths, historical coverage limits or surviving tests")

        patch = sandbox / "unbound.diff"
        write(patch, git(root, "diff", "--unified=0", "HEAD^", "HEAD") + "\n")
        supplied = observe(root, "verify", "diff", "--from-file", str(patch), "--format", "json", expected=3)
        require(supplied["verdict"] == "BLOCK" and any(
            f["rule"] == "index_binding_stale" for f in supplied["findings"]),
            "a supplied patch claimed Git preimages")

        root = setup("excluded-history", {**mixed, "src/excluded.ts": value}, ["src/excluded.ts"])
        git(root, "rm", "-q", "src/excluded.ts")
        git(root, "commit", "-qm", "remove excluded source")
        db = index(root)
        saved = digest(db)
        refused = command(cli, root, env, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json")
        require(refused.returncode == 1 and not refused.stdout and digest(db) == saved
                and b"outside captured compiler scope: src/excluded.ts" in refused.stderr,
                "a refused historical compiler capture became usable")

        root = setup("excluded-move", {**mixed, "src/keep.ts": value}, ["src/excluded.py"])
        git(root, "mv", "src/value.ts", "src/excluded.py")
        git(root, "commit", "-qm", "move outside the selection")
        index(root)
        report = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json", expected=3)
        require(report["verdict"] == "BLOCK" and any(
            f["rule"] == "analysis_scope_incomplete" and f["severity"] == "block"
            and {"file": "src/value.ts"} in f["locations"] for f in report["findings"]),
            "an excluded rename destination discharged the old path")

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
        commonjs = next(v for v in health["candidates"] if v["candidateIdentity"] == "javascript:src/cjs.js")
        require("JAVASCRIPT_COMMONJS_UNSUPPORTED" in commonjs["analysisReasons"],
                "the CommonJS-specific diagnostic is missing")
        blocked_recording(root, db, "CommonJS")

        clean = setup("ordinary-esm", {**mixed, "src/esm.js": "export const x = 1;\n"})
        index(clean)
        esm = observe(clean, "index-health", "--json", expected=3)
        candidate = next(v for v in esm["candidates"] if v["candidateIdentity"] == "javascript:src/esm.js")
        require(candidate["analysisOutcome"] == "analyzed"
                and "JAVASCRIPT_PARTIAL_STATIC_ONLY" in candidate["analysisReasons"]
                and "JAVASCRIPT_COMMONJS_UNSUPPORTED" not in candidate["analysisReasons"],
                "the ESM control was classified as CommonJS")

        for label, body, cjs_expected in (("cjs", "module.exports = { x: 1 };\n", True),
                                           ("esm", "export const x = 1;\n", False)):
            partial = setup("partial-" + label, {**mixed, "src/tool.js": body})
            row = next(r for r in snapshot(index(partial, True))["sidecar"]["discoveryLedger"]
                       if r["candidateIdentity"] == "javascript:src/tool.js")
            require("JAVASCRIPT_PARTIAL_STATIC_ONLY" in row["analysisReasons"] and
                    ("JAVASCRIPT_COMMONJS_UNSUPPORTED" in row["analysisReasons"]) == cjs_expected,
                    "navigation misplaced the CommonJS limitation")

    def disabled_languages():
        for active, ext, disabled_language, other in (("typescript", "ts", "javascript", "js"),
                                                       ("javascript", "js", "typescript", "ts")):
            root = setup("opaque-" + ext, {"src/main." + ext: value})
            cfg = root / ".semctx/config.json"
            doc = json.loads(cfg.read_bytes())
            doc.update(include=["src/**", "excluded." + other], exclude=["excluded." + other],
                       languages={active: "on", disabled_language: "off"})
            write(cfg, doc)
            for label in ("excluded", "outside"):
                (root / (label + "." + other)).write_bytes(b"\xff")
            git(root, "add", ".")
            git(root, "commit", "-qm", "Opaque excluded sources")
            rows = {r["candidateIdentity"]: r for r in snapshot(index(root))["sidecar"]["discoveryLedger"]}
            for label, reason in (("excluded", "EXCLUDE_MATCH"), ("outside", "INCLUDE_MISS")):
                row = rows[disabled_language + ":" + label + "." + other]
                require(row["selectionDecision"] == "excluded" and row["analysisOutcome"] == "not_applicable"
                        and row["selectionReasons"] == [reason] and "selectedProducer" not in row,
                        "disabled exclusion was lost or analyzed")
        languages = {"typescript": "ts", "javascript": "js", "python": "py",
                     "markdown": "md", "sql": "sql", "rust": "rs"}
        for partial in (False, True):
            root = setup("off-" + str(partial), {"src/main.ts": value})
            cfg = root / ".semctx/config.json"
            doc = json.loads(cfg.read_bytes())
            doc["include"] = ["**/*.{ts,js,py,md,sql,rs}"]
            doc["languages"] = {name: "off" for name in languages}
            doc["languages"]["typescript"] = "on"
            write(cfg, doc)
            disabled = {"disabled." + ext: name for name, ext in languages.items() if name != "typescript"}
            for path in disabled:
                (root / path).write_bytes(b"\xff")
            git(root, "add", ".")
            git(root, "commit", "-qm", "Opaque disabled sources")
            db = index(root, partial)
            sidecar = snapshot(db)["sidecar"]
            rows = {r["candidateIdentity"]: r for r in sidecar["discoveryLedger"]}
            for path, lang in disabled.items():
                entry = rows[lang + ":" + path]
                require(entry["selectionDecision"] == "selected" and entry["analysisOutcome"] == "disabled"
                        and entry["analysisReasons"] == ["LANGUAGE_DISABLED"] and "selectedProducer" not in entry,
                        "disabled language was analyzed or lost")
                for key in ("capabilityProfiles", "producerResults", "factBatches"):
                    require(not any(path in e["scope"]["selectedPaths"] for e in sidecar[key]),
                            "disabled source published " + key)
            with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
                require(not conn.execute("select 1 from nodes where file_path like 'disabled.%'").fetchone(),
                        "disabled source published facts")
            if not partial:
                blocked_recording(root, db, "disabled sources")

    def excluded_members():
        for family in ("cargo", "uv"):
            cargo = family == "cargo"
            manifest = "Cargo.toml" if cargo else "pyproject.toml"
            parent = "[workspace]" if cargo else "[tool.uv.workspace]"
            child = ("[package]\nname='svc'\nversion='1.0.0'\nedition='2021'" if cargo
                     else "[project]\nname='svc'")
            path = "src/lib.rs" if cargo else "src/lib.py"
            body = "pub fn example() {}\n" if cargo else "def example(): return 42\n"
            files = {**mixed, manifest: parent + "\nmembers=['packages/*']\nexclude=['packages/fixtures']\n",
                     "packages/fixtures/" + manifest: child, "other/" + manifest: child,
                     "packages/fixtures/" + path: body, "other/" + path: body}
            for partial in (False, True):
                root = setup(f"excluded-member-{family}-{partial}", files)
                db = index(root, partial)
                result = snapshot(db)["workspace"]
                require(not any(item["identity"] == "svc" for item in result["nodes"]),
                        "excluded workspace member received priority")
                require(any(d["code"] == "AMBIGUOUS_LAYOUT" and set(d["roots"]) == {"packages/fixtures", "other"}
                            for d in result["diagnostics"]), "unresolved package collision was hidden")
                if not partial:
                    blocked_recording(root, db, family + " exclusion")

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

        # A TypeScript-only workspace must bind the same package and
        # compiler inputs without needing a Python or Rust source to trigger it.
        path = "packages/alpha/src/value.ts"
        for duplicate in (False, True):
            root = setup("ts-workspace-" + str(duplicate), {
                "package.json": {"name": "root", "workspaces": ["packages/*"]},
                "packages/alpha/package.json": {"name": "@scope/alpha"},
                "packages/alpha/tsconfig.json": {"compilerOptions": {"strict": True}, "include": ["src/**/*.ts"]},
                path: value,
                "packages/beta/package.json": {"name": "@scope/alpha" if duplicate else "@scope/beta"},
                "packages/beta/src/other.ts": "export const other = 2;\n",
            })
            cfg = root / ".semctx/config.json"
            write(cfg, {**json.loads(cfg.read_bytes()), "languages": {"typescript": "on"}, "include": ["**/*.ts"]})
            base = git(root, "rev-parse", "HEAD")
            write(root / path, value.replace("1", "3"))
            git(root, "add", path)
            git(root, "commit", "-qm", "Change one workspace member")
            db = index(root)
            plane = snapshot(db)
            health = observe(root, "index-health", "--json", expected=3 if duplicate else 2)
            report = observe(root, "verify", "diff", "--base", base, "--head", "HEAD", "--format", "json",
                             expected=3 if duplicate else 0)
            require(health["binding"]["status"] == "valid" and health["freshness"]["verdict"] == "FRESH"
                    and report["changedFiles"] == [path], "workspace verification was not bound to the edit")
            if duplicate:
                require(report["verdict"] == "BLOCK" and any(
                    f["rule"] == "analysis_scope_incomplete" and f["severity"] == "block"
                    and all(s in f["message"] for s in ("AMBIGUOUS_LAYOUT", "packages/alpha/package.json",
                                                        "packages/beta/package.json", "semctx index"))
                    for f in report["findings"]), "missing affected directories or recovery for ambiguous layout")
                blocked_recording(root, db, "ambiguous TS workspace")
            else:
                require(not plane["workspace"]["diagnostics"] and health["coverage"]["analyzed"] == 2
                        and any(c["path"] == path and c["workspaceUnitId"] == "workspace:packages/alpha"
                                for c in health["candidates"]), "valid TypeScript subproject lost its ownership")
                require(report["verdict"] == "WARN" and any(
                    f["rule"] == "analysis_scope_incomplete" and f["severity"] == "warn"
                    for f in report["findings"]), "workspace lost negative coverage warning")
                write(root / "packages/beta/package.json", {"name": "@scope/changed"})
                status = observe(root, "status", "--json", expected=3)
                require(status["verdict"] == "STALE" and "ANALYSIS_INPUT_MISMATCH" in status["reasons"],
                        "changed workspace manifest did not invalidate captured inputs")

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



    def divergent():
        root = setup("divergent", {
            "src/value.ts": "/** @invariant paid-once: never repeat a charge */\n" + value,
            "src/tool.py": mixed["src/tool.py"],
            "migrations/initial.sql": "-- @constraint paid-once: require an approval\nCREATE TABLE slots (id TEXT);\n"})
        cfg = root / ".semctx/config.json"
        doc = json.loads(cfg.read_bytes())
        doc["include"].append("**/*.sql")
        doc["languages"]["sql"] = "on"
        write(cfg, doc)
        db = index(root)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            row = conn.execute("select tags,metadata,evidence from nodes where id='inv:paid-once'").fetchone()
        require(row and len(json.loads(row[2])) == 2, "both invariant observations required")
        require(json.loads(row[0]).count("statement-divergent") == 1 and "statement" not in json.loads(row[1]),
                "conflicting statements kept one assertion")

    def javascript_config():
        files = {**mixed, "bad/tsconfig.json": {"extends": "./absent.json"},
                 "lib/ok.mjs": "export const valid = 1;\n"}
        failed = {f"bad/invalid.{ext}" for ext in ("js", "mjs", "cjs", "jsx", "ts")}
        files.update({p: "export function hidden() { return 2; }\n" for p in failed})
        for partial in (False, True):
            root = setup("js-config-" + str(partial), files)
            cfg = root / ".semctx/config.json"
            doc = json.loads(cfg.read_bytes())
            doc["include"].append("**/*.{mjs,cjs,jsx}")
            write(cfg, doc)
            db = index(root, partial)
            helper = snapshot(db)["sidecar"]
            observed = {e["scope"]["selectedPaths"][0] for e in helper["discoveryLedger"]
                        if e["analysisOutcome"] == "failed"
                        and any(r.startswith("SOURCE_CONFIGURATION_") for r in e["analysisReasons"])}
            require(observed == failed, f"invalid JS or TS configuration failures {sorted(observed)}")
            for key in ("capabilityProfiles", "producerResults", "factBatches"):
                require(not any(e["scope"]["selectedPaths"] == [p] for e in helper[key] for p in failed),
                        "invalid configuration published " + key)
            with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
                symbols = {row[0] for row in conn.execute("select id from nodes where kind='function'")}
            require("sym:function:src/value.ts:value" in symbols and not any("bad/invalid" in v for v in symbols),
                    "failed file provided symbols or a valid file disappeared")

    def rust_off():
        root = setup("rust-off", {"src/value.ts": value, "src/hidden.rs": "pub fn hidden() {}\n"})
        cfg = root / ".semctx/config.json"
        doc = json.loads(cfg.read_bytes())
        doc["languages"] = {"typescript": "on", "rust": "off"}
        doc["include"] = ["**/*.ts"]
        write(cfg, doc)
        db = index(root)
        require(not any(e["selectionDecision"] == "selected" and e["scope"]["language"] == "rust"
                        for e in snapshot(db)["sidecar"]["discoveryLedger"]), "disabled excluded Rust became selected")
        doc["include"].append("**/*.rs")
        write(cfg, doc)
        db = index(root)
        rows = snapshot(db)["sidecar"]["discoveryLedger"]
        require(any(e["candidateIdentity"] == "rust:src/hidden.rs" and e["selectionDecision"] == "selected"
                    and e["analysisOutcome"] == "disabled" for e in rows), "missing disabled Rust outcome")
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            require(not conn.execute("select 1 from nodes where file_path='src/hidden.rs'").fetchone(),
                    "disabled Rust source contributed facts")
        blocked_recording(root, db, "disabled Rust")

    def ambiguous_record():
        root = setup("ambiguous-record", {**mixed, "src/package.json": {"name": "same"},
                                         "lib/package.json": {"name": "same"}, "lib/other.ts": value})
        db = index(root)
        health = observe(root, "index-health", "--json", expected=3)
        require(health["coverage"]["analyzed"] == 3 and "AMBIGUOUS_LAYOUT" in health["reasonSummary"],
                "workspace ambiguity fixture not detected")
        blocked_recording(root, db, "ambiguous workspace")

    def recovered_import():
        root = setup("recovered-import", {
            "src/value.ts": value,
            "test/invalid.test.ts": "import {value} from '../src/value';\n"
                                    "/** @invariant test-only: do not infer coverage */\n"
                                    "export function broken() { value();\n"})
        require(len((root / "test/invalid.test.ts").read_text(encoding="utf-8").splitlines()) == 3,
                "expected three real lines in the recovery source")
        db = index(root, partial=True)
        sidecar = snapshot(db)["sidecar"]
        path = "test/invalid.test.ts"
        require(any(e["scope"]["selectedPaths"] == [path] and e["analysisOutcome"] == "failed"
                    for e in sidecar["discoveryLedger"]), "recovered test must remain failed")
        for key in ("capabilityProfiles", "producerResults", "factBatches"):
            require(all(e["scope"]["selectedPaths"] != [path] for e in sidecar[key]),
                    "recovered source published " + key)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            require(conn.execute("select 1 from nodes where id=?",
                                 ("sym:function:test/invalid.test.ts:broken",)).fetchone(),
                    "navigation dropped a recovered local declaration")
            links = set(conn.execute("select kind, from_id, to_id from edges"))
            require(("imports", "test:" + path, "mod:src/value.ts") in links, "literal navigation import lost")
            require(not any(k in ("calls", "covers", "tested_by") for k, _, _ in links)
                    and not conn.execute("select id from nodes where id='inv:test-only'").fetchone(),
                    "parser recovery claimed calls, coverage or an invariant")
        require(observe(root, "verify", "diff", "--format", "json", expected=3)["verdict"] == "BLOCK",
                "parser recovery authorized verification")

    def semantic_history():
        for name, file, content in (
            ("model", ".semctx/semantic/broken.sem", "goal\n  statement: Missing identifier\n"),
            ("baseline", ".semctx/verification-state.json", "{}\n"),
        ):
            root = setup("semantic-" + name, mixed)
            db = index(root)
            before = observe(root, "index-health", "--json", expected=2)
            saved = digest(db)
            write(root / file, content)
            now = observe(root, "index-health", "--json", expected=3)
            require(now["freshness"]["verdict"] == "UNSEALED" and now["freshness"]["canRunHighRiskControl"] is False,
                    "invalid semantic state authorized control")
            require(before["binding"] == now["binding"] and now["coverage"]["analyzed"] == 2
                    and now["coverage"]["status"] == "insufficient" and "BINDING_INVALID" not in now["reasonSummary"]
                    and "CURRENT_STATE_UNSEALED" in now["reasonSummary"], "semantic error erased historical binding")
            check = command(cli, root, env, "verify", "diff", "--format", "json")
            require(check.returncode != 0 and digest(db) == saved, "semantic error granted verification")


    def ts_only_config():
        files = {"src/value.ts": value, "bad/tsconfig.json": {"extends": "./absent.json"},
                 "bad/hidden.ts": "export function hidden() { return 1; }\n"}
        root = setup("ts-only-config", files)
        cfg = root / ".semctx/config.json"
        doc = json.loads(cfg.read_bytes())
        doc.update(languages={"typescript": "on"}, include=["**/*.ts"])
        write(cfg, doc)
        db = index(root, partial=True)
        helper = snapshot(db)["sidecar"]
        bad = next(e for e in helper["discoveryLedger"] if e["candidateIdentity"] == "typescript:bad/hidden.ts")
        require(bad["analysisOutcome"] == "failed" and any(
                code.startswith("SOURCE_CONFIGURATION_") for code in bad["analysisReasons"]),
                "missing TS-only configuration was accepted")
        for key in ("capabilityProfiles", "producerResults", "factBatches"):
            require(all(e["scope"]["selectedPaths"] != ["bad/hidden.ts"] for e in helper[key]),
                    "invalid TS-only configuration published " + key)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            ids = {e[0] for e in conn.execute("select id from nodes where kind='function'")}
            require(ids == {"sym:function:src/value.ts:value"}, "unexpected TS-only function inventory")

    def historical_v1():
        for label, reason in (("model", "SEMANTIC_MODEL_INVALID"), ("baseline", "EVIDENCE_BASELINE_STALE")):
            root = setup("v1-semantic-" + label, {"src/value.ts": value})
            write(root / ".semctx/config.json", json.loads(
                (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
            if label == "baseline":
                require(observe(root, "index", "--record", "--json")["verification"]["recorded"],
                        "missing v1 verification fixture")
                write(root / "src/value.ts", value.replace("1", "2"))
            db = index(root)
            if label == "model":
                write(root / ".semctx/semantic/broken.sem", "goal\n  statement: Missing identifier\n")
            before = digest(db)
            prior = observe(root, "status", "--json", expected=3)
            require(prior["verdict"] == "UNSEALED" and prior["explanation"][0]["code"] == reason,
                    "missing semantic failure on valid v1 sources")
            check = observe(root, "verify", "diff", "--format", "json", expected=3)
            require(check["verdict"] == "BLOCK" and digest(db) == before, "invalid v1 semantics accepted")
            findings = [f["message"] for f in check["findings"] if f["rule"] == "analysis_scope_incomplete"]
            require(any(reason in text for text in findings)
                    and all("The current sources could not be analyzed" not in text for text in findings),
                    "v1 semantic error misreported as a source error")



    def damaged_navigation():
        for what in ("sidecar", "workspace", "graph"):
            root = setup("changed-" + what, mixed)
            db = index(root, partial=True)
            plane = snapshot(db)
            with closing(sqlite3.connect(db)) as conn:
                if what == "graph":
                    changed = conn.execute("update nodes set name='different' where kind='function'").rowcount
                    require(changed > 0, "missing navigation function")
                else:
                    if what == "sidecar":
                        plane["sidecar"]["discoveryLedger"][0]["analysisReasons"].append("PRODUCER_FAILED")
                    else:
                        plane["workspace"]["diagnostics"].append(
                            {"code": "AMBIGUOUS_LAYOUT", "roots": ["."], "message": "changed", "evidence": []})
                    conn.execute("update meta set value=? where key='plane_a_index_snapshot_v1'", (json.dumps(plane),))
                conn.commit()
            saved = digest(db)
            status = observe(root, "index-health", "--json", expected=3)
            require(status["binding"]["status"] == "invalid" and "BINDING_INVALID" in status["reasonSummary"]
                    and not status["candidates"] and status["coverage"]["analyzed"] == 0
                    and digest(db) == saved, "modified partial " + what + " was trusted")

    def overlapping_targets():
        manifest = '[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n'
        files = {"Cargo.toml": manifest + '[[bin]]\nname="first"\npath="sub/src/main.rs"\n',
                 "sub/Cargo.toml": manifest.replace("sample", "second"),
                 "sub/src/main.rs": "pub fn example() {}\nfn main() {}\n", "src/value.ts": value}
        root = setup("shared-target", files)
        db = index(root)
        sidecar = snapshot(db)["sidecar"]
        owner = next(e for e in sidecar["discoveryLedger"] if e["candidateIdentity"] == "rust:sub/src/main.rs")
        require(owner["analysisOutcome"] == "unsupported" and "selectedProducer" not in owner,
                "two Cargo owners collapsed into one")
        blocked_recording(root, db, "ambiguous Cargo target")


    def local_markers():
        contents = ("/** @capability checkout */\nexport function charge(){ return 1; }\n\n"
                    "/** @capability checkout */\nexport function refund(){ return 2; }\n")
        for version in (1, 2):
            files = {"src/service.ts": contents}
            if version == 2:
                files["src/main.py"] = mixed["src/tool.py"]
            root = setup("markers-" + str(version), files)
            if version == 1:
                write(root / ".semctx/config.json", json.loads(
                    (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
            db = index(root)
            with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
                row = conn.execute("select evidence from nodes where id='cap:checkout'").fetchone()
                require(row and len(json.loads(row[0])) == 2, "shared marker lost evidence")
            sidecar = snapshot(db)["sidecar"]
            local = [f for batch in sidecar["factBatches"]
                     if batch["scope"]["selectedPaths"] == ["src/service.ts"]
                     for f in batch["facts"] if f.get("id") == "cap:checkout"]
            # Evidence is anchored to the declaration lines in 0.5.3.
            require(len(local) == 2 and all(len(f["evidence"]) == 1 for f in local)
                    and {f["evidence"][0]["startLine"] for f in local} == {2, 5},
                    "marker occurrences must retain both file coordinates")
            before = digest(db)
            write(root / "src/service.ts", contents.replace("checkout", "Checkout", 1))
            refusal = command(cli, root, env, "index", "--json")
            require(refusal.returncode and b"FACT_ID_CONFLICT" in refusal.stderr and digest(db) == before,
                    "incompatible same-slug names were merged")

    def transfer_source(language, statement, *, invariant="paid-once"):
        comments = ("@tag critical", "@capability checkout", "@boundedContext billing",
                    "@contract Receipts_v2: keep the identifier", "@risk duplicate: bill only once",
                    f"@invariant {invariant}: {statement}")
        if language == "rust":
            return "".join("/// " + s + "\n" for s in comments) + "pub fn transfer() -> u32 { 1 }\n"
        return "".join("# " + s + "\n" for s in comments) + "def transfer():\n    return 1\n"

    def native_declarations(language, statement):
        source = transfer_source(language, statement)
        if language == "rust":
            return {"Cargo.toml": '[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n',
                    "src/lib.rs": source}
        return {"billing.py": source}

    def check_rust_health(health, report, *, invariant):
        require(health["binding"]["status"] == "valid" and health["freshness"]["verdict"] == "FRESH"
                and health["coverage"]["status"] == "partial"
                and health["reasonSummary"] == ["NEGATIVE_COMPLETENESS_MISSING"],
                "Rust markers must remain partial without losing a declared capability")
        kinds = {"risk", "related_to"}
        if invariant:
            kinds.update({"bounded_context", "capability", "contract", "invariant", "belongs_to",
                          "declares", "implements_capability", "constrained_by"})
        decisions = [d for d in health["evaluations"]["decisions"]
                     if d["candidateIdentity"] == "rust:src/lib.rs" and d["factKind"] in kinds]
        require(len(decisions) == len(kinds) and {d["factKind"] for d in decisions} == kinds
                and all(d["gates"]["capabilityMatch"] == "passed"
                        and d["gates"]["negativeCompleteness"] == "failed"
                        and d["primaryReason"] == "NEGATIVE_COMPLETENESS_MISSING"
                        and d["admissible"] is False for d in decisions),
                "Rust marker evidence is missing or overstates its authority")
        expected = [("analysis_scope_incomplete", "warn", "advisory")]
        if invariant:
            expected.append(("invariant_touched_without_test", "block", "strict"))
        require(report["verdict"] == ("BLOCK" if invariant else "WARN")
                and sorted((f["rule"], f["severity"], f["tier"]) for f in report["findings"]) == sorted(expected),
                "the guard and partial Rust coverage must be reported independently")

    def check_native_markers(language, path):
        files = native_declarations(language, "apply at most once")
        root = setup("markers-" + language, files)
        db = index(root)
        symbol = f"sym:function:{path}:transfer"
        expected = {"belongs_to": "bc:billing", "implements_capability": "cap:checkout",
                    "declares": "contract:receipts-v2", "related_to": "risk:duplicate",
                    "constrained_by": "inv:paid-once"}
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            nodes = {i: (json.loads(t), json.loads(m), json.loads(e), b) for i, t, m, e, b in conn.execute(
                "select id, tags, metadata, evidence, bounded_context from nodes")}
            links = conn.execute("select kind, to_id from edges where from_id=?", (symbol,)).fetchall()
        require(nodes[symbol][0] == ["critical"] and len(links) == len(expected) and dict(links) == expected,
                f"{language} lost a declaration tag or typed link")
        require(nodes[symbol][3] == ("billing" if language == "python" else None), "wrong symbol context")
        for key in expected.values():
            tags, metadata, evidence, _ = nodes[key]
            require(tags == ([] if key == "bc:billing" and language == "python" else ["from-code"])
                    and len(evidence) == 1 and evidence[0]["filePath"] == path and evidence[0]["sourceKind"] == "code",
                    f"{language} lost marker provenance for {key}")
        require(nodes["contract:receipts-v2"][1] == {"statement": "keep the identifier"}
                and nodes["risk:duplicate"][1] == {"statement": "bill only once"}
                and nodes["inv:paid-once"][1] == {"statement": "apply at most once"}
                and "statement" not in nodes["cap:checkout"][1], "invented or missing marker statement")
        origin = nodes["inv:paid-once"][2][0]
        if language == "rust":
            require((origin["startLine"], origin["endLine"]) == (6, 7)
                    and origin["excerpt"] == "/// @invariant paid-once: apply at most once\n",
                    "Rust marker evidence does not point at its comment")
        else:
            require((origin["startLine"], origin["endLine"]) == (7, 8),
                    "Python marker evidence does not point at its declaration")
        require(not any(p["negativeEvidenceEligible"] for p in snapshot(db)["sidecar"]["capabilityProfiles"]),
                "annotations must not grant completeness")
        write(root / path, files[path].replace(" 1", " 2"))
        git(root, "add", path)
        git(root, "commit", "-qm", "change the annotated function")
        index(root)
        saved = digest(db)
        report = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--json", expected=3)
        require(report["verdict"] == "BLOCK" and digest(db) == saved
                and any(f["rule"] == "invariant_touched_without_test" and symbol in f["nodeIds"]
                        for f in report["findings"]), "missing protection of an annotated function")
        if language == "rust":
            health = observe(root, "index-health", "--json", expected=2)
            check_rust_health(health, report, invariant=True)
            require(digest(db) == saved, "health modified the Rust index")

    def python_markers():
        check_native_markers("python", "billing.py")

    def rust_markers():
        check_native_markers("rust", "src/lib.rs")
        files = native_declarations("rust", "apply at most once")
        files["src/lib.rs"] = "/// @risk duplicate: bill only once\npub fn transfer() -> u32 { 1 }\n"
        files["tests/transfer.rs"] = (
            "#[test]\nfn transfer_returns_positive() -> Result<(), &'static str> {\n"
            '    if sample::transfer() > 0 { Ok(()) } else { Err("not positive") }\n}\n')
        root = setup("risk-only-rust", files)
        index(root)
        write(root / "src/lib.rs", files["src/lib.rs"].replace(" 1 ", " 2 "))
        git(root, "add", "src/lib.rs")
        git(root, "commit", "-qm", "change the risk-marked function")
        db = index(root)
        saved = digest(db)
        health = observe(root, "index-health", "--json", expected=2)
        report = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--json")
        check_rust_health(health, report, invariant=False)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            require(conn.execute("select 1 from nodes where kind='test' and file_path='tests/transfer.rs'").fetchone()
                    and not conn.execute("select 1 from edges where kind in ('tested_by','covers','calls')").fetchone()
                    and not report["recommendedTests"] and digest(db) == saved,
                    "structural Rust must not invent a resolved test relation")

    def rust_marker_roles():
        test = "spec/case.rs"
        files = {"Cargo.toml": ('[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n'
                                '[[test]]\nname="case"\npath="spec/case.rs"\n'),
                 test: "/// @risk auto\npub fn verify() {}\n",
                 "src/lib.rs": ("#![cfg_attr(docsrs, feature(doc_cfg))]\n"
                                "#[cfg(any())] const _: () = {\n/// @risk phantom\nfn dormant() {}\n};\n"
                                "/// @risk current\npub fn work() {}\n")}
        root = setup("marker-roles", files)
        db = index(root)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            nodes = {i: json.loads(e) for i, e in conn.execute("select id, evidence from nodes")}
        require("risk:phantom" not in nodes and "risk:current" in nodes and "risk:auto" in nodes
                and nodes["risk:auto"][0]["sourceKind"] == "test", "incorrect Rust annotation context")
        role = {"relPath": test, "role": "test", "language": "rust", "content": files[test]}
        expected = "sha256:" + hashlib.sha256(json.dumps(role, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        sidecar = snapshot(db)["sidecar"]
        for key in ("discoveryLedger", "capabilityProfiles", "factBatches"):
            scopes = [e["scope"] for e in sidecar[key] if e["scope"]["selectedPaths"] == [test]]
            require(scopes and all(s["sourceStateDigest"] == expected for s in scopes),
                    f"{key} did not bind the Cargo test role")
        saved = digest(db)
        write(root / "src/lib.rs", "/**" + " @risk p" * 1024 + " */\npub fn charge() {}\n")
        rejected = command(cli, root, env, "index", "--json")
        require(rejected.returncode and b"repeated Rust excerpts exceed the capture byte limit" in rejected.stderr
                and digest(db) == saved, "repeated Rust markers changed the published index")

    def shared_markers():
        files = {**native_declarations("rust", "apply at most once"),
                 **native_declarations("python", "do not repeat"),
                 "src/value.ts": "/** @invariant paid-once: apply at most once */\nexport function fee() { return 1; }\n"}
        root = setup("mixed-markers", files)
        db = index(root)
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            row = conn.execute("select evidence, tags, metadata from nodes where id='inv:paid-once'").fetchone()
            sources = conn.execute("select from_id from edges where to_id='inv:paid-once' and kind='constrained_by'").fetchall()
        require(row and len(json.loads(row[0])) == 3 and {e["filePath"] for e in json.loads(row[0])}
                == {"src/value.ts", "src/lib.rs", "billing.py"}, "lost a source of the shared invariant")
        require(json.loads(row[1]) == ["from-code", "statement-divergent"] and "statement" not in json.loads(row[2]),
                "conflicting declarations published a preferred statement")
        require(sorted(x[0] for x in sources) == ["sym:function:billing.py:transfer",
                                                 "sym:function:src/lib.rs:transfer", "sym:function:src/value.ts:fee"],
                "incomplete shared constraint")
        saved = digest(db)
        write(root / "billing.py", transfer_source("python", "do not repeat", invariant="Paid_Once"))
        rejected = command(cli, root, env, "index", "--json")
        require(rejected.returncode and b"FACT_ID_CONFLICT" in rejected.stderr and digest(db) == saved,
                "same normalized ID silently merged different marker names")

    def unsealed_range():
        root = setup("unsealed-range", mixed)
        base = git(root, "rev-parse", "HEAD")
        write(root / "src/value.ts", value.replace("1", "2"))
        git(root, "add", "src/value.ts")
        git(root, "commit", "-qm", "change")
        head = git(root, "rev-parse", "HEAD")
        db = index(root, partial=True)
        before = digest(db)
        report = observe(root, "verify", "diff", "--base", base, "--head", head, "--format", "json", expected=3)
        messages = [f["message"] for f in report["findings"] if f["rule"] == "index_binding_stale"]
        require(report["verdict"] == "BLOCK" and digest(db) == before and messages
                and any("CURRENT_STATE_UNSEALED" in message for message in messages)
                and not any("CURRENT_STATE_STALE" in message for message in messages),
                "unsealed committed range misreported as stale")

    def partial_reasons():
        root = setup("partial-reasons", {**mixed, "src/package.json": {"name": "same"},
                     "lib/package.json": {"name": "same"}, "src/broken.ts": "export function broken( {\n",
                     "src/no.rs": "pub fn example() {}\n"})
        cfg_file = root / ".semctx/config.json"
        doc = json.loads(cfg_file.read_bytes())
        doc["languages"]["rust"] = "off"
        write(cfg_file, doc)
        db = index(root, partial=True)
        saved = digest(db)
        health = observe(root, "index-health", "--json", expected=3)
        require(health["coverage"]["failed"] == health["coverage"]["disabled"] == 1
                and any(v["code"] == "AMBIGUOUS_LAYOUT" for v in health["workspace"]["diagnostics"]),
                "missing navigation failure inputs")
        require(health["reasonSummary"] == ["AMBIGUOUS_LAYOUT", "ANALYSIS_DISABLED", "PRODUCER_FAILED",
                "BINDING_UNSEALED", "CURRENT_STATE_UNSEALED", "NEGATIVE_COMPLETENESS_MISSING", "POLICY_DENIED"]
                and digest(db) == saved, "navigation diagnostics missing from summary")



    def cargo_paths():
        files = {"src/value.ts": value,
                 "good/Cargo.toml": '[package]\nname="good"\nversion="1.0.0"\nedition="2021"\n'
                                    '[lib]\npath="./lib/entry.rs"\n',
                 "good/lib/entry.rs": "pub fn owned() {}\n",
                 "bad/Cargo.toml": '[package]\nname="bad"\nversion="broken"\nedition="2021"\n',
                 "bad/src/lib.rs": "pub fn not_owned() {}\n"}
        db = index(setup("cargo-paths", files))
        ledger = {e["candidateIdentity"]: e for e in snapshot(db)["sidecar"]["discoveryLedger"]}
        require(ledger["rust:good/lib/entry.rs"]["analysisOutcome"] == "analyzed"
                and ledger["rust:bad/src/lib.rs"]["analysisOutcome"] == "unsupported",
                "Cargo version or package-relative target not checked")

    def uv_workspace():
        root = setup("uv-workspace", {
            "pyproject.toml": '[tool.uv.workspace]\nmembers = ["packages/*"]\n',
            "packages/main/pyproject.toml": '[project]\nname = "service"\n',
            "copy/pyproject.toml": '[project]\nname = "service"\n',
            "packages/main/api.py": mixed["src/tool.py"], "copy/alt.py": mixed["src/tool.py"],
            "src/value.ts": value})
        db = index(root)
        plane = snapshot(db)
        units = [n for n in plane["workspace"]["nodes"] if n["identity"] == "service"]
        require([node["id"] for node in units] == ["workspace:packages/main"],
                "undeclared duplicate evicted the uv workspace member")
        require(any(row["scope"].get("workspaceUnitId") == units[0]["id"]
                    for row in plane["sidecar"]["discoveryLedger"]
                    if row["candidateIdentity"] == "python:packages/main/api.py"),
                "uv member ownership lost from scope")
        require(any(d["code"] == "AMBIGUOUS_LAYOUT" for d in plane["workspace"]["diagnostics"]),
                "duplicate workspace diagnostic lost")
        blocked_recording(root, db, "ambiguous uv ownership")

    def sql_proposals():
        # A generic preview of the current file cannot attest a requested
        # proposal. Linux has an anchored SQL planner. Windows must refuse.
        root = sandbox / "sql-proposals"
        original = {"version": 1, "include": [], "exclude": [], "docsDirs": [], "migrationsDirs": [],
                    "testGlobs": [], "semanticProvider": "none", "blockingRules": []}
        config = root / ".semctx/config.json"
        write(config, original)
        write(root / "service.sql", "CREATE TABLE service (id INT);\n")
        observed = set()
        for pattern in ("*.sql", "service.sql"):
            proposal = {**original, "version": 2, "selectionMode": "globs-v1",
                        "include": [pattern], "languages": {"sql": "on"}}
            write(root / "inputs/proposal.json", proposal)
            before = {p: digest(p) for p in root.rglob("*") if p.is_file()}
            args = ["migrate", "config", "--proposal", "inputs/proposal.json", "--format", "json"]
            result = command(cli, root, env, *args)
            if os.name == "nt":
                require(result.returncode == 2 and not result.stdout
                        and b"outside native preview scope" in result.stderr, "ignored SQL proposal reported success")
            else:
                require(result.returncode == 0, "valid SQL proposal was refused")
                report = json.loads(result.stdout)
                plan = report["plan"]
                require(report["kind"] == "config_migration_report" and report["status"] == "PLANNED"
                        and report["operation"] == "plan" and not report["reasons"]
                        and plan["currentConfigDigest"] == "sha256:" + digest(config)
                        and plan["selectionDiff"]["unchanged"] == ["service.sql"], "missing SQL migration plan")
                observed.add((report["planDigest"], plan["proposedConfigDigest"]))
            unsupported = command(cli, root, env, *args[:-2], "--format", "text")
            require(unsupported.returncode == 2 and not unsupported.stdout and
                    b"outside native preview scope" in unsupported.stderr, "unsupported proposal was ignored")
            require({p: digest(p) for p in root.rglob("*") if p.is_file()} == before,
                    "SQL proposal preview changed the repository")
        if os.name != "nt":
            require(len({p for p, _ in observed}) == len({d for _, d in observed}) == 2,
                    "different proposals produced identical plans")

    def authored_sql():
        # A migration plus a versioned semantic model has no compiler roots.
        # Reproduce both the first publication and an update in the same store.
        root = setup("authored-sql", {"migrations/001.sql": "CREATE TABLE account (id INTEGER PRIMARY KEY);\n"})
        config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
        write(root / ".semctx/config.json", config)
        change = ("change change.account\n  statement: Confirm the accounting change\n"
                  "  status: active\n  requires_evidence: evidence.account\n")
        write(root / ".semctx/semantic/changes/change.account.sem", change)
        write(root / ".semctx/working/active-change.sem", change)
        evidence = root / ".semctx/semantic/evidence.sem"
        initial = "evidence evidence.account\n  statement: Query is reviewed\n  status: proposed\n"
        write(evidence, initial)
        # A visible model is insufficient if the declarations are ignored.
        state = root / ".semctx/verification-state.json"
        untouched = command(cli, root, env, "index", "--json")
        require(untouched.returncode == 1 and b"committed migrations and semantic files" in untouched.stderr
                and not untouched.stdout and not state.exists()
                and not list((root / ".semctx").glob("semctx.db*")),
                "missing SQL refusal or unexpected publication for uncommitted semantic inputs")
        write(root / ".gitattributes", "*.sql text eol=crlf\n*.sem text eol=crlf\n")
        git(root, "add", ".gitattributes")
        git(root, "add", "-f", ".semctx/config.json", ".semctx/semantic")
        git(root, "commit", "-qm", "declare proposed evidence")
        migration = root / "migrations/001.sql"
        for path in (migration, evidence):
            path.unlink()
            git(root, "checkout-index", "-u", "--", path.relative_to(root).as_posix())
            require(path.read_bytes().endswith(b"\r\n") and not git(root, "status", "--porcelain"),
                    "expected Git to supply clean CRLF inputs")
        db = index(root)
        stored = digest(db)
        require(observe(root, "status", "--json")["verdict"] == "FRESH", "unreadable SQL seal")
        health = observe(root, "index-health", "--json", expected=2)
        require(health["binding"]["status"] == "valid" and health["coverage"]["analyzed"] == 1
                and health["coverage"]["status"] == "partial"
                and health["reasonSummary"] == ["NEGATIVE_COMPLETENESS_MISSING"],
                "SQL health did not reproduce the migration or lost the coverage limit")
        require(observe(root, "verify", "diff", "--format", "json")["verdict"] == "PASS",
                "unchanged SQL comparison did not reproduce the published index")
        first = observe(root, "change", "verify", "change.account", "--json")
        require(first["verdict"] == "PARTIAL" and first["underlying"]["verdict"] == "PASS",
                "proposed SQL evidence satisfied the change")
        require(observe(root, "control", "plan", "change.account", "--json")["plan"]["blockedReason"]
                == "required_evidence_unsatisfied" and digest(db) == stored, "unbound proposed SQL plan")
        write(evidence, initial.replace("proposed", "tested"))
        git(root, "add", "-f", ".semctx/semantic/evidence.sem")
        git(root, "commit", "-qm", "record tested evidence")
        stale = observe(root, "status", "--json", expected=3)
        require(stale["verdict"] == "STALE" and not stale["canRunHighRiskControl"] and digest(db) == stored,
                "SQL model change retained authority")
        index(root)
        refreshed = digest(db)
        require(refreshed != stored and observe(root, "status", "--json")["verdict"] == "FRESH",
                "SQL index was not replaced")
        current = observe(root, "change", "verify", "change.account", "--json")
        require(current["verdict"] == "VERIFIED" and current["underlying"]["verdict"] == "PASS",
                "reindexed SQL change was not verified")
        comparison = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json")
        require(comparison["verdict"] == "PASS" and comparison["changedFiles"] == [".semctx/semantic/evidence.sem"],
                "the SQL base could not be reconstructed for a model-only change")
        require(observe(root, "control", "plan", "change.account", "--json")["plan"]["blockedReason"]
                == "target_architecture_missing", "missing SQL target was accepted")
        require(digest(db) == refreshed and not state.exists(),
                "read-only SQL check wrote durable state")
        for args in (("index", "--record", "--json"), ("verify", "diff", "--record", "--format", "json")):
            result = command(cli, root, env, *args)
            require(result.returncode == 1 and b"INVALID_TASK_INPUT" in result.stderr
                    and not result.stdout and not state.exists() and digest(db) == refreshed,
                    "the SQL preview recorded verification or replaced its index")
        ignored = evidence.parent / "ignored.sem"
        write(ignored, "")
        refusal = command(cli, root, env, "change", "verify", "change.account", "--json")
        require(refusal.returncode != 0 and b"VERIFIED" not in refusal.stdout and digest(db) == refreshed,
                "a verified SQL change survived an unbound model input")
        ignored.unlink()
        original_sql = migration.read_bytes()
        migration.write_bytes(original_sql + b"-- unverified local edit\n")
        changed = observe(root, "status", "--json", expected=3)
        require(changed["verdict"] == "STALE" and "ANALYSIS_INPUT_MISMATCH" in changed["reasons"]
                and not changed["canRunHighRiskControl"], "edited migration kept a fresh SQL binding")
        migration.write_bytes(original_sql)
        git_index = root / ".git/index"
        before = digest(git_index)
        require(observe(root, "status", "--json")["verdict"] == "FRESH" and digest(git_index) == before,
                "checking restored SQL bytes rewrote the Git index")
        write(evidence, initial)
        refused = command(cli, root, env, "index", "--json")
        require(refused.returncode == 1 and b"committed migrations and semantic files" in refused.stderr
                and not refused.stdout and digest(db) == refreshed and not state.exists(),
                "uncommitted semantic input replaced the clean SQL index")
        # A rename without content hunks must still be visible alongside a
        # model edit. A different file cannot borrow the migration's coverage.
        git(root, "mv", "migrations/001.sql", "migrations/002.sql")
        git(root, "add", "-f", ".semctx/semantic/evidence.sem")
        git(root, "commit", "-qm", "move migration and edit evidence")
        refreshed = digest(index(root))
        moved = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json")
        require(moved["verdict"] == "PASS" and moved["changedFiles"] == [
            ".semctx/semantic/evidence.sem", "migrations/001.sql", "migrations/002.sql"]
            and any("migrations/001.sql" in note for note in moved["unknowns"])
            and digest(db) == refreshed, "migration move lost from Git scope")
        write(root / "service.py", "def service(): return 42\n")
        git(root, "add", "service.py")
        git(root, "commit", "-qm", "edit an excluded file")
        refreshed = digest(index(root))
        outside = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json",
                          expected=3)
        require(outside["verdict"] == "BLOCK" and outside["changedFiles"] == ["service.py"]
                and any(f["rule"] == "analysis_scope_incomplete" and f["severity"] == "block"
                        and f["locations"] == [{"file": "service.py"}] for f in outside["findings"])
                and digest(db) == refreshed and not state.exists(), "SQL replay certified an excluded source")
        # Entering the compiler-backed path must preserve the same boundary.
        write(root / "src/value.ts", "const value = 1;\n")
        write(root / "service.py", "def service(): return 43\n")
        git(root, "add", "src/value.ts", "service.py")
        git(root, "commit", "-qm", "add TypeScript and edit an excluded source")
        refreshed = digest(index(root))
        mixed = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json",
                        expected=3)
        require(mixed["verdict"] == "BLOCK" and mixed["changedFiles"] == ["service.py", "src/value.ts"]
                and any(f["rule"] == "analysis_scope_incomplete" and f["severity"] == "block"
                        and f["locations"] == [{"file": "service.py"}] for f in mixed["findings"])
                and digest(db) == refreshed, "compiler replay certified an excluded source")
        for n, destination in enumerate(("migrations/003.sql", "dist/004.sql"), start=2):
            source = f"migrations/00{n}.sql"
            (root / destination).parent.mkdir(exist_ok=True)
            git(root, "mv", source, destination)
            write(root / "src/value.ts", f"const value = {n};\n")
            git(root, "add", "src/value.ts")
            git(root, "commit", "-qm", "move SQL while editing TypeScript")
            refreshed = digest(index(root))
            changed = observe(root, "verify", "diff", "--base", "HEAD^", "--head", "HEAD", "--format", "json",
                              expected=0 if n == 2 else 3)
            require(changed["changedFiles"] == sorted([source, destination, "src/value.ts"])
                    and digest(db) == refreshed, "compiler replay lost a migration move")
            if n == 2:
                require(changed["verdict"] == "PASS" and any(source in note for note in changed["unknowns"]),
                        "missing verified SQL preimage in the mixed comparison")
            else:
                require(changed["verdict"] == "BLOCK" and any(
                    f["rule"] == "analysis_scope_incomplete" and f["severity"] == "block"
                    and f["locations"] == [{"file": destination}, {"file": source}] for f in changed["findings"]),
                    "a move into an excluded directory received migration credit")

    def current_v1_edit():
        root = setup("v1-reindexed", {"src/value.ts": value})
        write(root / ".semctx/config.json", json.loads(
            (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
        write(root / "src/value.ts", value.replace("1", "2"))
        db = index(root)
        saved = digest(db)
        health = observe(root, "index-health", "--json", expected=2)
        require(health["binding"]["status"] == "valid" and health["freshness"]["verdict"] == "DIRTY_KNOWN"
                and health["coverage"]["status"] == "partial"
                and health["reasonSummary"] == ["NEGATIVE_COMPLETENESS_MISSING"], "current v1 edit not reproduced")
        write(root / "src/value.ts", value.replace("1", "3"))
        stale = observe(root, "index-health", "--json", expected=3)
        require(stale["freshness"]["verdict"] == "STALE" and stale["coverage"]["status"] == "insufficient"
                and digest(db) == saved, "v1 edit granted authority after a second change")

    def both_failures():
        files = {"src/value.ts": value, "bad/tsconfig.json": {"extends": "./absent.json"},
                 "bad/broken.ts": "import {value} from '../src/value';\nexport function broken() { value();\n"}
        root = setup("two-failures", files)
        db = index(root, partial=True)
        helper = snapshot(db)["sidecar"]
        bad = next(e for e in helper["discoveryLedger"] if e["candidateIdentity"] == "typescript:bad/broken.ts")
        require(bad["analysisOutcome"] == "failed"
                and any(reason.startswith("SOURCE_CONFIGURATION_") for reason in bad["analysisReasons"])
                and any(reason.startswith("SOURCE_PARSE_ERROR:") for reason in bad["analysisReasons"]),
                "configuration failure hidden by syntax failure")
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            require(not conn.execute("select 1 from nodes where file_path='bad/broken.ts' and kind='function'").fetchone()
                    and not conn.execute("select 1 from edges where from_id='mod:bad/broken.ts' and kind='imports'").fetchone(),
                    "a dual failure was recovered as syntax only")
        for key in ("capabilityProfiles", "producerResults", "factBatches"):
            require(all(e["scope"]["selectedPaths"] != ["bad/broken.ts"] for e in helper[key]),
                    "two failures granted completed analysis")

    def task_without_marker():
        root = setup("v1-task", {"src/value.ts": value, "README.md": "# Mixed example\n"})
        write(root / ".semctx/config.json", json.loads(
            (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
        db = index(root)
        saved = digest(db)
        task = command(cli, root, env, "task", "create", "--text", "Unrelated prompt", "--json")
        if task.returncode == 0:
            prepared = command(cli, root, env, "context", "prepare", json.loads(task.stdout)["id"], "--json")
            require(prepared.returncode == 0, "orphan v1 frame after unsupported request")
        else:
            require(task.returncode == 2 and digest(db) == saved, "rejected frame modified v1 data")

    def cargo_workspace():
        root = setup("cargo-members", {"src/value.ts": value, "Cargo.toml": '[workspace]\nmembers=["member"]\n',
                    "member/Cargo.toml": '[package]\nname="svc"\nversion="1.0.0"\nedition="2021"\n',
                    "member/src/lib.rs": "pub fn example() {}\n",
                    "copy/Cargo.toml": '[package]\nname="svc"\nversion="1.0.0"\nedition="2021"\n',
                    "copy/src/lib.rs": "pub fn sibling() {}\n"})
        db = index(root)
        plane = snapshot(db)
        names = [e["id"] for e in plane["workspace"]["nodes"] if e["identity"] == "svc"]
        require(names == ["workspace:member"], "declared Cargo member lost its workspace identity")
        require(plane["workspace"]["diagnostics"], "duplicate Cargo workspace not disclosed")
        blocked_recording(root, db, "ambiguous Cargo layout")


    def config_parent():
        files = {**mixed, "tsconfig.json": {"extends": "./base.json"},
                 "base.json": {"compilerOptions": {"target": "ES2022"}}}
        for partial in (False, True):
            root = setup("inheritance-" + str(partial), files)
            db = index(root, partial)
            ledger = snapshot(db)["sidecar"]["discoveryLedger"]
            require(any(e["candidateIdentity"] == "typescript:src/value.ts" and e["analysisOutcome"] == "analyzed"
                        for e in ledger), "valid JSON parent lost")
            with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
                require(conn.execute("select 1 from nodes where id='sym:function:src/value.ts:value'").fetchone(),
                        "valid inherited configuration lost symbols")
            write(root / "base.json", {"compilerOptions": {"target": "broken"}})
            if not partial:
                health = observe(root, "index-health", "--json", expected=3)
                require(health["freshness"]["verdict"] == "STALE", "change to parent missed")
            ledger = snapshot(index(root, partial))["sidecar"]["discoveryLedger"]
            require(any(e["candidateIdentity"] == "typescript:src/value.ts" and e["analysisOutcome"] == "failed"
                        and any(s.startswith("SOURCE_CONFIGURATION_INVALID:6046") for s in e["analysisReasons"])
                        for e in ledger), "invalid inherited configuration was ignored")

    def package_patterns():
        for i, pattern in enumerate((["./packages/*"], ["../escape"], "invalid", ["!packages/fixtures"], ["packages/**"])):
            files = {**mixed, "package.json": {"name": "app", "workspaces": pattern},
                     "packages/lib/package.json": {"name": "lib"}, "packages/lib/index.ts": value}
            for partial in (False, True):
                root = setup(f"patterns-{i}-{partial}", files)
                db = index(root, partial)
                workspace = snapshot(db)["workspace"]
                identities = {item["identity"] for item in workspace["nodes"]}
                require(identities == ({"lib"} if i == 2 else {"app", "lib"}),
                        "package pattern hid a valid package or admitted a malformed one")
                if i == 0:
                    require(not workspace["diagnostics"], "relative package glob refused")
                    child = next(e for e in workspace["nodes"] if e["identity"] == "lib")
                    require({"field": "workspaces[0]", "value": "./packages/*", "manifestPath": "package.json"}
                            in child["evidence"], "workspace declaration was not bound")
                else:
                    require(any(item["code"] == "AMBIGUOUS_LAYOUT" for item in workspace["diagnostics"]),
                            "unsupported package pattern not disclosed")
                    if not partial:
                        blocked_recording(root, db, "unsafe package pattern")

    def missing_reference_data():
        for name, query in (("absent", "delete from meta"), ("invalid", "update meta set value='{}'")):
            root = setup("references-" + name, mixed)
            db = index(root, partial=True)
            initial = observe(root, "index-health", "--json", expected=3)
            require(initial["binding"]["status"] == "absent" and initial["coverage"]["analyzed"] == 2,
                    "intact navigation data was not exposed")
            with closing(sqlite3.connect(db)) as conn:
                changed = conn.execute(query + " where key='plane_a_unresolved_reference_index_v1'").rowcount
                require(changed == 1, "missing reference metadata fixture")
                conn.commit()
            saved = digest(db)
            health = observe(root, "index-health", "--json", expected=3)
            require(health["binding"]["status"] == "invalid" and "BINDING_INVALID" in health["reasonSummary"]
                    and not health["candidates"] and health["coverage"]["analyzed"] == 0
                    and digest(db) == saved, "trusted missing or invalid references")

    def incomplete_members():
        for i, pattern in enumerate(("packages/**", "{apps,packages}/*", "packages/@(a|b)")):
            files = {**mixed, "package.json": {"name": "app", "workspaces": ["packages/*", pattern]},
                     "packages/a/package.json": {"name": "shared"}, "packages/a/value.ts": value,
                     "packages/nested/b/package.json": {"name": "shared"}, "packages/nested/b/copy.ts": value}
            for partial in (False, True):
                root = setup(f"incomplete-members-{i}-{partial}", files)
                db = index(root, partial)
                workspace = snapshot(db)["workspace"]
                require({e["identity"] for e in workspace["nodes"]} == {"app"},
                        "a partially understood list decided a conflict")
                problems = [d for d in workspace["diagnostics"] if d["code"] == "AMBIGUOUS_LAYOUT"]
                require(any(set(d["roots"]) == {"packages/a", "packages/nested/b"} for d in problems)
                        and any(d["roots"] == [pattern] for d in problems), "missing pattern or collision warning")
                if not partial:
                    blocked_recording(root, db, "incomplete members")

    def negated_member():
        for i, patterns in enumerate((["packages/*", "!packages/fixtures"], ["!packages/fixtures", "packages/*"])):
            files = {**mixed, "package.json": {"name": "app", "workspaces": patterns},
                     "packages/fixtures/package.json": {"name": "shared"},
                     "packages/fixtures/value.ts": value, "other/package.json": {"name": "shared"},
                     "other/copy.ts": value}
            for partial in (False, True):
                root = setup(f"negation-{i}-{partial}", files)
                db = index(root, partial)
                workspace = snapshot(db)["workspace"]
                require({e["identity"] for e in workspace["nodes"]} == {"app"},
                        "a negated root won a duplicate identity")
                problems = [d for d in workspace["diagnostics"] if d["code"] == "AMBIGUOUS_LAYOUT"]
                require(any(set(d["roots"]) == {"packages/fixtures", "other"} for d in problems),
                        "duplicate identity was not reported")
                if not partial:
                    blocked_recording(root, db, "negated package")

    def config_chain():
        files = {**mixed, "tsconfig.json": {"extends": "./settings/intermediate.json"},
                 "settings/intermediate.json": '{"extends":"../base.json", /* comment */}\n',
                 "base.json": {"compilerOptions": {"target": "ES2022"}}}
        for partial in (False, True):
            for exclude in ([], ["base.json"]):
                root = setup(f"parents-{partial}-{len(exclude)}", files, exclude)
                plane = snapshot(index(root, partial))
                item = next(e for e in plane["sidecar"]["discoveryLedger"]
                            if e["candidateIdentity"] == "typescript:src/value.ts")
                if exclude:
                    require(item["analysisOutcome"] == "failed"
                            and any(s.startswith("SOURCE_CONFIGURATION_INVALID:5083") for s in item["analysisReasons"]),
                            "excluded parent was accepted")
                else:
                    require(item["analysisOutcome"] == "analyzed", "valid inherited parent was lost")

    completed = []
    for case in (disabled_languages, excluded_members, incomplete_members, negated_member, config_chain, config_parent, package_patterns, missing_reference_data,
                 history, dirty, navigation, declarations, excluded, inline_rust, cjs, node_next,
                 stale_baseline, failed_files, workspace, unsupported_rust, task_scope,
                 divergent, javascript_config, rust_off, ambiguous_record, semantic_history, recovered_import,
                 ts_only_config, historical_v1, damaged_navigation, overlapping_targets,
                 local_markers, python_markers, rust_markers, rust_marker_roles, shared_markers,
                 unsealed_range, partial_reasons, cargo_paths, uv_workspace,
                 authored_sql, sql_proposals, current_v1_edit, both_failures, task_without_marker, cargo_workspace, identity_collisions):
        if cases is None or case.__name__ in cases:
            case()
            completed.append(case.__name__)
            print("Passed mixed regression", case.__name__, flush=True)
    return completed
