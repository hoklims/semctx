import { openChange } from "@semantic-context/app-services";
import { InMemoryTransport } from "@modelcontextprotocol/client";
import { expect, spyOn, test } from "bun:test";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createSemctxServer } from "../src/server";

function seedVerifiedChange(root: string) {
  const run = (argv: string[]) => {
    const result = Bun.spawnSync(argv, { cwd: root, env: { ...process.env, NO_COLOR: "1",
      GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" } });
    expect(result.exitCode, result.stderr.toString()).toBe(0);
    return JSON.parse(result.stdout.toString() || "null");
  };
  const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
  const git = (...args: string[]) => run(["git", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", ...args]);
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  run([process.execPath, cli, "init", "--json"]);
  fs.mkdirSync(join(root, "migrations"));
  fs.writeFileSync(join(root, "migrations/001.sql"), "CREATE TABLE account (id INTEGER PRIMARY KEY);\n");
  openChange(root, { id: "fixture", statement: "Before", provenance: "author", requiresEvidence: ["evidence.fixture"] });
  fs.writeFileSync(join(root, ".semctx/semantic/evidence.sem"),
    "evidence evidence.fixture\n  statement: Query is reviewed\n  status: tested\n");
  git("add", "-f", ".semctx/semantic", "migrations/001.sql");
  git("add", "-A");
  git("commit", "-qm", "authored change with evidence");
  run([process.execPath, cli, "index", "--record", "--json"]);
  const verified = run([process.execPath, cli, "change", "verify", "change.fixture", "--json"]);
  expect(verified.verdict).toBe("VERIFIED");
}

const commands = [
  ["semctx_change_update", { id: "fixture", statement: "Updated" }],
  ["semctx_change_close", { id: "fixture", superseded: true }],
  ["semctx_change_close", { id: "fixture" }, true],
  ["semctx_handoff", { note: "Captured" }],
] as const;

async function cancelBeforePublication(root: string, initialize: object, legacy: boolean, call: object, cancel: object, list: object) {
  const child = Bun.spawn([process.execPath, resolve(import.meta.dir, "../src/index.ts")], {
    cwd: root, env: { ...process.env, SEMCTX_ROOT: root },
    stdin: "pipe", stdout: "pipe", stderr: "ignore", signal: AbortSignal.timeout(10_000),
  });
  const reader = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  const next = async () => {
    while (!pending.includes("\n")) {
      const chunk = await reader.read();
      if (chunk.done) return undefined;
      pending += chunk.value;
    }
    const end = pending.indexOf("\n");
    const response = JSON.parse(pending.slice(0, end)) as { id?: number };
    pending = pending.slice(end + 1);
    return response;
  };
  const send = async (...messages: object[]) => {
    await child.stdin.write(messages.map(message => JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n").join(""));
    await child.stdin.flush();
  };
  try {
    await send(initialize);
    expect((await next())?.id).toBe(1);
    if (legacy) await send({ method: "notifications/initialized" });
    await send(call, cancel, list);
    const ids = [];
    for (let response = await next(); response !== undefined; response = await next()) {
      ids.push(response.id);
      if (response.id === 3) await child.stdin.end();
    }
    expect(await child.exited).toBe(0);
    expect(ids).toEqual([3]);
  } finally {
    child.kill();
    await child.exited;
  }
}

for (const era of ["legacy", "modern"] as const) {
  for (const [name, input, verified] of commands) {
    for (const phase of ["before", "publishing"] as const) {
      test(`${name}${verified ? " (verified)" : ""} cancellation ${phase === "before" ? "before publication" : "after first write"} (${era})`, async () => {
        const root = fs.realpathSync.native(fs.mkdtempSync(join(tmpdir(), "semctx-semantic-cancel-")));
        const contract = join(root, ".semctx/semantic/changes/change.fixture.sem");
        const pointer = join(root, ".semctx/working/active-change.sem");
        const json = join(root, ".semctx/working/handoff.json");
        const markdown = join(root, ".semctx/working/handoff.md");
        const dependencies = verified ? [".git/index", ".semctx/semctx.db", ".semctx/verification-state.json"].map(path => join(root, path)) : [];
        const snapshot = () => [contract, pointer, json, markdown, ...dependencies].map(path => fs.existsSync(path) ? fs.readFileSync(path) : null);
        const firstFile = name === "semctx_handoff" ? json : contract;
        const server = createSemctxServer(root);
        const [client, transport] = InMemoryTransport.createLinkedPair();
        const responses: number[] = [];
        const waiters = new Map<number, () => void>();
        client.onmessage = message => {
          if ("id" in message && typeof message.id === "number") {
            responses.push(message.id);
            waiters.get(message.id)?.();
          }
        };
        const received = (id: number) => new Promise<void>(resolve => waiters.set(id, resolve));
        const send = (message: object) =>
          client.send({ jsonrpc: "2.0", ...message } as Parameters<typeof client.send>[0]);
        const cancel = { jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: 2, reason: "fixture cancellation" } } as const;
        const meta = era === "modern" ? {
          "io.modelcontextprotocol/protocolVersion": "2026-07-28",
          "io.modelcontextprotocol/clientCapabilities": {},
        } : undefined;
        let interrupted = false;
        let published: () => void = () => {};
        const publishing = new Promise<void>(resolve => { published = resolve; });
        if (verified) seedVerifiedChange(root);
        else openChange(root, { id: "fixture", statement: "Before", provenance: "author" });
        const rename = fs.renameSync;
        const intercept = spyOn(fs, "renameSync").mockImplementation((source, destination) => {
          rename(source, destination);
          if (phase === "publishing" && destination === firstFile) {
            interrupted = true;
            transport.onmessage?.(cancel);
            published();
          }
        });
        try {
          const before = snapshot();
          const initialize = era === "modern"
            ? { id: 1, method: "server/discover", params: { _meta: meta } }
            : { id: 1, method: "initialize", params: { protocolVersion: "2025-03-26",
              capabilities: {}, clientInfo: { name: "fixture", version: "1" } } };
          const call = { id: 2, method: "tools/call", params: { _meta: meta, name, arguments: { repositoryRoot: root, ...input } } };
          const list = { id: 3, method: "tools/list", params: { _meta: meta } };
          if (phase === "before") {
            await cancelBeforePublication(root, initialize, era === "legacy", call, cancel, list);
            expect(snapshot()).toEqual(before);
            return;
          }
          await server.connect(transport);
          await client.start();
          const initialized = received(1);
          await send(initialize);
          await initialized;
          if (era === "legacy") await send({ method: "notifications/initialized" });
          const listed = received(3);
          const replied = received(2);
          await send(call);
          await Promise.race([publishing, replied]);
          await send(list);
          await listed;
          expect(responses).toEqual([1, 3]);
          const after = snapshot();
          expect(after.slice(4)).toEqual(before.slice(4));
          expect(interrupted).toBe(true);
          if (name === "semctx_handoff") {
            expect(after.slice(0, 2)).toEqual(before.slice(0, 2));
            expect(after[2]?.toString("utf8")).toContain("Captured");
            expect(after[3]?.toString("utf8")).toContain("Captured");
          } else if (name === "semctx_change_update") {
            expect(after[0]?.toString("utf8")).toContain("Updated");
            expect(after[1]?.toString("utf8")).toContain("Updated");
          } else {
            expect(after[0]?.toString("utf8")).toContain(verified ? "status: verified" : "status: superseded");
            expect(after[1]).toBeNull();
          }
        } finally {
          intercept.mockRestore();
          await server.close();
          await client.close();
          fs.rmSync(root, { recursive: true, force: true });
        }
      }, 10_000);
    }
  }
}
