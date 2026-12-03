import assert from "node:assert/strict";
import { chmodSync, linkSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [binary] = process.argv.slice(2);
assert(binary);
assert.equal(Bun.version, "1.4.3");
const native = resolve(binary);
const reference = [process.execPath, resolve(import.meta.dir, "../../../apps/cli/src/index.ts")];
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-first-feedback-")));
const profile = join(scratch, "profile");
const bin = join(scratch, "bin");
const payload = {
  schemaVersion: 1, verdict: "WARN", base: null, head: "HEAD", mergeBase: null, range: null,
  changedFiles: ["synthetic/private.ts"], changedSymbols: [], impactedContracts: [], impactedInvariants: [],
  recommendedTests: [], contradictions: [], unknowns: [],
  findings: [{ rule: "synthetic-rule", tier: "advisory", severity: "warn", message: "FICTITIOUS PRIVATE INPUT", nodeIds: [], locations: [] }],
  summary: { blockCount: 0, warnCount: 1 },
};
const flags = ["feedback", "record", "--report", "verify.json", "--finding", "0", "--outcome", "suspected-error",
  "--reason", "false-positive", "--note", "SYNTHETIC LOCAL NOTE", "--json"];
const preview = "--unix-feedback-record-preview";
const removePreview = "--unix-feedback-remove-preview";

function run(command: string[], cwd: string, args = flags) {
  const result = Bun.spawnSync(["/bin/sh", "-c", 'umask 002; exec "$@"', "sh", ...command, ...args], { cwd, stdout: "pipe", stderr: "pipe",
    env: { PATH: bin, HOME: profile, NO_COLOR: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
    stdin: "ignore", timeout: 30_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function fixture(name: string) {
  const root = join(scratch, name);
  mkdirSync(join(root, ".semctx/feedback"), { recursive: true });
  writeFileSync(join(root, ".gitignore"), ".semctx/feedback/\n");
  writeFileSync(join(root, "verify.json"), JSON.stringify(payload));
  return root;
}

function snapshot(root: string, prefix = ""): Array<[string, string | Buffer | null]> {
  return readdirSync(root, { withFileTypes: true })
    .sort((left, right) => left.name.localeCompare(right.name))
    .flatMap((entry): Array<[string, string | Buffer | null]> => {
      const file = join(root, entry.name);
      const key = prefix + entry.name;
      if (entry.isSymbolicLink()) return [[key, readlinkSync(file)]];
      return entry.isDirectory() ? [[key, null], ...snapshot(file, key + "/")] : [[key, readFileSync(file)]];
    });
}

try {
  mkdirSync(profile);
  mkdirSync(bin);
  for (const executable of ["bun", "node"]) assert.equal(Bun.which(executable, { PATH: bin }), null);
  const bunRoot = fixture("reference root");
  const nativeRoot = fixture("native root");
  const store = ".semctx/feedback/records.json";
  const bunBefore = snapshot(bunRoot);
  const nativeBefore = snapshot(nativeRoot);
  const original = run(reference, bunRoot);
  const start = Date.now();
  const actual = run([native], nativeRoot, [...flags, preview]);
  const end = Date.now();
  assert.equal(original.code, 0, original.err);
  assert.equal(actual.code, 0, actual.err);
  assert.equal(actual.err, original.err);
  assert.equal(actual.err, "");
  const from = JSON.parse(original.out).record.recordedAt;
  const to = JSON.parse(actual.out).record.recordedAt;
  assert.match(to, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/u);
  assert(Date.parse(to) >= start && Date.parse(to) <= end);
  assert.equal(actual.out.replaceAll(to, from), original.out);
  assert.equal(readFileSync(join(nativeRoot, store), "utf8").replaceAll(to, from), readFileSync(join(bunRoot, store), "utf8"));
  assert.deepEqual(snapshot(bunRoot).filter(([name]) => name !== store), bunBefore);
  assert.deepEqual(snapshot(nativeRoot).filter(([name]) => name !== store), nativeBefore);
  const refused = (root: string, args: string[]) => {
    const before = snapshot(root);
    const result = run([native], root, args);
    assert.deepEqual(result, { code: 2, out: "", err: "semctx: command or repository outside native preview scope\n" });
    assert.deepEqual(snapshot(root), before);
  };
  const firstRecord = JSON.parse(actual.out).record;
  const compareExisting = (args: string[], code: number) => {
    const before = snapshot(nativeRoot);
    const expected = run(reference, nativeRoot, args);
    assert.equal(expected.code, code, expected.err);
    assert.deepEqual(run([native], nativeRoot, [...args, preview]), expected);
    if (code === 0) assert.deepEqual(JSON.parse(expected.out), { status: "unchanged", record: firstRecord });
    else assert.equal(expected.out, "");
    assert.deepEqual(snapshot(nativeRoot), before);
  };
  const conflicting = flags.map((value) => value === "suspected-error" ? "useful" : value);
  for (const withLock of [false, true]) {
    if (withLock) writeFileSync(join(nativeRoot, store + ".lock"), '{"schemaVersion":1,"pid":999999,"startedAt":"2026-04-04T07:15:00.123Z"}\n');
    compareExisting(flags, 0);
    compareExisting(conflicting, 3);
  }
  const locked = fixture("protected lock");
  const lock = join(locked, store + ".lock");
  writeFileSync(lock, '{"schemaVersion":1,"pid":999999,"startedAt":"2026-04-04T07:15:00.123Z"}\n');
  const compareRefusal = (root: string, args: string[], diagnostic: string, previewFlag = preview) => {
    const before = snapshot(root);
    const expected = run(reference, root, args);
    assert.equal(expected.code, 1, expected.err);
    assert(expected.err.includes(diagnostic), expected.err);
    assert.deepEqual(run([native], root, [...args, previewFlag]), expected);
    assert.deepEqual(snapshot(root), before);
  };
  const nextReport = JSON.stringify({
    ...payload, findings: [{ ...payload.findings[0], message: "DIFFERENT SYNTHETIC INPUT" }],
  });
  const seed = readFileSync(join(nativeRoot, store));
  for (const root of [nativeRoot, bunRoot]) {
    writeFileSync(join(root, "verify.json"), nextReport);
    writeFileSync(join(root, store), seed);
    chmodSync(join(root, store), 0o600);
  }
  compareRefusal(nativeRoot, flags, "feedback writer lock exists");
  rmSync(join(nativeRoot, store + ".lock"));
  const appendBefore = snapshot(nativeRoot).filter(([name]) => name !== store);
  const referenceAppend = run(reference, bunRoot);
  const appendStarted = Date.now();
  const nativeAppend = run([native], nativeRoot, [...flags, preview]);
  const appendEnded = Date.now();
  assert.equal(referenceAppend.code, 0, referenceAppend.err);
  assert.equal(nativeAppend.code, 0, nativeAppend.err);
  const referenceTime = JSON.parse(referenceAppend.out).record.recordedAt;
  const nativeTime = JSON.parse(nativeAppend.out).record.recordedAt;
  assert(Date.parse(nativeTime) >= appendStarted && Date.parse(nativeTime) <= appendEnded);
  assert.equal(nativeAppend.out.replaceAll(nativeTime, referenceTime), referenceAppend.out);
  assert.equal(nativeAppend.err, referenceAppend.err);
  assert.equal(readFileSync(join(nativeRoot, store), "utf8").replaceAll(nativeTime, referenceTime), readFileSync(join(bunRoot, store), "utf8"));
  assert.deepEqual(JSON.parse(readFileSync(join(nativeRoot, store), "utf8")).records, [firstRecord, JSON.parse(nativeAppend.out).record]);
  for (const root of [nativeRoot, bunRoot]) {
    assert.equal(statSync(join(root, store)).mode & 0o777, 0o664);
    assert.deepEqual(snapshot(root).filter(([name]) => name !== store), appendBefore);
  }
  const noncanonical = fixture("noncanonical existing registry");
  writeFileSync(join(noncanonical, "verify.json"), nextReport);
  writeFileSync(join(noncanonical, store), JSON.stringify(JSON.parse(seed.toString())));
  refused(noncanonical, [...flags, preview]);
  const hardlinked = fixture("hardlinked existing registry");
  writeFileSync(join(hardlinked, "verify.json"), nextReport);
  writeFileSync(join(hardlinked, "seed.json"), seed);
  linkSync(join(hardlinked, "seed.json"), join(hardlinked, store));
  refused(hardlinked, [...flags, preview]);
  compareRefusal(locked, flags, "feedback writer lock exists");
  const absent = fixture("outside preview");
  const missing = [...flags];
  missing[5] = "1";
  compareRefusal(absent, missing, "report has no finding at index 1");
  refused(absent, flags);
  const linkedReport = [...flags];
  linkedReport[3] = "linked.json";
  symlinkSync("verify.json", join(absent, "linked.json"));
  refused(absent, [...linkedReport, preview]);
  symlinkSync("missing.json", join(absent, store));
  compareRefusal(absent, flags, "feedback store file must not be a symlink");
  const thirdReport = JSON.stringify({
    ...payload, findings: [{ ...payload.findings[0], message: "THIRD SYNTHETIC INPUT" }],
  });
  for (const root of [nativeRoot, bunRoot]) writeFileSync(join(root, "verify.json"), thirdReport);
  const seededThird = run(reference, bunRoot);
  assert.equal(seededThird.code, 0, seededThird.err);
  writeFileSync(join(nativeRoot, store), readFileSync(join(bunRoot, store)));
  const ordered = JSON.parse(readFileSync(join(bunRoot, store), "utf8")).records;
  assert.equal(ordered.length, 3);
  const remove = (id: string) => ["feedback", "remove", id, "--json"];
  const middle = remove(ordered[1].recordId);
  refused(nativeRoot, middle);
  writeFileSync(join(nativeRoot, store + ".lock"), '{"schemaVersion":1,"pid":999999,"startedAt":"2026-04-04T07:15:00.123Z"}\n');
  compareRefusal(nativeRoot, middle, "feedback writer lock exists", removePreview);
  rmSync(join(nativeRoot, store + ".lock"));
  const unaffected = snapshot(nativeRoot).filter(([name]) => name !== store);
  const retained = [...ordered];
  for (const index of [1, 0, 0]) {
    const [target] = retained.splice(index, 1);
    const args = remove(target.recordId);
    for (const root of [nativeRoot, bunRoot]) chmodSync(join(root, store), 0o600);
    const referenceResult = run(reference, bunRoot, args);
    assert.deepEqual(referenceResult, { code: 0, out: JSON.stringify({ removed: target.recordId }, null, 2) + "\n", err: "" });
    assert.deepEqual(run([native], nativeRoot, [...args, removePreview]), referenceResult);
    assert.deepEqual(readFileSync(join(nativeRoot, store)), readFileSync(join(bunRoot, store)));
    assert.deepEqual(JSON.parse(readFileSync(join(nativeRoot, store), "utf8")).records, retained);
    for (const root of [nativeRoot, bunRoot]) {
      assert.equal(statSync(join(root, store)).mode & 0o777, 0o664);
      assert.deepEqual(snapshot(root).filter(([name]) => name !== store), unaffected);
    }
  }
  compareRefusal(nativeRoot, middle, "feedback record was not found", removePreview);
  const missingStore = fixture("remove missing store");
  compareRefusal(missingStore, middle, "feedback record was not found", removePreview);
  writeFileSync(join(missingStore, store), "{");
  compareRefusal(missingStore, middle, "feedback store is malformed", removePreview);
  assert.deepEqual(snapshot(profile), []);
  console.log("feedback record, append and remove: Bun and native output, registry, permissions and refusals under empty PATH");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
