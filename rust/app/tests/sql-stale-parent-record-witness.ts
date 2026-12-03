import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { z } from "../../../packages/core/node_modules/zod";

const [candidate, ...extra] = process.argv.slice(2);
assert(candidate && extra.length === 0);
assert(process.platform === "darwin" || process.platform === "linux");
assert.equal(Bun.version, "1.4.3");
const native = realpathSync.native(candidate);
const git = Bun.which("git");
const node = Bun.which("node");
assert(git && node);
const src = resolve(import.meta.dir, "../../..");
const cli = join(src, "apps/cli/src/index.ts");
const clock = join(src, "rust/rust-extract/sealed-reader/tests/clock.mjs");
const plugin = join(src, "plugins/claude-code");
const temp = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-stale-parent-")));
const root = join(temp, "SQL repository");
const gitOnly = join(temp, "tools");
const sql = join(root, "migrations", "001.sql");
const ignore = join(root, ".gitignore");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");

const environment = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_|FORCE_COLOR$)/iu.test(name)));
Object.assign(environment, {
  PATH: gitOnly, NO_COLOR: "1", GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
  GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
  SEMCTX_FIXTURE_CAPTURED_AT: "2026-01-03T04:05:06.789Z",
  SEMCTX_GUARD: "on", CLAUDE_PLUGIN_ROOT: plugin, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0",
});

function run(command: string[], code: number, stdin?: string) {
  const result = Bun.spawnSync(command, { cwd: root, env: environment, stdin: stdin ? Buffer.from(stdin) : "ignore", timeout: 45_000 });
  const output = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  assert.equal(result.exitCode, code, output.stdout + output.stderr);
  return output;
}
const invokeGit = (...args: string[]) => run([git, ...args], 0).stdout.trim();
const legacy = (...args: string[]) => [process.execPath, "--preload", clock, cli, ...args];
const recovery = ["verify", "diff", "--record", "--root", root];
const guarded = [node, join(plugin, "hooks/semctx-guard.mjs")];
const guardInput = JSON.stringify({ cwd: root, tool_name: "Bash", tool_input: { command: "git commit -m 'fixture'" } });
const verified = z.object({
  version: z.literal(3), verdict: z.literal("BLOCK"), recordedAt: z.string(), headCommit: z.string(),
}).passthrough();
function observedFiles(directory: string): Array<[string, number, Buffer]> {
  return readdirSync(directory).sort().flatMap(name => {
    const path = join(directory, name);
    if (path === state) return [];
    const metadata = lstatSync(path);
    if (metadata.isDirectory()) return observedFiles(path);
    assert(metadata.isFile());
    return [[path, metadata.mode, readFileSync(path)]];
  });
}
try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(root, "migrations"));
  mkdirSync(gitOnly);
  symlinkSync(git, join(gitOnly, "git"));
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  copyFileSync(join(src, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), join(workspace, "config.json"));
  writeFileSync(ignore, ".semctx/\n");
  writeFileSync(sql, "CREATE TABLE account (id integer);\n");
  invokeGit("init", "-qb", "main", "--template=");
  mkdirSync(join(root, ".git", "hooks"));
  invokeGit("config", "core.autocrlf", "false");
  invokeGit("config", "user.name", "Fixture");
  invokeGit("config", "user.email", "fixture@example.test");
  invokeGit("config", "commit.gpgsign", "false");
  invokeGit("add", "-f", "--", ".gitignore", "migrations/001.sql");
  invokeGit("-c", "maintenance.auto=false", "commit", "-qm", "fixture");
  const old = invokeGit("rev-parse", "HEAD");
  const initialTime = environment.SEMCTX_FIXTURE_CAPTURED_AT;
  run(legacy("index", "--json"), 0);
  environment.SEMCTX_FIXTURE_CAPTURED_AT = "2026-01-03T04:05:08.789Z";
  run(legacy("verify", "diff", "--record", "--json"), 0);
  const oldState = readFileSync(state);
  const priorClock = z.object({ recordedAt: z.literal(environment.SEMCTX_FIXTURE_CAPTURED_AT) })
    .parse(JSON.parse(oldState.toString()));
  assert.notEqual(priorClock.recordedAt, initialTime);
  invokeGit("-c", "maintenance.auto=false", "commit", "--allow-empty", "-qm", "move HEAD only");
  const head = invokeGit("rev-parse", "HEAD");
  assert.notEqual(head, old);
  assert.equal(invokeGit("rev-parse", "HEAD^{tree}"), invokeGit("rev-parse", "HEAD^1^{tree}"));
  writeFileSync(sql, "CREATE TABLE account (id integer, label text);\n");
  const preserved = observedFiles(root);
  for (const flags of [[], ["--json"]]) {
    writeFileSync(state, oldState);
    const expected = run(legacy(...recovery, ...flags), 3);
    const expectedState = verified.parse(JSON.parse(readFileSync(state, "utf8")));
    assert.match(expected.stdout, /ANALYZED_COMMIT_MISMATCH/u);
    assert.deepEqual(observedFiles(root), preserved);
    writeFileSync(state, oldState);
    const start = Date.now();
    const actual = run([native, ...recovery, ...flags], 3);
    const end = Date.now();
    assert.deepEqual(actual, expected);
    const actualState = verified.parse(JSON.parse(readFileSync(state, "utf8")));
    assert.equal(actualState.headCommit, head);
    const recorded = Date.parse(actualState.recordedAt);
    assert(start <= recorded && recorded <= end);
    assert.deepEqual({ ...actualState, recordedAt: expectedState.recordedAt }, expectedState);
    assert.deepEqual(observedFiles(root), preserved);
  }
  invokeGit("add", "--", "migrations/001.sql");
  assert.match(run(guarded, 2, guardInput).stderr, /the last verification was BLOCK/u);
  invokeGit("restore", "--staged", "--", "migrations/001.sql");
  writeFileSync(state, oldState);
  const oldDatabase = readFileSync(database);
  {
    using index = new Database(database);
    index.run("UPDATE meta SET value = ? WHERE key = 'indexed_at'", ["2026-01-03T04:05:07.789Z"]);
  }
  for (const suffix of ["-wal", "-shm", "-journal"]) assert(!existsSync(database + suffix));
  const inconsistent = observedFiles(root);
  assert.equal(run([native, ...recovery, "--json"], 2).stdout, "");
  assert.deepEqual(readFileSync(state), oldState);
  assert.deepEqual(observedFiles(root), inconsistent);
  writeFileSync(database, oldDatabase);
  invokeGit("reset", "--hard", old);
  writeFileSync(state, oldState);
  writeFileSync(ignore, ".semctx/\n# source tree changed\n");
  invokeGit("add", "--", ".gitignore");
  invokeGit("-c", "maintenance.auto=false", "commit", "-qm", "different tree parent");
  writeFileSync(sql, "CREATE TABLE account (id integer, label text);\n");
  const otherTree = observedFiles(root);
  const refused = run([native, ...recovery, "--json"], 2);
  assert.equal(refused.stdout, "");
  assert.deepEqual(readFileSync(state), oldState);
  assert.deepEqual(readFileSync(database), preserved.find(([path]) => path === database)?.[2]);
  assert.deepEqual(observedFiles(root), otherTree);
  console.log("SQL stale direct-parent recovery matches Bun and cannot authorize the guard");
} finally {
  rmSync(temp, { recursive: true, force: true });
}
