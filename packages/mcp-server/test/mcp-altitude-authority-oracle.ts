import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_MCP_NATIVE_PREVIEW;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-altitude-authority-")));
const repositoryRoot = join(directory, "repository");
const tool = "semctx_control_authority";
const git = Bun.which("git");
const originalCli = join(import.meta.dir, "../../../apps/cli/src/index.ts");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: repositoryRoot, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function snapshot(root: string): Array<[string, number, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, number, string | undefined]> => {
    const path = join(root, name);
    const stat = statSync(path);
    if (stat.isDirectory()) return [[path, stat.mtimeMs, undefined], ...snapshot(path)];
    return [[path, stat.mtimeMs, readFileSync(path).toString("base64")]];
  });
}

try {
  mkdirSync(repositoryRoot);
  const indexed = ["fresh", "dirty", "stale"].includes(scenario ?? "");
  if (indexed || scenario === "unready") {
    assert.ok(git);
    mkdirSync(join(repositoryRoot, "migrations"));
    const migration = join(repositoryRoot, "migrations/fixture.sql");
    const sql = "CREATE TABLE account (id integer);\n";
    writeFileSync(join(repositoryRoot, ".gitignore"), ".semctx/\n");
    writeFileSync(migration, sql);
    run(git, "init", "-q");
    run(git, "config", "core.autocrlf", "false");
    run(process.execPath, originalCli, "init", "--json");
    run(git, "add", "-f", ".gitignore", ".semctx/config.json", "migrations/fixture.sql");
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
    if (scenario === "dirty") writeFileSync(migration, sql + "-- Exact tracked working tree.\n");
    if (indexed) run(process.execPath, originalCli, "index", "--record", "--json");
    else rmSync(join(repositoryRoot, ".semctx", "semctx.db"));
    if (scenario === "stale") {
      run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "advance HEAD");
    }
  }
  const different = join(directory, "different");
  mkdirSync(different);
  const target = scenario === "root-mismatch" ? different
    : scenario === "invalid-altitude" ? join(directory, "missing")
      : repositoryRoot;
  const before = snapshot(repositoryRoot);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-authority-oracle", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  let path = directory;
  if (binary !== undefined && indexed && git !== null) {
    if (process.platform === "win32") path = dirname(git);
    else {
      path = join(directory, "bin");
      mkdirSync(path);
      symlinkSync(git, join(path, "git"));
    }
  }
  if (binary !== undefined) assert.equal(Bun.which("bun", { PATH: path }), null);
  const transport = new StdioClientTransport({
    command: binary ?? process.execPath,
    args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
    cwd: directory, stderr: "pipe",
    env: { ...environment, SEMCTX_ROOT: repositoryRoot, ...(binary === undefined ? {} : { PATH: path }) },
  });
  try {
    await client.connect(transport);
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      const altitudes = scenario === "invalid-altitude" ? [-1, 7, 0.1, "1", null, undefined] : [0, 1, 2, 3, 4, 5, 6];
      for (const requiredAltitude of altitudes) {
        const result = await client.callTool({
          name: tool, arguments: { repositoryRoot: target, requiredAltitude },
        });
        console.log(JSON.stringify(result));
      }
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(repositoryRoot), before);
} finally { rmSync(directory, { recursive: true, force: true }); }
