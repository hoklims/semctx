"""Summarize observed behavior of the private native build, never release eligibility."""

import argparse
import json
import math
import os
import re
import statistics
import sys
from pathlib import Path

from check_projects import MODULES, plan_digest, validate_plan
from compare_native import ROOT, SUFFIX, checker_hashes, digest, git, write


# Keep the expected coverage separate from the lists of executed callbacks.
REGRESSIONS = """disabled_languages excluded_members incomplete_members negated_member config_chain config_parent
package_patterns missing_reference_data history dirty navigation declarations excluded inline_rust cjs node_next
stale_baseline failed_files workspace unsupported_rust task_scope divergent javascript_config rust_off
ambiguous_record semantic_history recovered_import ts_only_config historical_v1 damaged_navigation
overlapping_targets local_markers python_markers rust_markers rust_marker_roles shared_markers
unsealed_range partial_reasons cargo_paths uv_workspace current_v1_edit
both_failures task_without_marker cargo_workspace identity_collisions authored_sql sql_proposals""".split()
TASKS = """typescript javascript python rust pure_python homonyms wrong_target stale navigation unsupported
corrupt incidental_name punctuation nested_methods incidental_tokens unrelated_failure profile reindexed_edit
call_graph decorated_paths incomplete_paths fresh_not_reproduced mixed_v1_replay simple_v1""".split()
BASE = "payment call coverage marker javascript mixed paths missing syntax".split()
OBSERVATIONS = ("comparison", "consumer", "booking", "booking-full", "booking-tasks", "partial")
BENCH = ROOT / "examples/sample-typescript-repo/semctx-bench.json"


def check(ok, message):
    if not ok:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_bytes())


def check_suite(name, observed, expected):
    check(isinstance(observed, list) and sorted(observed) == sorted(expected), "missing or repeated " + name)


def check_booking(observed, cases):
    check_suite("booking task", [row["case"] for row in observed], [case["id"] for case in cases])
    for case in cases:
        row = next(r for r in observed if r["case"] == case["id"])
        target = case["expect"]
        check(row["stableIgnoringGenerationTime"] is True, "unstable booking result")
        check(set(target["requiredReads"]) <= set(row["reads"]) and
              set(target["forbiddenReads"]).isdisjoint(row["reads"]), "wrong booking reads")
        check(set(target.get("requiredTests", [])) <= set(row["tests"]), "missing booking test")
        calls = target.get("requiredImpactPathContains", [])
        check(not calls or any(all(name in route for name in calls) for route in row["calls"]), "missing booking route")
        check(not target.get("requiredContradictions") or row["contradictions"], "missing contradiction")


def compare_rows(rows):
    volumes = [f"volume-{i}" for i in range(1, 5)]
    check([r["case"] for r in rows] == BASE + volumes, "incomplete comparison, run with --volume")
    for row in rows:
        new, old = row["candidate"], row["reference"]
        if row["case"] == "syntax":
            check(row["match"] is False and old["verdict"] == "PASS" and old["exits"] == [0, 0, 0]
                  and new["exits"] == [1, None, None] and new["graph"] is None and new["verdict"] is None,
                  "malformed-input behavior changed")
            continue
        check(row["match"] is True and row["sameGraph"] is True and row["sameReport"] is True and
              all(row["equal"][k] is True for k in ("discovery", "analysis", "workspace", "ledger", "unresolvedReferences"))
              and new["status"] == old["status"] == "FRESH" and new["verdict"] == old["verdict"]
              and new["verdict"] in ("PASS", "WARN", "BLOCK") and
              new["exits"] == old["exits"] == [0, 0, 3 if new["verdict"] == "BLOCK" else 0],
              "unverified comparison " + row["case"])
    times = {}
    for key in ("index", "status", "verify", "total"):
        times[key] = {}
        for arm in ("reference", "candidate"):
            samples = []
            for row in rows[-4:]:
                t = row[arm]["seconds"]
                values = [t[k] for k in ("index", "status", "verify")]
                check(all(type(v) in (float, int) and math.isfinite(v) and v > 0 for v in values), "invalid timing")
                samples.append(sum(values) if key == "total" else t[key])
            times[key][arm] = statistics.median(samples)
    return times


