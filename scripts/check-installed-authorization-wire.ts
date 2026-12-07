import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import request from "../packages/change-authorization-verifier/test/fixtures/frozen-request.json";

const [alias, ...extra] = process.argv.slice(2);
assert(alias && extra.length === 0);
assert.equal(Bun.version, "1.4.3");
const root = resolve(import.meta.dir, "..");
const tool = "semctx_control_verify_authorization";
const frozenKind = '"kind":"change_authorization_capsule"';
const invalidKind = '"kind":"change_authorization_capsule\\ud800"';
const timestamps = [
  "2026-08-01T10:00:00+00:00", "2026-08-01T11:00:00+01:00", "2026-08-01T11:00:00+0100",
  "2026-08-01T10:00:00+0000", "2026-08-01T10:00:00-0000", "2026-08-01T10:00Z",
  "2026-08-01T10:00.123Z", "2026-08-01T10:00:00.123456789Z",
];

const minutes = (await Bun.file(join(root, "rust/app/tests/fixtures/mcp-authorization-capsule-minutes.jsonl")).text())
  .trimEnd().split("\n").map(line => JSON.parse(line) as { name: string; replace: [string, unknown][]; oracle: string });
const replace = (value: unknown, pointer: string, replacement: unknown) => {
  const keys = pointer.slice(1).split("/").map(key => key.replaceAll("~1", "/").replaceAll("~0", "~"));
  const leaf = keys.pop();
  assert.ok(leaf && pointer.startsWith("/"));
  let parent = value as Record<string, unknown>;
  for (const key of keys) {
    assert(Object.hasOwn(parent, key));
    parent = parent[key] as Record<string, unknown>;
  }
  assert(Object.hasOwn(parent, leaf));
  parent[leaf] = replacement;
};

const sealed = JSON.stringify(request);
assert(sealed.includes(frozenKind));
const cases = [
  { name: "sealed", wire: sealed },
  { name: "last-duplicate-request-field", wire: '{"verifiedAt":false,' + sealed.slice(1) },
  { name: "unpaired-surrogate", wire: sealed.replace(frozenKind, invalidKind) },
  { name: "last-duplicate-member", wire: sealed.replace(frozenKind, `"kind":"earlier\\ud800",${frozenKind}`) },
  { name: "invalid-timestamp-with-unpaired-surrogate", wire: JSON.stringify({ ...request, verifiedAt: timestamps[0] }).replace(frozenKind, invalidKind) },
  ...timestamps.map(verifiedAt => ({ name: verifiedAt, wire: JSON.stringify({ ...request, verifiedAt }) })),
  ...minutes.map(fixture => {
    const input = structuredClone(request);
    for (const [pointer, replacement] of fixture.replace) replace(input, pointer, replacement);
    return { name: fixture.name, wire: JSON.stringify(input) };
  }),
];

const environment = Object.fromEntries(Object.entries(process.env)
  .filter((entry): entry is [string, string] => entry[1] !== undefined && !["SEMCTX_ROOT", "PATH"].includes(entry[0].toUpperCase())));
const directory = mkdtempSync(join(tmpdir(), "semctx-authorization-wire-"));
type Reply = { id: number; result?: { protocolVersion?: string; content?: { text?: string }[] } };

async function exchange(command: string[], modern: boolean) {
  const child = Bun.spawn(command, {
    cwd: directory, env: { ...environment, PATH: "" }, stdin: "pipe", stdout: "pipe",
    stderr: "inherit", signal: AbortSignal.timeout(20_000),
  });
  const reader = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let remainder = "";
  const next = async (): Promise<Reply | undefined> => {
    while (!remainder.includes("\n")) {
      const chunk = await reader.read();
      if (chunk.done) return undefined;
      remainder += chunk.value;
    }
    const cut = remainder.indexOf("\n");
    const line = remainder.slice(0, cut);
    remainder = remainder.slice(cut + 1);
    return JSON.parse(line) as Reply;
  };
  const send = async (line: string) => {
    await child.stdin.write(line + "\n");
    await child.stdin.flush();
  };
  try {
    const meta = modern ? { _meta: {
      "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientCapabilities": {},
    } } : {};
    if (!modern) {
      await send(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {
        protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "authorization-wire", version: "1" },
      } }));
      const initialized = await next();
      assert.equal(initialized?.id, 1);
      assert.equal(initialized?.result?.protocolVersion, "2025-11-25");
      await send('{"jsonrpc":"2.0","method":"notifications/initialized"}');
    }
    const replies = [];
    for (const [index, fixture] of cases.entries()) {
      const id = index + 2;
      const params = JSON.stringify({ ...meta, name: tool }).slice(0, -1);
      await send(`{"jsonrpc":"2.0","id":${id},"method":"tools/call","params":${params},"arguments":{"request":${fixture.wire}}}}`);
      const reply = await next();
      assert.equal(reply?.id, id, fixture.name);
      replies.push(reply);
    }
    await child.stdin.end();
    assert.equal(await next(), undefined);
    assert.equal(await child.exited, 0);
    return replies;
  } finally {
    child.kill();
    await child.exited;
  }
}

try {
  for (const modern of [false, true]) {
    const original = await exchange([process.execPath, join(root, "packages/mcp-server/src/index.ts")], modern);
    const candidate = await exchange([resolve(alias)], modern);
    for (const [index, fixture] of cases.entries()) {
      assert.deepEqual(candidate[index], original[index], fixture.name);
    }
    for (const fixture of minutes) {
      assert.equal(candidate[cases.findIndex(item => item.name === fixture.name)]?.result?.content?.[0]?.text,
        fixture.oracle);
    }
    assert.deepEqual(readdirSync(directory), []);
    console.log(`Matched ${cases.length} raw authorization frames in ${modern ? "modern" : "legacy"} MCP`);
  }
} finally {
  rmSync(directory, { recursive: true, force: true });
}
