import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { lstatSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_SEMANTIC_OVERLAY_NATIVE;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-semantic-overlay-")));
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const semantic = join(directory, ".semctx/semantic");
const working = join(directory, ".semctx/working");
const active = join(working, "active-change.sem");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function snapshot(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    if (name === ".git") return [];
    const path = join(root, name);
    const stat = lstatSync(path);
    if (stat.isSymbolicLink()) return [[path, readlinkSync(path)]];
    if (stat.isDirectory()) return [[path, undefined], ...snapshot(path)];
    return [[path, readFileSync(path).toString("base64")]];
  });
}

try {
  assert.ok(git);
  writeFileSync(join(directory, "schema.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  run(process.execPath, cli, "setup", "--json");
  writeFileSync(join(semantic, "goals.sem"), [
    "goal goal.fixture.old", "  statement: Previous goal", "", "goal goal.fixture.new",
    "  statement: Active goal", "  link: file:schema.sql", "",
  ].join("\n"));
  run(process.execPath, cli, "change", "open", "fixture", "--statement", "Prior scope",
    "--serves", "goal.fixture.old", "--json");
  const overlay = readFileSync(active, "utf8").replace("Prior scope", "Current scope")
    .replace("goal.fixture.old", "goal.fixture.new");
  writeFileSync(active, overlay);
  if (scenario?.includes("invalid")) writeFileSync(active, overlay + "\n" + overlay);
  if (scenario?.includes("linked")) {
    const target = join(directory, "linked-active.sem");
    writeFileSync(target, overlay);
    rmSync(active);
    symlinkSync(target, active);
  }
  if (scenario === "inspect-no-index") rmSync(join(directory, ".semctx/semctx.db"));
  const before = snapshot(directory);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-semantic-overlay-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
      cwd: directory, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: directory },
    }));
    const response = scenario?.startsWith("slice") ? await client.callTool({
      name: "semctx_semantic_slice", arguments: { repositoryRoot: directory, changeId: "change.fixture" },
    }) : await client.callTool({
      name: "semctx_semantic_inspect", arguments: {
        repositoryRoot: directory,
        id: scenario === "inspect-incoming" ? "goal.fixture.new"
          : scenario === "inspect-old" ? "goal.fixture.old" : "change.fixture",
      },
    });
    console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
  } finally { await client.close(); }
  assert.deepEqual(snapshot(directory), before);
} finally { rmSync(directory, { recursive: true, force: true }); }
