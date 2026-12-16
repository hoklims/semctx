"""Negative controls for usage reporting. No historical run counts as current CI."""

import copy
import json
import os
import sqlite3
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

import check_ordinary
from check_projects import MODULES, check_change, check_context, plan_digest, validate_plan
from compare_native import checker_hashes, digest
from qualify_bundle import FILES, SUFFIX, check_index_tests, check_report, inventory
from usage_report import (BASE, TASKS, check_booking, check_ci_subject, check_projects, check_self, check_suite,
                          compare_rows, markdown)


class ComparisonSubject(unittest.TestCase):
    def test_pull_request_requires_the_event_head_even_when_the_merge_matches(self):
        head, merge = "a" * 40, "b" * 40
        with tempfile.TemporaryDirectory() as temporary, patch("usage_report.git", return_value=head) as git:
            path = Path(temporary) / "event.json"
            env = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_EVENT_PATH": str(path), "GITHUB_SHA": merge}
            receipt = {"source": head, "dirty": False}
            with patch.dict(os.environ, env):
                path.write_text(json.dumps({"pull_request": {"head": {"sha": head}}}), encoding="utf-8")
                check_ci_subject(receipt, SUFFIX)
                with self.assertRaisesRegex(ValueError, "wrong CI subject"):
                    check_ci_subject(dict(receipt, source=merge), SUFFIX)
                git.return_value = merge
                with self.assertRaisesRegex(ValueError, "wrong CI subject"):
                    check_ci_subject(receipt, SUFFIX)
                with self.assertRaisesRegex(ValueError, "wrong CI subject"):
                    check_ci_subject(dict(receipt, source=merge), SUFFIX)
                git.return_value = head
                os.environ["GITHUB_SHA"] = head
                for bad in (merge, head[:8], None):
                    path.write_text(json.dumps({"pull_request": {"head": {"sha": bad}}}), encoding="utf-8")
                    with self.subTest(bad=bad), self.assertRaises(ValueError):
                        check_ci_subject(receipt, SUFFIX)
                path.write_text("{}", encoding="utf-8")
                with self.assertRaises(KeyError):
                    check_ci_subject(receipt, SUFFIX)
                path.unlink()
                with self.assertRaises(FileNotFoundError):
                    check_ci_subject(receipt, SUFFIX)

    def test_push_still_requires_the_triggering_commit_clean_source_and_native_platform(self):
        head = "a" * 40
        env = {"GITHUB_EVENT_NAME": "push", "GITHUB_SHA": head}
        receipt = {"source": head, "dirty": False}
        with patch.dict(os.environ, env), patch("usage_report.git", return_value=head):
            check_ci_subject(receipt, SUFFIX)
            for bad, suffix in [(dict(receipt, dirty=True), SUFFIX), (receipt, "" if SUFFIX else ".exe")]:
                with self.assertRaisesRegex(ValueError, "wrong CI subject"):
                    check_ci_subject(bad, suffix)
            os.environ["GITHUB_SHA"] = "b" * 40
            with self.assertRaisesRegex(ValueError, "wrong CI subject"):
                check_ci_subject(receipt, SUFFIX)


