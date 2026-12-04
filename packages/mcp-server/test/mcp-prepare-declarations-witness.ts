import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { TOOL_OUTPUT_SCHEMAS } from "../src/tool-output-schemas";

const [era, language] = process.argv.slice(2);
assert.ok(era === "legacy" || era === "modern");
assert.ok(language === "python" || language === "typescript" || language === "sql");
const binary = process.env.SEMCTX_PREPARE_DECLARATIONS_NATIVE;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-prepare-")));
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const workspace = join(directory, ".semctx");
const packs = join(workspace, "context-packs");
const dbFile = join(workspace, "semctx.db");
const ignored = join(directory, ".gitignore");
const config = join(workspace, "config.json");
const sourceName = "billing." + { python: "py", typescript: "ts", sql: "sql" }[language];
const source = join(directory, sourceName);
const name = language === "typescript" ? "invoiceTotal" : "invoice_total";
const rawTask = "Fix " + name;
const environment = Object.fromEntries(Object.entries(process.env).filter(
  (entry): entry is [string, string] => entry[1] !== undefined,
));
environment["GIT_CONFIG_GLOBAL"] = join(directory, ".git", "witness-global");
environment["GIT_CONFIG_NOSYSTEM"] = "1";

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, env: environment, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function snapshot(tables: string[]) {
  const db = new Database(dbFile, { readonly: true });
  try {
    return tables.map((table) => db.query(`SELECT * FROM ${table} ORDER BY 1`).all());
  } finally { db.close(); }
}

function normalize<T>(data: T, stamp: string): T {
  return JSON.parse(JSON.stringify(data).replaceAll(stamp, "<capturedAt>")) as T;
}

async function invoke(command: string | undefined, task: string) {
  const client = new Client({ name: "semctx-native-prepare-witness", version: "0.1.0" },
    { versionNegotiation: { mode: era === "modern" ? { pin: "2026-07-28" } : "legacy", probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: command ?? process.execPath,
      args: command === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
      cwd: directory, stderr: "pipe",
      env: {
        ...environment, SEMCTX_ROOT: directory,
        ...(command !== undefined && process.platform !== "win32" ? { PATH: "/usr/bin:/bin" } : {}),
      },
    }));
    return await client.callTool({
      name: "semctx_prepare_task", arguments: { repositoryRoot: directory, task, mode: "bugfix" },
    });
  } finally { await client.close(); }
}

const persistedTables = ["task_frames", "context_packs"];
async function effect(command?: string) {
  const report = await invoke(command, rawTask);
  assert.notEqual(report.isError, true, JSON.stringify(report));
  const top = report.content[0];
  assert.ok(top?.type === "text");
  const parsed = TOOL_OUTPUT_SCHEMAS.semctx_prepare_task.parse(report.structuredContent);
  const result = JSON.parse(top.text) as typeof parsed;
  assert.deepEqual(result, report.structuredContent);
  const { taskFrame, contextPack } = result;
  assert.equal(taskFrame.rawTask, rawTask);
  assert.equal(taskFrame.createdAt, contextPack.generatedAt);
  assert.match(taskFrame.createdAt, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
  assert.deepEqual(contextPack.taskFrame, taskFrame);
  assert.deepEqual(contextPack.primaryNodes.map((node) => node.name), language === "sql" ? [] : [name]);
  assert.deepEqual(snapshot(persistedTables), [
    [{ id: taskFrame.id, raw_task: rawTask, payload: JSON.stringify(taskFrame), created_at: taskFrame.createdAt }],
    [{ id: taskFrame.id, task_id: taskFrame.id, payload: JSON.stringify(contextPack), generated_at: taskFrame.createdAt }],
  ]);
  assert.equal(existsSync(packs), false);
  return normalize({ report, effects: snapshot(persistedTables) }, taskFrame.createdAt);
}

try {
  assert.ok(git);
  run(git, "init", "-q");
  writeFileSync(environment["GIT_CONFIG_GLOBAL"], "");
  writeFileSync(ignored, ".semctx/\n");
  const declarations = {
    python: "def invoice_total(amount: int) -> int:\n    return amount\n\ndef account_discount(amount: int) -> int:\n    return amount\n",
    typescript: "export function invoiceTotal(amount: number): number { return amount; }\nfunction accountDiscount(amount: number): number { return amount; }\n",
    sql: "CREATE TABLE invoice_total (id INTEGER PRIMARY KEY);\n",
  }[language];
  writeFileSync(source, declarations);
  run(git, "add", "-f", ".gitignore", sourceName);
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "declarations");
  run(process.execPath, cli, "init");
  if (language === "python") {
    writeFileSync(config, JSON.stringify({
      version: 2, selectionMode: "globs-v1", languages: { python: "on" },
      include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
      semanticProvider: "none", blockingRules: [],
    }));
  }
  run(git, "add", "-f", ".gitignore", ".semctx/config.json");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "configuration");
  run(process.execPath, cli, "index", "--record", "--json");
  const graphTables = ["meta", "nodes", "edges", "evidence", "claims"];
  const before = snapshot(graphTables);
  const verification = readFileSync(join(workspace, "verification-state.json"));
  if (existsSync(packs)) rmSync(packs, { force: true, recursive: true });
  const expected = await effect();
  if (binary !== undefined) {
    for (let i = 0; i < 2; i++) assert.deepEqual(await effect(binary), expected);
  }
  assert.deepEqual(snapshot(graphTables), before);
  assert.deepEqual(readFileSync(join(workspace, "verification-state.json")), verification);

  if (binary !== undefined && language !== "sql") {
    writeFileSync(source, language === "python"
      ? declarations + "\nclass Invoice:\n    pass\n"
      : declarations.replace("return amount;", "return accountDiscount(amount);"));
    run(git, "add", sourceName);
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "outside declaration preview");
    run(process.execPath, cli, "index", "--record", "--json");
    const prior = snapshot([...graphTables, ...persistedTables]);
    const priorVerification = readFileSync(join(workspace, "verification-state.json"));
    const refused = await invoke(binary, "Investigate " + name);
    assert.equal(refused.isError, true);
    assert.equal(refused.structuredContent, undefined);
    const top = refused.content[0];
    assert.ok(top?.type === "text");
    assert.equal(JSON.parse(top.text).code, "UNSUPPORTED");
    assert.deepEqual(snapshot([...graphTables, ...persistedTables]), prior);
    assert.deepEqual(readFileSync(join(workspace, "verification-state.json")), priorVerification);
    assert.equal(existsSync(packs), false);
  }
  console.log(JSON.stringify(expected));
} finally { rmSync(directory, { recursive: true, force: true }); }
