import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import claudeMcp from "../plugins/claude-code/.mcp.json";
import codexMcp from "../plugins/semctx-control/.mcp.json";
import { verifyDarwinV8ProductAssets } from "./native-darwin-v8-product";
import { darwinIntelV8ProductReceiptSchema, darwinV8ProductReceiptSchema, gnu217ProductReceiptSchema, gnu217ProductSource, verifyGnuV8Assets } from "./native-product-preview";

const source = resolve(import.meta.dir, "..");
const [previewPath, ...options] = process.argv.slice(2);
const typescript = options.includes("--typescript");
const npmInstalled = options.includes("--npm-installed");
assert(previewPath && options.length === Number(typescript) + Number(npmInstalled),
  "usage: bun scripts/smoke-native-preview.ts <preview-directory> [--typescript] [--npm-installed]");
const gitExecutable = Bun.which("git");
assert(gitExecutable, "the native preview needs Git");
const git = gitExecutable;
const gitPath = dirname(git);
const suffix = process.platform === "win32" ? ".exe" : "";
const cliName = `semctx${suffix}`;
const mcpName = `semctx-mcp${suffix}`;
const typescriptName = `semctx-typescript-index${suffix}`;
const v1Config = join(source, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json");
const environment = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !["PATH", "SEMCTX_ROOT"].includes(key.toUpperCase())),
);

function run(command: string[], cwd: string, path: string, exitCode = 0, diagnostic?: string): string {
  const result = Bun.spawnSync(command, {
    cwd,
    env: { ...environment, PATH: path },
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
    timeout: 30_000,
  });
  const stderr = result.stderr.toString();
  assert.equal(result.exitCode, exitCode, `${command.join(" ")}: ${stderr.slice(0, 1000)}`);
  if (diagnostic !== undefined) assert.equal(stderr.trimEnd(), diagnostic);
  return result.stdout.toString();
}

interface McpLaunch {
  command: string;
  args?: string[];
  env?: Record<string, string>;
}

async function exchangeMcp(
  launch: string | McpLaunch, cwd: string, path: string, [initialize, initialized, ...calls]: readonly [unknown, unknown, ...unknown[]],
): Promise<string> {
  const { command, args = [], env = {} } = typeof launch === "string" ? { command: launch } : launch;
  const child = Bun.spawn([command, ...args], {
    cwd, env: { ...environment, ...env, PATH: path }, stdin: "pipe", stdout: "pipe", stderr: "ignore",
  });
  const reader = child.stdout.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let expired = false;
  const deadline = setTimeout(() => {
    expired = true;
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    void reader.cancel().catch(() => undefined);
  }, 30_000);
  let pending = "";
  let bytes = 0;
  const output: string[] = [];
  async function send(messages: readonly unknown[]): Promise<void> {
    await child.stdin.write(messages.map((message) => JSON.stringify(message) + "\n").join(""));
    await child.stdin.flush();
  }
  try {
    await send([initialize]);
    while (true) {
      const next = await reader.read();
      if (next.done) break;
      bytes += next.value.byteLength;
      assert(bytes <= 64 * 1024, "packaged MCP exceeded the smoke stdout limit");
      const newline = next.value.indexOf(10);
      if (newline !== -1) {
        assert.equal(newline, next.value.byteLength - 1, "packaged MCP emitted stdout before the next request");
      }
      pending += decoder.decode(next.value, { stream: true });
      if (newline === -1) continue;
      const line = pending.slice(0, -1);
      pending = "";
      const id = output.length + 1;
      assert(id <= calls.length + 1, "packaged MCP emitted an unsolicited stdout response");
      assert.equal(field(JSON.parse(line), "id"), id);
      output.push(line);
      if (id > calls.length) {
        await child.stdin.end();
      } else {
        const call = calls[id - 1];
        await send(id === 1 ? [initialized, call] : [call]);
      }
    }
    const exitCode = await child.exited;
    assert(!expired, "packaged MCP exceeded the smoke deadline");
    assert.equal(exitCode, 0, "packaged MCP did not exit successfully");
    assert.equal(output.length, calls.length + 1);
    assert.equal(pending + decoder.decode(), "");
    return output.join("\n") + "\n";
  } finally {
    clearTimeout(deadline);
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    await reader.cancel().catch(() => undefined);
    await child.exited;
  }
}

