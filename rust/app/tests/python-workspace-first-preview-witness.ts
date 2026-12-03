import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../../../packages/core/node_modules/zod";

const [candidate, option, bundle, ...extra] = process.argv.slice(2);
assert(candidate && isAbsolute(candidate) && extra.length === 0
  && ((option === undefined && bundle === undefined) || (option === "--itsdangerous-bundle" && bundle && isAbsolute(bundle))),
"expected <absolute npm-installed semctx> [--itsdangerous-bundle <absolute local git bundle>]");
assert.equal(Bun.version, "1.4.3");
assert(process.platform === "darwin" || process.platform === "linux");

const native = realpathSync(candidate);
assert.equal(native, candidate);
assert(lstatSync(native).isFile());
const packageDirectory = dirname(native);
assert.equal(basename(native), "semctx");
assert.equal(basename(dirname(packageDirectory)), "node_modules");
const packageName = `semctx-native-preview-${process.platform}-${process.arch}`;
assert.equal(basename(packageDirectory), packageName);
z.object({ name: z.literal(packageName), private: z.literal(true), bin: z.object({ semctx: z.literal("semctx") }) })
  .parse(JSON.parse(readFileSync(join(packageDirectory, "package.json"), "utf8")));

const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-workspace-first-")));
const root = join(temporary, "fixture");
const gitOnlyPath = join(temporary, "bin");
const workspace = join(root, ".semctx");
const configuration = join(workspace, "config.json");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const manifest = join(root, "pyproject.toml");
const config = {
  version: 2, selectionMode: "globs-v1", languages: { python: "on" },
  include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
  semanticProvider: "none", blockingRules: [],
};
const fixtureCommit = "096c8d42545d3b68ea21a4f890fb2b2d8979c0bd";
const fixtureTree = "3ff0edaf2d039896397fe8d91d558935a038f823";
const source = resolve(import.meta.dir, "../../..");
const reference = join(source, "apps/cli/src/index.ts");
const clock = join(source, "rust/rust-extract/sealed-reader/tests/clock.mjs");
const baseEnvironment = {
  PATH: gitOnlyPath, HOME: temporary, GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"),
  GIT_CONFIG_NOSYSTEM: "1", GIT_NO_LAZY_FETCH: "1", GIT_ALLOW_PROTOCOL: "file", GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1",
};

