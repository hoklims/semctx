import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const native = process.env.SEMCTX_MCP_NATIVE_PREVIEW;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-agent-lifecycle-")));
const repositoryRoot = join(directory, "repository");
const tool = "semctx_control_agent_lifecycle";
const base = {
  schemaVersion: 1,
  checkpoint: "after_repository_edits",
  profile: "implementation",
  requiredAltitude: 3,
  recordedStageIds: ["status", "inspect_repository", "status"],
  priorTouchedCoordinateIds: ["repo:z", "repo:😀", "repo:\uFFFD"],
  newlyObservedTouchedCoordinateIds: ["semantic:other", "repo:z"],
};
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
  if (scenario === "unready-configuration" || scenario?.startsWith("ready-")) {
    mkdirSync(join(repositoryRoot, "migrations"));
    writeFileSync(join(repositoryRoot, ".gitignore"), ".semctx/\n");
    writeFileSync(join(repositoryRoot, "migrations/fixture.sql"), "CREATE TABLE account (id integer);\n");
    run("git", "init", "-q");
    run("git", "config", "core.autocrlf", "false");
    run(process.execPath, originalCli, "init", "--json");
    run("git", "add", "-f", ".gitignore", ".semctx/config.json", "migrations/fixture.sql");
    run("git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
    if (scenario.startsWith("ready-")) run(process.execPath, originalCli, "index", "--record", "--json");
  }
  if (scenario === "unready-semantic" || scenario === "below-threshold") {
    mkdirSync(join(repositoryRoot, ".semctx", "semantic"), { recursive: true });
  }
  if (scenario === "invalid-config") {
    mkdirSync(join(repositoryRoot, ".semctx"), { recursive: true });
    writeFileSync(join(repositoryRoot, ".semctx", "config.json"), "{bad");
  }
  const different = join(directory, "different");
  mkdirSync(different);
  const target = scenario === "mismatch" ? different
    : scenario?.startsWith("invalid-") && scenario !== "invalid-config" ? join(directory, "missing")
      : repositoryRoot;
  const override: Record<string, object> = {
    "below-threshold": { checkpoint: "before_implementation_write", requiredAltitude: 1 },
    "unready-semantic": { checkpoint: "before_compaction" },
    "ready-completion": { checkpoint: "before_completion", recordedStageIds: ["verify_change", "reconcile_diff", "verify_change"] },
    "ready-migration": { checkpoint: "before_implementation_write", profile: "migration" },
    "ready-complete": { checkpoint: "before_completion", recordedStageIds: ["verify_change", "reconcile_diff", "change_verify"] },
    "invalid-namespace": { newlyObservedTouchedCoordinateIds: ["file:wrong"] },
    "invalid-control": { newlyObservedTouchedCoordinateIds: ["repo:a\u200Db"] },
    "invalid-separator": { newlyObservedTouchedCoordinateIds: ["repo:two\u2028lines"] },
    "invalid-union": {
      priorTouchedCoordinateIds: Array.from({ length: 512 }, (_, index) => `repo:prior-${index}`),
      newlyObservedTouchedCoordinateIds: ["semantic:add"],
    },
    "invalid-authority": { executionAuthority: "none" },
  };
  const request = { ...base, ...override[scenario ?? ""] };
  const arguments_ = { repositoryRoot: target, request,
    ...(scenario === "invalid-top-level" ? { unknownAttribute: false } : {}) };
  const before = snapshot(repositoryRoot);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-lifecycle-oracle", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const transport = new StdioClientTransport({
    command: native ?? process.execPath,
    args: native === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
    cwd: directory, stderr: "pipe",
    env: { ...environment, SEMCTX_ROOT: repositoryRoot, ...(native === undefined ? {} : { PATH: directory }) },
  });
  try {
    await client.connect(transport);
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      console.log(JSON.stringify(await client.callTool({ name: tool, arguments: arguments_ })));
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(repositoryRoot), before);
} finally { rmSync(directory, { recursive: true, force: true }); }
