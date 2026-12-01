import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const root = mkdtempSync(join(tmpdir(), "semctx-mcp-root."));
try {
  const workspace = join(root, ".semctx");
  if (scenario?.startsWith("semantic")) {
    mkdirSync(join(workspace, "semantic"), { recursive: true });
    writeFileSync(join(workspace, "semantic", "goals.sem"), scenario === "semantic-invalid"
      ? "broken layout\n"
      : "goal goal.fixture.readable\n  statement: Keep reports readable.\n  status: declared\n");
    if (scenario === "semantic-fallback") mkdirSync(join(workspace, "working"));
  }
  if (scenario === "unindexed") {
    mkdirSync(workspace);
    writeFileSync(join(workspace, "config.json"), JSON.stringify({ schemaVersion: 1 }));
  }
  if (scenario === "malformed") writeFileSync(workspace, "invalid type");
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-native-dispatch-oracle", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const env = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [
      process.env.SEMCTX_MCP_ORACLE_ENTRY ?? join(import.meta.dir, "../src/index.ts"),
      ...(process.env.SEMCTX_MCP_ORACLE_OPT_IN === "1" ? ["--semctx-native-read-only"] : []),
    ],
    cwd: root, env: { ...env, SEMCTX_ROOT: root }, stderr: "pipe",
  });
  try {
    await client.connect(transport);
    const tools = await client.listTools();
    if (tools.tools.length !== 39) throw Error("unexpected catalogue");
    const calls = scenario?.startsWith("semantic")
      ? [{ name: "semctx_semantic_check", arguments: scenario === "semantic-invalid-root" ? { repositoryRoot: "." } : { repositoryRoot: root } }]
      : [
        { name: "semctx_control_status", arguments: { repositoryRoot: root } },
        { name: "semctx_index_health", arguments: { repositoryRoot: root } },
        { name: "semctx_index_health", arguments: { repositoryRoot: root, section: "candidates", limit: 1 } },
        { name: "semctx_index_health", arguments: { repositoryRoot: root, limit: 1 } },
      ];
    for (const call of calls) {
      const result = await client.callTool(call);
      console.log(JSON.stringify(result));
    }
  } finally { await client.close(); }
} finally { rmSync(root, { force: true, recursive: true }); }