function field(value: unknown, ...path: string[]): unknown {
  for (const key of path) {
    assert(value !== null && typeof value === "object" && !Array.isArray(value), `missing object for ${path.join(".")}`);
    value = (value as Record<string, unknown>)[key];
  }
  return value;
}

function initializeGit(repository: string, inputs: string[]): void {
  run([git, "init", "-q"], repository, gitPath);
  run([git, "config", "core.autocrlf", "false"], repository, gitPath);
  run([git, "add", "-f", "--", ...inputs], repository, gitPath);
  run([git, "-c", "user.name=Preview", "-c", "user.email=preview@example.invalid", "commit", "-qm", "fixture"], repository, gitPath);
}

function observePublishedIndex(workspace: string) {
  const entries = readdirSync(workspace).sort();
  const bytes = (file: string) => entries.includes(file) ? readFileSync(join(workspace, file)) : null;
  return {
    entries,
    database: bytes("semctx.db"),
    journals: ["-journal", "-wal", "-shm"].map((suffix) => bytes("semctx.db" + suffix)),
    verification: bytes("verification-state.json"),
  };
}

function verifyMarkdownRecording(cli: string, temporary: string): void {
  const repository = join(temporary, "markdown-repository");
  const workspace = join(repository, ".semctx");
  const guide = "docs/guide.mdx";
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(repository, dirname(guide)), { recursive: true });
  copyFileSync(v1Config, join(workspace, "config.json"));
  writeFileSync(join(repository, ".gitignore"), ".semctx/\n");
  writeFileSync(join(repository, "README.md"), "# Reservations\n");
  const originalGuide = "---\ntype: guide\nstatus: active\n---\n# Make a reservation\n<Badge />\n";
  writeFileSync(join(repository, guide), originalGuide);
  initializeGit(repository, [".gitignore", "README.md", guide]);

  const index = (): unknown => JSON.parse(run([cli, "index", "--record", "--json"], repository, gitPath));
  const clean = index();
  assert.equal(field(clean, "nodeKinds", "document"), 2);
  assert.equal(field(clean, "verification", "recorded"), true);
  assert.deepEqual(field(clean, "verification", "report", "changedFiles"), []);
  const statePath = join(workspace, "verification-state.json");
  const cleanState = readFileSync(statePath);

  writeFileSync(join(repository, guide), `${originalGuide}\nPick an open slot first.\n`);
  const edited = index();
  assert.equal(field(edited, "nodeKinds", "document"), 2);
  assert.equal(field(edited, "verification", "recorded"), true);
  const report = field(edited, "verification", "report");
  assert.equal(field(report, "verdict"), "PASS");
  assert.deepEqual(field(report, "changedFiles"), [guide]);
  assert.notDeepEqual(readFileSync(statePath), cleanState);
  assert.equal(run([cli, "verify", "diff", "--json"], repository, gitPath), JSON.stringify(report, null, 2) + "\n");
}

