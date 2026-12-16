"""Black-box checks for task preparation over private native mixed indexes.

Run from the checkout with a staged native CLI. Each scenario builds its own
synthetic Git repository. The tests do not authorize qualified verification.
"""

import argparse
import hashlib
import json
import shutil
import sqlite3
import subprocess
import struct
import sys
import tempfile
import threading
from contextlib import closing
from pathlib import Path

if __name__ == "__main__":
    # Also support a separately staged copy while testing a candidate.
    sys.path.insert(0, str(Path.cwd() / "rust/typescript-index/examples"))

from compare_native import ROOT, digest, environment, git, write


def _call_tool(cli, root, env, name, arguments, require):
    """Use a fresh native stdio server. A protocol/transport fault is never a refusal."""
    messages = [
        {"id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "mixed-task-check", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 1, "method": "tools/list", "params": {}},
        {"id": 2, "method": "tools/call", "params": {
            "name": name, "arguments": {"repositoryRoot": str(root), **arguments}}},
    ]
    process = subprocess.Popen([cli, "--semctx-mcp-native-preview"], cwd=root.parent,
                               env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE)
    timer = threading.Timer(160, process.kill)
    timer.start()
    try:
        replies = {}
        for msg in messages:
            process.stdin.write((json.dumps({"jsonrpc": "2.0", **msg}) + "\n").encode())
            process.stdin.flush()
            if "id" not in msg:
                continue
            line = process.stdout.readline()
            require(bool(line), "MCP server closed before replying")
            response = json.loads(line)
            require(response.get("jsonrpc") == "2.0" and response.get("id") == msg["id"]
                    and "result" in response and "error" not in response, "invalid MCP reply")
            replies[msg["id"]] = response["result"]
    finally:
        try:
            process.stdin.close()
            process.wait(timeout=20)
        finally:
            timer.cancel()
            if process.poll() is None:
                process.kill()
                process.wait()
            process.stdout.close()
            process.stderr.close()
    require(process.returncode == 0, f"MCP server exited with {process.returncode}")
    require(sum(t["name"] == name for t in replies[1]["tools"]) == 1,
            f"missing or duplicated MCP tool {name}")
    return replies[2]


def _mcp(cli, root, env, text, require, *, refused=False):
    answer = _call_tool(cli, root, env, "semctx_prepare_task", {"task": text, "mode": "bugfix"}, require)
    payload = json.loads(answer["content"][0]["text"])
    if refused:
        require(answer.get("isError") is True and payload.get("code") == "UNSUPPORTED"
                and "contextPack" not in payload and "taskFrame" not in payload
                and "structuredContent" not in answer, f"incorrect MCP refusal: {payload.get('code')}")
        return None
    require(not answer.get("isError") and answer.get("structuredContent") == payload,
            f"MCP did not provide the same structured result: {payload.get('code')}")
    return payload


def _state(root):
    folder = root / ".semctx"
    return {f.relative_to(folder).as_posix(): digest(f) for f in folder.rglob("*") if f.is_file()}


def _reader(root):
    path = root / ".semctx/semctx.db"
    return closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True))


def _identity(text):
    # The task identity uses UTF-16 code units, including surrogate pairs.
    value = 0x811C9DC5
    for ch, in struct.iter_unpack("<H", text.encode("utf-16-le")):
        value = ((value ^ ch) * 0x01000193) & 0xFFFFFFFF
    return f"task:{value:08x}"


def _stable(pack):
    stable = {**pack, "taskFrame": dict(pack["taskFrame"])}
    del stable["generatedAt"]
    del stable["taskFrame"]["createdAt"]
    return stable


