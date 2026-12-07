import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { selectorName } from "./build-native-preview-selector";
import { hybridFiles } from "./hybrid-product-archive";
import { productSource, windowsV8ProductReceiptSchema } from "./native-product-preview";
import { verifyWindowsV8ProductAssets } from "./native-windows-v8-product";
import { projectV8SelectorLeaf } from "./project-v8-selector-leaf";

const [input, checkout, head, productSha, npmCli, python, ...extra] = process.argv.slice(2);
assert(input && checkout && head && productSha && /^[a-f0-9]{64}$/u.test(productSha) && npmCli && python && !extra.length
  && isAbsolute(npmCli) && isAbsolute(python),
"usage: <previous consumer> <checkout> <head> <product.json sha256> <absolute npm-cli.js> <absolute python.exe>");
assert(process.platform === "win32" && process.arch === "x64" && Bun.version === "1.4.3");
const nodeLocation = Bun.which("node"), root = process.env.SystemRoot;
assert(nodeLocation && root);
const node = realpathSync(nodeLocation);
const cmd = join(root, "System32/cmd.exe");
assert(isAbsolute(cmd) && lstatSync(cmd).isFile());
const source = realpathSync(checkout), prior = realpathSync(input);
const name = "semctx-native-preview-win32-x64", coordinate = "node_modules/" + name;
const sha = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");
const sri = (bytes: Uint8Array) => "sha512-" + createHash("sha512").update(bytes).digest("base64");
function bounded(path: string, limit: number) {
  const stat = lstatSync(path);
  assert(stat.isFile() && realpathSync(path) === path && stat.size <= limit);
  const bytes = readFileSync(path);
  assert.equal(bytes.length, stat.size);
  return bytes;
}
const productReceipt = bounded(join(prior, "product.json"), 64 * 1024);
assert.equal(sha(productReceipt), productSha);
const {npmLockSha256, npmIntegrity, ...buildFields} = z.object({
  npmLockSha256: z.string().regex(/^[a-f0-9]{64}$/u), npmIntegrity: z.string(),
}).passthrough().parse(JSON.parse(productReceipt.toString()));
const build = windowsV8ProductReceiptSchema.parse(buildFields);
assert.equal(build.head, head);
assert.deepEqual(productSource(source), {head, cargoLockSha256: build.cargoLockSha256});
const lock = bounded(join(prior, "package-lock.json"), 64 * 1024);
assert.equal(sha(lock), npmLockSha256);
const entries = z.object({lockfileVersion: z.literal(3), packages: z.record(z.unknown())}).parse(JSON.parse(lock.toString())).packages;
assert.deepEqual(Object.keys(entries).sort(), ["", coordinate]);
const platformLock = z.object({version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+$/u), resolved: z.string(), integrity: z.string()})
  .parse(entries[coordinate]);
const {version} = platformLock;
const leafName = `${name}-${version}.tgz`;
assert.equal(platformLock.resolved, "file:" + leafName);
const leaf = bounded(join(prior, leafName), 64 * 1024 * 1024);
assert.equal(sri(leaf), npmIntegrity);
assert.equal(platformLock.integrity, npmIntegrity);
const files = await hybridFiles(leaf);
const nativeBin = {semctx: "semctx.exe", "semctx-mcp": "semctx-mcp.exe"};
const members = [...Object.values(nativeBin), "semctx-mcp-config.mjs", "LICENSE", "NOTICE", ...Object.keys(build.v8.runtime)];
assert.deepEqual([...files.keys()].sort(), [...members, "package.json"].map(file => "package/" + file).sort());
const leafManifest = z.object({name: z.literal(name), version: z.literal(version), private: z.literal(true),
  description: z.literal("Local Semctx native preview"), license: z.literal("Apache-2.0"), os: z.tuple([z.literal("win32")]),
  cpu: z.tuple([z.literal("x64")]), files: z.array(z.string()), bin: z.record(z.string()),
  semctxWindowsV8ProductPreview: windowsV8ProductReceiptSchema,
}).strict().parse(JSON.parse(await files.get("package/package.json")!.text()));
assert.deepEqual(leafManifest.bin, nativeBin);
assert.deepEqual(leafManifest.semctxWindowsV8ProductPreview, build);
assert.deepEqual([...leafManifest.files].sort(), [...members].sort());
const baseline = join(prior, coordinate);
verifyWindowsV8ProductAssets(baseline, build.v8, source);
for (const [member, file] of files) {
  assert.deepEqual(bounded(join(baseline, member.slice("package/".length)), file.size), Buffer.from(await file.arrayBuffer()), member);
}
for (const file of Object.values(nativeBin)) assert.equal(sha(bounded(join(baseline, file), 64 * 1024 * 1024)), build.artifactSha256);