async function verifySqlTaskContext(cli: string, mcp: string, temporary: string, sql: string, emptyPath: string): Promise<void> {
  const repository = join(temporary, "sql-task-repository");
  const workspace = join(repository, ".semctx");
  const database = join(workspace, "semctx.db");
  const state = join(workspace, "verification-state.json");
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(repository, dirname(sql)), { recursive: true });
  copyFileSync(v1Config, join(workspace, "config.json"));
  copyFileSync(join(source, "examples/sample-typescript-repo", sql), join(repository, sql));
  writeFileSync(join(repository, ".gitignore"), ".semctx/\n");
  initializeGit(repository, [".gitignore", sql]);
  run([cli, "index", "--record", "--json"], repository, gitPath);
  if (npmInstalled) verifyInstalledGuard(realpathSync(previewPath!), repository);
  const baseline = readFileSync(state);
  const databaseBeforeDoctor = readFileSync(database);
  const doctor: unknown = JSON.parse(run([cli, "doctor", "--json"], repository, gitPath, 1));
  assert.equal(field(doctor, "healthy"), false);
  const checks = field(doctor, "checks");
  assert(Array.isArray(checks));
  assert.equal(field(checks.find((check: unknown) => field(check, "name") === "index"), "status"), "degraded");
  assert.match(String(field(checks.find((check: unknown) => field(check, "name") === "runtime"), "detail")), /^rust native /);
  assert.deepEqual(readFileSync(database), databaseBeforeDoctor);
  assert.deepEqual(readFileSync(state), baseline);
  const reportPath = join(workspace, "impact-report.json");
  const impact = run([cli, "impact", "diff", "--json"], repository, gitPath);
  assert.equal(existsSync(reportPath), false);
  assert.equal(run([cli, "impact", "diff", "--json", "--output", reportPath], repository, gitPath), impact);
  assert.equal(readFileSync(reportPath, "utf8"), impact);

  const task = "Fix reservation capacity";
  const frame: unknown = JSON.parse(run([cli, "task", "create", "--text", task, "--json"], repository, gitPath));
  assert.equal(field(frame, "rawTask"), task);
  assert.equal(field(frame, "mode"), "bugfix");
  const taskId = field(frame, "id");
  assert.equal(typeof taskId, "string");
  const pack: unknown = JSON.parse(run([cli, "context", "prepare", String(taskId), "--json"], repository, gitPath));
  assert.deepEqual(field(pack, "taskFrame"), frame);
  const artifacts = join(workspace, "context-packs", String(taskId).replaceAll(":", "_"));
  assert.equal(readFileSync(`${artifacts}.json`, "utf8"), JSON.stringify(pack, null, 2) + "\n");
  assert.match(readFileSync(`${artifacts}.md`, "utf8"), /^# Context Pack\b/);
  const connection = new Database(database, { readonly: true });
  try {
    assert.deepEqual(connection.query("SELECT id, raw_task, payload FROM task_frames").all(), [
      { id: taskId, raw_task: task, payload: JSON.stringify(frame) },
    ]);
    assert.deepEqual(connection.query("SELECT id, task_id, payload FROM context_packs").all(), [
      { id: taskId, task_id: taskId, payload: JSON.stringify(pack) },
    ]);
  } finally {
    connection.close();
  }
  const entries = readdirSync(workspace).sort();
  const artifactBytes = [readFileSync(`${artifacts}.json`), readFileSync(`${artifacts}.md`)];
  const rawTask = "Audit reservation capacity";
  const request = [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {
      protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "native-preview-smoke", version: "1" },
    } },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 2, method: "tools/call", params: {
      name: "semctx_prepare_task", arguments: { repositoryRoot: repository, task: rawTask, mode: "audit" },
    } },
  ] as const;
  const replies = (await exchangeMcp(mcp, repository, emptyPath, request)).trimEnd().split("\n");
  assert.equal(replies.length, 2);
  const result = field(JSON.parse(replies[1]!), "result");
  const structured = field(result, "structuredContent");
  const preparedFrame = field(structured, "taskFrame");
  const preparedPack = field(structured, "contextPack");
  const preparedId = field(preparedFrame, "id");
  const capturedAt = field(preparedFrame, "createdAt");
  assert.equal(typeof preparedId, "string");
  assert.equal(typeof capturedAt, "string");
  assert.equal(field(preparedFrame, "rawTask"), rawTask);
  assert.equal(field(preparedFrame, "mode"), "audit");
  assert.deepEqual(field(preparedPack, "taskFrame"), preparedFrame);
  assert.equal(field(preparedPack, "generatedAt"), capturedAt);
  const prepared = new Database(database, { readonly: true });
  try {
    assert.deepEqual(prepared.query("SELECT raw_task, payload, created_at FROM task_frames WHERE id = ?").get(String(preparedId)), {
      raw_task: rawTask, payload: JSON.stringify(preparedFrame), created_at: capturedAt,
    });
    assert.deepEqual(prepared.query("SELECT task_id, payload, generated_at FROM context_packs WHERE id = ?").get(String(preparedId)), {
      task_id: preparedId, payload: JSON.stringify(preparedPack), generated_at: capturedAt,
    });
  } finally {
    prepared.close();
  }
  assert.deepEqual(readdirSync(workspace).sort(), entries);
  assert.deepEqual(readdirSync(join(workspace, "context-packs")).sort(), [
    `${String(taskId).replaceAll(":", "_")}.json`, `${String(taskId).replaceAll(":", "_")}.md`,
  ]);
  assert.deepEqual([readFileSync(`${artifacts}.json`), readFileSync(`${artifacts}.md`)], artifactBytes);
  assert.deepEqual(readFileSync(state), baseline);
}

