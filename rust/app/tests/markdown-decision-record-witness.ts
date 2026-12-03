import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { z } from "../../../packages/core/node_modules/zod";

const [candidate, profile, ...extra] = process.argv.slice(2);
assert(candidate && (profile === undefined || profile === "--invariant") && extra.length === 0);
const invariant = profile === "--invariant";
const claimKind = invariant ? "invariant" : "decision";
const subject = invariant ? "Every ledger entry balances" : "Keep the ledger authorized";
assert.equal(Bun.version, "1.4.3");
const binary = resolve(candidate);
const gitPath = Bun.which("git");
assert(gitPath);
const git: string = gitPath;
const windows = process.platform === "win32";
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-decision-record-")));
const root = join(scratch, "fixture");
const gitOnly = windows ? dirname(git) : join(scratch, "bin");
const reference = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const clock = resolve(import.meta.dir, "../../rust-extract/sealed-reader/tests/clock.mjs");
const workspace = join(root, ".semctx");
const db = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const config = join(workspace, "config.json");
const document = join(root, "docs", "one.md");
const authored = invariant
  ? `---\ninvariants: [${subject}]\n---\n# Ledger invariant\n`
  : `---\ntype: adr\ndecision: ${subject}\n---\n# Ledger decision\n`;
const args = ["index", "--record", "--json"];
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
env.PATH = gitOnly;
env.GIT_CONFIG_GLOBAL = join(scratch, "gitconfig");
env.GIT_CONFIG_NOSYSTEM = "1";
env.NO_COLOR = "1";

function run(executable: string, argv: string[], overrides: Record<string, string> = {}) {
  const result = Bun.spawnSync([executable, ...argv], { cwd: root, env: { ...env, ...overrides },
    stdout: "pipe", stderr: "pipe", timeout: 45_000 });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function commit(message: string) {
  for (const command of [
    ["add", "--all", "--force", ".gitignore", "docs"],
    ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "commit.gpgsign=false", "commit", "-qm", message],
  ]) {
    const result = run(git, command);
    assert.equal(result.code, 0, result.stderr);
  }
}

function rawRows() {
  using connection = new Database(db, { readonly: true });
  return [
    connection.query("SELECT * FROM meta ORDER BY key").all(),
    connection.query("SELECT * FROM nodes ORDER BY id").all(),
    connection.query("SELECT * FROM edges ORDER BY id").all(),
    connection.query("SELECT * FROM evidence ORDER BY id").all(),
    connection.query("SELECT * FROM claims ORDER BY id").all(),
  ];
}

