import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_EXPLAIN_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_EXPLAIN_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-explain-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const database = join(directory, ".semctx/semctx.db");
const tool = "semctx_control_explain_why";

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
  writeFileSync(clock, `
    const instant = Date.parse("2026-03-04T05:06:07.000Z");
    globalThis.Date = new Proxy(Date, {
      construct(target, args, ctor) { return Reflect.construct(target, args.length ? args : [instant], ctor) },
      get(target, key, receiver) { if (key === "now") return () => instant; return Reflect.get(target, key, receiver) },
    });
  `);
  writeFileSync(join(directory, "schema.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  let sourceId = "semantic:goal.fixture.absent";
  if (scenario !== "uninitialized") {
    run(process.execPath, "--preload", clock, cli, "setup", "--json");
    run(git, "add", "-f", ".gitignore", ".semctx/config.json");
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace");
    run(process.execPath, "--preload", clock, cli, "index", "--json");
    const store = new Database(database, { readonly: true });
    try {
      const row = store.query<{ id: string }, []>("SELECT id FROM nodes ORDER BY id LIMIT 1").get();
      assert.ok(row);
      if (scenario !== "fresh-missing") sourceId = `repo:${row.id}`;
    } finally { store.close(); }
    if (scenario === "stale") {
      run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
    }
    if (scenario === "unindexed") rmSync(database);
    if (scenario === "tampered-index") {
      const writable = new Database(database);
      try { assert.ok(writable.run("DELETE FROM evidence").changes > 0); }
      finally { writable.close(); }
    }
    if (scenario === "authored-model") {
      writeFileSync(join(directory, ".semctx/semantic/goals.sem"),
        "goal goal.fixture.rationale\n  statement: Keep account identity\n");
    }

  }
  const before = snapshot(directory);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-control-explain-witness", version: "0.1.0" },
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
      const response = await client.callTool({ name: tool, arguments: {
        repositoryRoot: directory, sourceId: scenario === "invalid-coordinate" ? "semantic:" : sourceId,
        ...(scenario === "fresh-bounded" ? { maxDepth: 0, maxResults: 1 } : {}),
        ...(scenario === "invalid-bounds" ? { maxDepth: 101 } : {}),
      } });
      if (binary !== undefined && scenario === "authored-model") {
        assert.equal(response.isError, true);
        assert.equal(response.structuredContent, undefined);
      }
      if (scenario === "tampered-index") {
        const report = response.structuredContent as Record<string, unknown> | undefined;
        assert.equal(report?.["terminalStatus"], "refused");
        assert.deepEqual(report?.["reasonCodes"], ["INDEX_STALE"]);
        assert.equal(report?.["payload"], null);
      }
      console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(directory), before);
} finally { rmSync(scratch, { recursive: true, force: true }); }