function verifyTypescriptAuthority(installed: string, temporary: string): void {
  const repository = join(temporary, "typescript-repository");
  const workspace = join(repository, ".semctx");
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(repository, "src"));
  copyFileSync(v1Config, join(workspace, "config.json"));
  writeFileSync(join(repository, ".gitignore"), ".semctx/\n");
  writeFileSync(join(repository, "src/cart.ts"), "export interface CartTotal {\n  subtotalCents: number;\n  taxCents: number;\n}\nexport function computeCartTotal(subtotalCents: number, taxCents: number): CartTotal {\n  return { subtotalCents, taxCents };\n}\n");
  writeFileSync(join(repository, "src/symbol.ts"), "export function oldSymbol(): number {\n  // original comment\n  return 1;\n}\n");
  initializeGit(repository, [".gitignore", "src"]);
  const caseMode = existsSync(join(repository, "SRC")) ? "case-insensitive" : "case-sensitive";
  const compiler = join(installed, typescriptName);
  const cli = join(installed, cliName);

  for (const previousIndex of [false, true]) {
    if (previousIndex) {
      const reference: unknown = JSON.parse(run([
        process.execPath, join(source, "apps/cli/src/index.ts"), "index", "--record", "--json",
      ], repository, gitPath));
      assert.equal(field(reference, "verification", "recorded"), true);
      assert.equal(field(reference, "verification", "report", "verdict"), "PASS");
    }
    const before = observePublishedIndex(workspace);
    assert.equal(before.database !== null, previousIndex);
    assert.equal(before.verification !== null, previousIndex);
    const snapshot: unknown = JSON.parse(run([compiler, "analyze-preview-snapshot", caseMode, repository], repository, gitPath));
    const nodes = field(snapshot, "rows", "graph", "nodes");
    assert(Array.isArray(nodes) && nodes.some((node: unknown) => field(node, "name") === "computeCartTotal"));
    assert.deepEqual(observePublishedIndex(workspace), before);
    for (const flags of [["--json"], ["--record", "--json"]]) {
      assert.equal(run([cli, "index", ...flags], repository, gitPath, 2,
        "semctx: command or repository outside native preview scope"), "");
      assert.deepEqual(observePublishedIndex(workspace), before);
    }
  }
  console.log("TypeScript preview smoke passed: standalone snapshot and publication refusals with and without a baseline");
}

