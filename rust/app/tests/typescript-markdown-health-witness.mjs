import assert from "node:assert/strict";
import { spawnSync, version, which } from "bun";
import { Database } from "bun:sqlite";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [candidate] = process.argv.slice(2);
assert(candidate);
assert.equal(version, "1.4.3");
const native = resolve(candidate);
const git = which("git");
assert(git);
const checkout = resolve(import.meta.dir, "../../..");
const reference = [process.execPath, join(checkout, "apps/cli/src/index.ts")];
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-markdown-health-")));
const fixture = join(scratch, "fixture");
const gitOnly = join(scratch, "git-only");
const gitConfig = join(scratch, "empty git config");
const database = join(fixture, ".semctx/semctx.db");

function run(command, path = process.env.PATH) {
  const result = spawnSync(command, {
    cwd: fixture, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 60_000,
    env: { PATH: path, NO_COLOR: "1", GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1",
      BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
  });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function succeeds(command) {
  const result = run(command);
  assert.equal(result.code, 0, result.err);
}

function snapshot(root) {
  return readdirSync(root, { withFileTypes: true })
    .sort((left, right) => left.name.localeCompare(right.name))
    .flatMap((entry) => {
      const file = join(root, entry.name);
      return entry.isDirectory() ? [[file, null], ...snapshot(file)] : [[file, readFileSync(file)]];
    });
}

try {
  mkdirSync(join(fixture, ".semctx"), { recursive: true });
  mkdirSync(gitOnly);
  symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
  for (const runtime of ["bun", "node"]) assert.equal(which(runtime, { PATH: gitOnly }), null);
  writeFileSync(gitConfig, "");
  copyFileSync(join(checkout, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"),
    join(fixture, ".semctx/config.json"));
  writeFileSync(join(fixture, ".gitignore"), ".semctx/\n");
  writeFileSync(join(fixture, "index.d.ts"), "export interface Entry { ready: boolean }\n");
  writeFileSync(join(fixture, "readme.md"), "# Fixture\n\nOrdinary readme.\n");
  succeeds([git, "init", "-q"]);
  succeeds([git, "config", "core.autocrlf", "false"]);
  succeeds([git, "config", "maintenance.auto", "false"]);
  succeeds([git, "add", "-f", "--", ".gitignore", "index.d.ts", "readme.md"]);
  succeeds([git, "-c", "maintenance.auto=false", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace"]);
  succeeds([...reference, "index", "--record", "--json"]);
  assert.equal(JSON.parse(readFileSync(join(fixture, ".semctx/verification-state.json"), "utf8")).version, 3);

  const request = ["index-health", "--legacy-typescript-index-preview", "--json"];
  const before = snapshot(fixture);
  for (const flags of [[], ["--summary"]]) {
    const expected = run([...reference, "index-health", "--json", ...flags]);
    assert.equal(expected.code, 2, expected.err);
    assert.equal(expected.err, "");
    assert.deepEqual(snapshot(fixture), before);
    const actual = run([native, ...request, ...flags], gitOnly);
    assert.deepEqual(actual, expected);
    assert.deepEqual(snapshot(fixture), before);
    const report = JSON.parse(actual.out);
    assert.equal(report.binding.status, "valid");
    assert.equal(report.freshness.verdict, "FRESH");
    assert.equal(report.coverage.status, "partial");
    if (flags.length > 0) {
      assert.equal(report.schemaVersion, 2);
    } else {
      assert.equal(report.schemaVersion, 1);
      const markdown = report.evaluations.decisions.filter((decision) => decision.scope.language === "markdown");
      assert.deepEqual(markdown.map((decision) => decision.factKind), ["belongs_to", "document"]);
      assert(markdown.every((decision) => !decision.admissible && decision.primaryReason === "NEGATIVE_COMPLETENESS_MISSING"));
    }
  }

  const write = new Database(database);
  try {
    const key = "plane_a_index_snapshot_v1";
    const snapshot = JSON.parse(write.query("SELECT value FROM meta WHERE key = ?").get(key).value);
    const profile = snapshot.sidecar.capabilityProfiles.find((entry) => entry.scope.language === "markdown");
    assert(profile && profile.negativeEvidenceEligible === false);
    profile.negativeEvidenceEligible = true;
    write.query("UPDATE meta SET value = ? WHERE key = ?").run(JSON.stringify(snapshot), key);
  } finally { write.close(); }
  for (const suffix of ["-wal", "-shm", "-journal"]) assert(!existsSync(database + suffix));
  const tampered = snapshot(fixture);
  const originalRefusal = run([...reference, "index-health", "--json"]);
  assert.equal(originalRefusal.code, 3, originalRefusal.err);
  assert.equal(JSON.parse(originalRefusal.out).binding.status, "invalid");
  assert.deepEqual(snapshot(fixture), tampered);
  for (const flags of [[], ["--summary"]]) {
    const actual = run([native, ...request, ...flags], gitOnly);
    assert.deepEqual(actual, {
      code: 2, out: "", err: "semctx: command or repository outside native preview scope\n",
    });
    assert.deepEqual(snapshot(fixture), tampered);
  }
  console.log("TypeScript v1 Markdown health: exact Bun full JSON and summary, tampered profile refused, no read effects");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
