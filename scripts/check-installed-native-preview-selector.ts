import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { buildNativePreviewSelector, selectorName } from "./build-native-preview-selector";

const [input, ...extra] = process.argv.slice(2);
assert(input && extra.length === 0, "usage: bun scripts/check-installed-native-preview-selector.ts <native-preview>");
const npm = Bun.which("npm");
const node = Bun.which("node");
const git = Bun.which("git");
const ps = Bun.which("ps");
const mkfifo = Bun.which("mkfifo");
assert(npm && node && git && ps && mkfifo, "Selector witness needs Git, Node, npm, ps and mkfifo");
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-private-selector-")));
const receipts = z.array(z.object({
  name: z.string(), version: z.string(), filename: z.string(), integrity: z.string(),
  files: z.array(z.object({ path: z.string() })),
}));
const environment = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|NODE_PATH$|SEMCTX_)/iu.test(key)));
environment["NO_COLOR"] = "1";
function observe(args: string[], cwd: string, env = environment, input?: string) {
  const result = Bun.spawnSync(args, { cwd, env, stdin: input ? Buffer.from(input) : "ignore", stdout: "pipe", stderr: "pipe", timeout: 30_000 });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}
function pass(args: string[], cwd: string, env = environment) {
  const result = observe(args, cwd, env);
  assert.equal(result.code, 0, JSON.stringify({ args, result }));
  return result.stdout.trimEnd();
}

try {
  const incomplete = join(scratch, "incomplete");
  const failed = join(scratch, "failed");
  mkdirSync(incomplete);
  copyFileSync(join(input, "package.json"), join(incomplete, "package.json"));
  assert.throws(() => buildNativePreviewSelector(incomplete, failed), /ENOENT/u);
  assert(!existsSync(failed));

  const occupied = join(scratch, "occupied");
  mkdirSync(occupied);
  const marker = join(occupied, "marker");
  writeFileSync(marker, "keep");
  assert.throws(() => buildNativePreviewSelector(resolve(input), occupied), /EEXIST/u);
  assert.equal(readFileSync(marker, "utf8"), "keep");

  const { selector, platform, selectorManifest, platformManifest } = buildNativePreviewSelector(resolve(input), join(scratch, "package"));
  const packs = join(scratch, "packs");
  mkdirSync(packs);
  const packed = receipts.parse(JSON.parse(pass([npm, "pack", "--offline", "--ignore-scripts", "--json", "--pack-destination", packs, selector, platform], scratch)));
  assert.equal(packed.length, 2);
  const packageEntries = Object.fromEntries([selectorManifest, platformManifest].map((manifest) => {
    const receipt = packed.find((pack) => pack.name === manifest.name);
    assert(receipt && receipt.version === manifest.version && receipt.filename === `${manifest.name}-${manifest.version}.tgz`);
    assert.deepEqual(receipt.files.map((file) => file.path).sort(), ["package.json", ...manifest.files].sort());
    const checksum = createHash("sha512").update(readFileSync(join(packs, receipt.filename))).digest("base64");
    assert.equal(receipt.integrity, "sha512-" + checksum);
    return [manifest.name, { version: manifest.version, resolved: "file:" + receipt.filename, integrity: receipt.integrity }];
  }));
  function install(consumer: string, omitOptional = false) {
    mkdirSync(consumer);
    for (const { filename } of packed) copyFileSync(join(packs, filename), join(consumer, filename));
    const selector = packageEntries[selectorName];
    const native = packageEntries[platformManifest.name];
    assert(selector && native);
    const root = { name: "private-selector-witness", version: "0.0.0", private: true, dependencies: { [selectorName]: selector.resolved } };
    const lock = {
      name: root.name, version: root.version, lockfileVersion: 3, requires: true,
      packages: {
        "": root,
        ["node_modules/" + selectorName]: { ...selector, bin: selectorManifest.bin, optionalDependencies: selectorManifest.optionalDependencies },
        ["node_modules/" + platformManifest.name]: {
          ...native, optional: true, os: platformManifest.os, cpu: platformManifest.cpu, libc: platformManifest.libc,
        },
      },
    };
    writeFileSync(join(consumer, "package.json"), JSON.stringify(root) + "\n");
    writeFileSync(join(consumer, "package-lock.json"), JSON.stringify(lock) + "\n");
    pass([npm!, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", ...(omitOptional ? ["--omit=optional"] : [])], consumer);
    return join(consumer, "node_modules");
  }

  const installed = install(join(scratch, "installed"));
  const omitted = install(join(scratch, "omitted"), true);
  const payload = join(installed, platformManifest.name);
  const path = join(scratch, "bin");
  mkdirSync(path);
  symlinkSync(node, join(path, "node"));
  symlinkSync(git, join(path, "git"));
  assert.equal(Bun.which("bun", { PATH: path }), null);
  const env = { ...environment, PATH: path };
  const root = join(scratch, "repository");
  const workspace = join(root, ".semctx");
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(root, "migrations"));
  copyFileSync(join(import.meta.dir, "../rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), join(workspace, "config.json"));
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "migrations/001.sql"), "CREATE TABLE account (id integer);\n");
  pass([git, "init", "-qb", "main"], root, env);
  pass([git, "config", "core.autocrlf", "false"], root, env);
  pass([git, "add", "-f", ".gitignore", "migrations/001.sql"], root, env);
  pass([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "fixture"], root, env);
  pass([join(payload, "semctx"), "index", "--record", "--json"], root, env);
  const bytes = () => [".semctx/semctx.db", ".semctx/verification-state.json", ".git/index"].map((file) => readFileSync(join(root, file)));
  const before = bytes();
  for (const [tool, launcher] of Object.entries(selectorManifest.bin)) {
    assert.equal(realpathSync(join(installed, ".bin", tool)), join(installed, selectorName, launcher));
    assert.deepEqual(readFileSync(join(payload, tool)), readFileSync(join(input, tool)));
    const absent = observe([join(omitted, ".bin", tool), "--version"], root, {
      ...env, PATH: [path, payload].join(delimiter), NODE_PATH: installed,
    });
    assert.equal(absent.code, 1);
    assert.equal(absent.stdout, "");
    assert.match(absent.stderr, /required platform package .* is absent/u);
  }
  for (const args of [["--version"], ["status", "--json"], ["unsupported-selector-test"]]) {
    const actual = observe([join(installed, ".bin", "semctx"), ...args], root, env);
    assert.deepEqual(actual, observe([join(payload, "semctx"), ...args], root, env));
    if (args[0] === "status") z.object({ verdict: z.literal("FRESH") }).parse(JSON.parse(actual.stdout));
    if (args[0] === "unsupported-selector-test") assert.equal(actual.code, 2);
  }
  const inputLine = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {
    protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "selector-witness", version: "1" },
  } }) + "\n";
  const mcp = observe([join(installed, ".bin", "semctx-mcp")], root, env, inputLine);
  assert.deepEqual(mcp, observe([join(payload, "semctx-mcp")], root, env, inputLine));
  z.object({ result: z.object({ protocolVersion: z.literal("2025-11-25") }) }).parse(JSON.parse(mcp.stdout));
  pass([
    node, join(import.meta.dir, "check-native-selector-cancellation.mjs"),
    process.execPath, join(import.meta.dir, "../packages/mcp-server/src/index.ts"),
    join(payload, "semctx-mcp"), join(installed, ".bin", "semctx-mcp"), root, ps, mkfifo,
  ], root, env);
  assert.deepEqual(bytes(), before);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