def _target(root, path, symbol, expected_tests, require):
    """Prove the fixture's premise independently before inspecting the pack."""
    ident = f"sym:function:{path}:{symbol}"
    with _reader(root) as db:
        require(db.execute("select kind,name,file_path from nodes where id=?", (ident,)).fetchall()
                == [("function", symbol, path)], f"missing exact function {ident}")
        require(db.execute("select from_id from edges where kind='declares' and to_id=?", (ident,)).fetchall()
                == [("mod:" + path,)], "declaration does not belong to the requested file")
        plane = json.loads(db.execute("select value from meta where key='plane_a_index_snapshot_v1'")
                           .fetchone()[0])
        entries = [e for e in plane["sidecar"]["discoveryLedger"]
                   if e["candidateIdentity"].split(":", 1)[-1] == path]
        require(len(entries) == 1 and entries[0]["selectionDecision"] == "selected"
                and entries[0]["analysisOutcome"] == "analyzed", "task source was not analyzed")
        tests = db.execute("select n.id,n.file_path from nodes n join edges e on n.id=e.to_id "
                           "where e.kind='tested_by' and e.from_id=? and n.kind='test'", (ident,)).fetchall()
        require(sorted(tests) == sorted(("test:" + name, name) for name in expected_tests),
                f"unexpected coverage edges on {ident}: {tests}")
        for test, _ in tests:
            require(db.execute("select 1 from edges where kind='covers' and from_id=? and to_id=?",
                               (test, ident)).fetchone(), "missing reverse coverage edge")
    return ident


def _check_pack(root, text, frame, pack, ident, path, expected_tests, require):
    task_id = _identity(text)
    require(frame["rawTask"] == text and frame["mode"] == "bugfix" and frame["id"] == task_id
            and pack["taskFrame"] == frame and pack["meta"]["taskId"] == task_id
            and pack["meta"]["deterministic"] is True, "mismatched task identity")
    require([(n["id"], n["filePath"]) for n in pack["primaryNodes"]] == [(ident, path)],
            "wrong, ambiguous or invented primary")
    require(not pack["hardConstraints"] and not pack["authoritativeClaims"],
            "lexical selection acquired authority")
    require(not pack["impactPaths"], "call path invented for a function without callees")
    evidence = {e["id"]: e for e in pack["evidence"]}
    require(len(evidence) == len(pack["evidence"]), "duplicate evidence")
    reads = pack["recommendedReads"]
    require([r["path"] for r in reads] == [path], "missing source or unrelated recommended read")
    require(sorted((t["id"], t["filePath"]) for t in pack["relevantTests"])
            == sorted(("test:" + p, p) for p in expected_tests), "unproved or missing test")
    with _reader(root) as db:
        for ev_id, ev in evidence.items():
            stored = db.execute("select file_path,start_line,end_line,source_kind from evidence where id=?",
                                (ev_id,)).fetchone()
            require(stored and stored == (ev["filePath"], ev.get("startLine"), ev.get("endLine"), ev["sourceKind"]),
                    "evidence not anchored to the stored file and span")
        refs = reads[0]["evidenceIds"]
        require(refs and all(ref in evidence and evidence[ref]["filePath"] == path for ref in refs)
                and any(evidence[ref].get("startLine") == 1 for ref in refs),
                "no evidence on the function declaration")
        for test in expected_tests:
            require(any(e["filePath"] == test and e["sourceKind"] == "test" for e in evidence.values()),
                    "missing test evidence")
        row = db.execute("select payload from task_frames where id=?", (task_id,)).fetchone()
        require(row and json.loads(row[0]) == frame, "stored frame differs from output")
        row = db.execute("select task_id,payload from context_packs where id=?", (task_id,)).fetchone()
        require(row and row[0] == task_id and json.loads(row[1]) == pack, "stored pack differs from output")