function verifyInstalledGuard(packageDirectory: string, repository: string): void {
  const node = Bun.which("node");
  assert(node, "the installed Claude guard needs Node");
  const path = [packageDirectory, gitPath].join(delimiter);
  assert.equal(Bun.which("bun", { PATH: path, cwd: repository }), null);
  const plugin = realpathSync(join(source, "plugins", "claude-code"));
  const verifier = join(packageDirectory, cliName);
  const workspace = join(repository, ".semctx");
  const statePath = join(workspace, "verification-state.json");
  writeFileSync(join(workspace, "guard.json"), '{"enabled":true,"hooks":"project-managed"}\n');
  rmSync(statePath);
  const missing = observePublishedIndex(workspace);
  const decide = (command: string, status: number): string => {
    const before = observePublishedIndex(workspace);
    const result = Bun.spawnSync([node, join(plugin, "hooks", "semctx-guard.mjs")], {
      cwd: repository,
      env: { ...environment, PATH: path, SEMCTX_GUARD: "on", CLAUDE_PLUGIN_ROOT: plugin },
      stdin: Buffer.from(JSON.stringify({ cwd: repository, tool_name: "Bash", tool_input: { command } })),
      stdout: "pipe", stderr: "pipe", timeout: 30_000,
    });
    const diagnostic = result.stderr.toString();
    assert.equal(result.exitCode, status, diagnostic);
    assert.equal(result.stdout.toString(), "");
    assert.deepEqual(observePublishedIndex(workspace), before);
    return diagnostic;
  };
  const proposal = "git commit -m 'proposal only'";
  const blocked = decide(proposal, 2);
  assert.match(blocked, /no verification on record/);
  const quote = (value: string): string => "'" + value.replaceAll("'", "'\\''") + "'";
  const gitRoot = run([git, "rev-parse", "--show-toplevel"], repository, gitPath).trim();
  run([node, "-e", `
    const assert = require("node:assert/strict");
    const { statSync } = require("node:fs");
    const [actual, expected] = process.argv.slice(1).map(path => statSync(path, { bigint: true }));
    assert(actual.isDirectory() && expected.isDirectory());
    assert(actual.ino !== 0n && expected.ino !== 0n, "expected directory identities");
    assert.deepEqual([actual.dev, actual.ino], [expected.dev, expected.ino]);
  `, "--", gitRoot, repository], repository, path);
  const recovery = `cd ${quote(plugin)} && ${quote(verifier)} verify diff --record --root ${quote(gitRoot)}`;
  assert(blocked.split("\n").includes(`  ${recovery}`));
  run([verifier, "verify", "diff", "--record", "--root", gitRoot], plugin, path);
  const recovered = observePublishedIndex(workspace);
  assert(recovered.verification);
  assert.equal(field(JSON.parse(recovered.verification.toString()), "verdict"), "PASS");
  assert.deepEqual({ ...recovered, entries: recovered.entries.filter((entry) => entry !== "verification-state.json"), verification: null }, missing);
  assert.match(decide("git commit --no-verify -m 'proposal only'", 2), /hook bypass is not authorized/);
  assert.equal(decide(proposal, 0), "");
  console.log("Installed Claude guard recovery passed with the native CLI and no Bun on PATH");
}

