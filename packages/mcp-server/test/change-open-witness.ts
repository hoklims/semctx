import { canonicalJson } from "@semantic-context/core";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, relative, sep } from "node:path";

const [era, scenario, profile] = process.argv.slice(2);
const windowsProduct = profile === "windows-product";
const windowsProof = profile === "windows-proof" || windowsProduct;
if (windowsProduct) assert.equal(process.platform, "win32");
assert.ok(profile === undefined || profile === "continuation" || profile === "product" || windowsProof);
assert.ok(era === "legacy" || era === "modern");
assert.ok(["active", "draft", "invalid", "cancelled", "after"].includes(scenario ?? ""));
const binary = process.env.SEMCTX_CHANGE_OPEN_NATIVE;
const fixed = process.env.SEMCTX_CHANGE_OPEN_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-change-open-installed-")));
const root = join(scratch, "repository");
const home = join(scratch, "home");
const env = { ...process.env, HOME: home, GIT_OPTIONAL_LOCKS: "0", SEMCTX_ROOT: root };
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: root, env, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}

function snapshot() {
  const entries = readdirSync(root, { recursive: true, withFileTypes: true })
    .map(entry => join(entry.parentPath, entry.name))
    .filter(path => relative(root, path).split(sep)[0] !== ".git");
  return new Map([...entries, join(root, ".git", "index")].sort().map(path => {
    const stat = statSync(path, { bigint: true });
    return [path, stat.isDirectory() ? null : [stat.ino, stat.mtimeNs, readFileSync(path).toString("base64")]];
  }));
}

try {
  assert.ok(git);
  mkdirSync(root);
  mkdirSync(home);
  run(git, "init", "-qb", "main");
  run(git, "config", "core.autocrlf", "false");
  if (windowsProof) {
    const excludes = join(scratch, "empty-excludes");
    writeFileSync(excludes, "");
    run(git, "config", "core.excludesfile", excludes);
    writeFileSync(join(root, "fixture.sql"), "CREATE TABLE account (id integer primary key);\n");
    run(git, "add", "-f", "fixture.sql");
  } else run(git, "config", "core.excludesfile", "/dev/null");
  run(process.execPath, cli, "init", "--json");
  run(process.execPath, cli, "semantic", "init");
  writeFileSync(join(root, ".gitignore"), ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n");
  run(git, "add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  if (windowsProof) {
    assert.equal(Bun.version, "1.4.3");
    run(process.execPath, cli, "index", "--record", "--json");
  }
  assert.equal(run(git, "status", "--porcelain", "--untracked-files=all"), "");
  const nativePath = windowsProof ? dirname(realpathSync.native(git)) : process.env.PATH;
  if (binary !== undefined) assert.equal(Bun.which("bun", { PATH: nativePath }), null);
  const before = snapshot();

  const command = binary === undefined ? [process.execPath, join(import.meta.dir, "../src/index.ts")]
    : ["semctx-mcp", "semctx-mcp.exe"].includes(basename(binary)) ? [binary] : [binary, "--semctx-mcp-native-preview"];
  const child = Bun.spawn(command, {
    cwd: root, env: binary === undefined ? env : { ...env, PATH: nativePath }, stdin: "pipe", stdout: "pipe",
    stderr: "ignore", signal: AbortSignal.timeout(10_000),
  });
  const reader = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let remainder = "";
  const next = async () => {
    while (!remainder.includes("\n")) {
      const chunk = await reader.read();
      if (chunk.done) return undefined;
      remainder += chunk.value;
    }
    const cut = remainder.indexOf("\n");
    const result = JSON.parse(remainder.slice(0, cut)) as {
      id?: number;
      result?: { tools?: { name: string }[]; structuredContent?: { provenance?: string }; isError?: boolean };
    };
    remainder = remainder.slice(cut + 1);
    return result;
  };
  const send = async (...messages: object[]) => {
    const payload = messages.map(message => JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n").join("");
    await child.stdin.write(payload);
    await child.stdin.flush();
  };
  const meta = era === "modern" ? {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
  } : undefined;
  try {
    await send(era === "modern"
      ? { id: 1, method: "server/discover", params: { _meta: meta } }
      : { id: 1, method: "initialize", params: { protocolVersion: "2025-03-26",
        capabilities: {}, clientInfo: { name: "fixture", version: "1" } } });
    const initialized = await next();
    assert.equal(initialized?.id, 1);
    assert.ok(initialized?.result);
    if (era === "legacy") await send({ method: "notifications/initialized" });
    const name = "semctx_change_open";
    const call = { id: 2, method: "tools/call", params: { _meta: meta, name, arguments: {
      repositoryRoot: root, id: scenario === "invalid" ? "" : "account",
      statement: "Account identity: café", draft: scenario === "draft",
    } } };
    const catalogue = { id: 3, method: "tools/list", params: { _meta: meta } };
    if (scenario === "cancelled") {
      await send(call, { method: "notifications/cancelled", params: { requestId: 2, reason: "ordinary client cancellation" } }, catalogue);
    } else await send(catalogue);
    const listed = await next();
    assert.equal(listed?.id, 3);
    const tools = listed?.result?.tools;
    const descriptors = tools?.filter(tool => tool.name === name);
    assert.equal(descriptors?.length, 1);
    const expectedTools = windowsProduct ? 31 : profile === "product" ? 35 : profile === "continuation" ? 30 : 27;
    if (binary !== undefined) assert.equal(tools?.length, expectedTools);
    let response: Awaited<ReturnType<typeof next>>;
    if (scenario !== "cancelled") {
      await send(call);
      response = await next();
      assert.equal(response?.id, 2);
    }
    if (scenario === "after") {
      const published = snapshot();
      assert.equal(published.size, before.size + 2);
      await send({ method: "notifications/cancelled", params: { requestId: 2, reason: "after publication" } },
        { id: 4, method: "ping", params: { _meta: meta } });
      assert.equal((await next())?.id, 4);
      assert.deepEqual(snapshot(), published);
    }
    await child.stdin.end();
    assert.equal(await next(), undefined);
    assert.equal(await child.exited, 0);
    const after = snapshot();
    let contract: string | null = null;
    if (scenario === "active" || scenario === "draft" || scenario === "after") {
      assert.equal(response?.result?.structuredContent?.provenance, "agent", JSON.stringify(response));
      const versioned = join(root, ".semctx/semantic/changes/change.account.sem");
      const active = join(root, ".semctx/working/active-change.sem");
      contract = readFileSync(versioned, "utf8");
      assert.equal(readFileSync(active, "utf8"), contract);
      after.delete(versioned);
      after.delete(active);
    }
    if (scenario === "invalid") assert.equal(response?.result?.isError, true);
    assert.deepEqual(after, before);
    console.log(canonicalJson({ descriptors, response: response ?? null, contract }));
  } finally { child.kill(); await child.exited; }
} finally { rmSync(scratch, { recursive: true, force: true }); }
