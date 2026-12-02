import assert from "node:assert/strict";
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const source = resolve(import.meta.dir, "..");
const [previewPath, ...extra] = process.argv.slice(2);
assert(previewPath && extra.length === 0, "usage: bun scripts/smoke-native-preview.ts <preview-directory>");
const git = Bun.which("git");
assert(git, "the SQL preview needs Git");
const gitPath = dirname(git);
const suffix = process.platform === "win32" ? ".exe" : "";
const cliName = `semctx${suffix}`;
const mcpName = `semctx-mcp${suffix}`;
const environment = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !["PATH", "SEMCTX_ROOT"].includes(key.toUpperCase())),
);

function run(command: string[], cwd: string, path: string, exitCode = 0, input?: string): string {
  const result = Bun.spawnSync(command, {
    cwd,
    env: { ...environment, PATH: path },
    stdin: input === undefined ? "ignore" : Buffer.from(input),
    stdout: "pipe",
    stderr: "pipe",
    timeout: 30_000,
  });
  assert.equal(result.exitCode, exitCode, `${command.join(" ")}: ${result.stderr.toString().slice(0, 1000)}`);
  return result.stdout.toString();
}

function field(value: unknown, ...path: string[]): unknown {
  for (const key of path) {
    assert(value !== null && typeof value === "object" && !Array.isArray(value), `missing object for ${path.join(".")}`);
    value = (value as Record<string, unknown>)[key];
  }
  return value;
}

const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-native-preview-")));
try {
  const installed = join(temporary, "relocated package");
  const repository = join(temporary, "sql-repository");
  const uninitialized = join(temporary, "uninitialized");
  const emptyPath = join(temporary, "empty PATH");
  const workspace = join(repository, ".semctx");
  cpSync(resolve(previewPath), installed, { recursive: true });
  assert.deepEqual(readdirSync(installed).sort(), ["LICENSE", "NOTICE", cliName, mcpName].sort());
  mkdirSync(workspace, { recursive: true });
  mkdirSync(uninitialized);
  mkdirSync(emptyPath);
  assert.equal(Bun.which("bun", { PATH: gitPath, cwd: repository }), null);
  const sql = "migrations/0001_create_reservations.sql";
  mkdirSync(join(repository, "migrations"));
  copyFileSync(join(source, "examples/sample-typescript-repo", sql), join(repository, sql));
  copyFileSync(
    join(source, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"),
    join(workspace, "config.json"),
  );
  writeFileSync(join(repository, ".gitignore"), ".semctx/\n");
  run([git, "init", "-q"], repository, gitPath);
  run([git, "config", "core.autocrlf", "false"], repository, gitPath);
  run([git, "add", "-f", "--", ".gitignore", sql], repository, gitPath);
  run([git, "-c", "user.name=Preview", "-c", "user.email=preview@example.invalid", "commit", "-qm", "schema"], repository, gitPath);

  const cli = join(installed, cliName);
  const index: unknown = JSON.parse(run([cli, "index", "--record", "--json"], repository, gitPath));
  assert.equal(field(index, "indexed"), true);
  assert.equal(field(index, "nodeKinds", "migration"), 1);
  assert.equal(field(index, "verification", "recorded"), true);
  assert.equal(field(index, "verification", "report", "verdict"), "PASS");
  const state: unknown = JSON.parse(readFileSync(join(workspace, "verification-state.json"), "utf8"));
  assert.equal(field(state, "verdict"), "PASS");
  assert.equal(field(state, "headCommit"), run([git, "rev-parse", "HEAD"], repository, gitPath).trim());
  const status: unknown = JSON.parse(run([cli, "status", "--json"], repository, gitPath));
  assert.equal(field(status, "verdict"), "FRESH");

  const request = [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {
      protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "native-preview-smoke", version: "1" },
    } },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 2, method: "tools/call", params: {
      name: "semctx_control_status", arguments: { repositoryRoot: uninitialized },
    } },
  ].map((message) => JSON.stringify(message)).join("\n") + "\n";
  const mcpOutput = run([join(installed, mcpName)], uninitialized, emptyPath, 0, request).trimEnd();
  assert(mcpOutput, "packaged MCP emitted no stdio responses");
  const replies = mcpOutput.split("\n").map((line): unknown => JSON.parse(line));
  assert.equal(replies.length, 2);
  assert.equal(field(replies[0], "id"), 1);
  assert.equal(field(replies[0], "result", "serverInfo", "name"), "semctx");
  assert.equal(field(replies[0], "result", "protocolVersion"), "2025-11-25");
  assert.equal(field(replies[1], "id"), 2);
  assert.equal(field(replies[1], "result", "structuredContent", "verdict"), "UNSEALED");
  assert.deepEqual(field(replies[1], "result", "structuredContent", "reasons"), ["REPOSITORY_NOT_INITIALIZED"]);
  console.log(`Native preview smoke passed on ${process.platform}/${process.arch}: first SQL record, fresh status, MCP control status`);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