async function verifyInstalledMcp(packageDirectory: string, repository: string, other: string): Promise<void> {
  const buildScript = join(source, "scripts/build-native-preview-package.ts");
  const path = process.env.PATH ?? "";
  const node = Bun.which("node");
  assert(node, "the native config bootstrap needs Node");
  const helper = join(packageDirectory, "semctx-mcp-config.mjs");
  assert.equal(Bun.which("bun", { PATH: gitPath, cwd: other }), null);
  const invalid = join(other, "invalid config package");
  mkdirSync(invalid);
  const invalidHelper = join(invalid, "semctx-mcp-config.mjs");
  const expectRefusal = (script: string, host: string, diagnostic: RegExp): void => {
    const result = Bun.spawnSync([node, script, host], { cwd: other, env: { ...environment, PATH: gitPath }, timeout: 30_000 });
    assert.equal(result.exitCode, 1, result.stderr.toString());
    assert.equal(result.stdout.toString(), "");
    assert.match(result.stderr.toString(), diagnostic);
  };
  expectRefusal(helper, "unknown", /expected|usage/u);
  copyFileSync(helper, invalidHelper);
  writeFileSync(join(invalid, "package.json"), '{"name":"unknown","private":true}\n');
  expectRefusal(invalidHelper, "codex", /expected an installed .* package/u);
  copyFileSync(join(packageDirectory, "package.json"), join(invalid, "package.json"));
  expectRefusal(invalidHelper, "claude", /expected a regular packaged MCP executable/u);
  rmSync(invalid, { recursive: true, force: true });
  const installedCli = join(packageDirectory, cliName);
  const stdout = run([installedCli, "status", "--json", "--root", repository], other, gitPath);
  assert.equal(field(JSON.parse(stdout), "verdict"), "FRESH");
  const workspace = join(repository, ".semctx");
  const before = observePublishedIndex(workspace);
  for (const host of ["claude", "codex"] as const) {
    const rendered = run([node, helper, host], other, gitPath);
    assert.equal(rendered, run([process.execPath, buildScript, "--mcp-config", host, packageDirectory], other, path));
    const generated: unknown = JSON.parse(rendered);
    const launch = field(generated, "mcpServers", "semctx");
    const command = field(launch, "command");
    assert.equal(command, join(packageDirectory, mcpName));
    assert.deepEqual(field(launch, "args"), []);
    const plugin = join(source, "plugins", host === "claude" ? "claude-code" : "semctx-control");
    const fixtureRoots = host === "claude"
      ? [other, repository, ".", other, repository]
      : [repository, ".", other, repository];
    const request = [
      { jsonrpc: "2.0", id: 1, method: "initialize", params: {
        protocolVersion: "2025-11-25", capabilities: {},
        clientInfo: { name: "installed-native-preview", version: "1" },
      } },
      { jsonrpc: "2.0", method: "notifications/initialized" },
      ...fixtureRoots.map((repositoryRoot, index) => ({
        jsonrpc: "2.0", id: index + 2, method: "tools/call",
        params: { name: "semctx_control_status", arguments: { repositoryRoot } },
      })),
    ] as const;
    const bundled = host === "claude" ? claudeMcp.mcpServers.semctx : codexMcp.mcpServers.semctx;
    const reference: McpLaunch = {
      command: process.execPath,
      args: bundled.args.map((arg) => arg.replaceAll("${CLAUDE_PLUGIN_ROOT}", plugin)),
    };
    const installed: McpLaunch = { command: String(command) };
    if (host === "claude") {
      const template = field(launch, "env", "SEMCTX_ROOT");
      assert.equal(template, "${CLAUDE_PROJECT_DIR}");
      installed.env = { SEMCTX_ROOT: String(template).replace("${CLAUDE_PROJECT_DIR}", repository) };
      reference.env = { SEMCTX_ROOT: claudeMcp.mcpServers.semctx.env.SEMCTX_ROOT.replace("${CLAUDE_PROJECT_DIR}", repository) };
    } else {
      assert.equal(field(launch, "cwd"), packageDirectory);
    }
    const replies = async (target: McpLaunch, cwd: string): Promise<unknown[]> => {
      const output = await exchangeMcp(target, cwd, gitPath, request);
      return output.trimEnd().split("\n").slice(1).map((line): unknown => field(JSON.parse(line), "result"));
    };
    const native = await replies(installed, host === "claude" ? other : String(field(launch, "cwd")));
    assert.deepEqual(native, await replies(reference, host === "claude" ? other : join(plugin, codexMcp.mcpServers.semctx.cwd)));
    for (const [index, root] of fixtureRoots.entries()) {
      if (root === repository) {
        assert.equal(field(native[index], "structuredContent", "verdict"), "FRESH");
      } else {
        assert.equal(field(native[index], "isError"), true);
        const content = field(native[index], "content");
        assert(Array.isArray(content) && content.length === 1);
        const detail: unknown = JSON.parse(String(field(content[0], "text")));
        assert.equal(field(detail, "code"), root === "." ? "INVALID_ARGUMENTS" : "REPOSITORY_ROOT_MISMATCH");
      }
    }
    assert.deepEqual(observePublishedIndex(workspace), before);
  }
  console.log("Installed native MCP replay passed: Claude process root, Codex request root and read-only refusals");
}