def check_self(snapshot, comparison):
    files = comparison["candidateArtifacts"]
    suffix = ".exe" if "semctx.exe" in files else ""
    check(snapshot["cleanSource"] is True and snapshot["completed"] is True and
          snapshot["producers"] == checker_hashes("check_self.py", "check_ordinary.py", "check_mixed_tasks.py",
                                                "check_mixed_regressions.py"), "incomplete or different self checker")
    check(snapshot["revision"] == comparison["source"] and snapshot["reference"] == comparison["referenceCli"]
          and snapshot["candidate"] == files["semctx" + suffix]
          and snapshot["compiler"] == files["semctx-r0-probe" + suffix], "self-index belongs to a different build")
    ext = snapshot["extendedRust"]
    check(snapshot["unchanged"] is True and snapshot["admitted"] is False and ext["admitted"] is False
          and snapshot["status"]["verdict"] == ext["status"] == "UNSEALED"
          and snapshot["verify"]["verdict"] == ext["verify"] == "BLOCK"
          and all(snapshot[k]["exit"] == 3 for k in ("status", "verify", "health"))
          and snapshot["semantic"]["exit"] == 0 and snapshot["health"]["coverage"] == snapshot["coverage"]
          and ext["originalRowsPreserved"] is True and ext["files"] > 0 and ext["symbols"] > 0,
          "partial navigation did not maintain its safety boundary")
    diff = snapshot["differences"]
    check(snapshot["graphHash"] == snapshot["referenceGraphHash"]
          and all(diff[k] is True for k in ("graph", "references", "workspace"))
          and all(diff[k][delta] == [] for k in ("nodes", "edges", "evidence", "claims")
                  for delta in ("missing", "extra", "changed"))
          and diff["ledger"]["missing"] == diff["ledger"]["extra"] == [], "self-index changed stored facts")
    for coverage in (snapshot["coverage"], ext["coverage"]):
        check(0 < coverage["analyzed"] < coverage["selected"] and coverage["failed"] > 0 and
              coverage["selected"] == sum(coverage[k] for k in ("analyzed", "unsupported", "failed", "disabled")),
              "inconsistent partial coverage")
    return {"navigation": "partial", "verification": "BLOCK", "admitted": False,
            "coverage": snapshot["coverage"], "withRust": ext["coverage"],
            "diagnosticDifferences": len(diff["ledgerDifferences"])}


def check_projects(result, plan, files):
    validate_plan(plan)
    check(result["schema"] == 1 and result["candidateArtifacts"] == files and result["planSha256"] == plan_digest(plan)
          and result["producers"] == checker_hashes(*MODULES)
          and result["checkerSha256"] == digest(Path(__file__).with_name("check_projects.py"))
          and result["qualified"] is False and result["rolloutAuthorized"] is False, "wrong field plan or runtime")
    rows = result["projects"]
    check_suite("project", [p["name"] for p in rows], [p["name"] for p in plan])
    for case in plan:
        row = next(p for p in rows if p["name"] == case["name"])
        check(row["base"] == case["base"] and row["head"] == case["head"], "wrong field range")
        if "sourceOutcomes" in row:
            c = row["sourceOutcomes"]
            check(all(type(c[k]) is int and c[k] >= 0 for k in (
                "selected", "analyzed", "unsupported", "failed", "disabled", "excluded", "candidates"))
                and c["analyzed"] == row["analyzed"] and c["selected"] == row["selected"]
                and c["candidates"] == c["selected"] + c["excluded"]
                and c["selected"] == c["analyzed"] + c["unsupported"] + c["failed"] + c["disabled"],
                "wrong field coverage")
            check(row.get("svelteConfigSha256") == case.get("svelteConfigSha256"), "wrong generated configuration")
        if row["outcome"] == "failed":
            check(row.get("phase") and row.get("error"), "missing failure details")
            continue
        seconds = row.get("seconds")
        check(isinstance(seconds, dict)
              and set(seconds) == {"index", "status", "verify", "task", "context", "afterContext", "mcp", "afterMcp"}
              and all(type(t) in (int, float) and t >= 0 and math.isfinite(t) for t in seconds.values()),
              "incomplete or invalid project timings")
        check(row["outcome"] == "passed" and "sourceOutcomes" in row and not row.get("error") and not row.get("phase")
              and all(row[k] is True for k in ("frame", "context", "mcp"))
              and row.get("gitCleanAfterMcp") is True
              and row["verdict"] == case["verdict"] and row["rule"] == case["rule"]
              and row["afterContext"] == row["afterMcp"] == "FRESH" and row["statusExit"] == 0 and not row["statusReasons"]
              and all(type(row.get(key)) is int and row[key] == 0 for key in ("untracked", "untrackedPacks"))
              and re.fullmatch("[0-9a-f]{64}", row["patchSha256"]) and not row.get("mcpError")
              and row["changed"] > 0 and row["reads"] > 0 and 0 < row["analyzed"] <= row["selected"]
              and row["linkedTests"] >= len(case["requiredTests"]), "inconsistent project result")
    return rows


