import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { z } from "../../../packages/core/node_modules/zod";

assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(Bun.version, "1.4.3");
const [input, ...extra] = process.argv.slice(2);
assert(input && extra.length === 0);
const native = realpathSync.native(input);
const git = Bun.which("git");
const cmd = process.env.SystemRoot && join(process.env.SystemRoot, "System32", "cmd.exe");
assert(git && cmd);
const path = dirname(git);
assert.equal(Bun.which("bun", { PATH: path }), null);
assert.equal(Bun.which("node", { PATH: path }), null);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-win-support-")));
const root = join(scratch, "repository");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const config = join(workspace, "config.json");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_|FORCE_COLOR$)/iu.test(name)));
env.PATH = path;
env.NO_COLOR = "1";
env.GIT_CONFIG_NOSYSTEM = "1";
env.GIT_OPTIONAL_LOCKS = "0";
env.GIT_CONFIG_GLOBAL = join(scratch, "empty.gitconfig");
env.BUN_RUNTIME_TRANSPILER_CACHE_PATH = "0";

function run(executable: string, args: string[], code = 0) {
  const result = Bun.spawnSync([executable, ...args], { cwd: root, env, timeout: 45_000 });
  const resultText = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  assert.equal(result.exitCode, code, resultText.stderr + resultText.stdout);
  return resultText;
}
function inventory(directory: string): unknown {
  return readdirSync(directory).sort().map(name => {
    const file = join(directory, name);
    const metadata = lstatSync(file);
    assert(!metadata.isSymbolicLink());
    return [name, metadata.mode, metadata.mtimeMs,
      metadata.isDirectory() ? inventory(file) : readFileSync(file)];
  });
}
const view = z.object({
  schemaVersion: z.literal(2), runtime: z.literal("native"), platform: z.literal("win32"),
  arch: z.literal("x64"), observedAt: z.string(),
  index: z.object({ status: z.string(), reasons: z.array(z.string()) }),
  workspace: z.object({ status: z.string(), reasons: z.array(z.string()) }),
}).passthrough();
function compare(args: string[], reason: string, expectedWorkspace: string) {
  const before = inventory(root);
  const reference = run(process.execPath, [cli, "support"]);
  assert.equal(reference.stderr, "");
  const oracle = z.object({ observedAt: z.string() }).passthrough().parse(JSON.parse(reference.stdout));
  const begin = Date.now();
  const actual = run(native, ["support", ...args]);
  const end = Date.now();
  assert.equal(actual.stderr, "");
  const parsed = view.parse(JSON.parse(actual.stdout));
  assert.equal(parsed.workspace.status, expectedWorkspace);
  assert(parsed.index.reasons.includes(reason), actual.stdout);
  assert(Date.parse(parsed.observedAt) >= begin && Date.parse(parsed.observedAt) <= end);
  assert.equal(actual.stdout.replace(parsed.observedAt, oracle.observedAt),
    reference.stdout.replace('"schemaVersion": 1', '"schemaVersion": 2')
      .replace('"bunVersion": "1.4.3"', '"runtime": "native"'));
  assert.deepEqual(inventory(root), before);
  return actual.stdout;
}
try {
  mkdirSync(root);
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  compare([], "INDEX_ABSENT", "unknown");
  const requested = ["--root", root];
  mkdirSync(workspace);
  writeFileSync(config, readFileSync(resolve(import.meta.dir,
    "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json")));
  compare(requested, "INDEX_ABSENT", "healthy");
  writeFileSync(database, "ordinary non-sqlite bytes");
  compare(requested, "HEALTH_CHECK_UNAVAILABLE", "healthy");
  rmSync(database);

  writeFileSync(join(root, ".gitignore"), "/.semctx/\n");
  writeFileSync(join(root, "first.sql"), "create table ordinary (id integer primary key);\n");
  run(git, ["init", "-q"]);
  run(git, ["config", "core.autocrlf", "false"]);
  run(git, ["add", "-f", ".gitignore", "first.sql"]);
  run(git, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "-c", "maintenance.auto=false", "commit", "-qm", "ordinary SQL"]);
  run(native, ["index", "--record", "--json"]);
  compare(requested, "INDEX_COVERAGE_PARTIAL", "healthy");
  const output = join(scratch, "result.json");
  const positive = run(native, ["support", "--output", output]);
  assert.equal(positive.stderr, "");
  assert.equal(readFileSync(output, "utf8"), positive.stdout);
  const incumbent = run(native, ["support", "--output", output], 1);
  assert.deepEqual(incumbent, run(process.execPath, [cli, "support", "--output", output], 1));
  assert.deepEqual(JSON.parse(incumbent.stdout), { path: output });
  assert.match(incumbent.stderr, /refusing to overwrite an existing file/u);
  assert.equal(readFileSync(output, "utf8"), positive.stdout);

  const linked = join(scratch, "linked");
  run(cmd, ["/d", "/c", "mklink", "/J", linked, root]);
  const workspaceBefore = inventory(root);
  const linkedRoot = run(native, ["support", "--root", linked], 2);
  assert.equal(linkedRoot.stdout, "");
  const linkedPath = join(linked, "other.json");
  const linkedOutput = run(native, ["support", "--output", linkedPath], 1);
  assert.deepEqual(linkedOutput, run(process.execPath, [cli, "support", "--output", linkedPath], 1));
  assert.deepEqual(JSON.parse(linkedOutput.stdout), { path: linkedPath });
  assert.match(linkedOutput.stderr, /refusing to write through an existing symlink/u);
  assert.deepEqual(inventory(root), workspaceBefore);
  console.log("Windows support v2: missing, configured, corrupt, sealed SQL, new output and junction refusal");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
