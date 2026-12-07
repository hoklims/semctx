import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../../../packages/core/node_modules/zod";

const [candidate, option, bundle, ...extra] = process.argv.slice(2);
assert(candidate && isAbsolute(candidate) && extra.length === 0
  && (((option === undefined || option === "--local-exclude") && bundle === undefined)
    || ((option === "--itsdangerous-bundle" || option === "--dotenv-bundle" || option === "--markupsafe-bundle") && bundle && isAbsolute(bundle))),
"expected <absolute npm-installed semctx> [--local-exclude | --itsdangerous-bundle|--dotenv-bundle|--markupsafe-bundle <absolute local git bundle>]");
const localExclude = option === "--local-exclude";
const dotenv = option === "--dotenv-bundle";
const markupsafe = option === "--markupsafe-bundle";
assert.equal(Bun.version, "1.4.3");
const windows = process.platform === "win32";
assert(process.platform === "darwin" || process.platform === "linux" || (windows && process.arch === "x64"));
assert(!(dotenv || localExclude) || !windows && process.env.SEMCTX_WITNESS_PYTHON_UNFLAGGED === "1");
assert(!markupsafe || windows && process.env.SEMCTX_WITNESS_PYTHON_UNFLAGGED === "1");
const executable = windows ? "semctx.exe" : "semctx";

const native = realpathSync(candidate);
assert.equal(native, candidate);
assert(lstatSync(native).isFile());
const packageDirectory = dirname(native);
assert.equal(basename(native), executable);
assert.equal(basename(dirname(packageDirectory)), "node_modules");
const packageName = `semctx-native-preview-${process.platform}-${process.arch}`;
assert.equal(basename(packageDirectory), packageName);
z.object({ name: z.literal(packageName), private: z.literal(true), bin: z.object({ semctx: z.literal(executable) }) })
  .parse(JSON.parse(readFileSync(join(packageDirectory, "package.json"), "utf8")));

const originalGit = Bun.which("git");
assert(originalGit);
const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-workspace-first-")));
const root = windows ? join(temporary, "fixture parent", "fixture") : join(temporary, dotenv ? "dotenv" : "fixture");
const gitOnlyPath = windows ? dirname(originalGit) : join(temporary, "bin");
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
const fixture = markupsafe ? {
  name: "MarkupSafe", head: "28ace20b140d15c083e1cbc163ee6b7778ba098c",
  tree: "025b21672b5c7924b656ba747409a215d928990c", files: 53,
} : dotenv ? {
  name: "python-dotenv", head: "d6c0b9638349a7dd605d60ee555ff60421c1a594",
  tree: "e227f8ba03371ac38e9b4bd14198a633a9643609", files: 39,
} : {
  name: "ItsDangerous", head: "096c8d42545d3b68ea21a4f890fb2b2d8979c0bd",
  tree: "3ff0edaf2d039896397fe8d91d558935a038f823", files: 60,
};
const source = resolve(import.meta.dir, "../../..");
const reference = join(source, "apps/cli/src/index.ts");
const clock = join(source, "rust/rust-extract/sealed-reader/tests/clock.mjs");
const windowsEnvironment = windows ? Object.fromEntries(Object.entries(process.env)
  .flatMap(([name, value]) => value !== undefined && /^(?:SystemRoot|SystemDrive|WINDIR|ComSpec|PATHEXT)$/iu.test(name)
    ? [[name, value] as const] : [])) : {};
const baseEnvironment: Record<string, string> = {
  ...windowsEnvironment,
  ...(windows ? { USERPROFILE: temporary, TEMP: temporary, TMP: temporary } : {}),
  PATH: gitOnlyPath, HOME: temporary, GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"),
  GIT_CONFIG_NOSYSTEM: "1", GIT_NO_LAZY_FETCH: "1", GIT_ALLOW_PROTOCOL: "file", GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1",
};