def check_ci_subject(receipt, suffix):
    # The comparison checks out the PR head. GITHUB_SHA names the synthetic merge on that event.
    if os.environ.get("GITHUB_EVENT_NAME") == "pull_request":
        expected = read(Path(os.environ["GITHUB_EVENT_PATH"]))["pull_request"]["head"]["sha"]
    else:
        expected = os.environ.get("GITHUB_SHA")
    check(receipt["dirty"] is False and suffix == SUFFIX
          and receipt["source"] == expected == git(ROOT, "rev-parse", "HEAD"),
          "wrong CI subject")


def summarize(folder, self_path, projects=None, plan=None):
    receipt = read(folder / "ordinary-contract.json")
    check(receipt["producers"] == checker_hashes("check_ordinary.py", "check_mixed_regressions.py",
                                               "check_mixed_tasks.py"), "different ordinary checker")
    check(receipt["ordinaryContract"] == "passed" and receipt["qualified"] is False
          and receipt["rolloutAuthorized"] is False and receipt["historicalDifferences"] == ["syntax"],
          "ordinary run missing or overstated")
    check_suite("regression", receipt["completed"]["regressions"], REGRESSIONS)
    check_suite("task", receipt["completed"]["tasks"], TASKS)
    data = {}
    for k in OBSERVATIONS:
        file = folder / (k + ".json")
        check(digest(file) == receipt["observations"][file.name], "changed observation " + k)
        data[k] = read(file)
    comparison = data["comparison"]
    files = comparison["candidateArtifacts"]
    suffix = ".exe" if "semctx.exe" in files else ""
    check(comparison["integrated"] is True and comparison["source"] == receipt["source"]
          and comparison["dirty"] is receipt["dirty"] and type(receipt["dirty"]) is bool
          and re.fullmatch("[0-9a-f]{40}", receipt["source"])
          and set(files) == {"semctx" + suffix, "semctx-r0-probe" + suffix, "case-mode", "typescript-sdk/sdk-input.json"}
          and all(re.fullmatch("[0-9a-f]{64}", digest_value) for digest_value in files.values()),
          "wrong reference revision or runtime")
    if os.environ.get("GITHUB_ACTIONS") == "true":
        check_ci_subject(receipt, suffix)
    check(all(receipt[k] is True for k in ("consumer", "bookingTypescript", "bookingFull"))
          and all(data[k]["match"] is True for k in ("consumer", "booking", "booking-full")),
          "consumer or booking mismatch")
    check(digest(BENCH) == receipt["bookingExpectations"], "booking expectations changed")
    check_booking(data["booking-tasks"], read(BENCH)["cases"])
    timing = compare_rows(comparison["cases"])
    navigation = check_self(read(self_path), comparison)
    check((projects is None) == (plan is None), "pass both field observations and their plan")
    field = None if projects is None else check_projects(read(projects), read(plan), files)
    return {"schema": 1, "source": receipt["source"], "dirty": receipt["dirty"], "artifacts": files,
            "ordinaryReceipt": digest(folder / "ordinary-contract.json"), "selfReceipt": digest(self_path),
            "booking": [r["case"] for r in data["booking-tasks"]], "completed": receipt["completed"],
            "malformedSource": "rejected before publication", "self": navigation, "seconds": timing,
            "projects": field, "projectReceipt": digest(projects) if projects else None,
            "selfSource": "clean base commit", "reporterSha256": digest(Path(__file__)),
            "qualification": "not assessed", "rolloutAuthorized": False}


