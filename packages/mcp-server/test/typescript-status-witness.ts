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
function fields(value: unknown): Record<string, unknown> {
  assert.ok(value && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}

for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
  const client = () => new Client({ name: "typescript-status-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const start = (command: string, args: string[]) =>
    new StdioClientTransport({ command, args, cwd: root, env, stderr: "pipe" });
  const stock = client();
  const native = client();
  try {
    await stock.connect(start(process.execPath, [stockEntry]));
    await native.connect(start(candidate, []));
    const same = async (name: string, args: Record<string, unknown> = {}) => {
      const request: { name: string; arguments: Record<string, unknown> } = {
        name, arguments: { repositoryRoot: root, ...args },
      };
      let started = performance.now();
      const expected = await stock.callTool(request);
      const stockMs = Math.round(performance.now() - started);
      started = performance.now();
      const actual = await native.callTool(request);
      assert.deepEqual(actual, expected, JSON.stringify(request.arguments));
      console.log(JSON.stringify({ mode, name, args, stockMs, nativeMs: Math.round(performance.now() - started) }));
      return actual;
    };
    const status = await same("semctx_control_status");
    assert.equal(fields(status.structuredContent)["verdict"], "FRESH");

    const summary = fields((await same("semctx_index_health")).structuredContent);
    assert.equal(summary["status"], "degraded");
    assert.equal(fields(summary["binding"])["status"], "valid");
    assert.equal(fields(summary["freshness"])["verdict"], "FRESH");
    assert.equal(fields(summary["coverage"])["status"], "partial");
    assert.equal(summary["page"], null);

    const first = await same("semctx_index_health", { section: "candidates", limit: 1 });
    const firstPage = fields(fields(first.structuredContent)["page"]);
    assert.equal(firstPage["offset"], 0);
    const cursor = firstPage["nextCursor"];
    assert.equal(typeof cursor, "string");
    const next = await same("semctx_index_health", { section: "candidates", limit: 1, cursor });
    assert.equal(fields(fields(next.structuredContent)["page"])["offset"], 1);

    const invalid = await same("semctx_index_health", { limit: 1 });
    assert.equal(invalid.isError, true);
    assert.deepEqual(invalid.content, [{
      type: "text", text: JSON.stringify({ code: "INVALID_TASK_INPUT", error: "Tool input is invalid" }),
    }]);
  } finally {
    await Promise.all([stock.close(), native.close()]);
  }
}