function observe(argv: string[], code: number, env: Record<string, string> = baseEnvironment, cwd = root) {
  const result = Bun.spawnSync(argv, { cwd, env, timeout: 45_000 });
  const reply = { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  assert.equal(reply.code, code, JSON.stringify({ argv, reply }));
  return reply;
}

function observeSemctx(argv: string[], code: number, env = baseEnvironment, cwd = root) {
  const index = join(root, ".git/index");
  const before = readFileSync(index);
  try {
    return observe(argv, code, env, cwd);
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

const dotenvReadCases = ([
  [["status"], 0], [["index-health"], 2], [["verify", "diff"], 0],
] as const).flatMap(([command, code]) => [[], ["--json"]].map((flags) => ({
  args: [...command, ...flags], code,
})));

function workspaceReadEffects() {
  const entries = readdirSync(workspace).sort();
  return entries.map((entry) => {
    const path = join(workspace, entry);
    const stat = lstatSync(path, { bigint: true });
    assert(stat.isFile());
    return [entry, stat.dev, stat.ino, stat.mode, stat.mtimeNs, stat.ctimeNs, readFileSync(path)];
  });
}

async function compareRecordedMcp(alias: string, tracked: () => Buffer[]) {
  const pkg = join(source, "packages/mcp-server");
  const { Client } = await import(Bun.resolveSync("@modelcontextprotocol/client", pkg)) as
    typeof import("../../../packages/mcp-server/node_modules/@modelcontextprotocol/client/dist/index.mjs");
  const { StdioClientTransport } = await import(Bun.resolveSync("@modelcontextprotocol/client/stdio", pkg)) as
    typeof import("../../../packages/mcp-server/node_modules/@modelcontextprotocol/client/dist/stdio.mjs");
  const childEnv = { ...baseEnvironment, SEMCTX_ROOT: root };
  assert.equal(Bun.which("bun", { PATH: gitOnlyPath }), null);
  const connect = (command: string, args: string[]) =>
    new StdioClientTransport({ command, args, cwd: temporary, env: childEnv, stderr: "pipe" });
  const retained = () => [workspaceReadEffects(), readFileSync(join(root, ".git/index")), tracked()];
  const expectedEffects = retained();
  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    const client = () => new Client({ name: "semctx-python-workspace-mcp-witness", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    const [stock, installed] = [client(), client()];
    try {
      await stock.connect(connect(process.execPath, [join(pkg, "src/index.ts")]));
      await installed.connect(connect(alias, []));
      const same = async (name: string, args: Record<string, unknown> = {}) => {
        const request = { name, arguments: { repositoryRoot: root, ...args } };
        const expected = await stock.callTool(request);
        assert.deepEqual(await installed.callTool(request), expected, name);
        assert.deepEqual(retained(), expectedEffects);
        return expected;
      };
      const status = await same("semctx_control_status");
      z.object({ verdict: z.literal("FRESH") }).parse(status.structuredContent);
      const health = await same("semctx_index_health");
      z.object({ status: z.literal("degraded") }).parse(health.structuredContent);
      const page = await same("semctx_index_health", { section: "candidates", limit: 1 });
      const { page: { nextCursor } } = z.object({ page: z.object({ nextCursor: z.string() }) }).parse(page.structuredContent);
      await same("semctx_index_health", { section: "candidates", limit: 1, cursor: nextCursor });
      const refused = await same("semctx_index_health", { section: "capabilities", cursor: nextCursor });
      assert.equal(refused.isError, true);
      const [content] = z.array(z.object({ type: z.literal("text"), text: z.string() })).length(1).parse(refused.content);
      assert.match(content?.text ?? "", /INDEX_HEALTH_CURSOR_INVALID/u);
    } finally {
      await Promise.all([stock.close(), installed.close()]);
    }
  }
  console.log("Matched ordinary Python workspace MCP status, health and cursor refusals against Bun in both protocol eras");
}

function assertDotenvReadsRefused(commands: string[][]) {
  const before = workspaceReadEffects();
  for (const args of commands) {
    const refused = observeSemctx([native, ...args, "--json"], 2);
    assert.equal(refused.stdout, "");
    assert.match(refused.stderr, /outside native preview scope/u);
  }
  assert.deepEqual(workspaceReadEffects(), before);
}

function assertDotenvDriftRefused(target: string, cleanState: Buffer) {
  unlinkSync(target);
  symlinkSync("../CHANGELOG.md", target);
  assertDotenvReadsRefused([["status"], ["index-health"], ["verify", "diff"]]);
  assert.equal(readlinkSync(target), "../CHANGELOG.md");
  unlinkSync(target);
  symlinkSync("../README.md", target);

  const v3 = z.object({ contentStateHash: z.string() }).passthrough().parse(JSON.parse(cleanState.toString()));
  v3.contentStateHash = "sha256:" + "0".repeat(64);
  writeFileSync(state, JSON.stringify(v3) + "\n");
  assertDotenvReadsRefused([["verify", "diff"]]);
  writeFileSync(state, cleanState);

  const originalDatabase = readFileSync(database);
  for (const [command, statement] of [
    ["status", "INSERT INTO meta(key,value) VALUES ('foreign', 'changed')"],
    ["index-health", "UPDATE nodes SET name='foreign' WHERE id = (SELECT min(id) FROM nodes)"],
  ] as const) {
    {
      using connection = new Database(database);
      connection.run(statement);
    }
    assertDotenvReadsRefused([[command]]);
    writeFileSync(database, originalDatabase);
  }
}

function assertDotenvRepeatRecord() {
  const record = ["index", "--record", "--json"];
  const beforeV3 = readFileSync(state);
  {
    using db = new Database(database);
    db.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)",
      ["linked-retained-frame", "retained task", "{}", "2026-01-03T04:05:06.789Z"]);
    db.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)",
      ["linked-retained-pack", "linked-retained-frame", "{}", "2026-01-03T04:05:06.789Z"]);
  }
  const originalRows = readDatabase();
  const originalDb = readFileSync(database);
  const old = z.object({ recordedAt: z.string(), contentStateHash: z.string() }).passthrough()
    .parse(JSON.parse(beforeV3.toString()));
  for (const [invalid, reason] of [
    [beforeV3.toString().replace(old.recordedAt, "9999-12-31T23:59:59.999Z"), /unsupported future linked Python verification time/u],
    [beforeV3.toString().replace(old.contentStateHash, "sha256:" + "0".repeat(64)), /baseline differs from its clean verification/u],
  ] as const) {
    writeFileSync(state, invalid);
    const before = workspaceReadEffects();
    assert.match(observeSemctx([native, ...record], 1).stderr, reason);
    assert.deepEqual(workspaceReadEffects(), before);
  }
  writeFileSync(state, beforeV3);

  function compareRepeat(beforeDb: Buffer, prior: Buffer) {
    const actual = observeSemctx([native, ...record], 0);
    const indexedAt = z.object({
      freshnessSeal: z.object({ indexedAt: z.string() }),
      verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS") }) }),
    }).parse(JSON.parse(actual.stdout)).freshnessSeal.indexedAt;
    const updated = readDatabase();
    assert.deepEqual(updated.rows, originalRows.rows);
    const afterV3 = readFileSync(state);
    const evidence = z.object({ recordedAt: z.string() }).passthrough().parse(JSON.parse(afterV3.toString()));
    assert.deepEqual(evidence, { ...old, recordedAt: indexedAt });
    writeFileSync(database, beforeDb);
    writeFileSync(state, prior);
    assert.deepEqual(actual, observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
      { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: indexedAt }));
    assert.deepEqual(readDatabase(), updated);
    assert.deepEqual(readFileSync(state), afterV3);
  }

  compareRepeat(originalDb, beforeV3);
  const repeatDb = readFileSync(database);
  assert.notDeepEqual(repeatDb, originalDb);
  assert.notDeepEqual(readFileSync(state), beforeV3);
  writeFileSync(state, beforeV3);
  assertDotenvReadsRefused([["status"], ["index-health"], ["verify", "diff"]]);
  compareRepeat(repeatDb, beforeV3);
}

