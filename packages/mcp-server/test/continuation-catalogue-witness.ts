import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import common from "../../../rust/app/src/mcp_dispatch/tools.json";

const [binary, profile, priorBinary] = process.argv.slice(2);
const product = profile === "--product";
const windowsProduct = product && process.platform === "win32";
const authorization = product || profile === "--authorization-verifier";
const authorizationTool = "semctx_control_verify_authorization";
assert.ok(profile === undefined || product || (authorization && priorBinary));
const git = Bun.which("git");
assert.ok(binary && git);
const path = dirname(git);
assert.equal(Bun.which("bun", { PATH: path }), null);
const environment = Object.fromEntries(Object.entries(process.env)
  .filter((entry): entry is [string, string] => entry[0].toUpperCase() !== "SEMCTX_ROOT" && entry[1] !== undefined && entry[0].toUpperCase() !== "PATH"));
const environmentWithGit = { ...environment, PATH: path };
const authorizationAdditions = [
  authorizationTool, "control_authorize_transition", "control_authorize_step", "control_authorize_deletion",
];
const continuationAdditions = ["semctx_control_handoff_explain", "semctx_control_reconcile_diff"];
if (process.platform !== "win32" || windowsProduct) continuationAdditions.push("semctx_control_resume", "semctx_change_open");
const additions = [
  ...(authorization ? authorizationAdditions : []),
  ...(!authorization || product ? continuationAdditions : []),
  ...(product ? ["semctx_handoff", "semctx_change_update", "semctx_change_close", "semctx_control_handoff"] : []),
  ...(product && !windowsProduct ? ["semctx_control_target_propose"] : []),
];

const emptyWorkspace = authorization ? mkdtempSync(join(tmpdir(), "semctx-authorization-preview-")) : undefined;
try {
  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    async function inspect(command: string, args: string[], calls: boolean) {
      const client = new Client({ name: "semctx-continuation-catalogue-witness", version: "1" },
        { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
      try {
        await client.connect(new StdioClientTransport({
          command, args, stderr: "pipe", cwd: emptyWorkspace,
          env: authorization ? { ...environment, PATH: "" } : environmentWithGit,
        }));
        const tools = (await client.listTools()).tools;
        const replies = [];
        if (calls) {
          const { default: request } = await import("../../change-authorization-verifier/test/fixtures/frozen-request.json");
          for (const arguments_ of [
            { request },
            { request: { ...request, expectedAuthorityDescriptorDigest: `sha256:${"0".repeat(64)}` } },
            { request: { ...request, verifiedAt: "2000-01-01T00:00:00Z" } },
            { request, repositoryRoot: emptyWorkspace },
          ]) replies.push(await client.callTool({ name: authorizationTool, arguments: arguments_ }, { timeout: 10_000 }));
          assert.equal((replies[0]?.structuredContent as { executionAuthority?: string })?.executionAuthority, "none");
        }
        return { tools, replies };
      } finally { await client.close(); }
    }

    const candidate = await inspect(realpathSync.native(binary), [], authorization);
    const original = await inspect(process.execPath, [join(import.meta.dir, "../src/index.ts")], authorization);
    const offered = candidate.tools;
    const reference = original.tools;
    if (authorization) {
      assert.ok(emptyWorkspace);
      if (priorBinary) {
        const prior = await inspect(realpathSync.native(priorBinary), [], false);
        const priorNames = [...common.map(tool => tool.name), ...(product ? continuationAdditions : [])];
        assert.deepEqual(prior.tools.map(tool => tool.name).sort(), priorNames.sort());
      }
      assert.deepEqual(candidate.replies, original.replies);
      assert.deepEqual(readdirSync(emptyWorkspace), []);
    }
    assert.deepEqual(offered.map(tool => tool.name).sort(), [...common.map(tool => tool.name), ...additions].sort());
    for (const name of additions) {
      const expected = reference.find(tool => tool.name === name);
      assert.ok(expected);
      assert.deepEqual(offered.find(tool => tool.name === name), expected);
    }
    console.log(`Installed ${product ? "product" : authorization ? "authorization verifier" : "continuation"} catalogue matched in ${mode === "legacy" ? mode : "modern"}`);
  }
} finally {
  if (emptyWorkspace) rmSync(emptyWorkspace, { recursive: true, force: true });
}
