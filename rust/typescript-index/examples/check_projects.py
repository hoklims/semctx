"""Replay a private list of local Git ranges. Only disposable clones are indexed."""

import argparse
import concurrent.futures
import hashlib
import itertools
import json
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

from check_mixed_tasks import _mcp, _reader, _stable
from check_ordinary import command, require
from compare_native import SUFFIX, checker_hashes, digest, environment, git, write

MODULES = ("check_projects.py", "check_mixed_tasks.py", "check_mixed_regressions.py", "check_ordinary.py")


def runtime(cli):
    files = [cli.name, "semctx-r0-probe" + SUFFIX, "case-mode", "typescript-sdk/sdk-input.json"]
    require(cli.name == "semctx" + SUFFIX and not (cli.parent / ("semctx-typescript-indexer" + SUFFIX)).exists(),
            "use the complete native preview without the legacy indexer")
    return {f: digest(cli.parent / f) for f in files}


def plan_digest(plan):
    # Repository locations are private and machine-specific. The commits,
    # targets, required tests and generated input digests identify the trial.
    portable = [{k: v for k, v in case.items() if k != "root"} for case in plan]
    return hashlib.sha256(json.dumps(portable, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def validate_plan(plan, *, executing=False):
    require(isinstance(plan, list) and plan, "empty project plan")
    names = set()
    for case in plan:
        name = case["name"]
        require(re.fullmatch(r"[a-zA-Z0-9._-]{1,60}", name) and name not in names, "invalid or duplicate project")
        names.add(name)
        if executing:
            require(Path(case["root"]).is_absolute() and Path(case["root"]).is_dir(), "expected a local repository")
        if "svelteConfigSha256" in case:
            require(isinstance(case["svelteConfigSha256"], str)
                    and re.fullmatch("[0-9a-f]{64}", case["svelteConfigSha256"]), "invalid generated config digest")
        require(case["base"] != case["head"] and all(re.fullmatch("[0-9a-f]{40}", case[k]) for k in ("base", "head")),
                "expected two distinct full commit IDs")
        require(isinstance(case["symbol"], str) and case["symbol"] and isinstance(case["path"], str)
                and case["path"] and isinstance(case["requiredTests"], list)
                and all(isinstance(t, str) and t for t in case["requiredTests"]),
                "provide an exact target and test expectations")
        rule = case["rule"]
        require(case["verdict"] in ("PASS", "WARN", "BLOCK") and
                (rule is None if case["verdict"] == "PASS" else isinstance(rule, str) and rule.strip()),
                "invalid change expectation")


def check_change(case, changed, code, report):
    require(changed and case["path"] in changed and sorted(report["changedFiles"]) == sorted(changed),
            "the inspected change does not match Git")
    require(report["base"] == report["mergeBase"] == case["base"] and report["head"] == case["head"],
            "unbound Git range")
    verdict = case["verdict"]
    require(report["verdict"] == verdict and code == (3 if verdict == "BLOCK" else 0)
            and not report.get("readinessError") and not report.get("error"), "unexpected verification outcome")
    findings = report["findings"]
    require(not any(f["rule"] == "index_binding_stale" for f in findings), "change was not evaluated")
    if verdict != "PASS":
        require(any(f["rule"] == case["rule"] and f["severity"] == verdict.lower() for f in findings),
                "decision has the wrong cause")
    require((verdict == "BLOCK") == any(f["severity"] == "block" for f in findings),
            "blocking findings contradict verdict")
    require(verdict != "PASS" or not any(f["severity"] == "warn" for f in findings), "warning downgraded")


def check_context(case, root, pack):
    path = case["path"]
    reads = pack["recommendedReads"]
    tests = pack["relevantTests"]
    require(reads and reads[0]["path"] == path, "requested source was not the first read")
    require(set(case["requiredTests"]) <= {t["filePath"] for t in tests}, "missing expected test")
    require(not pack["authoritativeClaims"] and not pack["hardConstraints"], "unsupported authority")
    evidence = {e["id"]: e for e in pack["evidence"]}
    require(len(evidence) == len(pack["evidence"]), "duplicate evidence ID")
    with _reader(root) as db:
        targets = db.execute("select id from nodes where kind='function' and name=? and file_path=?",
                             (case["symbol"], path)).fetchall()
        require(len(targets) == 1, "missing or ambiguous function in source")
        target = targets[0][0]
        require(db.execute("select from_id from edges where kind='declares' and to_id=?", (target,)).fetchall()
                == [("mod:" + path,)], "declaration belongs to another file")
        plane = json.loads(db.execute("select value from meta where key='plane_a_index_snapshot_v1'").fetchone()[0])
        selected = [(r["selectionDecision"], r["analysisOutcome"]) for r in plane["sidecar"]["discoveryLedger"]
                    if r["candidateIdentity"].partition(":")[2] == path]
        require(selected == [("selected", "analyzed")], "declaration source was not analyzed")
        for node in pack["primaryNodes"] + tests:
            row = db.execute("select kind,name,file_path from nodes where id=?", (node["id"],)).fetchone()
            require(row == (node["kind"], node["name"], node["filePath"]), "node identity mismatch")
        reachable = {target}
        for route in pack["impactPaths"]:
            ids = route["nodeIds"]
            require(len(ids) >= 2 and ids[0] == target and all(db.execute(
                "select 1 from edges where kind='calls' and from_id=? and to_id=?", pair).fetchone()
                for pair in itertools.pairwise(ids)), "unsupported call path")
            reachable.update(ids)
        primary = {p["id"] for p in pack["primaryNodes"]}
        require(primary == reachable and len(primary) == len(pack["primaryNodes"]), "unbound primary function")
        for key, entry in evidence.items():
            stored = db.execute("select file_path,start_line,end_line,source_kind from evidence where id=?",
                                (key,)).fetchone()
            require(stored == (entry["filePath"], entry.get("startLine"), entry.get("endLine"), entry["sourceKind"]),
                    "evidence differs from the stored source")
        for item in reads:
            require(item["evidenceIds"] and all(evidence[k]["filePath"] == item["path"] for k in item["evidenceIds"]),
                    "read lacks file evidence")
        for test in tests:
            links = db.execute("select from_id from edges where kind='tested_by' and to_id=?", (test["id"],))
            require(test["kind"] == "test" and reachable.intersection(row[0] for row in links) and
                    any(e["filePath"] == test["filePath"] and e["sourceKind"] == "test" for e in evidence.values()),
                    "test lacks a graph link or test evidence")


def exercise(cli, case):
    phase = "snapshot"
    result = {"name": case["name"], "base": case["base"], "head": case["head"], "seconds": {}}
    try:
        with tempfile.TemporaryDirectory(prefix="sx-field-") as tmp:
            sandbox = Path(tmp).resolve()
            root = sandbox / "repo"
            env = environment(sandbox)
            subprocess.run(["git", "clone", "--no-checkout", "--no-hardlinks", "--quiet", "--",
                            case["root"], str(root)], check=True, timeout=120, env=env)
            git(root, "checkout", "--detach", "-q", case["head"])
            require(git(root, "rev-parse", "HEAD") == case["head"] and
                    git(root, "merge-base", case["base"], "HEAD") == case["base"], "wrong Git history")
            if "svelteConfigSha256" in case:
                config = Path(case["root"]) / ".svelte-kit/tsconfig.json"
                dest = root / ".svelte-kit/tsconfig.json"
                require(not dest.exists() and not dest.parent.is_symlink() and
                        digest(config) == case["svelteConfigSha256"], "unexpected generated config")
                dest.parent.mkdir(exist_ok=True)
                shutil.copyfile(config, dest)
                require(digest(dest) == case["svelteConfigSha256"], "generated config changed")
                result["svelteConfigSha256"] = digest(dest)
            delta = subprocess.check_output(["git", "diff", "--full-index", "--no-ext-diff", "--no-textconv",
                                             "--binary", case["base"], "HEAD"], cwd=root, env=env, timeout=60)
            result["patchSha256"] = hashlib.sha256(delta).hexdigest()
            changed = git(root, "diff", "--no-renames", "--name-only", "-z", case["base"], "HEAD").strip("\0").split("\0")
            db = root / ".semctx/semctx.db"
            require(not db.exists() and not git(root, "status", "--porcelain"), "unclean fixture")
            result["config"] = digest(root / ".semctx/config.json")

            def call(key, *args, exit_code=0):
                nonlocal phase
                phase = key
                start = time.monotonic()
                response = command(cli, root, env, *args)
                result["seconds"][key] = round(time.monotonic() - start, 3)
                require(response.returncode == exit_code, f"{key} exited {response.returncode}")
                payload = json.loads(response.stdout)
                require(not payload.get("readinessError") and not payload.get("error"), "technical error")
                return payload

            index = call("index", "index", "--json")
            require(index["indexed"] and not index.get("partial"), "ordinary index required")
            require(call("status", "status", "--json")["verdict"] == "FRESH", "stale index")
            coverage = index["sourceOutcomes"]
            result.update(selected=coverage["selected"], analyzed=coverage["analyzed"], sourceOutcomes=coverage)
            previous = digest(db)
            code = 3 if case["verdict"] == "BLOCK" else 0
            decision = call("verify", "verify", "diff", "--base", case["base"], "--head", case["head"],
                            "--format", "json", exit_code=code)
            result.update(changed=len(changed), verdict=decision["verdict"])
            check_change(case, changed, code, decision)
            require(digest(db) == previous, "verification wrote to the index")
            result["rule"] = case["rule"]
            text = f"Check {case['symbol']} in {case['path']}"
            frame = call("task", "task", "create", "--text", text, "--mode", "bugfix", "--json")
            result["frame"] = True
            pack = call("context", "context", "prepare", frame["id"], "--json")
            require(pack["taskFrame"] == frame, "context belongs to another task")
            check_context(case, root, pack)
            result.update(context=True, reads=len(pack["recommendedReads"]), linkedTests=len(pack["relevantTests"]))
            # A local ignore rule is not part of a clone. Observe what a
            # second consumer sees after the CLI has published its pack.
            phase = "afterContext"
            started = time.monotonic()
            after = command(cli, root, env, "status", "--json")
            result["seconds"][phase] = round(time.monotonic() - started, 3)
            status = json.loads(after.stdout)
            pending = git(root, "ls-files", "--others", "--exclude-standard", "-z").strip("\0")
            names = pending.split("\0") if pending else []
            result.update(afterContext=status["verdict"], statusExit=after.returncode,
                          statusReasons=status["reasons"], untracked=len(names),
                          untrackedPacks=sum(p.startswith(".semctx/context-packs/") for p in names))
            phase = "MCP"
            started = time.monotonic()
            try:
                reply = _mcp(cli, root, env, text, require)
            finally:
                result["seconds"]["mcp"] = round(time.monotonic() - started, 3)
            require(reply["taskFrame"]["id"] == frame["id"] and _stable(reply["contextPack"]) == _stable(pack),
                    "CLI and MCP contexts differ")
            result["mcp"] = True
            phase = "repeatability"
            require(after.returncode == 0 and status["verdict"] == "FRESH", "context invalidated its index")
            result["afterMcp"] = call("afterMcp", "status", "--json")["verdict"]
            require(result["afterMcp"] == "FRESH", "MCP invalidated its index")
            result["gitCleanAfterMcp"] = not git(root, "status", "--porcelain", "--untracked-files=all")
            require(result["gitCleanAfterMcp"], "unexpected working tree changes")
        result["outcome"] = "passed"
    except (OSError, KeyError, TypeError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        # Keep private paths, source text and raw host errors out of shared summaries.
        result.update(outcome="failed", phase=phase, error=type(error).__name__)
        if phase == "MCP" and isinstance(error, RuntimeError):
            code = str(error).rpartition(": ")[2]
            if re.fullmatch("[A-Z_]{1,60}", code):
                result["mcpError"] = code
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--jobs", type=int, choices=(1, 2), default=1)
    args = parser.parse_args()
    require(not args.output.exists(), "use a new report path")
    producers = checker_hashes(*MODULES)
    plan_hash = digest(args.plan)
    plan = json.loads(args.plan.read_bytes())
    validate_plan(plan, executing=True)
    cli = args.cli.resolve(strict=True)
    files = runtime(cli)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda c: exercise(cli, c), plan))
    require(runtime(cli) == files and digest(args.plan) == plan_hash, "runtime or plan changed during replay")
    require(producers == checker_hashes(*MODULES), "project checker changed during replay")
    result = {"schema": 1, "planSha256": plan_digest(plan), "candidateArtifacts": files,
              "checkerSha256": digest(Path(__file__)), "producers": producers,
              "projects": results, "qualified": False, "rolloutAuthorized": False}
    write(args.output, result)
    print("Project plan", result["planSha256"])
    for row in results:
        print(row["name"], row["outcome"], row.get("verdict"), row.get("phase", ""),
              "untracked", row.get("untracked"), "afterMcp", row.get("afterMcp"),
              "gitCleanAfterMcp", row.get("gitCleanAfterMcp"))
    return 0 if all(r["outcome"] == "passed" for r in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