def run_task_cases(cli, sandbox, env, command, require, cases=None):
    """Run separately from historical parity, preserving all historical witnesses."""
    ts = "export function chargeTotal() { return 7; }\n"
    js = "export function shippingRate() { return 17; }\n"
    source = {"src/charges.ts": ts, "src/shipping.js": js}
    task = "Check chargeTotal in src/charges.ts after the recent behavior change"

    def run(root, *args, expected=0):
        proc = command(cli, root, env, *args)
        require(proc.returncode == expected, f"{root.name} {args} exit {proc.returncode}: {proc.stderr[:170]}")
        return json.loads(proc.stdout)

    def setup(name, files, languages=("typescript", "javascript"), partial=False, *, fresh=False):
        root = sandbox / ("mixed-task-" + name)
        root.mkdir()
        git(root, "init", "-q")
        if not fresh:
            write(root / ".git/info/exclude", ".semctx/\n")
        config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
        extensions = {"typescript": "ts", "javascript": "js", "python": "py", "rust": "rs", "markdown": "md"}
        config.update(version=2, selectionMode="globs-v1", include=["**/*." + extensions[k] for k in languages],
                      languages={k: "on" for k in languages}, exclude=[], testGlobs=["**/*.test.ts"])
        write(root / ".semctx/config.json", config)
        for path, body in files.items():
            write(root / path, body)
        git(root, "add", ".")
        git(root, "commit", "-qm", "Synthetic task fixture")
        if fresh:
            exclude = root / ".git/info/exclude"
            prior = exclude.read_bytes() if exclude.exists() else None
        result = run(root, "index", *(["--allow-partial"] if partial else []), "--json")
        require(result["indexed"] and bool(result.get("partial")) == partial, "wrong fixture index mode")
        status = run(root, "status", "--json", expected=3 if partial else 0)
        require(status["verdict"] == ("UNSEALED" if partial else "FRESH"), "wrong fixture status")
        if fresh:
            require(git(root, "ls-files", ".semctx") == ".semctx/config.json"
                    and not git(root, "status", "--porcelain"), "index dirtied a fresh checkout")
            require((exclude.read_bytes() if exclude.exists() else None) == prior
                    and not (root / ".gitignore").exists(), "unexpected repository-wide ignore rules")
        else:
            require(not (root / ".semctx/.gitignore").exists(), "existing exclusions already cover runtime data")
        return root

    def proper(root, path, symbol, tests=(), text=None):
        text = text or f"Check {symbol} in {path} after the recent behavior change"
        ident = _target(root, path, symbol, tests, require)
        frame = run(root, "task", "create", "--text", text, "--mode", "bugfix", "--json")
        cli_packs = []
        for _ in range(2):
            pack = run(root, "context", "prepare", frame["id"], "--json")
            _check_pack(root, text, frame, pack, ident, path, tests, require)
            stem = root / ".semctx/context-packs" / frame["id"].replace(":", "_")
            require(json.loads(stem.with_suffix(".json").read_bytes()) == pack
                    and "# Context Pack" in stem.with_suffix(".md").read_text(encoding="utf-8"),
                    "missing or inconsistent CLI artifacts")
            cli_packs.append(pack)
        require(_stable(cli_packs[0]) == _stable(cli_packs[1]), "CLI pack changed across identical requests")
        reply = _mcp(cli, root, env, text, require)
        _check_pack(root, text, reply["taskFrame"], reply["contextPack"], ident, path, tests, require)
        require(_stable(reply["contextPack"]) == _stable(cli_packs[0]), "CLI and MCP packs differ")
        require(not git(root, "status", "--porcelain"), "task changed tracked files")
        return frame["id"]

    def refuse(root, text, task_id=None):
        saved = _state(root)
        for args in [("task", "create", "--text", text, "--mode", "bugfix", "--json")] + (
                [("context", "prepare", task_id, "--json")] if task_id else []):
            result = command(cli, root, env, *args)
            require(result.returncode == 2 and not result.stdout and _state(root) == saved,
                    f"{root.name}: unsupported CLI request was accepted or wrote state ({result.returncode})")
        _mcp(cli, root, env, text, require, refused=True)
        require(_state(root) == saved, f"{root.name}: rejected MCP request changed local state")

    def typescript():
        root = setup("ts", {**source,
                           "test/charges.test.ts": "import { chargeTotal } from '../src/charges';\nchargeTotal();\n",
                           "test/noise.test.ts": "export function unrelated() { return 3; }\n"})
        proper(root, "src/charges.ts", "chargeTotal", ("test/charges.test.ts",))

        # A clone of a repository with just the shared config loses local Git excludes.
        root = setup("fresh", source, fresh=True)
        proper(root, "src/charges.ts", "chargeTotal")
        proper(root, "src/shipping.js", "shippingRate")
        require(run(root, "status", "--json")["verdict"] == "FRESH", "context invalidated its own index")
        generated = ".semctx/context-packs/task_01234567.json"
        aliases = [".semctx/context-packs/Task_ABCDEF01.MD", ".semctx/SEMCTX.DB"]
        for mode, expected in (("true", [generated, *aliases]), ("false", [generated])):
            matches = git(root, "-c", "core.ignorecase=" + mode, "check-ignore", "--no-index",
                          "--", generated, *aliases, ".semctx/context-packs/Task_ABCDEF0G.MD")
            require(matches.splitlines() == expected, "runtime file names do not follow Git case rules")
        neighbors = {".semctx/context-packs/notes.md", ".semctx/context-packs/task_0123456g.json",
                     ".semctx/context-packs/task_01234567.json/owned.ts", ".semctx/semctx.db.backup",
                     ".semctx/guard.json"}
        for path in neighbors:
            write(root / path, "user file\n")
        require(set(git(root, "ls-files", "--others", "--exclude-standard").splitlines()) == neighbors,
                "runtime rules hid unrelated files")
        status = run(root, "status", "--json", expected=3)
        require(status["verdict"] == "STALE" and "WORKING_DIFF_MISMATCH" in status["reasons"],
                "untracked changes were hidden")
        write(root / "src/charges.ts", ts.replace("7", "8"))
        require(git(root, "diff", "--name-only") == "src/charges.ts", "tracked source edit disappeared")
        refuse(root, task)
        for path, reason in [(".semctx/verification-state.json", "SEMANTIC_LIFECYCLE_INVALID"),
                             (".semctx/semantic/project/owned.sem", "SEMANTIC_MODEL_INVALID")]:
            write(root / path, "invalid\n")
            status = run(root, "status", "--json", expected=3)
            require(path in git(root, "ls-files", "--others", "--exclude-standard").splitlines()
                    and status["verdict"] == "UNSEALED" and reason in status["reasons"],
                    "invalid project state must remain visible and block verification")

    def javascript():
        proper(setup("js", source), "src/shipping.js", "shippingRate")

    def python():
        files = {"src/billing.py": "def invoice_total(amount):\n    return amount\n",
                 "docs/billing.md": "# Billing\n\ninvoice_total is a billing function.\n"}
        proper(setup("py", files, ("python", "markdown")), "src/billing.py", "invoice_total")

    def rust():
        files = {"src/charges.ts": ts, "src/lib.rs": "pub fn crate_total() -> usize { 42 }\n",
                 "Cargo.toml": '[package]\nname="sample"\nversion="1.0.0"\nedition="2021"\n'}
        proper(setup("rs", files, ("rust", "typescript")), "src/lib.rs", "crate_total")

    def pure_python():
        body = "def invoice_total(amount: int) -> int:\n    return amount\n\n"
        body += "def account_discount(amount: int) -> int:\n    return amount\n"
        root = setup("py-only", {"src/billing.py": body}, ("python",))
        proper(root, "src/billing.py", "invoice_total", text="Fix invoice_total")
        with _reader(root) as db:
            pack = json.loads(db.execute("select payload from context_packs where task_id=?",
                                         (_identity("Fix invoice_total"),)).fetchone()[0])
            require([n["name"] for n in pack["secondaryNodes"]] == ["billing.py", "account_discount"],
                    "legacy Python context regressed")

    def homonyms():
        root = setup("twins", {"src/east/charges.ts": ts, "src/west/charges.ts": ts,
                               "src/shipping.js": js})
        proper(root, "src/east/charges.ts", "chargeTotal")
        refuse(root, "Check chargeTotal after the recent behavior change")

    def wrong_target():
        root = setup("wrong", source)
        for text in ("Check chargeTotal in src/shipping.js after the recent behavior change",
                     "Check shippingRate in src/missing.js after the recent behavior change",
                     "Check noSuchName in src/charges.ts after the recent behavior change",
                     "An unrelated prompt"):
            refuse(root, text)

    def incidental_name():
        root = setup("incidental", {**source, "src/charges.ts":ts + "export function after() { return 11; }\n"})
        refuse(root, "Check missing in src/charges.ts after the recent behavior change")
        proper(root, "src/charges.ts", "chargeTotal")

    def punctuation():
        root = setup("quoted", {"billing.py":"def invoice_total(amount):\n    return amount\n"}, ("python",))
        refuse(root, "Review invoice_total in missing.py?")
        proper(root, "billing.py", "invoice_total", text="Vérifie `invoice_total` dans `./billing.py`.")
        refuse(root, "Check invoice_total in ../billing.py")
        refuse(root, "Check invoice_total in billing.py and missing.py")

    def nested_methods():
        files = {"Cargo.toml": '[package]\nname="trial"\nversion="1.0.0"\nedition="2021"\n',
                 "src/lib.rs": "pub struct A; pub struct B;\n"
                 "impl A { pub fn amount(&self) -> u32 { 4 } }\n"
                 "impl B { pub fn amount(&self) -> u32 { 7 } }\n", "src/value.ts":ts}
        root = setup("methods", files, ("rust","typescript"))
        with _reader(root) as db:
            require(db.execute("select count(*) from nodes where file_path='src/lib.rs' and kind='function' "
                               "and name='amount'").fetchone()[0] == 2, "two distinct Rust methods are needed")
        refuse(root, "Check amount in src/lib.rs after the recent behavior change")

    def trace(root, status):
        before = _state(root)
        coordinate = "repo:sym:function:src/charges.ts:chargeTotal"
        allowed = status["verdict"] == "FRESH"
        require(status["canRunHighRiskControl"] is allowed, "unexpected authority for trace fixture")
        report = run(root, "control", "trace", coordinate, "--json", expected=0 if allowed else 3)
        answer = _call_tool(cli, root, env, "semctx_control_trace", {"sourceId": coordinate}, require)
        payload = json.loads(answer["content"][0]["text"])
        if allowed:
            require(not answer.get("isError") and answer["structuredContent"] == payload == report,
                    "CLI and MCP traces differ")
            seal = report["freshnessSeal"]
            require(seal == run(root, "control", "graph", "--json")["freshness"]["seal"]
                    and seal["headAtCapture"] == git(root, "rev-parse", "HEAD")
                    and seal["analysisInputHash"] == status["freshnessSeal"]["analysisInputHash"],
                    "trace is bound to the wrong graph or index")
            require(report["terminalStatus"] == "empty" and report["reasonCode"] == "MAPPING_MISSING"
                    and report["visitedCoordinateIds"] == [coordinate] and not report["paths"]
                    and not report["proofs"], "an unmapped source must not gain a proof")
        else:
            require(report == {"verdict": status["verdict"], "reasons": status["reasons"]} and report["reasons"],
                    "trace dropped a freshness reason")
            require(answer.get("isError") is True and "structuredContent" not in answer
                    and payload["code"] == "CONTROL_INPUTS_UNSAFE", "incorrect MCP trace refusal")
        require(_state(root) == before, "trace changed the workspace")

    def stale():
        root = setup("stale", source)
        trace(root, run(root, "status", "--json"))
        frame = run(root, "task", "create", "--text", task, "--mode", "bugfix", "--json")
        write(root / "src/charges.ts", ts.replace("7", "8"))
        status = run(root, "status", "--json", expected=3)
        require(status["verdict"] == "STALE" and "ANALYSIS_INPUT_MISMATCH" in status["reasons"],
                "missing stale witness")
        trace(root, status)
        refuse(root, task, frame["id"])
        git(root, "add", "src/charges.ts")
        git(root, "commit", "-qm", "Update the tracked function")
        require(run(root, "index", "--json")["indexed"], "reindex failed")
        refreshed = run(root, "status", "--json")
        require(refreshed["verdict"] == "FRESH", "reindex did not restore freshness")
        trace(root, refreshed)

    def navigation():
        root = setup("navigation", source, partial=True)
        trace(root, run(root, "status", "--json", expected=3))
        refuse(root, task)

        fresh_root = setup("navigation-fresh", source, partial=True, fresh=True)
        trace(fresh_root, run(fresh_root, "status", "--json", expected=3))
        refuse(fresh_root, task)

    def unsupported():
        files = {"src/charges.ts": ts, "loose.rs": "pub fn orphan_total() -> usize { 42 }\n"}
        root = setup("unsupported", files, ("typescript", "rust"))
        with _reader(root) as db:
            plane = json.loads(db.execute("select value from meta where key='plane_a_index_snapshot_v1'")
                               .fetchone()[0])
            require(any(row["candidateIdentity"] == "rust:loose.rs" and row["analysisOutcome"] == "unsupported"
                        for row in plane["sidecar"]["discoveryLedger"]), "missing orphan witness")
        refuse(root, "Check orphan_total in loose.rs after the recent behavior change")

    def corrupt():
        root = setup("corrupt", source)
        frame = run(root, "task", "create", "--text", task, "--mode", "bugfix", "--json")
        with closing(sqlite3.connect(root / ".semctx/semctx.db")) as db:
            changed = db.execute("delete from meta where key='plane_a_unresolved_reference_index_v1'").rowcount
            require(changed == 1, "missing reference metadata fixture")
            db.commit()
        refuse(root, task, frame["id"])

    def incidental_tokens():
        root = setup("tokens", source)
        proper(root, "src/charges.ts", "chargeTotal", text="Vérifie « chargeTotal » dans src/charges.ts pour HTTP/2.")
        proper(root, "src/charges.ts", "chargeTotal", text="Check chargeTotal in src/charges.ts in 2.0")
        for extra in ("README.md", "schema.sql", "other.TS"):
            refuse(root, task + " and " + extra)
        py = setup("ordinary-words", {"src/billing.py": "def invoice_total(): return 42\n"}, ("python",))
        proper(py, "src/billing.py", "invoice_total", text="Fix read/write in invoice_total")
        proper(py, "src/billing.py", "invoice_total", text="Fix invoice_total in v2.1")

    def unrelated_failure():
        files = {"src/billing.py": "def invoice_total(): return 42\n",
                 "loose.rs": "pub fn orphan_total() -> usize { 42 }\n"}
        root = setup("partly-analyzed", files, ("python", "rust"))
        with _reader(root) as db:
            plane = json.loads(db.execute("select value from meta where key='plane_a_index_snapshot_v1'").fetchone()[0])
            require(any(v["candidateIdentity"] == "rust:loose.rs" and v["analysisOutcome"] == "unsupported"
                        for v in plane["sidecar"]["discoveryLedger"]), "missing unsupported companion")
        refuse(root, "Fix invoice_total")
        proper(root, "src/billing.py", "invoice_total")

    def profile():
        root = setup("profile", source)
        path = root / ".semctx/config.json"
        original = json.loads(path.read_bytes())
        for fields in ({"semanticProvider": "cocoindex"},
                       {"selectionMode": "qualified-static-v1", "analysisProfile": "public-monorepo-static-v1"}):
            write(path, {**original, **fields})
            refuse(root, task)
            saved = _state(root)
            output = command(cli, root, env, "context", "prepare", "--json")
            require(output.returncode == 2 and _state(root) == saved, "non-ordinary profile returned a context")

    def reindexed_edit():
        root = setup("reindexed", source)
        write(root / "src/charges.ts", ts.replace("7", "99"))
        run(root, "index", "--json")
        require(run(root, "status", "--json")["verdict"] == "DIRTY_KNOWN", "working edit was not captured")
        refuse(root, task)

    def call_graph():
        root = setup("calls", {"src/a.ts": "export function lower() { return 7; }\n",
                               "src/z.ts": "import { lower } from './a';\nexport function upper() { return lower(); }\n",
                               "src/other.js": js})
        text = "Check upper in src/z.ts"
        frame = run(root, "task", "create", "--text", text, "--mode", "bugfix", "--json")
        pack = run(root, "context", "prepare", frame["id"], "--json")
        require([v["path"] for v in pack["recommendedReads"]] == ["src/z.ts", "src/a.ts"],
                "explicit file must precede its callee")
        route = ["sym:function:src/z.ts:upper", "sym:function:src/a.ts:lower"]
        require([v["nodeIds"] for v in pack["impactPaths"]] == [route], "unexpected call path")
        with _reader(root) as db:
            require(db.execute("select 1 from edges where kind='calls' and from_id=? and to_id=?", route).fetchone(),
                    "call path has no stored edge")
        data = _mcp(cli, root, env, text, require)
        require(_stable(pack) == _stable(data["contextPack"]), "MCP lost the verified call path")

    def decorated_paths():
        root = setup("more-paths", source)
        for more in ("(voir src/other.ts.)", "(not src/other.ts?)", "src/other.ts:42",
                     "other.ts#L42", "src/other.ts:1:12"):
            refuse(root, "Check chargeTotal in src/charges.ts and " + more)
        refuse(root, "Check chargeTotal in .. src/charges.ts")
        proper(root, "src/charges.ts", "chargeTotal", text="Vérifie « chargeTotal » dans (src/charges.ts).")

    def incomplete_paths():
        root = setup("bad-paths", {"billing.py":"def invoice_total(amount): return amount\n"}, ("python",))
        for bad in ("..", ".", "/absent", "src/unknown", "src/billing.py:15", "billing.py#L3"):
            refuse(root, "Fix invoice_total in " + bad)

    def fresh_not_reproduced():
        root = setup("replay", source)
        frame = run(root, "task", "create", "--text", task, "--mode", "bugfix", "--json")

        reject_replay(root, task, frame)

        # A plain v1 declaration is decoded without the mixed graph fallback.
        # It must still be bound to the same analysis before saving a task.
        simple = setup("replay-v1-simple", {"src/charges.ts": ts})
        write(simple / ".semctx/config.json", json.loads(
            (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
        run(simple, "index", "--json")
        frame = run(simple, "task", "create", "--text", task, "--mode", "bugfix", "--json")
        reject_replay(simple, task, frame)
        write(simple / "unrelated.txt", "untracked\n")
        stale = run(simple, "status", "--json", expected=3)
        require(stale["verdict"] == "STALE" and stale["reasons"] == ["WORKING_DIFF_MISMATCH"],
                "expected an unchanged source inventory with a stale working tree")
        diff = run(simple, "verify", "diff", "--format", "json", expected=3)
        require(diff["verdict"] == "BLOCK" and diff["changedFiles"] == [] and any(
            f["rule"] == "analysis_scope_incomplete" for f in diff["findings"]
        ), "a stale v1 snapshot authorized an empty diff")

    def simple_v1():
        # A refusal has value only if the same request worked on a valid
        # checkpoint. Use the actual compiler and exercise both transports.
        root = sandbox / "simple-v1"
        root.mkdir()
        git(root, "init", "-q")
        write(root / ".git/info/exclude", ".semctx/\n")
        write(root / ".semctx/config.json", json.loads(
            (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
        write(root / "billing.ts",
              "export function invoiceTotal(amount: number): number { return amount; }\n"
              "function accountDiscount(amount: number): number { return amount; }\n")
        git(root, "add", ".")
        git(root, "commit", "-qm", "Typed billing functions")
        require(run(root, "index", "--json")["indexed"], "no v1 checkpoint")
        require(run(root, "status", "--json")["verdict"] == "FRESH", "v1 checkpoint stale")
        text = "Fix invoiceTotal"
        frame = run(root, "task", "create", "--text", text, "--mode", "bugfix", "--json")
        pack = run(root, "context", "prepare", frame["id"], "--json")
        ident = _target(root, "billing.ts", "invoiceTotal", [], require)
        _check_pack(root, text, frame, pack, ident, "billing.ts", [], require)
        reply = _mcp(cli, root, env, text, require)
        _check_pack(root, text, reply["taskFrame"], reply["contextPack"], ident, "billing.ts", [], require)
        require(pack["taskFrame"] == frame and reply["taskFrame"]["id"] == frame["id"]
                and _stable(pack) == _stable(reply["contextPack"]), "different simple v1 contexts")
        require(any(node["name"] == "invoiceTotal" and node["filePath"] == "billing.ts"
                    for node in pack["primaryNodes"]), "billing target was not resolved")
        require(any(row["path"] == "billing.ts" and row["evidenceIds"]
                    for row in pack["recommendedReads"]), "billing declaration lacks evidence")
        reject_replay(root, text, frame)

    def mixed_v1_replay():
        root = sandbox / "mixed-task-replay-v1"
        example = ROOT / "examples/sample-typescript-repo"
        for path in git(example, "ls-files").splitlines():
            write(root / path, (example / path).read_text(encoding="utf-8"))
        git(root, "init", "-q")
        write(root / ".git/info/exclude", ".semctx/\n")
        write(root / ".semctx/config.json", json.loads(
            (ROOT / "packages/core/src/config-defaults-v1.json").read_bytes()))
        git(root, "add", ".")
        git(root, "commit", "-qm", "Booking replay witness")
        base = git(root, "rev-parse", "HEAD")
        path = "src/app/notification-templates.ts"
        notification = root / path
        copy = notification.read_text(encoding="utf-8")
        require(copy.count("See you soon!") == 1, "booking notification fixture changed")
        write(notification, copy.replace("See you soon!", "Thank you!"))
        git(root, "add", path)
        git(root, "commit", "-qm", "Edit booking notification copy")
        revisions = ("--base", base, "--head", git(root, "rev-parse", "HEAD"))
        run(root, "index", "--json")
        text = "Fix overbooking when reservations are confirmed concurrently"
        frame = run(root, "task", "create", "--text", text, "--mode", "bugfix", "--json")
        prepared = run(root, "context", "prepare", frame["id"], "--json")
        require(prepared["recommendedReads"], "mixed v1 positive control failed")

        def verify_replay(valid):
            db = root / ".semctx/semctx.db"
            before = digest(db)
            for args, changes in [(revisions, [path]), ((), [])]:
                result = run(root, "verify", "diff", *args, "--format", "json", expected=0 if valid else 3)
                require(result["changedFiles"] == changes, "unexpected booking diff")
                if valid:
                    require(result["verdict"] == "PASS", "valid booking replay refused")
                else:
                    require(result["verdict"] == "BLOCK" and any(
                        f["rule"] == "analysis_scope_incomplete" and f["severity"] == "block"
                        and "could not be reproduced" in f["message"] for f in result["findings"]
                    ), "unreproduced v1 analysis did not block verification")
                require(digest(db) == before, "verification changed the booking index")

        verify_replay(True)
        reject_replay(root, text, frame)
        verify_replay(False)

    def reject_replay(root, text, frame):
        def hashed(value):
            # This small ASCII fixture contains no fractional or numeric object keys.
            encoded = json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
            return "sha256:" + hashlib.sha256(encoded).hexdigest()

        with closing(sqlite3.connect(root / ".semctx/semctx.db")) as db:
            plane = json.loads(db.execute("select value from meta where key='plane_a_index_snapshot_v1'").fetchone()[0])
            control = json.loads(db.execute("select value from meta where key='control_index_snapshot_v1'").fetchone()[0])
            require(hashed(plane) == control["planeAIndexSnapshotHash"] and hashed(plane["sidecar"]) == plane["sidecarDigest"],
                    "fixture digests must match before the independent replay check")
            original = plane["sidecar"]["sourceDigest"]
            plane["sidecar"]["sourceDigest"] = "sha256:" + ("1" if original[7] == "0" else "0") + original[8:]
            plane["sidecarDigest"] = hashed(plane["sidecar"])
            control["planeAIndexSnapshotHash"] = hashed(plane)
            db.execute("update meta set value=? where key='plane_a_index_snapshot_v1'", (json.dumps(plane),))
            db.execute("update meta set value=? where key='control_index_snapshot_v1'", (json.dumps(control),))
            db.commit()
        require(run(root, "status", "--json")["verdict"] == "FRESH", "replay witness must have matching live inputs")
        refuse(root, text, frame["id"])
        result = run(root, "index-health", "--json", expected=3)
        require(result["binding"]["status"] == "invalid" and not result["candidates"],
                "inconsistent replay exposed stored candidates")

    all_cases = (typescript, javascript, python, rust, pure_python, homonyms, wrong_target, stale,
                 navigation, unsupported, corrupt, incidental_name, punctuation, nested_methods,
                 incidental_tokens, unrelated_failure, profile, reindexed_edit, call_graph,
                 decorated_paths, incomplete_paths, fresh_not_reproduced, mixed_v1_replay, simple_v1)
    if cases is not None:
        require(set(cases) <= {case.__name__ for case in all_cases}, "unknown task scenario")
    completed = []
    for case in all_cases:
        if cases is None or case.__name__ in cases:
            case()
            completed.append(case.__name__)
            print("Passed mixed task", case.__name__, flush=True)
    return completed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("cases", nargs="*")
    args = parser.parse_args()
    from check_ordinary import command, require

    cli = args.cli.resolve(strict=True)
    require(not cli.with_name("semctx-typescript-indexer" + cli.suffix).exists(),
            "private native CLI required")
    with tempfile.TemporaryDirectory(prefix="sx-tasks-") as tmp:
        sandbox = Path(tmp).resolve()
        env = environment(sandbox)
        require(all(shutil.which(x, path=env["PATH"]) is None for x in ("node", "bun", "python", "npm")),
                "unexpected runtime in fixture environment")
        run_task_cases(cli, sandbox, env, command, require, args.cases or None)


if __name__ == "__main__":
    main()
