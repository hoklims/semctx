import { openChange } from "@semantic-context/app-services";
import { Client, InMemoryTransport } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import { expect, spyOn, test } from "bun:test";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { createSemctxServer } from "../src/server";

function seedVerifiedChange(root: string, gitConfig = "/dev/null") {
  const run = (argv: string[]) => {
    const result = Bun.spawnSync(argv, { cwd: root, env: { ...process.env, NO_COLOR: "1",
      GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1" } });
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

const bunServer = [process.execPath, resolve(import.meta.dir, "../src/index.ts")];

type ProtocolEra = "legacy" | "modern";

function wireProtocol(era: ProtocolEra) {
  const meta = era === "modern" ? {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {},
  } : undefined;
  const initialize = era === "modern"
    ? { id: 1, method: "server/discover", params: { _meta: meta } }
    : { id: 1, method: "initialize", params: { protocolVersion: "2025-03-26",
      capabilities: {}, clientInfo: { name: "fixture", version: "1" } } };
  return { meta, initialize };
}

async function callNativeParityTool(command: string, args: string[], root: string, era: ProtocolEra,
  env: Record<string, string | undefined>, input: { name: string; arguments: Record<string, unknown> }) {
  const client = new Client({ name: "publication-witness", version: "1" },
    { versionNegotiation: { mode: era === "legacy" ? "legacy" : { pin: "2026-07-28" }, probe: { timeoutMs: 10_000 } } });
  const transport = new StdioClientTransport({ command, args, cwd: root, stderr: "pipe",
    env: { ...Object.fromEntries(Object.entries(env).filter(
      (entry): entry is [string, string] => entry[1] !== undefined,
    )), SEMCTX_ROOT: root } });
  try {
    await client.connect(transport);
    const advertised = (await client.listTools()).tools.filter(tool => tool.name === input.name);
    expect(advertised).toHaveLength(1);
    const result = await client.callTool(input, { timeout: 10_000 });
    expect(result.isError, JSON.stringify(result)).not.toBe(true);
    return { descriptor: advertised[0], result };
  } finally {
    await client.close();
  }
}

async function cancelBeforePublication(root: string, initialize: object, legacy: boolean, call: object, cancel: object, list: object,
  command = bunServer, env = process.env) {
  const child = Bun.spawn(command, {
    cwd: root, env: { ...env, SEMCTX_ROOT: root },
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


const installedHandoff = process.env.SEMCTX_INSTALLED_LEGACY_HANDOFF;
if (installedHandoff !== undefined) {
  if (!isAbsolute(installedHandoff)) {
    throw new Error("expected an absolute native MCP alias");
  }
  const git = Bun.which("git");
  if (!git) throw new Error("Git is required for the installed handoff witness");
  for (const era of ["legacy", "modern"] as const) {
    test(`installed legacy handoff ${era}`, async () => {
      const fixture = fs.realpathSync.native(fs.mkdtempSync(join(tmpdir(), "semctx-installed-handoff-")));
      async function observe(root: string, command: string, args: string[], env: Record<string, string | undefined>) {
        fs.mkdirSync(root);
        const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
        const init = Bun.spawnSync([process.execPath, cli, "semantic", "init"], { cwd: root, env, timeout: 10_000 });
        expect(init.exitCode, init.stderr.toString()).toBe(0);
        const working = join(root, ".semctx/working");
        const workspace = join(root, ".semctx");
        const workspaceEntries = fs.readdirSync(workspace).sort();
        expect(fs.readdirSync(working)).toEqual([]);
        const { meta, initialize } = wireProtocol(era);
        const input = { name: "semctx_handoff", arguments: { repositoryRoot: root, note: "Café\nfollow-up" } };
        await cancelBeforePublication(root, initialize, era === "legacy",
          { id: 2, method: "tools/call", params: { _meta: meta, ...input } },
          { method: "notifications/cancelled", params: { requestId: 2 } },
          { id: 3, method: "tools/list", params: { _meta: meta } }, [command, ...args], env);
        expect(fs.readdirSync(working)).toEqual([]);
        expect(fs.readdirSync(workspace).sort()).toEqual(workspaceEntries);

        const { descriptor, result } = await callNativeParityTool(command, args, root, era, env, input);
        const capsule = result.structuredContent;
        if (capsule === null || typeof capsule !== "object" || !("createdAt" in capsule) || typeof capsule.createdAt !== "string") {
          throw new Error("handoff reply did not contain createdAt");
        }
        const timestamp = capsule.createdAt;
        expect(timestamp).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/u);
        const normalize = (value: string) => value.replaceAll(timestamp, "<createdAt>");
        expect(fs.readdirSync(working).sort()).toEqual(["handoff.json", "handoff.md"]);
        expect(fs.readdirSync(workspace).sort()).toEqual(workspaceEntries);
        return {
          descriptor,
          reply: normalize(JSON.stringify(result)),
          json: normalize(fs.readFileSync(join(working, "handoff.json"), "utf8")),
          markdown: normalize(fs.readFileSync(join(working, "handoff.md"), "utf8")),
        };
      }
      try {
        const path = process.platform === "win32" ? dirname(fs.realpathSync.native(git)) : join(fixture, "tools");
        if (process.platform !== "win32") {
          fs.mkdirSync(path);
          fs.symlinkSync(git, join(path, "git"));
        }
        expect(Bun.which("bun", { PATH: path })).toBeNull();
        expect(Bun.which("node", { PATH: path })).toBeNull();
        const expected = await observe(join(fixture, "bun"), process.execPath, bunServer.slice(1), process.env);
        expect(await observe(join(fixture, "native"), installedHandoff, [], { ...process.env, PATH: path })).toEqual(expected);
      } finally {
        fs.rmSync(fixture, { recursive: true, force: true });
      }
    }, 60_000);
  }
}

for (const [operation, nativeChange] of [
  ["update", process.env.SEMCTX_NATIVE_CHANGE_UPDATE],
  ["close", process.env.SEMCTX_NATIVE_CHANGE_CLOSE],
  ["supersede", process.env.SEMCTX_NATIVE_CHANGE_CLOSE],
] as const) {
  if (nativeChange === undefined) continue;
  if (!isAbsolute(nativeChange)) throw new Error("expected an absolute native MCP executable");
  const git = Bun.which("git");
  if (!git) throw new Error("Git is required for the change update witness");
  const path = dirname(git);
  if (Bun.which("bun", { PATH: path }) || Bun.which("node", { PATH: path })) {
    throw new Error("the native witness requires a Git directory without Bun or Node");
  }
  const nativeArgs = /^semctx-mcp(?:\.exe)?$/iu.test(basename(nativeChange)) ? [] : ["--semctx-mcp-native-preview"];
  for (const era of ["legacy", "modern"] as const) {
    test(`native change ${operation} ${era}`, async () => {
      const fixture = fs.realpathSync.native(fs.mkdtempSync(join(tmpdir(), "semctx-native-change-")));
      const gitConfig = join(fixture, "gitconfig");
      fs.writeFileSync(gitConfig, "");
      const verified = operation === "close";
      const superseded = operation === "supersede";
      const close = verified || superseded;
      async function observe(root: string, command: string, args: string[], env: Record<string, string | undefined>) {
        fs.mkdirSync(root);
        if (verified) seedVerifiedChange(root, gitConfig);
        else openChange(root, { id: "fixture", statement: "Before", provenance: "author" });
        const changes = join(root, ".semctx/semantic/changes");
        const working = join(root, ".semctx/working");
        const contract = join(changes, "change.fixture.sem");
        const pointer = join(working, "active-change.sem");
        const snapshot = () => ({
          declarations: fs.readdirSync(changes).sort(),
          working: fs.readdirSync(working).sort(),
          contract: fs.readFileSync(contract, "utf8"),
          pointer: fs.existsSync(pointer) ? fs.readFileSync(pointer, "utf8") : null,
        });
        const proof = () => [".git/index", ".semctx/semctx.db", ".semctx/verification-state.json"]
          .map(relative => fs.readFileSync(join(root, relative)));
        const before = snapshot();
        const beforeProof = verified ? proof() : undefined;
        const { meta, initialize } = wireProtocol(era);
        const input = {
          name: close ? "semctx_change_close" : "semctx_change_update",
          arguments: {
            repositoryRoot: root, id: "fixture",
            ...(superseded ? { superseded: true } : verified ? {} : { statement: "Verified text: café" }),
          },
        };
        await cancelBeforePublication(root, initialize, era === "legacy",
          { id: 2, method: "tools/call", params: { _meta: meta, ...input } },
          { method: "notifications/cancelled", params: { requestId: 2 } },
          { id: 3, method: "tools/list", params: { _meta: meta } }, [command, ...args], env);
        expect(snapshot()).toEqual(before);
        const response = await callNativeParityTool(command, args, root, era, env, input);
        const after = snapshot();
        expect(after.declarations).toEqual(before.declarations);
        if (close) {
          expect(after.working).toEqual(before.working.filter(name => name !== "active-change.sem"));
          expect(after.contract).toContain(superseded ? "status: superseded" : "status: verified");
          expect(after.pointer).toBeNull();
          if (beforeProof) expect(proof()).toEqual(beforeProof);
        } else {
          expect(after.working).toEqual(before.working);
          expect(after.contract).toContain("Verified text: café");
          expect(after.pointer).toEqual(after.contract);
        }
        return { response, after };
      }
      try {
        const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" };
        const expected = await observe(join(fixture, "bun"), process.execPath, bunServer.slice(1), env);
        const actual = await observe(join(fixture, "native"), nativeChange, nativeArgs, { ...env, PATH: path });
        expect(actual).toEqual(expected);
      } finally {
        fs.rmSync(fixture, { recursive: true, force: true });
      }
    }, 60_000);
  }
}
