import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_INSPECT_MARKDOWN_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_INSPECT_MARKDOWN_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-mcp-inspect-markdown-")));
const root = join(scratch, "repository");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function snapshot() {
  return readdirSync(root, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile() && !entry.parentPath.startsWith(join(root, ".git")))
    .map(entry => join(entry.parentPath, entry.name))
    .concat(join(root, ".git", "index"))
    .sort()
    .map(path => [path, readFileSync(path).toString("base64")]);
}

try {
  assert.ok(git);
  mkdirSync(join(root, "docs"), { recursive: true });
  writeFileSync(join(root, "docs", "billing.md"), "---\ntype: adr\ncapabilities: [Invoicing]\n---\n# Billing decisions\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  run(git, "init", "--template=", "-q");
  run(git, "config", "core.autocrlf", "false");
  run(git, "add", "-f", "--", ".gitignore", "docs/billing.md");
  run(git, "-c", "maintenance.auto=false", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "docs");
  run(process.execPath, cli, "init", "--json");
  if (scenario !== "unindexed") {
    run(process.execPath, cli, "index", "--json");
  }
  const before = snapshot();
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-mcp-inspect-markdown-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const environment = Object.fromEntries(Object.entries(process.env)
    .filter((entry): entry is [string, string] => entry[1] !== undefined));
  if (binary !== undefined) assert.equal(Bun.which("bun"), null);
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")]
        : ["semctx-mcp", "semctx-mcp.exe"].includes(basename(binary)) ? [] : ["--semctx-mcp-native-preview"],
      cwd: root, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: root },
    }));
    const response = await client.callTool({ name: "semctx_inspect", arguments: {
      repositoryRoot: root, kind: "any", query: scenario === "unknown" ? "nothing-matches" : "Invoicing",
    } });
    if (scenario === "relation") {
      const report = response.structuredContent as {
        matchedNodes?: { name: string }[];
        relations?: { kind: string; from: string; to: string }[];
      } | undefined;
      assert.ok(report?.matchedNodes?.some(node => node.name === "Invoicing"), JSON.stringify(response));
      assert.ok(report?.relations?.some(edge =>
        edge.kind === "documents" && edge.from === "doc:docs/billing.md" && edge.to === "cap:invoicing"),
      JSON.stringify(response));
    }
    console.log(JSON.stringify(response).replaceAll(root, "<fixture-root>"));
  } finally { await client.close(); }
  assert.deepEqual(snapshot(), before);
} finally { rmSync(scratch, { recursive: true, force: true }); }
