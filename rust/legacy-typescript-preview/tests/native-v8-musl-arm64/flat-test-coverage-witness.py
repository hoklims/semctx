import hashlib
import json
from pathlib import Path
import subprocess
import sys

worker, frozen, captured, evidence = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
raw = (captured / "request.json").read_bytes()
request = json.loads(raw)
sha = lambda data: hashlib.sha256(data).hexdigest()
ledger = sha(request["overlay"]["metadata"].encode())
args = [worker, ledger, request["capture"]["root"], frozen, "--flat-test-coverage-diagnostic"]
env = {"PATH": "", "LC_ALL": "C", "TZ": "UTC"}


def run(name, payload):
    child = subprocess.run(args, input=payload, capture_output=True, timeout=30, env=env)
    (evidence / f"{name}.stdout").write_bytes(child.stdout)
    (evidence / f"{name}.stderr").write_bytes(child.stderr)
    return child


reference_trace = json.loads((captured / "worker.stderr").read_bytes())
positive = run("flat-test-coverage", raw)
assert positive.returncode == 0, positive.stderr
assert positive.stdout == (captured / "worker.stdout").read_bytes()
trace = json.loads(positive.stderr)
assert trace["flatFilesystemProbeObservation"] == reference_trace["flatFilesystemProbeObservation"]
assert trace["reads"] == reference_trace["reads"]
assert len(trace["flatFilesystemProbeObservation"]["calls"]) == 2135 and len(trace["reads"]) == 463
proof = trace["flatTestCoverageProof"]
assert proof["requestSha256"] == sha(raw) and proof["stdoutSha256"] == sha(positive.stdout)
assert proof["ledgerSha256"] == ledger
assert proof["proofModuleSha256"] == sha((frozen / "flat-test-coverage.js").read_bytes())
assert proof["verdict"] == "direct-types-with-zero-test-coverage"
root = request["capture"]["root"]
assert proof["configurations"] == {
    name: sha(request["capture"]["fixtureReads"][f"{root}/{name}"].encode())
    for name in ("tsconfig.json", "test/tsconfig.json")
}
assert {
    "node_modules/@sindresorhus/tsconfig/package.json",
    "node_modules/@sindresorhus/tsconfig/tsconfig.json",
} <= set(proof["reads"])
assert proof["calls"] and "node_modules/@sindresorhus/tsconfig/tsconfig.json" in proof["reads"]
assert len(proof["calls"]) <= 4096 and len(proof["reads"]) == len(set(proof["reads"]))

test = next(file for file in request["capture"]["files"] if file["relPath"] == "test/array-at.ts")
assert test["content"].count("../source/index.js") == 1
test["content"] = test["content"].replace("../source/index.js", "../source/array-at.js")
negative = run("flat-test-coverage-direct", json.dumps(request, separators=(",", ":")).encode())
assert negative.returncode == 1 and not negative.stdout
assert b"retained TypeScript test coverage proof refused" in negative.stderr


root_config = f"{root}/tsconfig.json"
body = json.loads(request["capture"]["fixtureReads"][root_config])
body["compilerOptions"]["paths"] = {"unmodeled": ["./source/array-at.ts"]}
request["capture"]["fixtureReads"][root_config] = json.dumps(body)
test["content"] = test["content"].replace("../source/array-at.js", "../source/index.js")
negative = run("flat-test-coverage-root-mapping", json.dumps(request, separators=(",", ":")).encode())
assert negative.returncode == 1 and not negative.stdout
assert b"retained TypeScript test coverage proof refused" in negative.stderr