const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-native-preview-")));
try {
  const installed = join(temporary, "relocated package");
  const repository = join(temporary, "sql-repository");
  const uninitialized = join(temporary, "uninitialized");
  const emptyPath = join(temporary, "empty PATH");
  const workspace = join(repository, ".semctx");
  cpSync(resolve(previewPath), installed, { recursive: true });
  const packageMembers = ["LICENSE", "NOTICE", cliName, mcpName];
  if (npmInstalled || typescript || existsSync(join(installed, "package.json"))) packageMembers.push("package.json", "semctx-mcp-config.mjs");
  if (typescript) packageMembers.push(typescriptName, `semctx-r0-probe${suffix}`, "typescript-sdk", "ts-rust-notices");
  if (npmInstalled && !typescript && (process.platform === "darwin" || process.arch === "arm64")) {
    const manifest: unknown = JSON.parse(readFileSync(join(installed, "package.json"), "utf8"));
    const arm = process.arch === "arm64";
    const darwinReceipt = process.platform === "darwin" && arm ? field(manifest, "semctxDarwinV8ProductPreview") : undefined;
    const intelReceipt = process.platform === "darwin" && process.arch === "x64" ? field(manifest, "semctxDarwinIntelV8ProductPreview") : undefined;
    const gnuReceipt = process.platform === "linux" && arm ? field(manifest, "semctxGnu217ProductPreview") : undefined;
    if (darwinReceipt !== undefined) {
      verifyDarwinV8ProductAssets(installed, darwinV8ProductReceiptSchema.parse(darwinReceipt).v8, source);
      packageMembers.push("libexec");
    }
    if (intelReceipt !== undefined) {
      verifyDarwinV8ProductAssets(installed, darwinIntelV8ProductReceiptSchema.parse(intelReceipt).v8, source);
      packageMembers.push("libexec");
    }
    if (gnuReceipt !== undefined) {
      const { head, tree, cargoLockSha256, bunLockSha256, producerLibc, v8 } = gnu217ProductReceiptSchema.parse(gnuReceipt);
      if (v8) {
        assert.deepEqual({ head, tree, cargoLockSha256, bunLockSha256, producerLibc }, gnu217ProductSource(source, head));
        await verifyGnuV8Assets(installed, v8);
        packageMembers.push("libexec");
      }
    }
  }
  assert.deepEqual(readdirSync(installed).sort(), packageMembers.sort());
  mkdirSync(workspace, { recursive: true });
  mkdirSync(uninitialized);
  mkdirSync(emptyPath);
  assert.equal(Bun.which("bun", { PATH: gitPath, cwd: repository }), null);
  if (typescript) verifyTypescriptAuthority(installed, temporary);
  const sql = "migrations/0001_create_reservations.sql";
  const markdown = "docs/reservations.md";
  mkdirSync(join(repository, "migrations"));
  mkdirSync(join(repository, "docs"));
  copyFileSync(join(source, "examples/sample-typescript-repo", sql), join(repository, sql));
  writeFileSync(join(repository, markdown), "# Reservations\n\nCapacity is checked when a reservation is confirmed.\n");
  copyFileSync(v1Config, join(workspace, "config.json"));
  writeFileSync(join(repository, ".gitignore"), ".semctx/\n");
  initializeGit(repository, [".gitignore", sql, markdown]);

  const cli = join(installed, cliName);
  await verifySqlTaskContext(cli, join(installed, mcpName), temporary, sql, emptyPath);
  verifyMarkdownRecording(cli, temporary);
  const index: unknown = JSON.parse(run([cli, "index", "--record", "--json"], repository, gitPath));
  assert.equal(field(index, "indexed"), true);
  assert.equal(field(index, "nodeKinds", "migration"), 1);
  assert.equal(field(index, "nodeKinds", "document"), 1);
  assert.equal(field(index, "verification", "recorded"), true);
  assert.equal(field(index, "verification", "report", "verdict"), "PASS");
  const statePath = join(workspace, "verification-state.json");
  const cleanStateBytes = readFileSync(statePath);
  const state: unknown = JSON.parse(cleanStateBytes.toString("utf8"));
  assert.equal(field(state, "verdict"), "PASS");
  assert.equal(field(state, "headCommit"), run([git, "rev-parse", "HEAD"], repository, gitPath).trim());
  const status: unknown = JSON.parse(run([cli, "status", "--json"], repository, gitPath));
  assert.equal(field(status, "verdict"), "FRESH");
  if (npmInstalled) await verifyInstalledMcp(realpathSync(previewPath), repository, uninitialized);

  const cleanSchema = readFileSync(join(repository, sql), "utf8");
  const dirtySchema = cleanSchema.replace("capacity INTEGER NOT NULL CHECK", "capacity INTEGER NOT NULL DEFAULT 0 CHECK");
  assert.notEqual(dirtySchema, cleanSchema);
  writeFileSync(join(repository, sql), dirtySchema);
  const dirtyIndex: unknown = JSON.parse(run([cli, "index", "--record", "--json"], repository, gitPath));
  assert.equal(field(dirtyIndex, "verification", "recorded"), true);
  assert.equal(field(dirtyIndex, "nodeKinds", "migration"), 1);
  assert.equal(field(dirtyIndex, "nodeKinds", "document"), 1);
  const dirtyReport = field(dirtyIndex, "verification", "report");
  assert.equal(field(dirtyReport, "verdict"), "PASS");
  assert.deepEqual(field(dirtyReport, "changedFiles"), [sql]);
  const dirtyStateBytes = readFileSync(statePath);
  const dirtyState: unknown = JSON.parse(dirtyStateBytes.toString("utf8"));
  const sha256 = /^sha256:[0-9a-f]{64}$/;
  assert.notDeepEqual(dirtyStateBytes, cleanStateBytes);
  assert.equal(field(dirtyState, "headCommit"), field(state, "headCommit"));
  const indexStateHash = field(dirtyState, "indexStateHash");
  assert.match(String(indexStateHash), sha256);
  assert.equal(indexStateHash, field(state, "indexStateHash"));
  for (const hash of ["analyzedSourceHash", "workingStateHash", "contentStateHash"]) {
    assert.match(String(field(dirtyState, hash)), sha256);
    assert.notEqual(field(dirtyState, hash), field(state, hash));
  }
  const recordedAt = field(dirtyState, "recordedAt");
  assert.match(String(recordedAt), /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
  assert.equal(recordedAt, field(dirtyIndex, "freshnessSeal", "indexedAt"));
  assert.equal(field(dirtyState, "verdict"), field(dirtyReport, "verdict"));
  const dirtyStatus: unknown = JSON.parse(run([cli, "status", "--json"], repository, gitPath));
  assert.equal(field(dirtyStatus, "verdict"), "DIRTY_KNOWN");
  assert.deepEqual(field(dirtyStatus, "reasons"), ["WORKING_TREE_DIRTY"]);
  const dirtyDiffHash = field(dirtyStatus, "freshnessSeal", "workingDiffHash");
  assert.match(String(dirtyDiffHash), sha256);
  assert.notEqual(dirtyDiffHash, field(status, "freshnessSeal", "workingDiffHash"));
  assert.equal(dirtyDiffHash, field(dirtyIndex, "freshnessSeal", "workingDiffHash"));
  const verification = run([cli, "verify", "diff", "--json"], repository, gitPath);
  assert.equal(verification, JSON.stringify(dirtyReport, null, 2) + "\n");
  assert.deepEqual(readFileSync(statePath), dirtyStateBytes);

  const request = [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {
      protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "native-preview-smoke", version: "1" },
    } },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 2, method: "tools/call", params: {
      name: "semctx_control_status", arguments: { repositoryRoot: uninitialized },
    } },
  ] as const;
  const mcpOutput = (await exchangeMcp(join(installed, mcpName), uninitialized, emptyPath, request)).trimEnd();
  assert(mcpOutput, "packaged MCP emitted no stdio responses");
  const replies = mcpOutput.split("\n").map((line): unknown => JSON.parse(line));
  assert.equal(replies.length, 2);
  assert.equal(field(replies[0], "id"), 1);
  assert.equal(field(replies[0], "result", "serverInfo", "name"), "semctx");
  assert.equal(field(replies[0], "result", "protocolVersion"), "2025-11-25");
  assert.equal(field(replies[1], "id"), 2);
  assert.equal(field(replies[1], "result", "structuredContent", "verdict"), "UNSEALED");
  assert.deepEqual(field(replies[1], "result", "structuredContent", "reasons"), ["REPOSITORY_NOT_INITIALIZED"]);
  console.log(`Native preview smoke passed on ${process.platform}/${process.arch}: first SQL and Markdown record, fresh status, dirty SQL record and verification, SQL task context, MCP task preparation and control status`);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
