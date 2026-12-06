import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [reference, native] = process.argv.slice(2);
assert.ok(reference);
assert.equal(Bun.version, "1.4.3");
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-feedback-remove-")));
const profile = join(scratch, "profile");
const emptyPath = join(scratch, "empty-path");
mkdirSync(profile);
mkdirSync(emptyPath);
assert.equal(Bun.which("bun", { PATH: emptyPath }), null);
const payload = {
  schemaVersion: 1, verdict: "WARN", base: null, head: "HEAD", mergeBase: null, range: null,
  changedFiles: ["synthetic/private.ts"], changedSymbols: [], impactedContracts: [], impactedInvariants: [],
  recommendedTests: [], contradictions: [], unknowns: [],
  findings: [{ rule: "synthetic-rule", tier: "advisory", severity: "warn", message: "SYNTHETIC", nodeIds: [], locations: [] }],
  summary: { blockCount: 0, warnCount: 1 },
};
const run = (runtime: string[], root: string, args: string[]) => {
  const child = Bun.spawnSync([...runtime, "feedback", ...args, "--json", "--root", root], {
    cwd: root, stdout: "pipe", stderr: "pipe", stdin: "ignore", timeout: 15_000,
    env: { ...process.env, PATH: emptyPath, HOME: profile, USERPROFILE: profile, APPDATA: profile, LOCALAPPDATA: profile,
      NO_COLOR: "1", FORCE_COLOR: undefined, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
  });
  return { code: child.exitCode, stdout: child.stdout.toString(), stderr: child.stderr.toString() };
};
try {
  const root = join(scratch, "fixture repository");
  const directory = join(root, ".semctx/feedback");
  const report = join(root, "verify.json");
  const store = join(directory, "records.json");
  const lock = join(directory, "records.json.lock");
  mkdirSync(directory, { recursive: true });
  writeFileSync(report, JSON.stringify(payload));
  const referenceRuntime = [process.execPath, resolve(reference)];
  const seeded = run(referenceRuntime, root,
    ["record", "--report", report, "--finding", "0", "--outcome", "suspected-error", "--reason", "false-positive"]);
  assert.equal(seeded.code, 0, seeded.stderr);
  const id = JSON.parse(seeded.stdout).record.recordId as string;
  const before = readFileSync(store);
  const outcome = (runtime: string[], scenario: string) => {
    writeFileSync(store, before);
    if (scenario !== "remove") writeFileSync(lock, "retain example writer lock");
    const result = run(runtime, root, ["remove", scenario === "absent" ? "missing-record" : id]);
    const committed = scenario === "remove";
    assert.equal(result.code, committed ? 0 : 1, result.stderr);
    if (committed) {
      assert.equal(result.stdout, JSON.stringify({ removed: id }, null, 2) + "\n");
      assert.equal(result.stderr, "");
    } else {
      assert.equal(result.stdout, "");
      assert.match(result.stderr, scenario === "absent"
        ? /feedback record was not found/u : /feedback writer lock exists/u);
      assert.equal(readFileSync(lock, "utf8"), "retain example writer lock");
    }
    const bytes = readFileSync(store);
    assert.deepEqual(bytes, committed ? Buffer.from('{\n  "schemaVersion": 1,\n  "records": []\n}\n') : before);
    assert.deepEqual(readdirSync(directory).sort(), committed ? ["records.json"] : ["records.json", "records.json.lock"]);
    assert.deepEqual(readdirSync(join(root, ".semctx")), ["feedback"]);
    assert.equal(readFileSync(report, "utf8"), JSON.stringify(payload));
    if (!committed) rmSync(lock);
    return { ...result, bytes: bytes.toString("base64") };
  };
  for (const scenario of ["remove", "absent", "locked"]) {
    const wanted = outcome(referenceRuntime, scenario);
    if (native) assert.deepEqual(outcome([resolve(native)], scenario), wanted);
    console.log(`${scenario}: ${wanted.code}, exact effects`);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