def markdown(report):
    nav = report["self"]["withRust"]
    field = report["projects"]
    local = " with local changes" if report["dirty"] else ""
    cli = report["artifacts"].get("semctx") or report["artifacts"]["semctx.exe"]
    lines = ["## Native preview observations", "",
             f"Source {report['source']}{local}. CLI SHA-256 \x60{cli}\x60.",
             "The self-index uses the clean base commit. The executable is the same in both runs.",
             "", "| Check | Observed result |", "| --- | --- |",
             f"| Booking | {len(report['booking'])} expected tasks, required reads and tests checked |",
             f"| Regression and task scenarios | {len(report['completed']['regressions'])} + {len(report['completed']['tasks'])} completed |",
             "| Invalid TypeScript | Rejected before publication |",
             f"| Self-index with Rust | {nav['analyzed']} of {nav['selected']} analyzed, partial navigation |",
             "| Verification on that partial index | BLOCK as expected, no authorization |",
             "| External projects | " + ("Not run" if field is None else
                 f"{sum(r['outcome'] == 'passed' for r in field)} of {len(field)} repeatable across CLI and MCP") + " |",
             "| Production and formal qualification | Not assessed by these observations |", "",
             "Median seconds over four alternating 150-file pairs. Total is computed per pair before taking the median.", "",
             "| Step | 0.5.3 | Native | Change |", "| --- | ---: | ---: | ---: |"]
    for k, row in report["seconds"].items():
        a, b = row["reference"], row["candidate"]
        lines.append(f"| {k} | {a:.3f} | {b:.3f} | {(b / a - 1) * 100:+.1f}% |")
    if field:
        lines += ["", "| Project | CLI context | Status after CLI | Untracked after CLI | MCP match | "
                  "Status after MCP | Clean Git after MCP | Tests linked | Change verdict | Failed phase |",
                  "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |"]
        for item in field:
            lines.append(f"| {item['name']} | {item.get('context', False)} | {item.get('afterContext', 'unknown')} | "
                         f"{item.get('untracked', 'unknown')} | {item.get('mcp', False)} | "
                         f"{item.get('afterMcp', 'unknown')} | {item.get('gitCleanAfterMcp', 'unknown')} | "
                         f"{item.get('linkedTests', 'unknown')} | "
                         f"{item.get('verdict', 'unknown')} | {item.get('phase', '–')} |")
        lines += ["", "| Project | Analyzed / selected | Unsupported | Failed | Disabled |",
                  "| --- | ---: | ---: | ---: | ---: |"]
        for item in field:
            c = item.get("sourceOutcomes")
            if c:
                lines.append(f"| {item['name']} | {c['analyzed']} / {c['selected']} | {c['unsupported']} | "
                             f"{c['failed']} | {c['disabled']} |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observations", type=Path)
    parser.add_argument("--self-report", type=Path)
    parser.add_argument("--projects", type=Path)
    parser.add_argument("--plan", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    folder = args.observations
    target = args.output or folder / "usage.json"
    try:
        check(not target.exists(), "use a fresh report path")
        report = summarize(folder, args.self_report or folder / "self/self.json", args.projects, args.plan)
        write(target, report)
        print(markdown(report))
        return 1 if any(r["outcome"] == "failed" for r in report["projects"] or []) else 0
    except (ValueError, KeyError, TypeError, OSError, RuntimeError) as error:
        print(f"Usage evidence unavailable ({type(error).__name__}): {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