class MixedExecution(unittest.TestCase):
    def test_isolated_groups_are_both_awaited_and_either_failure_propagates(self):
        for failing in (None, "regressions", "tasks"):
            with self.subTest(failing=failing):
                self.check_groups(failing)

    def check_groups(self, failing):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            program = root / "cli"
            env = {"prior": "unchanged"}
            together = threading.Barrier(2, timeout=10)

            def group(name):
                def run(cli, folder, settings, command, require):
                    self.assertEqual(cli, program)
                    self.assertIs(command, check_ordinary.command)
                    self.assertIs(require, check_ordinary.require)
                    self.assertEqual(folder.parent, root)
                    self.assertTrue(folder.is_dir())
                    settings["owner"] = name
                    (folder / "test").write_text(name, encoding="utf-8")
                    together.wait()
                    self.assertEqual(settings["owner"], name)
                    self.assertEqual((folder / "test").read_text(encoding="utf-8"), name)
                    (folder / "done").touch()
                    if failing == name:
                        raise ValueError(f"{name} failed")
                    return [name]
                return run

            with patch.object(check_ordinary, "run_cases", group("regressions")), \
                    patch.object(check_ordinary, "run_task_cases", group("tasks")):
                if failing:
                    with self.assertRaisesRegex(ValueError, f"{failing} failed"):
                        check_ordinary.run_mixed_suites(program, root, env)
                else:
                    self.assertEqual(check_ordinary.run_mixed_suites(program, root, env),
                                     (["regressions"], ["tasks"]))
            self.assertEqual(len(list(root.glob("*/done"))), 2)
            self.assertEqual(env, {"prior": "unchanged"})


class BundleEvidence(unittest.TestCase):
    def test_preview_index_tests_must_run_once_per_expected_name(self):
        names = [
            "rust_risk_marker_keeps_partial_analysis_usable",
            "an_exclusion_cannot_hide_active_typescript_from_the_compiler",
            "excluded_python_requires_a_fresh_discovery_before_verification",
            "cli_and_mcp_observe_source_drift_without_rewriting_the_index",
        ]
        for target, filtered in [("win32-x64", 65), ("linux-x64", 66), ("linux-arm64", 66)]:
            rows = [f"test verify::native_preview::{name} ... ok" for name in names]
            roster = [f"verify::native_preview::{name}: test" for name in names]
            roster.extend(f"general_{i}: test" for i in range(filtered))
            listing = "\n".join([*roster, "", f"{len(roster)} tests, 0 benchmarks"])
            result = (f"test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; "
                      f"{filtered} filtered out; finished in 9.40s")
            output = "\r\n".join(["", "running 4 tests", *rows, "", result, ""])
            self.assertEqual(check_index_tests(target, listing, output), sorted(names))
            for bad in ["", listing.replace(roster[1], roster[0]),
                        listing.replace(roster[0], "other: test"),
                        listing.replace(roster[-1], "verify::native_preview::new_test: test"),
                        listing.replace("0 benchmarks", "1 benchmark")]:
                with self.subTest(target=target, bad=bad), self.assertRaises(ValueError):
                    check_index_tests(target, bad, output)
            for bad in [
                "", "running 0 tests\n", output.replace("running 4 tests", "running 0 tests"),
                output.replace(rows[0], ""), output.replace(rows[0], rows[1]),
                output.replace(rows[3], rows[3].replace(" ... ok", " ... ignored")),
                output.replace("0 ignored", "1 ignored"), output.replace("0 failed", "1 failed"),
                output.replace("0 measured", "1 measured"), output.replace("4 passed", "3 passed"),
                output.replace(f"{filtered} filtered", "0 filtered"),
                output.replace(f"{filtered} filtered", f"{filtered + 1} filtered"),
                output.replace("native_preview::", "other::"), output.replace(result, ""),
                output + "\n" + result, output + "\n" + rows[2], output + "\npanicked at unknown",
            ]:
                with self.subTest(target=target, bad=bad), self.assertRaises(ValueError):
                    check_index_tests(target, listing, bad)

    def test_only_the_observed_native_programs_and_platform_can_supply_the_result(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "typescript-sdk").mkdir()
            for name in FILES:
                (root / name).write_bytes(b"fixture")
            expected = inventory(root)
            outputs = {key: {"path": str(root / key), "sha256": sha} for key, sha in expected.items()}
            report = {"status": "qualified", "host_activation": "not_observed", "cases": [{}] * 13,
                      "os": "ubuntu-24.04-arm", "host_os": "linux", "host_arch": "aarch64",
                      "artifacts": list(outputs.values()),
                      "runtime": {"kind": "native", "cli": outputs["semctx" + SUFFIX],
                                  "mcp": outputs["semctx-mcp" + SUFFIX]}}
            check_report("linux-arm64", root, expected, report)
            for altered in ({"os": "ubuntu-latest"}, {"host_arch": "x86_64"}, {"host_os": "windows"},
                            {"status": "failed"}, {"cases": report["cases"][:-1]},
                            {"artifacts": report["artifacts"][1:]},
                            {"runtime": dict(report["runtime"], mcp=report["runtime"]["cli"])},
                            {"runtime": dict(report["runtime"], kind="interpreter")}):
                with self.assertRaises(ValueError):
                    check_report("linux-arm64", root, expected, report | altered)
            companion = root / ("semctx-typescript-indexer" + SUFFIX)
            companion.touch()
            with self.assertRaisesRegex(ValueError, "unexpected private runtime"):
                check_report("linux-arm64", root, expected, report)
            companion.unlink()
            (root / "typescript-sdk/sdk-input.json").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "inventory changed"):
                check_report("linux-arm64", root, expected, report)


