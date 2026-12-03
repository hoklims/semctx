import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import common from "../../../rust/app/src/mcp_dispatch/tools.json";

const binary = process.argv[2];
const git = Bun.which("git");
assert.ok(binary && git);
const path = dirname(git);
assert.equal(Bun.which("bun", { PATH: path }), null);
const environment = Object.fromEntries(Object.entries(process.env)
  .filter((entry): entry is [string, string] => entry[0].toUpperCase() !== "SEMCTX_ROOT" && entry[1] !== undefined && entry[0].toUpperCase() !== "PATH"));
const environmentWithGit = { ...environment, PATH: path };
const additions = ["semctx_control_handoff_explain", "semctx_control_reconcile_diff"];
if (process.platform !== "win32") additions.push("semctx_control_resume", "semctx_change_open");

for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
  async function list(command: string, args: string[]) {
    const client = new Client({ name: "semctx-continuation-catalogue-witness", version: "1" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    try {
      await client.connect(new StdioClientTransport({
        command, args, stderr: "pipe", env: environmentWithGit,
      }));
      return (await client.listTools()).tools;
    } finally { await client.close(); }
  }

  const offered = await list(realpathSync.native(binary), []);
  const reference = await list(process.execPath, [join(import.meta.dir, "../src/index.ts")]);
  assert.deepEqual(offered.map(tool => tool.name).sort(), [...common.map(tool => tool.name), ...additions].sort());
  for (const name of additions) {
    const expected = reference.find(tool => tool.name === name);
    assert.ok(expected);
    assert.deepEqual(offered.find(tool => tool.name === name), expected);
  }
  console.log(`Installed continuation catalogue matched in ${mode === "legacy" ? mode : "modern"}`);
}
