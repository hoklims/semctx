import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmdirSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { digestCanonical } from "../../../packages/core/src/canonical";
import { FeedbackAggregateExportSchema, KNOWN_FEEDBACK_RULE_NAMES } from "../../../packages/core/src/feedback-report";

const [candidatePath, ...extra] = process.argv.slice(2);
const windows = process.platform === "win32";
const windowsStdout = windows && extra.includes("--windows-stdout");
const windowsExternal = windows && extra.includes("--windows-external");
assert(candidatePath && isAbsolute(candidatePath)
  && extra.length === Number(windowsStdout) + Number(windowsExternal));
const candidate = candidatePath;
assert.equal(Bun.version, "1.4.3");
assert(windows || process.platform === "darwin" || process.platform === "linux");

const source = resolve(import.meta.dir, "../../..");
const scratch = windows
  ? mkdtempSync(join(source, "semctx-feedback-export-"))
  : realpathSync(mkdtempSync(join(tmpdir(), "semctx-feedback-export-")));
const root = join(scratch, "fixture");
const store = join(root, ".semctx/feedback");
const stamp = "2026-09-08T00:00:00.123Z";
const args = ["feedback", "export"];
const standard = [...KNOWN_FEEDBACK_RULE_NAMES];

function record(index: number, rule: string, outcome: string, reason?: string) {
  const identity = {
    report: { schemaVersion: 1, contentDigest: "sha256:" + "a".repeat(64) },
    finding: { index, rule, digest: "sha256:" + "b".repeat(64) },
    source: { base: "FIXTURE_PRIVATE_BASE", head: "FIXTURE_PRIVATE_HEAD", range: "FIXTURE_PRIVATE_RANGE" },
  };
  return {
    schemaVersion: 1, recordId: digestCanonical(identity).replace(/^sha256:/u, "fb:"), ...identity,
    outcome, ...(reason === undefined ? {} : { reason }), note: "FIXTURE_PRIVATE_NOTE ssh://user@secret.invalid/path",
    recordedAt: stamp, updatedAt: stamp,
  };
}

function snapshot(path: string): unknown {
  const stat = lstatSync(path, { bigint: true });
  if (stat.isSymbolicLink()) return [stat.dev, stat.ino, readlinkSync(path)];
  if (stat.isDirectory()) return readdirSync(path).sort().map((entry) => [entry, snapshot(join(path, entry))]);
  return [stat.dev, stat.ino, stat.mode, stat.mtimeNs, stat.ctimeNs, readFileSync(path)];
}

function observe(command: string[], code: number, cwd = root, output?: string) {
  const before = snapshot(scratch);
  const process = Bun.spawnSync(command, {
    cwd, env: { PATH: "", NO_COLOR: "1", SEMCTX_FIXTURE_CAPTURED_AT: stamp }, timeout: 30_000,
  });
  const reply = { code: process.exitCode, stdout: process.stdout.toString(), stderr: process.stderr.toString() };
  assert.equal(reply.code, code, JSON.stringify({ ...reply, cwd, root, args: command.slice(1) }));
  if (output !== undefined) {
    const stat = lstatSync(output);
    assert(stat.isFile() && !stat.isSymbolicLink());
    if (!windows) assert.equal(stat.mode & 0o777, 0o640);
    assert.deepEqual(readFileSync(output), Buffer.from(reply.stdout));
    unlinkSync(output);
  }
  assert.deepEqual(snapshot(scratch), before);
  for (const stream of [reply.stdout, reply.stderr]) assert(!stream.includes("FIXTURE_PRIVATE"));
  return reply;
}

function compare(flags: string[], code: number) {
  const started = Date.now();
  const native = observe([candidate, ...args, ...flags], code);
  const finished = Date.now();
  const original = observe([process.execPath, "--preload", join(source, "rust/rust-extract/sealed-reader/tests/clock.mjs"),
    join(source, "apps/cli/src/index.ts"), ...args, ...flags], code);
  if (code !== 0) {
    assert.deepEqual(native, original);
    return;
  }
  const aggregate = FeedbackAggregateExportSchema.parse(JSON.parse(native.stdout));
  assert(Date.parse(aggregate.generatedAt) >= started && Date.parse(aggregate.generatedAt) <= finished);
  assert(!native.stdout.includes(root));
  assert.deepEqual({ ...native, stdout: native.stdout.replace(aggregate.generatedAt, stamp) }, original);
}

