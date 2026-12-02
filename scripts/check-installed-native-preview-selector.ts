import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { buildNativePreviewSelector, selectorName } from "./build-native-preview-selector";

const [input, option, ...extra] = process.argv.slice(2);
const windows = process.platform === "win32";
const darwinIntel = process.platform === "darwin" && process.arch === "x64";
const expectedOption = windows ? option && isAbsolute(option)
  : darwinIntel ? option === "--darwin-x64-preview" : option === undefined;
assert(input && extra.length === 0 && expectedOption,
  "usage: bun scripts/check-installed-native-preview-selector.ts <native-preview> [absolute-npm-cli.js on Windows | --darwin-x64-preview]");
const npmCli = windows ? option : undefined;
const nodeLocation = Bun.which("node");
const git = Bun.which("git");
const npm = Bun.which("npm");
const ps = Bun.which("ps");
const mkfifo = Bun.which("mkfifo");
const systemRoot = process.env["SystemRoot"];
const cmd = windows && systemRoot ? join(systemRoot, "System32", "cmd.exe") : undefined;
assert(nodeLocation && git, "Selector witness needs Git and Node");
const node = realpathSync(nodeLocation);
const npmCommand = windows ? [node, realpathSync(npmCli!)] : [npm!];
if (windows) {
  assert(cmd && isAbsolute(cmd) && lstatSync(cmd).isFile(), "Windows selector witness needs the system cmd.exe");
  assert(lstatSync(npmCli!).isFile(), "Windows selector witness needs the npm JavaScript entry directly");
} else {
  assert(npm && ps && mkfifo, "POSIX selector witness needs npm, ps and mkfifo");
}
const options = windows ? { previewHost: "win32-x64" as const }
  : darwinIntel ? { previewHost: "darwin-x64" as const } : {};