function proveDotenv(git: string) {
  const links = new Map([
    ["docs/changelog.md", "../CHANGELOG.md"], ["docs/contributing.md", "../CONTRIBUTING.md"],
    ["docs/index.md", "../README.md"], ["docs/license.md", "../LICENSE"],
  ]);
  assert.equal(existsSync(manifest), false);
  for (const [path, target] of links) assert.equal(readlinkSync(join(root, path)), target);
  const runGit = (args: string[]) => observe([git, ...args], 0).stdout.trimEnd();
  const tracked = () => runGit(["ls-files", "-z"]).split("\0").filter(Boolean).map((path) => {
    const file = join(root, path);
    const stat = lstatSync(file, { bigint: true });
    return [path, stat.dev, stat.ino, stat.mode, stat.isSymbolicLink() ? readlinkSync(file) : readFileSync(file)];
  });
  const retained = () => [runGit(["for-each-ref"]), readFileSync(join(root, ".git/config")), tracked()];
  const configBefore = readFileSync(configuration);
  const record = ["index", "--record", "--json"];
  const nativeRecord = (args: string[], code: number) => observeSemctx([native, ...args], code);
  const noEffects = () => {
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.deepEqual(readFileSync(configuration), configBefore);
  };
  const removeOutputs = () => { unlinkSync(database); unlinkSync(state); };
  const target = join(root, "docs/index.md");
  assert.equal(runGit(["status", "--porcelain"]), "");
  unlinkSync(target);
  symlinkSync("../CHANGELOG.md", target);
  const dirty = retained();
  assert.match(nativeRecord(record, 1).stderr, /PYTHON_INDEX_PREVIEW_REFUSED/u);
  assert.deepEqual(retained(), dirty);
  noEffects();
  unlinkSync(target);
  symlinkSync("../README.md", target);
  runGit(["update-index", "--refresh"]);
  const before = retained();
  assert.match(nativeRecord([...record, "--python-workspace-preview"], 1).stderr,
    /unsupported tracked path, mode or object/u);
  noEffects();

  const actual = nativeRecord(record, 0);
  const report = z.object({
    indexed: z.literal(true), freshnessSeal: z.object({ indexedAt: z.string() }),
    verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS") }) }),
  }).parse(JSON.parse(actual.stdout));
  const nativeState = readFileSync(state);
  const actualSqlite = readDatabase();
  const summary = z.object({ key: z.string(), value: z.string() }).array().parse(actualSqlite.metadata)
    .find(({ key }) => key === "plane_a_index_snapshot_v1");
  assert(summary);
  const plane = z.object({
    workspace: z.object({ nodes: z.array(z.unknown()) }),
    sidecar: z.object({ discoveryLedger: z.array(z.object({ scope: z.object({ selectedPaths: z.array(z.string()) }) })) }),
  }).parse(JSON.parse(summary.value));
  assert.deepEqual(plane.workspace.nodes, []);
  assert(plane.sidecar.discoveryLedger.every(({ scope }) => scope.selectedPaths.every((path) => !links.has(path))));
  assert.deepEqual(retained(), before);
  const publishedReads = workspaceReadEffects();
  const nativeReads = dotenvReadCases.map(({ args, code }) => nativeRecord(args, code));
  assert.deepEqual(workspaceReadEffects(), publishedReads);
  assert.deepEqual(retained(), before);
  for (const command of [["status"], ["index-health"], ["verify", "diff"]]) {
    const explicit = nativeRecord([...command, "--json", "--python-workspace-preview"], 1);
    assert.match(explicit.stderr, /PYTHON_INDEX_PREVIEW_REFUSED/u);
  }
  assert.match(nativeRecord(["verify", "diff", "--record"], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(workspaceReadEffects(), publishedReads);
  removeOutputs();
  const original = observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
    { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: report.freshnessSeal.indexedAt });
  assert.deepEqual(actual, original);
  assert.deepEqual(readFileSync(state), nativeState);
  assert.deepEqual(readDatabase(), actualSqlite);
  const oracleReads = dotenvReadCases.map(({ args, code }) =>
    observeSemctx([process.execPath, "--preload", clock, reference, ...args], code,
      { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: report.freshnessSeal.indexedAt }));
  assert.deepEqual(nativeReads, oracleReads);
  const afterOracleReads = workspaceReadEffects();
  assert.deepEqual(dotenvReadCases.map(({ args, code }) => nativeRecord(args, code)), oracleReads);
  assert.deepEqual(workspaceReadEffects(), afterOracleReads);
  assert.deepEqual(retained(), before);
  assert.deepEqual(readFileSync(configuration), configBefore);
  assertDotenvDriftRefused(target, nativeState);
  runGit(["update-index", "--refresh"]);
  const repeatBefore = retained();
  assertDotenvRepeatRecord();
  assert.deepEqual(retained(), repeatBefore);
  assert.deepEqual(readFileSync(configuration), configBefore);
  removeOutputs();

  for (const [filename, canonical, body] of [
    ["Package.JSON", "package.json", '{"name":"linked-alias-fixture"}\n'],
    ["PyProject.toml", "pyproject.toml", '[project]\nname = "linked-alias-fixture"\n'],
  ] as const) {
    writeFileSync(join(root, filename), body);
    runGit(["add", "--force", "--", filename]);
    runGit(["-c", "maintenance.auto=false", "-c", "gc.auto=0", "-c", "user.name=Fixture",
      "-c", "user.email=fixture@example.test", "-c", "commit.gpgsign=false", "commit", "-qm", "workspace case alias"]);
    const alias = retained();
    assert.match(nativeRecord(record, 1).stderr, /unsupported case alias of a Python workspace manifest/u);
    assert.deepEqual(retained(), alias);
    noEffects();
    if (existsSync(join(root, canonical))) {
      observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
        { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: report.freshnessSeal.indexedAt });
      const stored = z.object({ key: z.string(), value: z.string() }).array().parse(readDatabase().metadata)
        .find(({ key }) => key === "plane_a_index_snapshot_v1");
      assert(stored);
      const originalWorkspace = z.object({ workspace: z.object({
        nodes: z.array(z.object({ identity: z.string() })),
      }) }).parse(JSON.parse(stored.value));
      assert(originalWorkspace.workspace.nodes.some(({ identity }) => identity === "linked-alias-fixture"));
      removeOutputs();
    }
    runGit(["reset", "--hard", fixture.head]);
  }
  console.log("The installed Unix member records and reads python-dotenv without Bun and preserves Git, SQLite and v3 boundaries");
}