try {
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  if (!windows) {
    mkdirSync(gitOnly);
    symlinkSync(git, join(gitOnly, "git"));
  }
  mkdirSync(workspace, { recursive: true });
  mkdirSync(dirname(document));
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(config, readFileSync(resolve(import.meta.dir,
    "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json")));
  for (const command of [["init", "-q"], ["config", "core.autocrlf", "false"]]) {
    const result = run(git, command);
    assert.equal(result.code, 0, result.stderr);
  }
  writeFileSync(document, authored);
  commit("plain authored decision");
  if (!windows) {
    const savedConfig = readFileSync(config);
    const replacement = join(scratch, "replacement");
    const displaced = join(scratch, "displaced");
    const marker = join(scratch, "before-git");
    const shim = join(gitOnly, "git");
    mkdirSync(replacement);
    writeFileSync(join(replacement, "config.json"), savedConfig);
    rmSync(shim);
    writeFileSync(shim, [
      "#!/bin/sh",
      'if [ ! -f "$SEMC_MARKER" ]; then',
      '  /bin/mv .semctx "$SEMC_DISPLACED" || exit 91',
      '  /bin/mv "$SEMC_REPLACEMENT" .semctx || exit 92',
      '  printf "%s" ran > "$SEMC_MARKER"',
      "fi",
      'exec "$SEMC_GIT" "$@"',
      "",
    ].join("\n"), { mode: 0o755 });
    const swapped = run(binary, args, { SEMC_MARKER: marker, SEMC_REPLACEMENT: replacement,
      SEMC_DISPLACED: displaced, SEMC_GIT: git });
    assert.equal(readFileSync(marker, "utf8"), "ran");
    assert.equal(swapped.code, 2, swapped.stdout + swapped.stderr);
    assert.equal(swapped.stdout, "");
    for (const directory of [workspace, displaced]) {
      assert.deepEqual(readFileSync(join(directory, "config.json")), savedConfig);
      assert.equal(existsSync(join(directory, "semctx.db")), false);
      assert.equal(existsSync(join(directory, "verification-state.json")), false);
    }
    renameSync(workspace, replacement);
    renameSync(displaced, workspace);
    rmSync(shim);
    symlinkSync(git, shim);
  }
  writeFileSync(document, authored + "Dirty\n");
  const dirty = run(binary, args);
  assert.equal(dirty.code, 2, dirty.stderr);
  assert.equal(existsSync(db), false);
  assert.equal(existsSync(state), false);
  writeFileSync(document, authored);
  assert.equal(run(git, ["update-index", "--refresh"]).code, 0);
  const native = run(binary, args);
  assert.equal(native.code, 0, native.stdout + native.stderr);
  const payload: unknown = JSON.parse(native.stdout);
  const capturedAt = z.object({
    claimKinds: z.record(z.literal(1)),
    freshnessSeal: z.object({ indexedAt: z.string() }),
    verification: z.object({ recorded: z.literal(true), report: z.object({
      verdict: z.literal("PASS"), unknowns: z.tuple([z.literal("No changes detected in the diff.")]),
    }) }),
  }).parse(payload);
  assert.deepEqual(capturedAt.claimKinds, { [claimKind]: 1 });
  const nativeRows = rawRows();
  assert.equal(nativeRows[0]?.length, 10);
  const nativeState = readFileSync(state);
  const reads = [["status", "--json"], ["index-health", "--json"], ["verify", "diff", "--json"]];
  const results = reads.map(command => run(binary, command));
  assert.deepEqual(results.map(result => result.code), [0, 2, 0]);
  const impostor = JSON.stringify({ ...JSON.parse(nativeState.toString()), verdict: "BLOCK" });
  const cleanDb = readFileSync(db);
  writeFileSync(state, impostor);
  for (const command of reads) {
    const refused = run(binary, command);
    assert.deepEqual([refused.code, refused.stdout], [2, ""]);
  }
  assert.equal(readFileSync(state, "utf8"), impostor);
  assert.deepEqual(readFileSync(db), cleanDb);
  writeFileSync(state, nativeState);
  assert.equal(run(binary, args).code, 2);
  assert.deepEqual(readFileSync(state), nativeState);
  rmSync(state);
  const occupied = readFileSync(db);
  assert.equal(run(binary, args).code, 2);
  assert.deepEqual(readFileSync(db), occupied);
  assert.equal(existsSync(state), false);
  rmSync(db);
  writeFileSync(state, nativeState);
  const incumbent = run(binary, args);
  assert.equal(incumbent.code, 2, incumbent.stderr);
  assert.equal(incumbent.stdout, "");
  assert.equal(existsSync(db), false);
  assert.deepEqual(readFileSync(state), nativeState);
  rmSync(state);
  const bun = run(process.execPath, ["--preload", clock, reference, ...args],
    { SEMCTX_FIXTURE_CAPTURED_AT: capturedAt.freshnessSeal.indexedAt });
  assert.equal(bun.code, 0, bun.stdout + bun.stderr);
  assert.deepEqual(JSON.parse(bun.stdout), payload);
  assert.deepEqual(readFileSync(state), nativeState);
  assert.deepEqual(rawRows(), nativeRows);
  for (const [index, command] of reads.entries()) {
    assert.deepEqual(run(process.execPath, [reference, ...command]), results[index]);
  }
  rmSync(state);
  rmSync(db);
  if (!windows) {
    const originalConfig = readFileSync(config);
    const parsed = JSON.parse(originalConfig.toString());
    const rule = parsed.blockingRules[0];
    rule.severity = rule.severity === "block" ? "warn" : "block";
    const changed = JSON.stringify(parsed);
    const marker = join(scratch, "after-sqlite");
    const shim = join(gitOnly, "git");
    rmSync(shim);
    writeFileSync(shim, [
      "#!/bin/sh",
      'if [ -f .semctx/semctx.db ] && [ ! -f "$SEMC_MARKER" ]; then',
      '  printf "%s" "$SEMC_POLICY" > .semctx/config.json',
      '  printf "%s" ran > "$SEMC_MARKER"',
      "fi",
      'exec "$SEMC_GIT" "$@"',
      "",
    ].join("\n"), { mode: 0o755 });
    const raced = run(binary, args, { SEMC_MARKER: marker, SEMC_POLICY: changed, SEMC_GIT: git });
    assert.equal(raced.code, 1, raced.stdout + raced.stderr);
    assert.equal(readFileSync(marker, "utf8"), "ran");
    assert.equal(readFileSync(config, "utf8"), changed);
    assert.equal(existsSync(state), false);
    assert.equal(rawRows()[0]?.length, 10);
    assert.deepEqual(JSON.parse(raced.stdout), {
      indexRebuilt: true, evidenceRecorded: false, cause: "the rebuilt index inputs changed during recovery",
    });
    writeFileSync(config, originalConfig);
    rmSync(db);
    rmSync(shim);
    symlinkSync(git, shim);
  }
  writeFileSync(join(root, "docs", "two.md"), authored.replace("ledger", "cash"));
  commit("two separate decisions");
  assert.equal(run(binary, args).code, 2);
  assert.equal(existsSync(db), false);
  assert.equal(existsSync(state), false);
  rmSync(join(root, "docs", "two.md"));
  writeFileSync(document, authored.replace("---\n", "---\ncontradicts: [docs/absent.md]\n"));
  commit("decision with unresolved authored reference");
  assert.equal(run(binary, args).code, 2);
  assert.equal(existsSync(db), false);
  assert.equal(existsSync(state), false);
  const referenceLink = run(process.execPath, [reference, "index", "--json"]);
  assert.equal(referenceLink.code, 0, referenceLink.stderr);
  assert.match(referenceLink.stdout, /docs\/absent\.md/u);
  rmSync(db);
  writeFileSync(document, authored);
  const first = invariant ? authored.replace(subject, "Ledger balances") : authored.replace("Ledger", "First");
  const second = invariant ? authored.replace(subject, "Ledger-balances") : authored.replace("Ledger", "Second");
  writeFileSync(join(root, "docs", "a b.md"), first);
  writeFileSync(join(root, "docs", "a-b.md"), second);
  commit("ambiguous authored subject slug");
  const ambiguous = run(binary, args);
  const referenceAmbiguous = run(process.execPath, [reference, ...args]);
  assert.equal(ambiguous.code, 1, ambiguous.stdout + ambiguous.stderr);
  assert.equal(referenceAmbiguous.code, 1, referenceAmbiguous.stdout + referenceAmbiguous.stderr);
  assert.equal(ambiguous.stdout, "");
  const conflict = invariant ? /inv:ledger-balances/ : /dec:docs-a-b-md/;
  assert.match(ambiguous.stderr, conflict);
  assert.equal(ambiguous.stderr, referenceAmbiguous.stderr);
  assert.equal(existsSync(db), false);
  assert.equal(existsSync(state), false);
  console.log(`Authored Markdown ${claimKind}: raw SQLite, verification, v3 and readback match Bun`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
