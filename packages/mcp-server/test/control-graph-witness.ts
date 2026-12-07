import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_GRAPH_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_GRAPH_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-graph-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const database = join(directory, ".semctx/semctx.db");
const tool = "semctx_control_graph";
const recordedSqlV2 = scenario === "sql-v2-stale-recorded";
const gitOnly = join(scratch, "bin");
const migration = recordedSqlV2 ? "migrations/schema.sql" : "schema.sql";

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe",
    env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
  });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}

function snapshot(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    if (name === ".git") return [];
    const path = join(root, name);
    const stat = lstatSync(path);
    if (stat.isDirectory()) return [[path, undefined], ...snapshot(path)];
    return [[path, readFileSync(path).toString("base64")]];
  });
}

try {
  assert.ok(git);
  mkdirSync(directory);
  if (recordedSqlV2) {
    assert.notEqual(process.platform, "win32");
    for (const key of Object.keys(process.env)) {
      if (/^(?:GIT$|GIT_|GCM_)/u.test(key)) delete process.env[key];
    }
    const empty = join(scratch, "gitconfig");
    writeFileSync(empty, "");
    Object.assign(process.env, { GIT_CONFIG_GLOBAL: empty, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });
    mkdirSync(gitOnly);
    mkdirSync(join(directory, "migrations"));
    symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
    assert.deepEqual(readdirSync(gitOnly), ["git"]);
    assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  }
  writeFileSync(clock, `
    const instant = Date.parse("2026-03-04T05:06:07.000Z");
    globalThis.Date = new Proxy(Date, {
      construct(target, args, ctor) { return Reflect.construct(target, args.length ? args : [instant], ctor) },
      get(target, key, receiver) { if (key === "now") return () => instant; return Reflect.get(target, key, receiver) },
    });
  `);
  const cleanSource = recordedSqlV2
    ? "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n"
    : "CREATE TABLE account (id integer);\nCREATE TABLE payment (account_id integer REFERENCES account(id));\n";
  writeFileSync(join(directory, migration), cleanSource);
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "config", "core.autocrlf", "false");
  run(git, "add", "-f", ...(recordedSqlV2 ? [] : [".gitignore"]), migration);
  if (recordedSqlV2) {
    rmSync(join(directory, ".gitignore"));
    writeFileSync(join(directory, ".git/info/exclude"), "/.semctx/\n");
  }
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  if (scenario !== "uninitialized") {
    if (recordedSqlV2) {
      mkdirSync(join(directory, ".semctx"));
      const file = join(directory, ".semctx/config.json");
      const defaults = join(import.meta.dir, "../../core/src/config-defaults-v1.json");
      const config = JSON.parse(readFileSync(defaults, "utf8")) as Record<string, unknown>;
      writeFileSync(file, JSON.stringify({
        ...config, version: 2, selectionMode: "globs-v1", include: [migration], docsDirs: [],
        languages: { typescript: "off", python: "off", markdown: "off", sql: "on" },
      }));
    } else {
      run(process.execPath, "--preload", clock, cli, "setup", "--json");
    }
    const authoredPath = ".semctx/semantic/goals.sem";
    if (scenario === "authored") writeFileSync(join(directory, authoredPath),
      "goal goal.fixture.rationale\n  statement: Keep account identity\n  appliesAtLevel: 2\n");
    if (!recordedSqlV2) {
      run(git, "add", "-f", ".gitignore", ".semctx/config.json", ...(scenario === "authored" ? [authoredPath] : []));
      run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace");
    }
    if (scenario === "dirty") writeFileSync(join(directory, migration),
      "CREATE TABLE account (id integer, label text);\n");
    run(process.execPath, "--preload", clock, cli, "index", "--json", ...(recordedSqlV2 ? ["--record"] : []));
    if (recordedSqlV2) {
      const state = JSON.parse(readFileSync(join(directory, ".semctx/verification-state.json"), "utf8")) as { version: number };
      assert.equal(state.version, 3);
      writeFileSync(join(directory, migration), cleanSource.replace("id integer", "id integer, label text"));
    }
    if (scenario === "tampered-index") {
      const writable = new Database(database);
      try { assert.ok(writable.run("DELETE FROM evidence").changes > 0); }
      finally { writable.close(); }
    }

    if (scenario === "stale") run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
    if (scenario === "unindexed") rmSync(database);
  }
  const before = snapshot(directory);
  const gitIndex = recordedSqlV2 ? readFileSync(join(directory, ".git/index")) : undefined;
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  if (recordedSqlV2 && binary !== undefined) environment.PATH = gitOnly;
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-control-graph-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
      cwd: directory, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: directory },
    }));
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      const response = await client.callTool({ name: tool, arguments: { repositoryRoot: directory } });
      if (recordedSqlV2) {
        assert.equal(response.isError, undefined);
        assert.deepEqual(response.structuredContent, {
          schemaVersion: 1, kind: "coordinate_graph",
          freshness: { verdict: "UNSEALED", reasons: ["SEMANTIC_LIFECYCLE_INVALID"], seal: null },
          terminalStatus: "refused", reasonCodes: ["INDEX_STALE"], payload: null,
        });
      }
      if (scenario === "tampered-index") {
        const report = response.structuredContent as Record<string, unknown> | undefined;
        assert.equal(report?.["terminalStatus"], "refused");
        assert.deepEqual(report?.["reasonCodes"], ["INDEX_STALE"]);
        assert.equal(report?.["payload"], null);
      }
      if (binary !== undefined && scenario === "dirty") {
        assert.equal(response.isError, true);
        assert.equal(response.structuredContent, undefined);
      }
      console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(directory), before);
  if (gitIndex !== undefined) assert.deepEqual(readFileSync(join(directory, ".git/index")), gitIndex);
} finally { rmSync(scratch, { recursive: true, force: true }); }