function compareOutsideExport() {
  const cwd = join(scratch, "invocation");
  mkdirSync(cwd);
  const output = join(cwd, "report.json");
  const preview = "--unix-feedback-export-preview";
  const common = [...args, "--root", root];
  const original = [process.execPath, "--preload", join(source, "rust/rust-extract/sealed-reader/tests/clock.mjs"),
    join(source, "apps/cli/src/index.ts"), ...common];
  const previous = process.umask(0o027);
  try {
    for (const supplied of ["report.json", output, "absent/../report.json"]) {
      const flags = ["--output", supplied];
      const native = observe([candidate, ...common, ...flags, preview], 0, cwd, output);
      const bun = observe([...original, ...flags], 0, cwd, output);
      const aggregate = FeedbackAggregateExportSchema.parse(JSON.parse(native.stdout));
      assert.deepEqual({ ...native, stdout: native.stdout.replace(aggregate.generatedAt, stamp) }, bun);
    }
    writeFileSync(output, "incumbent");
    const linked = join(scratch, "external-link");
    symlinkSync(cwd, linked);
    for (const destination of [output, join(linked, "new.json"), join(root, "preview.json"),
      join(cwd, "missing/report.json")]) {
      const refusal = observe([candidate, ...common, "--output", destination, preview], 2, cwd);
      assert.equal(refusal.stdout, "");
      assert.match(refusal.stderr, /outside native preview scope/u);
    }
  } finally {
    process.umask(previous);
  }
}

function compareWindowsOutsideExport() {
  const cwd = join(scratch, "invocation");
  mkdirSync(cwd);
  const output = join(cwd, "report.json");
  const common = [...args, "--root", root];
  const preview = "--windows-feedback-export-preview";
  const original = [process.execPath, "--preload", join(source, "rust/rust-extract/sealed-reader/tests/clock.mjs"),
    join(source, "apps/cli/src/index.ts"), ...common];
  const withOutput = [...common, "--output", output];
  observe([candidate, ...withOutput], 2, cwd);
  observe([candidate, ...withOutput, preview], 2, cwd);
  mkdirSync(store, { recursive: true });
  observe([candidate, ...withOutput, preview], 2, cwd);
  writeFileSync(join(store, "records.json"), "{\n");
  const variants = [[preview], ...(windowsExternal ? [[], ["--json"]] : [])];
  for (const flags of variants) {
    const bun = observe([...original, "--output", output], 1, cwd);
    assert.deepEqual(observe([candidate, ...withOutput, ...flags], 1, cwd), bun);
  }
  writeStore(store, [record(0, standard[0]!, "useful", "confirmed-correct")]);
  if (!windowsExternal) observe([candidate, ...withOutput], 2, cwd);
  for (const flags of variants) {
    const started = Date.now();
    const native = observe([candidate, ...withOutput, ...flags], 0, cwd, output);
    const finished = Date.now();
    const actual = FeedbackAggregateExportSchema.parse(JSON.parse(native.stdout));
    assert(Date.parse(actual.generatedAt) >= started && Date.parse(actual.generatedAt) <= finished);
    assert(!native.stdout.includes(root));
    const bun = observe([...original, "--output", output], 0, cwd, output);
    assert.deepEqual({ ...native, stdout: native.stdout.replace(actual.generatedAt, stamp) }, bun);
  }
  if (windowsExternal) {
    for (const request of [
      [...withOutput, "--json=true"],
      [...withOutput, "--json=false"],
      [...withOutput, "--json", "--json"],
      [...withOutput, "--root", root],
      [...withOutput, "--output", output],
      [...withOutput, "--unknown"],
      [...args, "--output", output],
      [...args, "--root", "relative", "--output", output],
    ]) {
      const refusal = observe([candidate, ...request], 2, cwd);
      assert.equal(refusal.stdout, "");
      assert.match(refusal.stderr, /outside native preview scope/u);
    }
  }

  writeFileSync(output, "incumbent");
  const linked = join(scratch, "external-link");
  symlinkSync(cwd, linked, "junction");
  const linkedLeaf = join(cwd, "linked-leaf");
  const missingTarget = join(scratch, "missing-target");
  mkdirSync(missingTarget);
  symlinkSync(missingTarget, linkedLeaf, "junction");
  rmSync(missingTarget, { recursive: true });
  for (const destination of [output, linkedLeaf, join(linked, "new.json"), join(root, "preview.json"),
    join(root.toUpperCase(), "alias.json"),
    ".\\report.json", "..\\report.json", join(cwd, "missing", "report.json")]) {
    for (const flags of windowsExternal ? [[preview], []] : [[preview]]) {
      const refusal = observe([candidate, ...common, "--output", destination, ...flags], 2, cwd);
      assert.equal(refusal.stdout, "");
      assert.match(refusal.stderr, /outside native preview scope/u);
    }
  }
  rmSync(linkedLeaf);
  rmSync(linked);
}

