import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_IMPACT_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_IMPACT_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-impact-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const database = join(directory, ".semctx/semctx.db");
const tool = "semctx_control_impact";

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
  writeFileSync(join(directory, "schema.sql"), "CREATE TABLE account (id integer);\nCREATE TABLE payment (account_id integer REFERENCES account(id));\n");
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  if (scenario !== "uninitialized") {
    run(process.execPath, "--preload", clock, cli, "setup", "--json");
    const authoredPath = ".semctx/semantic/goals.sem";
    if (scenario === "authored") writeFileSync(join(directory, authoredPath),
      "goal goal.fixture.rationale\n  statement: Keep account identity\n  appliesAtLevel: 2\n");
    run(git, "add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic");
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace");
    assert.equal(run(git, "status", "--porcelain", "--untracked-files=all"), "");
    if (scenario === "dirty") writeFileSync(join(directory, "schema.sql"),
      "CREATE TABLE account (id integer, label text);\n");
    run(process.execPath, "--preload", clock, cli, "index", "--json");
    if (scenario === "tampered-index") {
      const writable = new Database(database);
      try { assert.ok(writable.run("DELETE FROM evidence").changes > 0); }
      finally { writable.close(); }
    }

    if (scenario === "stale") run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
    if (scenario === "unindexed") rmSync(database);
  }
  const before = snapshot(directory);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-control-impact-witness", version: "0.1.0" },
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
      const known = scenario === "authored" ? "semantic:goal.fixture.rationale" : "repo:mig:schema.sql";
      const unknown = "semantic:goal.fixture.missing";
      const sourceIds = scenario === "unknown" ? [unknown] : scenario === "mixed" ? [unknown, known, known]
        : scenario === "invalid-source" ? [] : [known];
      const response = await client.callTool({ name: tool, arguments: {
        repositoryRoot: directory, sourceIds,
        ...(scenario === "bounded" ? { maxDepth: 0, maxResults: 1 } : {}),
      } });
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
} finally { rmSync(scratch, { recursive: true, force: true }); }