class UsageEvidence(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.case = {"name": "billing", "root": self.temp.name, "symbol": "total", "path": "billing.ts",
                     "base": "a" * 40, "head": "b" * 40, "verdict": "BLOCK", "rule": "analysis_scope_incomplete",
                     "requiredTests": []}
        self.change = {k: self.case[k] for k in ("base", "head", "verdict")}
        self.change.update(mergeBase=self.case["base"], changedFiles=["billing.ts"],
                           findings=[{"severity": "block", "rule": "analysis_scope_incomplete"}])
        self.row = {k: self.case[k] for k in ("name", "base", "head", "verdict", "rule")}
        self.row.update(frame=True, context=True, mcp=True, afterContext="FRESH", afterMcp="FRESH",
                        patchSha256="4" * 64, statusExit=0, untracked=0, untrackedPacks=0, gitCleanAfterMcp=True,
                        seconds={k: 0.125 for k in ("index", "status", "verify", "task", "context",
                                                    "afterContext", "mcp", "afterMcp")},
                        sourceOutcomes={"analyzed": 1, "selected": 2, "candidates": 4,
                                        "excluded": 2, "unsupported": 1, "failed": 0, "disabled": 0},
                        statusReasons=[], changed=1, reads=1, analyzed=1, selected=2, linkedTests=0, outcome="passed")
        self.files = {"semctx": "1" * 64, "semctx-r0-probe": "2" * 64}
        if os.name == "nt":
            self.files = {k + ".exe": v for k, v in self.files.items()}
        self.result = {"schema": 1, "candidateArtifacts": self.files.copy(), "planSha256": plan_digest([self.case]),
                       "producers": checker_hashes(*MODULES),
                       "checkerSha256": digest(Path(__file__).with_name("check_projects.py")),
                       "projects": [self.row], "qualified": False, "rolloutAuthorized": False}

    def check_field(self):
        return check_projects(self.result, [self.case], self.files)

    def test_portable_expectations_do_not_require_the_original_checkout(self):
        offline = {k: v for k, v in self.case.items() if k != "root"}
        self.assertEqual(self.check_field(), check_projects(self.result, [offline], self.files))
        with self.assertRaises(RuntimeError):
            validate_plan([{**offline, "root": "missing"}], executing=True)
        for change in ({"rule": 1}, {"svelteConfigSha256": "bad"}):
            with self.assertRaises(RuntimeError):
                validate_plan([{**offline, **change}])
        for change in ({"symbol": "other"}, {"svelteConfigSha256": "1" * 64}):
            with self.assertRaises(ValueError):
                check_projects(self.result, [{**offline, **change}], self.files)
        for change in ({"svelteConfigSha256": "1" * 64},
                       {"sourceOutcomes": {**self.row["sourceOutcomes"], "unsupported": 0}}):
            with self.assertRaises(ValueError):
                check_projects({**self.result, "projects": [{**self.row, **change}]}, [offline], self.files)

    def test_graph_ids_must_belong_to_the_displayed_files_and_reachable_functions(self):
        root = Path(self.temp.name)
        (root / ".semctx").mkdir()
        db = sqlite3.connect(root / ".semctx/semctx.db")
        try:
            db.executescript("""
                CREATE TABLE nodes(id,kind,name,file_path);
                CREATE TABLE edges(from_id,kind,to_id);
                CREATE TABLE meta(key,value);
                CREATE TABLE evidence(id,file_path,start_line,end_line,source_kind);
                INSERT INTO nodes VALUES ('fn','function','total','billing.ts'),
                  ('helper','function','sum','helper.ts'),('decoy','function','noise','other.ts'),
                  ('spec','test','billing.test.ts','billing.test.ts'),('wrong','test','other.test.ts','other.test.ts');
                INSERT INTO edges VALUES ('mod:billing.ts','declares','fn'),('fn','calls','helper'),
                  ('helper','tested_by','spec'),('decoy','tested_by','spec'),('helper','tested_by','wrong');
                INSERT INTO evidence VALUES ('e','billing.ts',2,3,'code'),('t','billing.test.ts',1,2,'test');
            """)
            ledger = [{"candidateIdentity": "typescript:billing.ts", "selectionDecision": "selected",
                       "analysisOutcome": "analyzed"}]
            db.execute("INSERT INTO meta VALUES ('plane_a_index_snapshot_v1',?)",
                       (json.dumps({"sidecar": {"discoveryLedger": ledger}}),))
            db.commit()
        finally:
            db.close()
        pack = {"primaryNodes": [{"id": "fn", "filePath": "billing.ts", "name": "total", "kind": "function"},
                                 {"id": "helper", "filePath": "helper.ts", "name": "sum", "kind": "function"}],
                "relevantTests": [{"id": "spec", "filePath": "billing.test.ts", "name": "billing.test.ts", "kind": "test"}],
                "recommendedReads": [{"path": "billing.ts", "evidenceIds": ["e"]}],
                "authoritativeClaims": [], "hardConstraints": [], "impactPaths": [{"nodeIds": ["fn", "helper"]}],
                "evidence": [{"id": "e", "filePath": "billing.ts", "startLine": 2, "endLine": 3, "sourceKind": "code"},
                             {"id": "t", "filePath": "billing.test.ts", "startLine": 1, "endLine": 2, "sourceKind": "test"}]}
        check_context(self.case, root, pack)
        for field, foreign in (("primaryNodes", "decoy"), ("relevantTests", "wrong")):
            altered = copy.deepcopy(pack)
            altered[field][0]["id"] = foreign
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                check_context(self.case, root, altered)
        with self.assertRaises(RuntimeError):
            check_context(self.case, root, {**pack, "impactPaths": []})

    def test_domain_refusal_is_an_observation_and_never_permission(self):
        check_change(self.case, ["billing.ts"], 3, self.change)
        self.assertEqual(self.check_field()[0]["verdict"], "BLOCK")
        for code in (0, 1, 2):
            with self.assertRaises(RuntimeError):
                check_change(self.case, ["billing.ts"], code, self.change)
        for override in ({"verdict": "PASS"}, {"readinessError": "INTERNAL_ERROR"}, {"head": "e" * 40},
                         {"changedFiles": []}, {"findings": []},
                         {"findings": [{"rule": "index_binding_stale", "severity": "block"}]}):
            with self.subTest(override=override), self.assertRaises(RuntimeError):
                check_change(self.case, ["billing.ts"], 3, {**self.change, **override})

    def test_a_real_warning_differs_from_a_wrong_cause_or_a_false_pass(self):
        warn = {**self.case, "verdict": "WARN"}
        observed = {**self.change, "verdict": "WARN",
                    "findings": [{"severity": "warn", "rule": warn["rule"]}]}
        check_change(warn, ["billing.ts"], 0, observed)
        with self.assertRaises(RuntimeError):
            check_change(warn, ["billing.ts"], 0, {**observed, "findings": []})
        with self.assertRaises(RuntimeError):
            check_change({**warn, "verdict": "PASS", "rule": None}, ["billing.ts"], 0,
                         {**observed, "verdict": "PASS"})

    def test_cannot_launder_an_orphan_frame_a_stale_pack_or_an_mcp_error(self):
        self.check_field()
        for delta in ({"context": False}, {"mcp": False}, {"afterContext": "STALE"}, {"afterMcp": "STALE"},
                      {"statusExit": 3}, {"error": "INTERNAL_ERROR"}, {"verdict": "PASS"}):
            self.result["projects"] = [{**self.row, **delta}]
            with self.subTest(delta=delta), self.assertRaises(ValueError):
                self.check_field()
        self.result["projects"] = [{**self.row, "mcp": False, "outcome": "failed",
                                    "phase": "MCP", "error": "RuntimeError"}]
        self.assertEqual(self.check_field()[0]["outcome"], "failed")

    def test_reuse_requires_a_clean_checkout_after_context(self):
        self.check_field()
        for key in ("untracked", "untrackedPacks"):
            for value in (1, -1, False, None):
                row = self.row.copy()
                if value is None:
                    del row[key]
                else:
                    row[key] = value
                self.result["projects"] = [row]
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    self.check_field()

    def test_mcp_requires_a_clean_checkout_and_complete_timings(self):
        self.check_field()
        for delta in ({"gitCleanAfterMcp": False}, {"gitCleanAfterMcp": 1}, {"gitCleanAfterMcp": None},
                      {"seconds": {}}, {"seconds": {"index": 1.0}},
                      *({"seconds": {**self.row["seconds"], "mcp": value}}
                        for value in (float("inf"), float("nan"), -1, True, "0.5"))):
            self.result["projects"] = [{**self.row, **delta}]
            with self.subTest(delta=delta), self.assertRaises(ValueError):
                self.check_field()

    def test_no_credit_for_other_inputs_or_missing_reports(self):
        for delta in ({"rolloutAuthorized": True}, {"qualified": True}, {"planSha256": "0" * 64}, {"producers": {}},
                      {"candidateArtifacts": {}}, {"projects": []}, {"projects": [self.row, self.row]}):
            with self.subTest(delta=delta), self.assertRaises(ValueError):
                check_projects({**self.result, **delta}, [self.case], self.files)
        for bad in ([], [self.case, self.case], [{**self.case, "head": "HEAD"}]):
            with self.assertRaises(RuntimeError):
                validate_plan(bad)
        with self.assertRaises(ValueError):
            check_suite("task", TASKS[:-1] + [TASKS[0]], TASKS)

    def test_booking_uses_expected_paths_instead_of_fixed_counts(self):
        expected = [{"id": "book", "expect": {"requiredReads": ["right.ts"], "forbiddenReads": ["decoy.ts"],
                                              "requiredTests": ["right.test.ts"]}}]
        one = {"case": "book", "reads": ["right.ts"], "tests": ["right.test.ts"], "stableIgnoringGenerationTime": True}
        check_booking([one], expected)
        for bad in ({"reads": ["wrong.ts"]}, {"reads": ["right.ts", "decoy.ts"]},
                    {"tests": ["wrong.test.ts"]}, {"stableIgnoringGenerationTime": False}):
            with self.assertRaises(ValueError):
                check_booking([{**one, **bad}], expected)

    def test_an_incomplete_self_report_or_admission_cannot_pass(self):
        comparison = {"candidateArtifacts": self.files, "source": "a" * 40, "referenceCli": "d" * 64}
        coverage = {"selected": 10, "analyzed": 9, "disabled": 0, "unsupported": 0, "failed": 1}
        diff = {k: {"missing": [], "changed": [], "extra": []} for k in ("nodes", "edges", "evidence", "claims", "ledger")}
        diff.update(graph=True, references=True, workspace=True, ledgerDifferences=[])
        snapshot = {"candidate": "1" * 64, "compiler": "2" * 64, "revision": comparison["source"],
                    "cleanSource": True, "completed": True,
                    "producers": checker_hashes("check_self.py", "check_ordinary.py", "check_mixed_tasks.py",
                                               "check_mixed_regressions.py"),
                    "reference": comparison["referenceCli"], "admitted": False, "unchanged": True, "coverage": coverage,
                    "status": {"verdict": "UNSEALED", "exit": 3}, "verify": {"verdict": "BLOCK", "exit": 3},
                    "semantic": {"exit": 0}, "health": {"exit": 3, "coverage": coverage},
                    "graphHash": "abc", "referenceGraphHash": "abc", "differences": diff,
                    "extendedRust": {"coverage": coverage, "originalRowsPreserved": True, "files": 2, "symbols": 3,
                                     "status": "UNSEALED", "verify": "BLOCK", "admitted": False}}
        self.assertFalse(check_self(snapshot, comparison)["admitted"])
        for bad in ({"extendedRust": {}}, {"compiler": "0" * 64}, {"admitted": True},
                    {"completed": False}, {"cleanSource": False}, {"producers": {}},
                    {"unchanged": False}, {"verify": {"exit": 3, "verdict": "PASS"}},
                    {"extendedRust": {**snapshot["extendedRust"], "verify": "PASS"}}):
            with self.assertRaises((ValueError, KeyError)):
                check_self({**snapshot, **bad}, comparison)

    def test_speed_is_measured_for_each_step_and_for_complete_runs(self):
        rows = []
        for name in BASE + [f"volume-{i}" for i in range(1, 5)]:
            arm = {"status": "FRESH", "exits": [0, 0, 0], "verdict": "PASS",
                   "seconds": {"index": 10, "status": 1, "verify": 1}}
            row = {"case": name, "reference": arm, "candidate": copy.deepcopy(arm),
                   "match": True, "sameGraph": True, "sameReport": True,
                   "equal": dict.fromkeys(("discovery", "analysis", "workspace", "ledger", "unresolvedReferences"), True)}
            if name == "syntax":
                row.update(match=False, candidate={"exits": [1, None, None], "graph": None, "verdict": None})
            rows.append(row)
        for row, index, verify in zip(rows[-4:], [1, 2, 3, 5], [40, 20, 10, 30], strict=True):
            row["candidate"]["seconds"].update(index=index, verify=verify)
        times = compare_rows(rows)
        self.assertEqual(times["index"]["candidate"], 2.5)
        # Sorted paired totals are 14, 23, 36 and 42 seconds.
        self.assertEqual(times["total"]["candidate"], (23 + 36) / 2)
        self.assertGreater(times["total"]["candidate"], times["total"]["reference"])
        with self.assertRaises(ValueError):
            compare_rows(rows[:-1])
        rows[-1]["candidate"]["seconds"]["verify"] = float("nan")
        with self.assertRaises(ValueError):
            compare_rows(rows)

    def test_untested_projects_and_qualification_are_explicit(self):
        summary = {"self": {"withRust": {"selected": 2, "analyzed": 1}}, "source": "a" * 40, "dirty": True,
                   "artifacts": self.files, "projects": None, "completed": {"regressions": [], "tasks": []},
                   "booking": [], "seconds": {}}
        text = markdown(summary)
        self.assertIn("Not run", text)
        self.assertIn("Not assessed", text)
        self.assertNotIn("100%", text)
        summary["projects"] = [self.row]
        text = markdown(summary)
        self.assertIn("Untracked after CLI", text)
        self.assertIn("Clean Git after MCP", text)
        self.assertIn("| billing | True | FRESH | 0 | True | FRESH | True | 0 | BLOCK |", text)


if __name__ == "__main__":
    unittest.main()
