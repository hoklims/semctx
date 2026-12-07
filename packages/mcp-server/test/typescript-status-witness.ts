import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";

const [root, candidate, stockEntry, gitOnly, home] = process.argv.slice(2);
assert.ok(root && candidate && stockEntry && gitOnly && home);
assert.equal(Bun.version, "1.4.3");
for (const command of ["bun", "node", "semctx"]) {
  assert.equal(Bun.which(command, { PATH: gitOnly }), null);
}
const env = {
  HOME: home, PATH: gitOnly, SEMCTX_ROOT: root, LC_ALL: "C", TZ: "UTC",
  BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0", GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1",
};
const request = { name: "semctx_control_status", arguments: { repositoryRoot: root } };
for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
  const call = async (command: string, args: string[]) => {
    const client = new Client({ name: "typescript-status-witness", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    try {
      await client.connect(new StdioClientTransport({ command, args, cwd: root, env, stderr: "pipe" }));
      const start = performance.now();
      const result = await client.callTool(request);
      return { result, elapsedMs: Math.round(performance.now() - start) };
    } finally {
      await client.close();
    }
  };
  const expected = await call(process.execPath, [stockEntry]);
  const actual = await call(candidate, []);
  const report = actual.result.structuredContent;
  assert.ok(report && typeof report === "object" && "verdict" in report);
  assert.equal(report.verdict, "FRESH");
  assert.deepEqual(actual.result, expected.result);
  console.log(JSON.stringify({ mode, stockMs: expected.elapsedMs, nativeMs: actual.elapsedMs }));
}
