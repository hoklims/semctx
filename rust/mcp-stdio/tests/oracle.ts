import { resolve } from "node:path";

const server = resolve(import.meta.dir, "../../../packages/mcp-server/src/index.ts");
const input = await Bun.stdin.text();
const run = Bun.spawnSync([process.execPath, server], {
  env: { ...process.env, SEMCTX_ROOT: "" },
  stdin: Buffer.from(input),
  stdout: "pipe",
  stderr: "pipe",
});
if (run.exitCode !== 0) throw new Error(run.stderr.toString());

interface Reply {
  id?: number;
  params?: { _meta?: { "io.modelcontextprotocol/subscriptionId"?: number } };
  result?: { tools?: unknown[] };
}
const replies = run.stdout.toString().trim().split("\n").filter(Boolean)
  .map((line): Reply => JSON.parse(line) as Reply);
function responseOrder(reply: Reply): number {
  return reply.id ?? reply.params?._meta?.["io.modelcontextprotocol/subscriptionId"] ?? 0;
}
for (const reply of replies.sort((left, right) => responseOrder(left) - responseOrder(right))) {
  if (reply.result?.tools !== undefined) reply.result.tools = [];
  console.log(JSON.stringify(reply));
}