function writeStore(path: string, records: unknown[]) {
  mkdirSync(path, { recursive: true });
  writeFileSync(join(path, "records.json"), JSON.stringify({ schemaVersion: 1, records }) + "\n");
}

function compareReservedJournal() {
  const flag = windows ? "--windows-feedback-export-preview" : "--unix-feedback-export-preview";
  const original = [process.execPath, join(source, "apps/cli/src/index.ts")];
  for (const stage of ["missing-directory", "missing-leaf", "existing-journal"]) {
    if (stage === "missing-leaf") mkdirSync(store, { recursive: true });
    if (stage === "existing-journal") writeStore(store, []);
    for (const leaf of ["records.json", "records.json.lock"]) {
      const request = [...args, "--root", root, "--output", join(store, leaf)];
      const bun = observe([...original, ...request], 1);
      assert.equal(bun.stdout, "");
      assert.match(bun.stderr, /refusing to write a report to the feedback journal/u);
      assert.deepEqual(observe([candidate, ...request, flag], 1), bun);
      if (windowsExternal) assert.deepEqual(observe([candidate, ...request], 1), bun);
    }
  }
  rmSync(join(root, ".semctx"), { recursive: true });
}

function compareStdout() {
  compare([], 0);
  if (!windows) compare(["--output"], 1);
  writeStore(store, []);
  compare(["--json"], 0);
  const mixed = [
    ...standard.map((rule, index) => record(index, rule, "useful", "confirmed-correct")),
    record(8, standard[0]!, "useful"), record(9, "FIXTURE_PRIVATE_CUSTOM", "ignored", "too-noisy"),
    record(10, "FIXTURE_PRIVATE_CUSTOM::unclear", "ignored", "too-noisy"),
    record(11, "other", "unclear", "not-relevant"),
    record(12, standard[1]!, "suspected-error", "false-positive"),
  ];
  writeStore(store, mixed);
  compare([], 0);
  if (!windows) compareOutsideExport();
  writeFileSync(join(store, "records.json.lock"), "FIXTURE_PRIVATE_LOCK");
  compare(["--root", root, "--json"], 0);
  if (windows) {
    compare(["--root", root], 0);
    for (const flags of [
      ["--output"],
      ["--json=true"],
      ["--json=false"],
      ["--json", "--json"],
      ["--root", "relative"],
      ["--root", root, "--root", root],
      ["extra"],
    ]) {
      const refusal = observe([candidate, ...args, ...flags], 2);
      assert.equal(refusal.stdout, "");
      assert.match(refusal.stderr, /outside native preview scope/u);
    }
  }
  observe([candidate, ...args, "--output", join(scratch, "report.json")], 2);

  for (const corrupt of [
    [...mixed, { ...mixed[0], recordId: "fb:" + "0".repeat(64) }],
    [...mixed, mixed[0]],
    [...mixed.slice(1), { ...mixed[0], unknown: "FIXTURE_PRIVATE_UNKNOWN" }],
  ]) {
    writeStore(store, corrupt);
    compare([], 1);
  }
  if (!windows) compare(["--output"], 1);
  rmSync(join(root, ".semctx"), { recursive: true });
  mkdirSync(join(root, ".semctx"));
  const outside = join(scratch, "outside");
  writeStore(outside, mixed);
  symlinkSync(outside, store, windows ? "junction" : "dir");
  if (windows) {
    const refusal = observe([candidate, ...args], 2);
    assert.equal(refusal.stdout, "");
    assert.match(refusal.stderr, /outside native preview scope/u);
    rmSync(store);
    rmdirSync(join(root, ".semctx"));
  } else {
    compare([], 1);
  }
  console.log("feedback export stdout matches Bun and preserves private local files under empty PATH");
}

try {
  mkdirSync(root);
  compareReservedJournal();
  if (!windows || windowsStdout) compareStdout();
  if (windows) {
    compareWindowsOutsideExport();
    console.log("Windows external feedback output matches Bun and preserves private local files under empty PATH");
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
