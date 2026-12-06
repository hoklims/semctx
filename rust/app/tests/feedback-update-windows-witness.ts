import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [reference, native, scenarioArgument] = process.argv.slice(2);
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
  const answer = ["--outcome", "ignored", "--reason", "already-known", "--note", "NEW SYNTHETIC NOTE"];
  const scenarios = [
    { name: "update", args: [id, ...answer], success: true, lock: false },
    { name: "clear-optionals", args: [id, "--outcome", "useful"], success: true, lock: false },
    { name: "empty-note", args: [id, "--outcome", "useful", "--note="], success: true, lock: false },
    { name: "absent", args: ["absent", ...answer], success: false, lock: true, error: "feedback record was not found" },
    { name: "locked", args: [id, ...answer], success: false, lock: true, error: "feedback writer lock exists" },
    { name: "invalid-outcome", args: [id, "--outcome", "invalid"], success: false, lock: true, error: "--outcome must be one of", details: { outcome: "invalid" } },
    { name: "invalid-reason", args: [id, "--outcome", "useful", "--reason", "invalid"], success: false, lock: true, error: "--reason must be one of", details: { reason: "invalid" } },
    { name: "utf16-note-too-long", args: [id, "--outcome", "useful", "--note", "😀".repeat(251)], success: false, lock: true, error: "--note must be at most 500 characters", details: { length: 502 } },
    { name: "missing-outcome", args: [id], success: false, lock: true, error: "usage: semctx feedback update" },
  ];
  const original = JSON.parse(before.toString()).records[0];
  const observe = (runtime: string[], scenario: typeof scenarios[number]) => {
    writeFileSync(store, before);
    if (scenario.lock) writeFileSync(lock, "retain example writer lock");
    const start = Date.now();
    const result = run(runtime, root, ["update", ...scenario.args]);
    const end = Date.now();
    const bytes = readFileSync(store, "utf8");
    assert.equal(result.code, scenario.success ? 0 : 1, result.stderr);
    assert.deepEqual(readdirSync(directory).sort(), scenario.lock ? ["records.json", "records.json.lock"] : ["records.json"]);
    assert.deepEqual(readdirSync(join(root, ".semctx")), ["feedback"]);
    assert.equal(readFileSync(report, "utf8"), JSON.stringify(payload));
    if (scenario.lock) {
      assert.equal(readFileSync(lock, "utf8"), "retain example writer lock");
      rmSync(lock);
    }
    if (!scenario.success) {
      assert.equal(result.stdout, scenario.details === undefined ? "" : JSON.stringify(scenario.details, null, 2) + "\n");
      assert.ok(result.stderr.includes(scenario.error!), result.stderr);
      assert.equal(bytes, before.toString());
      return result;
    }
    assert.equal(result.stderr, "");
    const updated = JSON.parse(result.stdout).record;
    const updatedAt = updated.updatedAt;
    assert.equal(new Date(updatedAt).toISOString(), updatedAt);
    assert.ok(Date.parse(updatedAt) >= start && Date.parse(updatedAt) <= end);
    const { reason: _reason, note: _note, ...base } = original;
    const expected = { ...base, updatedAt, outcome: scenario.name === "update" ? "ignored" : "useful" };
    if (scenario.name === "update") Object.assign(expected, { reason: "already-known", note: "NEW SYNTHETIC NOTE" });
    if (scenario.name === "empty-note") Object.assign(expected, { note: "" });
    assert.deepEqual(updated, expected);
    assert.equal(result.stdout, JSON.stringify({ record: updated }, null, 2) + "\n");
    const { recordedAt, updatedAt: _updatedAt, reason, note, ...withoutOptional } = updated;
    const persisted = { ...withoutOptional, ...(reason === undefined ? {} : { reason }), ...(note === undefined ? {} : { note }), recordedAt, updatedAt };
    assert.equal(bytes, JSON.stringify({ schemaVersion: 1, records: [persisted] }, null, 2) + "\n");
    return { ...result, stdout: result.stdout.replace(`"updatedAt": "${updatedAt}"`, `"updatedAt": "<updatedAt>"`), store: bytes.replace(`"updatedAt": "${updatedAt}"`, `"updatedAt": "<updatedAt>"`) };
  };
  for (const scenario of scenarios.filter((item) => !scenarioArgument || item.name === scenarioArgument)) {
    const wanted = observe(referenceRuntime, scenario);
    if (native && native !== "-") assert.deepEqual(observe([resolve(native)], scenario), wanted);
    console.log(JSON.stringify({ scenario: scenario.name, ...wanted }).replaceAll(original.recordedAt, "<recordedAt>"));
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