async function prove(originalGit: string) {
  const git = windows ? originalGit : join(gitOnlyPath, "git");
  if (!windows) {
    mkdirSync(gitOnlyPath);
    symlinkSync(originalGit, git);
    assert.deepEqual(readdirSync(gitOnlyPath), ["git"]);
  }
  assert(Bun.which("git", { PATH: gitOnlyPath }));
  assert.equal(Bun.which("bun", { PATH: gitOnlyPath }), null);
  assert.equal(Bun.which("node", { PATH: gitOnlyPath }), null);
  const runGit = (args: string[]) => observe([git, ...args], 0).stdout.trimEnd();
  if (bundle) {
    assert(lstatSync(bundle).isFile());
    const setupPath = process.env.PATH ?? process.env.Path;
    assert(setupPath);
    const setupEnvironment = { ...baseEnvironment, PATH: setupPath };
    mkdirSync(dirname(root), { recursive: true });
    observe([originalGit, "clone", "--no-checkout", "--quiet",
      "--config", "core.autocrlf=false", "--config", "core.eol=lf", "--config", "core.fsmonitor=false",
      bundle, root], 0, setupEnvironment, temporary);
    observe([originalGit, "-c", `core.hooksPath=${temporary}`, "checkout", "--detach", "--quiet", fixture.head], 0,
      setupEnvironment);
    assert.equal(runGit(["rev-parse", "HEAD"]), fixture.head);
    assert.equal(runGit(["rev-parse", "HEAD^{tree}"]), fixture.tree);
    writeFileSync(join(root, ".git/info/exclude"), "/.semctx/\n", { flag: "a" });
  } else {
    mkdirSync(root, { recursive: true });
    runGit(["init", "-qb", "main"]);
    runGit(["config", "core.autocrlf", "false"]);
    if (localExclude) writeFileSync(join(root, ".git/info/exclude"), "/.semctx/\n");
    const fixture = {
      ...(localExclude ? {} : { ".gitignore": "/.semctx/\n" }),
      "pyproject.toml": '[project]\nname = "workspace-fixture"\n',
      "fixture.py": "def selected(value):\n    return value\n",
      "tests/test_fixture.py": "def test_selected():\n    assert True\n",
      "README.md": "# Excluded documentation\n",
      "settings.ini": "[excluded]\nfixture = true\n",
    };
    mkdirSync(join(root, "tests"));
    for (const [path, content] of Object.entries(fixture)) writeFileSync(join(root, path), content);
    runGit(["add", "--force", "--", ...Object.keys(fixture)]);
    const commitDate = "2026-01-03T04:05:06Z";
    observe([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", `core.hooksPath=${temporary}`, "-c", "commit.gpgsign=false", "commit", "-qm", "workspace fixture"], 0,
    { ...baseEnvironment, GIT_AUTHOR_DATE: commitDate, GIT_COMMITTER_DATE: commitDate });
  }
  mkdirSync(workspace);
  writeFileSync(configuration, JSON.stringify(config) + "\n");
  if (dotenv) {
    proveDotenv(git);
    return;
  }
  const head = runGit(["rev-parse", "HEAD"]);
  const refs = runGit(["for-each-ref", "--format=%(refname) %(objectname)"]);
  const gitConfig = readFileSync(join(root, ".git/config"));
  const paths = runGit(["ls-tree", "-r", "-z", "--name-only", "HEAD"]).split("\0").filter(Boolean);
  if (bundle) assert.equal(paths.length, fixture.files);
  const tracked = () => paths.map((path) => readFileSync(join(root, path)));
  const before = tracked();
  if (bundle) {
    for (const [index, path] of paths.entries()) {
      if (path === "pyproject.toml" || path.endsWith(".py")) {
        assert.equal(before[index]?.includes("\r\n"), false, `non-LF Python fixture entry: ${path}`);
      }
    }
  }
  const configBefore = readFileSync(configuration);
  const assertFreshWorkspace = () => {
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.deepEqual(readFileSync(configuration), configBefore);
  };
  assert.equal(runGit(["status", "--porcelain=v1"]), "");

  const record = ["index", "--record", "--json"];
  const flag = "--python-workspace-preview";
  const unflagged = process.env.SEMCTX_WITNESS_PYTHON_UNFLAGGED === "1";
  const nativeRecord = unflagged ? record : [...record, flag];
  const windowsOrdinaryReads = windows && unflagged;
  const unflaggedReaders = process.env.SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS === "1";
  assert(!unflaggedReaders || unflagged && !windows);
  const mcpAlias = process.env.SEMCTX_WITNESS_MCP_ALIAS;
  assert(!mcpAlias || !windows && unflaggedReaders && option === undefined);
  const standaloneRecord = process.env.SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD === "1";
  assert(!standaloneRecord || unflaggedReaders);
  const readFlags = unflaggedReaders ? [] : [flag];
  const run = (args: string[], code: number) => observeSemctx([native, ...args], code);
  const expectRefusal = (args: string[], pattern: RegExp) => {
    const reply = run(args, 1);
    assert.equal(reply.stdout, "");
    assert.match(reply.stderr, pattern);
  };
  if (process.env.SEMCTX_WITNESS_PYTHON_WINDOWS_FEATURE_OFF_ONLY === "1") {
    assert(windows && !unflagged);
    expectRefusal(record, /unsupported workspace manifest or configuration/u);
    assertFreshWorkspace();
    assert.deepEqual(tracked(), before);
    assert.deepEqual(readFileSync(join(root, ".git/config")), gitConfig);
    assert.equal(runGit(["for-each-ref", "--format=%(refname) %(objectname)"]), refs);
    observeSemctx([process.execPath, reference, ...record], 0);
    const seeded = [configuration, database, state].map((path) => readFileSync(path));
    for (const command of [["status"], ["index-health"], ["verify", "diff"]]) {
      const refused = run([...command, "--json"], 2);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, /outside native preview scope/u);
      assert.deepEqual([configuration, database, state].map((path) => readFileSync(path)), seeded);
    }
    assert.deepEqual(tracked(), before);
    assert.deepEqual(readFileSync(join(root, ".git/config")), gitConfig);
    assert.equal(runGit(["for-each-ref", "--format=%(refname) %(objectname)"]), refs);
    console.log("The installed Windows member refuses ordinary Python workspace recording and health reads without the profile");
    return;
  }
  if (unflagged) {
    for (const language of ["sql", "typescript"]) {
      writeFileSync(configuration, JSON.stringify({
        ...config, languages: { ...config.languages, [language]: "on" },
      }) + "\n");
      const mixed = readFileSync(configuration);
      const refused = run(record, 2);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, /outside native preview scope/u);
      assert.deepEqual(readFileSync(configuration), mixed);
      assert.deepEqual(readdirSync(workspace), ["config.json"]);
    }
    writeFileSync(configuration, configBefore);
    for (const workers of [[], ["auto"], ["2"], ["01"]]) {
      expectRefusal([...record, "--workers", ...workers], /verification recording is outside the Python index preview/u);
      assertFreshWorkspace();
    }
    for (const workers of [[], ["--workers", "1"]]) {
      const recordText = ["index", "--record", ...workers];
      const nativeText = run(recordText, 0);
      const textState = readFileSync(state);
      const textClock = z.object({ recordedAt: z.string() }).parse(JSON.parse(textState.toString())).recordedAt;
      const textRows = readDatabase();
      rmSync(state);
      rmSync(database);
      assert.deepEqual(nativeText, observeSemctx([process.execPath, "--preload", clock, reference, ...recordText], 0,
        { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: textClock }));
      assert.deepEqual(readFileSync(state), textState);
      assert.deepEqual(readDatabase(), textRows);
      rmSync(state);
      rmSync(database);
    }
    if (windows) {
      const explicit = run([...record, flag], 0);
      const explicitState = readFileSync(state);
      const explicitClock = z.object({ recordedAt: z.string() }).parse(JSON.parse(explicitState.toString())).recordedAt;
      const explicitRows = readDatabase();
      rmSync(state);
      rmSync(database);
      assert.deepEqual(explicit, observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
        { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: explicitClock }));
      assert.deepEqual(readFileSync(state), explicitState);
      assert.deepEqual(readDatabase(), explicitRows);
      rmSync(state);
      rmSync(database);
    }
  } else {
    expectRefusal(record, /PYTHON_INDEX_PREVIEW_REFUSED/u);
  }
  expectRefusal(["index", "--json", flag], /expected first Python workspace recording/u);
  assertFreshWorkspace();
  const originalManifest = readFileSync(manifest);
  writeFileSync(manifest, Buffer.concat([originalManifest, Buffer.from("\n# dirty fixture\n")]));
  expectRefusal(nativeRecord, /PYTHON_INDEX_PREVIEW_REFUSED/u);
  assertFreshWorkspace();
  writeFileSync(manifest, originalManifest);
  runGit(["update-index", "--refresh"]);

  const started = Date.now();
  const workerArgs = unflagged ? ["--workers=1"] : [];
  const actual = observeSemctx([native, ...nativeRecord, ...workerArgs, "--root", root], 0, baseEnvironment, temporary);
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
  if (!bundle) {
    const metadata = z.array(z.object({ key: z.string(), value: z.string() })).parse(nativeRows.metadata);
    const plane = metadata.find(({ key }) => key === "plane_a_index_snapshot_v1");
    assert(plane);
    const shape = z.object({ sidecar: z.object({
      discoveryLedger: z.array(z.object({ candidateIdentity: z.string() })),
    }) }).parse(JSON.parse(plane.value));
    assert.deepEqual(shape.sidecar.discoveryLedger.map(({ candidateIdentity }) => candidateIdentity).sort(), [
      "markdown:README.md", "python:fixture.py", "python:tests/test_fixture.py",
      ...(localExclude ? [] : ["unknown:.gitignore"]), "unknown:pyproject.toml", "unknown:settings.ini",
    ]);
    const nodes = z.array(z.object({ kind: z.string() })).parse(nativeRows.rows[0]);
    assert.equal(nodes.filter(({ kind }) => kind === "test").length, 1);
    assert.deepEqual(nativeRows.rows[3], []);
  }
  const expectedFiles = ["config.json", "semctx.db", "verification-state.json"];
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
  const effects = () => [configuration, database, state].map((path) => readFileSync(path));
  const installed = effects();
  if (windows) {
    expectRefusal([...record, flag], /first Python index requires workspace containing only config/u);
    assert.deepEqual(effects(), installed);
  }

  const commands = [
    [["status"], 0, /expected a clean, recorded Python workspace/u],
    [["index-health"], 2, /expected a clean, recorded Python workspace/u],
    [["verify", "diff"], 0, /expected a current clean recorded Python workspace/u],
  ] as const;
  const nativeReads = commands.map(([command, code]) => {
    const implicit = run([...command, "--json", ...readFlags], code);
    const explicit = observeSemctx(
      [native, ...command, "--json", ...readFlags, "--root", root], code, baseEnvironment, temporary,
    );
    assert.deepEqual(explicit, implicit);
    return implicit;
  });
  const nativeReadText = unflaggedReaders ? commands.map(([command, code]) => run([...command], code)) : undefined;
  if (mcpAlias) {
    await compareRecordedMcp(mcpAlias, tracked);
  }
  const windowsProfiledReads = [];
  if (windowsOrdinaryReads) {
    const identity = () => [database, state].map((path) => {
      const stat = lstatSync(path, { bigint: true });
      assert(stat.isFile() && stat.ino > 0n);
      return [stat.dev, stat.ino, stat.size, stat.mtimeNs, stat.ctimeNs];
    });
    const retained = identity();
    for (const [command, code] of commands) {
      for (const format of [[], ["--json"]]) {
        const arguments_ = [...command, ...format];
        const actual = run(arguments_, code);
        assert.deepEqual(observeSemctx([native, ...arguments_, "--root", root], code, baseEnvironment, temporary), actual);
        assert.deepEqual(effects(), installed);
        assert.deepEqual(identity(), retained);
        assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
        windowsProfiledReads.push({ arguments_, code, actual });
      }
    }
  }
  if (windowsOrdinaryReads) {
    const refused = run(["verify", "diff", "--record", "--json"], 2);
    assert.equal(refused.stdout, "");
    assert.match(refused.stderr, /outside native preview scope/u);
  }
  assert.deepEqual(effects(), installed);
  expectRefusal(["verify", "diff", "--json", "--record", flag], /expected read-only verify diff --json/u);
  assert.deepEqual(effects(), installed);
  const assertReadRefusals = () => {
    const beforeRefusals = effects();
    for (const [command, , reason] of commands) {
      const refused = run([...command, "--json", flag], 1);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, /\[PYTHON_INDEX_PREVIEW_REFUSED\]/u);
      assert.match(refused.stderr, reason);
      if (windowsOrdinaryReads) {
        const ordinary = run([...command, "--json"], 2);
        assert.equal(ordinary.stdout, "");
        assert.match(ordinary.stderr, /outside native preview scope/u);
      }
      assert.deepEqual(effects(), beforeRefusals);
    }
  };
  const alteredManifest = Buffer.concat([originalManifest, Buffer.from("\n# drift fixture\n")]);
  writeFileSync(manifest, alteredManifest);
  assertReadRefusals();
  assert.deepEqual(readFileSync(manifest), alteredManifest);
  writeFileSync(manifest, originalManifest);
  runGit(["update-index", "--refresh"]);
  const wal = database + "-wal";
  writeFileSync(wal, "");
  assertReadRefusals();
  assert.equal(lstatSync(wal).size, 0);
  rmSync(wal);
  if (windowsOrdinaryReads) {
    const unchanged = readFileSync(database);
    {
      using changed = new Database(database);
      changed.run("UPDATE nodes SET name='foreign fact' WHERE id = (SELECT min(id) FROM nodes)");
    }
    assert.notDeepEqual(readFileSync(database), unchanged);
    assertReadRefusals();
    writeFileSync(database, unchanged);
  }
  if (windowsOrdinaryReads) {
    const unchanged = readFileSync(database);
    for (const statement of [
      "UPDATE meta SET value='0' WHERE key='node_count'",
      "INSERT INTO meta(key,value) VALUES ('foreign', 'changed')",
    ]) {
      {
        using changed = new Database(database);
        changed.run(statement);
      }
      assert.notDeepEqual(readFileSync(database), unchanged);
      const before = effects();
      const refused = run(["verify", "diff", "--json"], 2);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, /outside native preview scope/u);
      assert.deepEqual(effects(), before);
      writeFileSync(database, unchanged);
    }
  }
  const baseline = z.record(z.unknown()).parse(JSON.parse(nativeState.toString()));
  assert.equal(baseline["verdict"], "PASS");
  const forgedState = Buffer.from(JSON.stringify({ ...baseline, verdict: "WARN" }, null, 2) + "\n");
  writeFileSync(state, forgedState);
  assertReadRefusals();
  assert.deepEqual(readFileSync(state), forgedState);
  if (!windows) {
    const beforeRefusal = effects();
    expectRefusal(nativeRecord, /baseline differs from its clean verification/u);
    assert.deepEqual(effects(), beforeRefusal);
  }
  writeFileSync(state, nativeState);
  assert.deepEqual(effects(), installed);
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);

  rmSync(state);
  rmSync(database);
  const bun = observeSemctx([process.execPath, "--preload", clock, reference, ...record, ...workerArgs], 0,
    { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: capturedAt });
  assert.deepEqual(actual, bun);
  assert.deepEqual(readFileSync(state), nativeState);
  assert.deepEqual(readDatabase(), nativeRows);
  const referenceEffects = effects();
  for (const [index, [command, code]] of commands.entries()) {
    assert.deepEqual(nativeReads[index], observeSemctx([process.execPath, reference, ...command, "--json"], code));
    if (nativeReadText) {
      assert.deepEqual(nativeReadText[index], observeSemctx([process.execPath, reference, ...command], code));
    }
    assert.deepEqual(effects(), referenceEffects);
  }
  for (const { arguments_, code, actual } of windowsProfiledReads) {
    assert.deepEqual(actual, observeSemctx([process.execPath, reference, ...arguments_], code));
    assert.deepEqual(effects(), referenceEffects);
  }
  if (windowsOrdinaryReads) {
    {
      using userRows = new Database(database);
      userRows.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)",
        ["retained-frame", "retained task", "{}", capturedAt]);
      userRows.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)",
        ["retained-pack", "retained-frame", "{}", capturedAt]);
      assert.deepEqual(userRows.query("PRAGMA journal_mode = DELETE").get(), { journal_mode: "delete" });
    }
    const originalDatabase = readFileSync(database);
    const originalRows = readDatabase();
    const forged = z.record(z.unknown()).parse(JSON.parse(nativeState.toString()));
    writeFileSync(state, JSON.stringify({ ...forged, recordedAt: "2000-01-01T00:00:00.000Z" }, null, 2) + "\n");
    const refused = effects();
    expectRefusal(nativeRecord, /baseline differs from its clean verification/u);
    assert.deepEqual(effects(), refused);
    writeFileSync(state, nativeState);
    const repeated = run([...nativeRecord, ...workerArgs], 0);
    const repeatedTime = z.object({ freshnessSeal: z.object({ indexedAt: z.string() }) })
      .parse(JSON.parse(repeated.stdout)).freshnessSeal.indexedAt;
    const repeatedState = readFileSync(state);
    const repeatedRows = readDatabase();
    assert.notEqual(repeatedTime, capturedAt);
    assert.deepEqual(repeatedRows.rows, originalRows.rows);
    assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
    writeFileSync(database, originalDatabase);
    writeFileSync(state, nativeState);
    const repeatReference = observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
      { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: repeatedTime });
    assert.deepEqual(repeated, repeatReference);
    assert.deepEqual(readFileSync(state), repeatedState);
    assert.deepEqual(readDatabase(), repeatedRows);
  }
  if (!windows) {
    const assertStandaloneRecord = (indexedAt: string, verdict: "PASS" | "WARN") => {
      for (const format of [[], ["--json"]]) {
        const standalone = ["verify", "diff", "--record", ...format];
        const beforeRecord = effects();
        const actual = observeSemctx([native, ...standalone, "--root", root], 0, baseEnvironment, temporary);
        const recordedState = readFileSync(state);
        const recordedAt = z.object({ recordedAt: z.string() }).parse(JSON.parse(recordedState.toString())).recordedAt;
        assert.match(recordedAt, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/u);
        assert.notEqual(recordedAt, indexedAt);
        assert.equal(z.object({ verdict: z.string() }).parse(JSON.parse(recordedState.toString())).verdict, verdict);
        assert.deepEqual(effects().slice(0, 2), beforeRecord.slice(0, 2));
        writeFileSync(state, beforeRecord[2]!);
        assert.deepEqual(actual, observeSemctx([process.execPath, "--preload", clock, reference, ...standalone], 0,
          { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: recordedAt }));
        assert.deepEqual(effects(), [...beforeRecord.slice(0, 2), recordedState]);
        for (const [command, code] of commands) {
          const expected = observeSemctx([process.execPath, reference, ...command, "--json"], code);
          assert.deepEqual(run([...command, "--json"], code), expected);
          assert.deepEqual(effects(), [...beforeRecord.slice(0, 2), recordedState]);
        }
      }
    };
    if (standaloneRecord) assertStandaloneRecord(capturedAt, "PASS");
    const cleanIncumbent = readFileSync(state);
    {
      using userRows = new Database(database);
      userRows.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)",
        ["retained-frame", "retained task", "{}", capturedAt]);
      userRows.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)",
        ["retained-pack", "retained-frame", "{}", capturedAt]);
    }
    const originalDatabase = readFileSync(database);
    const originalRows = readDatabase();
    const recorded = run([...nativeRecord, ...workerArgs], 0);
    assert.equal(recorded.stderr, "");
    const repeatedTimestamp = z.object({ freshnessSeal: z.object({ indexedAt: z.string() }) })
      .parse(JSON.parse(recorded.stdout)).freshnessSeal.indexedAt;
    const repeatedRows = readDatabase();
    const repeatedState = readFileSync(state);
    assert.notEqual(repeatedTimestamp, capturedAt);
    assert.deepEqual(repeatedRows.rows, originalRows.rows);
    writeFileSync(database, originalDatabase);
    writeFileSync(state, cleanIncumbent);
    const repeated = observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
      { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: repeatedTimestamp });
    assert.deepEqual(recorded, repeated);
    assert.deepEqual(readFileSync(state), repeatedState);
    assert.deepEqual(readDatabase(), repeatedRows);

    const editedPath = join(root, bundle ? "src/itsdangerous/encoding.py" : "fixture.py");
    const previousSource = readFileSync(editedPath);
    const edited = bundle
      ? previousSource.toString("utf8").replace("return _bytes_to_int(bytestr.rjust(8,", "return _bytes_to_int(bytestr.rjust(9,")
      : previousSource.toString("utf8").replace("return value", "return int(value)");
    const previousDatabase = readFileSync(database);
    assert.notEqual(edited, previousSource.toString("utf8"));
    writeFileSync(editedPath, edited);
    const forgedTime = z.record(z.unknown()).parse(JSON.parse(repeatedState.toString()));
    writeFileSync(state, JSON.stringify({ ...forgedTime, recordedAt: "2000-01-01T00:00:00.000Z" }, null, 2) + "\n");
    const modified = effects();
    expectRefusal(nativeRecord, /baseline differs from its clean verification/u);
    assert.deepEqual(effects(), modified);
    assert.equal(readFileSync(editedPath, "utf8"), edited);
    writeFileSync(state, repeatedState);
    {
      using invalidCounts = new Database(database);
      invalidCounts.run("UPDATE meta SET value = '0' WHERE key = 'node_count'");
    }
    const beforeInvalidCounts = effects();
    expectRefusal(nativeRecord, /index metadata differs from its verified generation/u);
    assert.deepEqual(effects(), beforeInvalidCounts);
    writeFileSync(database, previousDatabase);
    const editedLine = bundle ? "return _bytes_to_int(bytestr.rjust(9," : "return int(value)";
    const expanded = edited.replace(editedLine, "# expansion\n    " + editedLine);
    assert.notEqual(expanded, edited);
    writeFileSync(editedPath, expanded);
    const beforeExpansion = effects();
    expectRefusal(nativeRecord, /patch outside ordinary legacy text diff scope/u);
    assert.deepEqual(effects(), beforeExpansion);
    assert.equal(readFileSync(editedPath, "utf8"), expanded);
    writeFileSync(editedPath, edited);
    if (standaloneRecord) {
      const assertStaleReads = (verdict: "UNSEALED" | "STALE") => {
        const beforeReads = effects();
        for (const [command] of commands) {
          for (const format of [[], ["--json"]]) {
            const expected = observeSemctx([process.execPath, reference, ...command, ...format], 3);
            assert.deepEqual(run([...command, ...format], 3), expected);
            assert.deepEqual(effects(), beforeReads);
            if (command[0] === "status" && format.length > 0) {
              assert.equal(z.object({ verdict: z.string() }).parse(JSON.parse(expected.stdout)).verdict, verdict);
            }
          }
        }
      };
      assertStaleReads("UNSEALED");
      const stale = effects();
      for (const format of [[], ["--json"]]) {
        const standalone = ["verify", "diff", "--record", ...format];
        writeFileSync(state, stale[2]!);
        const blocked = run(standalone, 3);
        const blockedState = readFileSync(state);
        const evidence = z.object({ recordedAt: z.string(), verdict: z.literal("BLOCK") })
          .parse(JSON.parse(blockedState.toString()));
        assert.deepEqual(effects(), [...stale.slice(0, 2), blockedState]);
        writeFileSync(state, stale[2]!);
        assert.deepEqual(blocked, observeSemctx([process.execPath, "--preload", clock, reference, ...standalone], 3,
          { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: evidence.recordedAt }));
        assert.deepEqual(effects(), [...stale.slice(0, 2), blockedState]);
      }
      assertStaleReads("STALE");
      const incumbentBlock = readFileSync(state);
      const repeatedRecord = ["verify", "diff", "--record", "--json"];
      const repeatedBlock = run(repeatedRecord, 3);
      const authentic = readFileSync(state);
      const block = z.object({ recordedAt: z.string(), verdict: z.literal("BLOCK") })
        .parse(JSON.parse(authentic.toString()));
      assert.match(repeatedBlock.stdout, /STALE: ANALYSIS_INPUT_MISMATCH, WORKING_DIFF_MISMATCH/u);
      assert.deepEqual(effects(), [...stale.slice(0, 2), authentic]);
      writeFileSync(state, incumbentBlock);
      assert.deepEqual(repeatedBlock, observeSemctx([process.execPath, "--preload", clock, reference, ...repeatedRecord], 3,
        { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: block.recordedAt }));
      assert.deepEqual(effects(), [...stale.slice(0, 2), authentic]);
      const forged = z.record(z.unknown()).parse(JSON.parse(authentic.toString()));
      writeFileSync(state, JSON.stringify({ ...forged, workingStateHash: "sha256:" + "0".repeat(64) }, null, 2) + "\n");
      const beforeForgery = effects();
      run(repeatedRecord, 1);
      assert.deepEqual(effects(), beforeForgery);
      expectRefusal(nativeRecord, /current BLOCK differs from verification of the prior Python workspace generation/u);
      assert.deepEqual(effects(), beforeForgery);
      writeFileSync(state, authentic);
    }

    const recoveryIncumbent = readFileSync(state);
    const replaced = run(nativeRecord, 0);
    assert.equal(replaced.stderr, "");
    const dirty = z.object({
      freshnessSeal: z.object({ indexedAt: z.string() }),
      verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("WARN") }) }),
    }).parse(JSON.parse(replaced.stdout));
    const replacedState = readFileSync(state);
    const replacedRows = readDatabase();
    assert.deepEqual(replacedRows.rows.slice(4), repeatedRows.rows.slice(4));
    writeFileSync(database, previousDatabase);
    writeFileSync(state, recoveryIncumbent);
    const dirtyReference = observeSemctx([process.execPath, "--preload", clock, reference, ...record], 0,
      { ...baseEnvironment, SEMCTX_FIXTURE_CAPTURED_AT: dirty.freshnessSeal.indexedAt });
    assert.deepEqual(replaced, dirtyReference);
    assert.deepEqual(readFileSync(state), replacedState);
    assert.deepEqual(readDatabase(), replacedRows);
    const dirtyEffects = effects();
    for (const [command, code] of commands) {
      for (const format of unflaggedReaders ? [[], ["--json"]] : [["--json"]]) {
        const expected = observeSemctx([process.execPath, reference, ...command, ...format], code);
        assert.deepEqual(run([...command, ...format, ...readFlags], code), expected);
        assert.deepEqual(observeSemctx(
          [native, ...command, ...format, ...readFlags, "--root", root], code, baseEnvironment, temporary,
        ), expected);
        assert.deepEqual(effects(), dirtyEffects);
      }
    }
    const warn = z.record(z.unknown()).parse(JSON.parse(replacedState.toString()));
    assert.equal(warn["verdict"], "WARN");
    writeFileSync(state, JSON.stringify({ ...warn, verdict: "PASS" }, null, 2) + "\n");
    assertReadRefusals();
    writeFileSync(state, replacedState);
    writeFileSync(wal, "");
    assertReadRefusals();
    assert.equal(lstatSync(wal).size, 0);
    rmSync(wal);
    assert.deepEqual(effects(), dirtyEffects);
    if (standaloneRecord) assertStandaloneRecord(dirty.freshnessSeal.indexedAt, "WARN");
    assert.equal(readFileSync(editedPath, "utf8"), edited);
    writeFileSync(editedPath, previousSource);
    runGit(["update-index", "--refresh"]);
  }
  assert.deepEqual(tracked(), before);
  assert.deepEqual(readFileSync(configuration), configBefore);
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
  assert.equal(runGit(["status", "--porcelain=v1"]), "");
  assert.equal(runGit(["rev-parse", "HEAD"]), head);
  assert.equal(runGit(["for-each-ref", "--format=%(refname) %(objectname)"]), refs);
  assert.deepEqual(readFileSync(join(root, ".git/config")), gitConfig);
  console.log(JSON.stringify({ fixture: bundle ? fixture.name : "synthetic", head,
    metadata: nativeRows.metadata.length, verdict: "PASS", packagedExecutable: native }));
}

try {
  await prove(originalGit);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