function observe(argv: string[], code: number, env: Record<string, string> = baseEnvironment, cwd = root) {
  const result = Bun.spawnSync(argv, { cwd, env, timeout: 45_000 });
  const reply = { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  assert.equal(reply.code, code, JSON.stringify({ argv, reply }));
  return reply;
}

function observeSemctx(argv: string[], code: number, env: Record<string, string> = baseEnvironment) {
  const index = join(root, ".git/index");
  const before = readFileSync(index);
  try {
    return observe(argv, code, env);
  } finally {
    assert.deepEqual(readFileSync(index), before, `Git index changed during ${argv.join(" ")}`);
  }
}

function readDatabase() {
  using connection = new Database(database, { readonly: true });
  assert.equal(connection.query("PRAGMA integrity_check").values()[0]?.[0], "ok");
  const metadata = connection.query("SELECT * FROM meta ORDER BY key").all();
  assert.equal(metadata.length, 10);
  return {
    metadata, schema: connection.query("SELECT * FROM sqlite_schema ORDER BY name").all(),
    rows: ["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"].map((table) =>
      connection.query(`SELECT * FROM ${table} ORDER BY id`).all()),
  };
}

try {
  const originalGit = Bun.which("git");
  assert(originalGit);
  mkdirSync(gitOnlyPath);
  const git = join(gitOnlyPath, "git");
  symlinkSync(originalGit, git);
  assert.deepEqual(readdirSync(gitOnlyPath), ["git"]);
  assert.equal(Bun.which("bun", { PATH: gitOnlyPath }), null);
  assert.equal(Bun.which("node", { PATH: gitOnlyPath }), null);
  const runGit = (args: string[]) => observe([git, ...args], 0).stdout.trimEnd();
  if (bundle) {
    assert(lstatSync(bundle).isFile());
    observe([git, "clone", "--no-checkout", "--quiet", bundle, root], 0, baseEnvironment, temporary);
    runGit(["-c", "core.hooksPath=/dev/null", "checkout", "--detach", "--quiet", fixtureCommit]);
    assert.equal(runGit(["rev-parse", "HEAD"]), fixtureCommit);
    assert.equal(runGit(["rev-parse", "HEAD^{tree}"]), fixtureTree);
    writeFileSync(join(root, ".git/info/exclude"), "/.semctx/\n", { flag: "a" });
  } else {
    mkdirSync(root);
    runGit(["init", "-qb", "main"]);
    writeFileSync(join(root, ".gitignore"), "/.semctx/\n");
    writeFileSync(manifest, "[project]\nname = \"workspace-fixture\"\n");
    writeFileSync(join(root, "fixture.py"), "def selected(value):\n    return value\n");
    runGit(["add", "--force", ".gitignore", "pyproject.toml", "fixture.py"]);
    const commitDate = "2026-01-03T04:05:06Z";
    observe([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-qm", "workspace fixture"], 0,
    { ...baseEnvironment, GIT_AUTHOR_DATE: commitDate, GIT_COMMITTER_DATE: commitDate });
  }
  mkdirSync(workspace);
  writeFileSync(configuration, JSON.stringify(config) + "\n");
  const head = runGit(["rev-parse", "HEAD"]);
  const paths = runGit(["ls-tree", "-r", "-z", "--name-only", "HEAD"]).split("\0").filter(Boolean);
  if (bundle) assert.equal(paths.length, 60);
  const tracked = () => paths.map((path) => readFileSync(join(root, path)));
  const before = tracked();
  const configBefore = readFileSync(configuration);
  const assertFreshWorkspace = () => {
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.deepEqual(readFileSync(configuration), configBefore);
  };
  assert.equal(runGit(["status", "--porcelain=v1"]), "");

  const record = ["index", "--record", "--json"];
  const flag = "--python-workspace-preview";
  const run = (args: string[], code: number) => observeSemctx([native, ...args], code);
  const expectRefusal = (args: string[], pattern: RegExp) => {
    const reply = run(args, 1);
    assert.equal(reply.stdout, "");
    assert.match(reply.stderr, pattern);
  };
  expectRefusal(record, /PYTHON_INDEX_PREVIEW_REFUSED/u);
  expectRefusal(["index", "--json", flag], /expected first Python workspace recording/u);
  assertFreshWorkspace();
  const originalManifest = readFileSync(manifest);
  writeFileSync(manifest, Buffer.concat([originalManifest, Buffer.from("\n# dirty fixture\n")]));
  expectRefusal([...record, flag], /PYTHON_INDEX_PREVIEW_REFUSED/u);
  assertFreshWorkspace();
  writeFileSync(manifest, originalManifest);
  runGit(["update-index", "--refresh"]);

  const started = Date.now();
  const actual = run([...record, flag], 0);
  const finished = Date.now();
  assert.equal(actual.stderr, "");
  const oracle = z.object({
    indexed: z.literal(true), freshnessSeal: z.object({ indexedAt: z.string() }),
    verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS") }) }),
  }).parse(JSON.parse(actual.stdout));
  const capturedAt = oracle.freshnessSeal.indexedAt;
  const observedTime = Date.parse(capturedAt);
  assert(observedTime >= started && observedTime <= finished);
  const nativeState = readFileSync(state);
  z.object({ version: z.literal(3), verdict: z.literal("PASS"),
    headCommit: z.literal(head), recordedAt: z.literal(capturedAt),
  }).parse(JSON.parse(nativeState.toString()));
  const nativeRows = readDatabase();
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
  const effects = () => [configuration, database, state].map((path) => readFileSync(path));
  const installed = effects();
  expectRefusal([...record, flag], /first Python index requires workspace containing only config/u);
  assert.deepEqual(effects(), installed);

  const commands = [["status", 0], ["index-health", 2]] as const;
  const nativeReads = commands.map(([command, code]) => run([command, "--json", flag], code));
  assert.deepEqual(effects(), installed);
  writeFileSync(manifest, Buffer.concat([originalManifest, Buffer.from("\n# drift fixture\n")]));
  for (const [command] of commands) {
    const refused = run([command, "--json", flag], 1);
    assert.equal(refused.stdout, "");
    assert.match(refused.stderr, /\[PYTHON_INDEX_PREVIEW_REFUSED\] expected a clean, recorded Python workspace/u);
  }
  assert.deepEqual(effects(), installed);
  writeFileSync(manifest, originalManifest);
  runGit(["update-index", "--refresh"]);

  rmSync(state);
  rmSync(database);
  const bun = observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
    { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: capturedAt });
  assert.deepEqual(actual, bun);
  assert.deepEqual(readFileSync(state), nativeState);
  assert.deepEqual(readDatabase(), nativeRows);
  for (const [index, [command, code]] of commands.entries()) {
    assert.deepEqual(nativeReads[index], observeSemctx([process.execPath, reference, command, "--json"], code));
  }
  assert.deepEqual(tracked(), before);
  assert.deepEqual(readFileSync(configuration), configBefore);
  assert.equal(runGit(["status", "--porcelain=v1"]), "");
  console.log(JSON.stringify({ fixture: bundle ? "ItsDangerous" : "synthetic", head,
    metadata: nativeRows.metadata.length, verdict: "PASS", packagedExecutable: native }));
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