const scratch = mkdtempSync(join(realpathSync(tmpdir()), "semctx-windows-v8-selector-"));
try {
  const selector = join(scratch, "launcher"), consumer = join(scratch, "consumer"), home = join(scratch, "home");
  for (const dir of [selector, consumer, home]) mkdirSync(dir);
  const runtimeEnv = {SystemRoot: root, COMSPEC: cmd, PATHEXT: ".COM;.EXE;.BAT;.CMD", HOME: home, USERPROFILE: home, TEMP: scratch, TMP: scratch, NO_COLOR: "1",
    PATH: [dirname(node), dirname(cmd)].join(delimiter)};
  assert.equal(Bun.which("bun", {PATH: runtimeEnv.PATH}), null);
  const installEnv = {...runtimeEnv, npm_config_cache: join(scratch, "npm-cache"), npm_config_userconfig: join(scratch, "user.npmrc"),
    npm_config_globalconfig: join(scratch, "global.npmrc")};
  for (const path of [installEnv.npm_config_userconfig, installEnv.npm_config_globalconfig]) writeFileSync(path, "");
  function run(argv: string[], env = runtimeEnv, stdin?: string) {
    const result = Bun.spawnSync(argv, {cwd: consumer, env, stdin: stdin === undefined ? "ignore" : Buffer.from(stdin),
      stdout: "pipe", stderr: "pipe", timeout: 120_000});
    return {code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString()};
  }
  function success(result: ReturnType<typeof run>) {
    assert.equal(result.code, 0, result.stderr);
    return result.stdout.trim();
  }
  assert.equal(success(run([node, "--version"])), "v22.12.0");
  assert.equal(success(run([node, npmCli, "--version"], installEnv)), "10.9.0");
  const projectedPath = join(consumer, leafName);
  const {projected, projectedFiles, projectedSha256, projectedIntegrity} = await projectV8SelectorLeaf({
    leaf, files, leafManifest, executableModes: {}, projectedPath, python, scratch, runtimeEnv,
  });
  const bins = {semctx: "cli.mjs", "semctx-mcp": "mcp.mjs"};
  const optionalDependencies = {[name]: version};
  const launcher = bounded(join(realpathSync(import.meta.dir), "native-preview-selector.mjs"), 64 * 1024);
  writeFileSync(join(selector, "launch.mjs"), launcher);
  for (const [tool, file] of Object.entries(bins)) {
    writeFileSync(join(selector, file), `#!/usr/bin/env node\nimport { launch } from "./launch.mjs";\nlaunch(${JSON.stringify(tool)});\n`);
  }
  writeFileSync(join(selector, "package.json"), JSON.stringify({name: selectorName, version, private: true, license: leafManifest.license,
    files: ["launch.mjs", ...Object.values(bins)], bin: bins, optionalDependencies}));
  success(run([node, npmCli, "pack", "--offline", "--ignore-scripts", "--pack-destination", consumer, selector], installEnv));
  const filename = `${selectorName}-${version}.tgz`;
  const selectorIntegrity = sri(bounded(join(consumer, filename), 1024 * 1024));
  const manifest = {name: "private-win32-x64-v8-selector-witness", version: "0.0.0", private: true, dependencies: {[selectorName]: "file:" + filename}};
  const newLock = JSON.stringify({name:manifest.name, version:manifest.version, lockfileVersion:3, requires:true, packages: {
    "":manifest, ["node_modules/" + selectorName]: {version, resolved:"file:" + filename, integrity:selectorIntegrity, bin:bins, optionalDependencies},
    [coordinate]: {...platformLock, integrity:projectedIntegrity, optional:true, os:leafManifest.os, cpu:leafManifest.cpu},
  }}) + "\n";
  writeFileSync(join(consumer, "package.json"), JSON.stringify(manifest) + "\n");
  writeFileSync(join(consumer, "package-lock.json"), newLock);
  const modules = join(consumer, "node_modules"), payload = join(consumer, coordinate), installedSelector = join(modules, selectorName);
  function verifyAliases() {
    for (const [tool, file] of Object.entries(bins)) {
      const shim = bounded(join(modules, ".bin", tool + ".cmd"), 16 * 1024).toString();
      assert(shim.includes(["%dp0%", "..", selectorName, file].join("\\")), "unexpected npm shim owner: " + tool);
      assert.deepEqual(bounded(join(installedSelector, file), 4096), bounded(join(selector, file), 4096));
    }
    assert.deepEqual(bounded(join(installedSelector, "launch.mjs"), 64 * 1024), launcher);
  }
  async function verifyPayload() {
    assert.deepEqual(readdirSync(modules).filter(member => !member.startsWith(".")).sort(), [selectorName, name].sort());
    assert.deepEqual(readdirSync(payload).sort(), [...members.filter(file => !file.startsWith("libexec/")), "libexec", "package.json"].sort());
    verifyWindowsV8ProductAssets(payload, build.v8, source);
    for (const [member, file] of projectedFiles) {
      assert.deepEqual(bounded(join(payload, member.slice("package/".length)), file.size), Buffer.from(await file.arrayBuffer()), member);
    }
    verifyAliases();
  }
  function cmdAlias(tool: keyof typeof bins, option?: string, stdin?: string) {
    const argv = [node, join(import.meta.dir, "check-native-selector-windows-alias.mjs"), cmd, join(modules, ".bin", tool + ".cmd")];
    return run(option ? [...argv, option] : argv, runtimeEnv, stdin);
  }
  const install = [node, npmCli, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund"];
  success(run(install, installEnv));
  await verifyPayload();
  const versionResult = cmdAlias("semctx", "--version");
  assert.equal(success(versionResult), version);
  assert.deepEqual(versionResult, run([join(payload, "semctx.exe"), "--version"]));
  const doctor = cmdAlias("semctx", "--doctor-json");
  assert.deepEqual(doctor, run([join(payload, "semctx.exe"), "doctor", "--json"]));
  assert([0, 1].includes(doctor.code ?? -1));
  z.object({}).passthrough().parse(JSON.parse(doctor.stdout));
  const rpc = [
    {jsonrpc:"2.0", id:1, method:"initialize", params: {protocolVersion:"2025-11-25", capabilities:{}, clientInfo:{name:"windows-v8-selector", version:"1"}}},
    {jsonrpc:"2.0", method:"notifications/initialized"}, {jsonrpc:"2.0", id:2, method:"tools/list", params:{}},
  ].map(request => JSON.stringify(request)).join("\n") + "\n";
  const inventory = cmdAlias("semctx-mcp", undefined, rpc);
  assert.deepEqual(inventory, run([join(payload, "semctx-mcp.exe")], runtimeEnv, rpc));
  const reply = z.object({id:z.literal(2), result:z.object({tools:z.array(z.object({name:z.string()})).length(39)})})
    .parse(JSON.parse(success(inventory).split("\n")[1] ?? ""));
  assert.equal(new Set(reply.result.tools.map(tool => tool.name)).size, 39);
  await verifyPayload();
  success(run([...install, "--omit=optional"], installEnv));
  assert(!lstatSync(payload, {throwIfNoEntry:false}));
  verifyAliases();
  for (const tool of ["semctx", "semctx-mcp"] as const) {
    const refused = cmdAlias(tool, "--version");
    assert.equal(refused.code, 1);
    assert.equal(refused.stdout, "");
    assert.match(refused.stderr, /required platform package .* is absent/u);
  }
  assert.equal(sha(bounded(projectedPath, projected.length)), projectedSha256);
  assert.equal(sha(bounded(join(prior, leafName), leaf.length)), sha(leaf));
  assert.equal(sha(bounded(join(prior, "package-lock.json"), lock.length)), npmLockSha256);
  assert.equal(sha(bounded(join(prior, "product.json"), productReceipt.length)), productSha);
  assert.equal(readFileSync(join(consumer, "package-lock.json"), "utf8"), newLock);
  assert.deepEqual(productSource(resolve(source)), {head, cargoLockSha256:build.cargoLockSha256});
  console.log(JSON.stringify({profile:"private-win32-x64-v8-selector-witness", head, sourceTree:build.v8.sourceTree,
    productSha, leafSha256:sha(leaf), projectedSha256, projectedIntegrity, selectorIntegrity, mcpTools:39, cmdAliases:true, omittedRefused:true}));
} finally {
  rmSync(scratch, {recursive:true, force:true});
}