const executableName = (tool: string) => tool + (windows ? ".exe" : "");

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
  if (darwinIntel) {
    const unselected = join(scratch, "unselected-intel");
    assert.throws(() => buildNativePreviewSelector(resolve(input), unselected), /explicit macOS Intel/u);
    assert(!existsSync(unselected));
  }

  const incomplete = join(scratch, "incomplete");
  const failed = join(scratch, "failed");
  mkdirSync(incomplete);
  copyFileSync(join(input, "package.json"), join(incomplete, "package.json"));
  assert.throws(() => buildNativePreviewSelector(incomplete, failed, options), /ENOENT/u);
  assert(!existsSync(failed));

  const occupied = join(scratch, "occupied");
  mkdirSync(occupied);
  const marker = join(occupied, "marker");
  writeFileSync(marker, "keep");
  assert.throws(() => buildNativePreviewSelector(resolve(input), occupied, options), /EEXIST/u);
  assert.equal(readFileSync(marker, "utf8"), "keep");

  const { selector, platform, selectorManifest, platformManifest } = buildNativePreviewSelector(resolve(input), join(scratch, "package"), options);
  const packs = join(scratch, "packs");
  mkdirSync(packs);
  const packed = receipts.parse(JSON.parse(pass([...npmCommand, "pack", "--offline", "--ignore-scripts", "--json", "--pack-destination", packs, selector, platform], scratch)));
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
    pass([...npmCommand, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", ...(omitOptional ? ["--omit=optional"] : [])], consumer);
    return join(consumer, "node_modules");
  }

  const installed = install(join(scratch, "installed"));
  const omitted = install(join(scratch, "omitted"), true);
  const payload = join(installed, platformManifest.name);
  const path = windows ? dirname(git) : join(scratch, "bin");
  if (!windows) {
    mkdirSync(path);
    symlinkSync(node, join(path, "node"));
    symlinkSync(git, join(path, "git"));
  }
  assert.equal(Bun.which("bun", { PATH: path }), null);
  const env = {
    ...Object.fromEntries(Object.entries(environment).filter(([key]) => key.toUpperCase() !== "PATH")),
    PATH: path,
  };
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
  pass([join(payload, executableName("semctx")), "index", "--record", "--json"], root, env);
  const bytes = () => [".semctx/semctx.db", ".semctx/verification-state.json", ".git/index"].map((file) => readFileSync(join(root, file)));
  const before = bytes();
  const launcher = (modules: string, tool: keyof typeof selectorManifest.bin) =>
    windows ? [node, join(modules, selectorName, selectorManifest.bin[tool])] : [join(modules, ".bin", tool)];
  for (const [tool, entry] of Object.entries(selectorManifest.bin)) {
    if (windows) {
      assert(lstatSync(join(installed, ".bin", tool + ".cmd")).isFile());
      assert(lstatSync(join(omitted, ".bin", tool + ".cmd")).isFile());
    } else {
      assert.equal(realpathSync(join(installed, ".bin", tool)), join(installed, selectorName, entry));
    }
    const filename = executableName(tool);
    assert.deepEqual(readFileSync(join(payload, filename)), readFileSync(join(input, filename)));
    const absent = observe([...launcher(omitted, tool as keyof typeof selectorManifest.bin), "--version"], root, {
      ...env, PATH: [path, payload].join(delimiter), NODE_PATH: installed,
    });
    assert.equal(absent.code, 1);
    assert.equal(absent.stdout, "");
    assert.match(absent.stderr, /required platform package .* is absent/u);
  }
  for (const args of [["--version"], ["status", "--json"], ["unsupported-selector-test"]]) {
    const actual = observe([...launcher(installed, "semctx"), ...args], root, env);
    assert.deepEqual(actual, observe([join(payload, executableName("semctx")), ...args], root, env));
    if (args[0] === "status") z.object({ verdict: z.literal("FRESH") }).parse(JSON.parse(actual.stdout));
    if (args[0] === "unsupported-selector-test") assert.equal(actual.code, 2);
  }
  const inputLine = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {
    protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "selector-witness", version: "1" },
  } }) + "\n";
  const mcp = observe(launcher(installed, "semctx-mcp"), root, env, inputLine);
  assert.deepEqual(mcp, observe([join(payload, executableName("semctx-mcp"))], root, env, inputLine));
  z.object({ result: z.object({ protocolVersion: z.literal("2025-11-25") }) }).parse(JSON.parse(mcp.stdout));
  if (windows) {
    const aliasPath = [dirname(node), path].join(delimiter);
    assert.equal(Bun.which("bun", { PATH: aliasPath }), null);
    assert.equal(realpathSync(Bun.which("node", { PATH: aliasPath })!), realpathSync(node));
    const aliasEnv = { ...env, PATH: aliasPath };
    const throughAlias = (modules: string, tool: string, arg?: string, stdin?: string) =>
      observe([node, join(import.meta.dir, "check-native-selector-windows-alias.mjs"),
        cmd!, join(modules, ".bin", tool + ".cmd"), ...(arg ? [arg] : [])], root, aliasEnv, stdin);
    assert.deepEqual(throughAlias(installed, "semctx", "--version"),
      observe([...launcher(installed, "semctx"), "--version"], root, env));
    assert.deepEqual(throughAlias(installed, "semctx-mcp", undefined, inputLine), mcp);
    const refusal = throughAlias(omitted, "semctx", "--version");
    assert.equal(refusal.code, 1);
    assert.equal(refusal.stdout, "");
    assert.match(refusal.stderr, /required platform package .* is absent/u);
  } else {
    pass([
      node, join(import.meta.dir, "check-native-selector-cancellation.mjs"),
      process.execPath, join(import.meta.dir, "../packages/mcp-server/src/index.ts"),
      join(payload, "semctx-mcp"), join(installed, ".bin", "semctx-mcp"), root, ps!, mkfifo!,
    ], root, env);
  }
  assert.deepEqual(bytes(), before);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
