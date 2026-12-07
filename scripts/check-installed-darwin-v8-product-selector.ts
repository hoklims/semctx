import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { hybridFiles } from "./hybrid-product-archive";
import { verifyDarwinV8ProductAssets } from "./native-darwin-v8-product";
import { darwinV8ProductReceiptSchema, productSource } from "./native-product-preview";

const [input, checkout, head, receiptSha, fixture, reference, python, ...extra] = process.argv.slice(2);
const sha256 = z.string().regex(/^[0-9a-f]{64}$/u);
assert(input && checkout && head && /^[0-9a-f]{40}$/u.test(head) && sha256.safeParse(receiptSha).success
  && fixture && reference && python && isAbsolute(python) && !extra.length,
"usage: bun scripts/check-installed-darwin-v8-product-selector.ts <prior-consumer> <source-checkout> <head> <product-receipt-sha256> <fixture> <reference> <absolute-python>");
assert(process.platform === "darwin" && process.arch === "arm64" && Bun.version === "1.4.3");
const npm = Bun.which("npm");
const node = Bun.which("node");
const git = Bun.which("git");
assert(npm && node && git);
const source = realpathSync(checkout);
const prior = realpathSync(input);
const name = "semctx-native-preview-darwin-arm64";
const coordinate = "node_modules/" + name;
const digest = (data: Uint8Array, algorithm = "sha256", format: "hex" | "base64" = "hex") =>
  createHash(algorithm).update(data).digest(format);
function bounded(path: string, maximum: number): Buffer {
  const stat = lstatSync(path);
  assert(stat.isFile() && stat.size <= maximum, "unexpected file: " + path);
  const bytes = readFileSync(path);
  assert.equal(bytes.length, stat.size);
  return bytes;
}
const productReceipt = bounded(join(prior, "product.json"), 64 * 1024);
assert.equal(digest(productReceipt), receiptSha, "Darwin product receipt differs");
const sri = z.string().regex(/^sha512-[A-Za-z0-9+/]{86}==$/u);
const { npmLockSha256, npmIntegrity, ...buildFields } = z.object({
  npmLockSha256: sha256, npmIntegrity: sri,
}).passthrough().parse(JSON.parse(productReceipt.toString()));
const build = darwinV8ProductReceiptSchema.parse(buildFields);
const actualSource = productSource(source);
assert.equal(build.head, head);
assert.deepEqual(actualSource, { head, cargoLockSha256: build.cargoLockSha256 });
const baseline = bounded(join(prior, "package-lock.json"), 64 * 1024);
assert.equal(digest(baseline), npmLockSha256, "Darwin baseline npm lock differs");
const entry = z.object({version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+$/u), resolved: z.string(), integrity: sri});
const lock = z.object({lockfileVersion: z.literal(3), packages: z.record(z.unknown())}).parse(JSON.parse(baseline.toString()));
assert.deepEqual(Object.keys(lock.packages).sort(), ["", coordinate]);
const platformLock = entry.parse(lock.packages[coordinate]);
const { version } = platformLock;
const leafName = `${name}-${version}.tgz`;
assert.deepEqual(platformLock, { version, resolved: "file:" + leafName, integrity: npmIntegrity });
const leaf = bounded(join(prior, leafName), 64 * 1024 * 1024);
assert.equal("sha512-" + digest(leaf, "sha512", "base64"), npmIntegrity, "Darwin leaf SRI differs");
const leafSha256 = digest(leaf);
const files = await hybridFiles(leaf);
const runtime = Object.keys(build.v8.runtime);
const members = ["semctx", "semctx-mcp", "semctx-mcp-config.mjs", "LICENSE", "NOTICE", ...runtime];
assert.deepEqual([...files.keys()].sort(), [...members, "package.json"].map(file => "package/" + file).sort());
const license = "Apache-2.0";
const leafManifest = z.object({
  name: z.literal(name), version: z.literal(version), private: z.literal(true), license: z.literal(license),
  os: z.tuple([z.literal("darwin")]), cpu: z.tuple([z.literal("arm64")]),
  description: z.literal("Local Semctx native preview"), files: z.array(z.string()),
  bin: z.object({semctx: z.literal("semctx"), "semctx-mcp": z.literal("semctx-mcp")}).strict(),
  semctxDarwinV8ProductPreview: darwinV8ProductReceiptSchema,
}).strict().parse(JSON.parse(await files.get("package/package.json")!.text()));
assert.deepEqual(leafManifest.semctxDarwinV8ProductPreview, build);
assert.deepEqual([...leafManifest.files].sort(), [...members].sort());

const projectLeafWithoutAliases = String.raw`
import gzip
import io
import json
import sys
import tarfile

output = sys.argv[1]
executable_modes = json.loads(sys.argv[2])
modes = {}
with tarfile.open(fileobj=sys.stdin.buffer, mode="r|gz") as source, open(output, "xb") as packed:
    with gzip.GzipFile(fileobj=packed, filename="", mode="wb", mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w|", format=tarfile.USTAR_FORMAT) as destination:
            for member in source:
                assert member.isfile() and member.name not in modes
                if member.name in executable_modes:
                    member.mode = executable_modes[member.name]
                modes[member.name] = member.mode
                with source.extractfile(member) as content:
                    if member.name == "package/package.json":
                        manifest = json.load(content)
                        del manifest["bin"]
                        data = (json.dumps(manifest, separators=(",", ":"), ensure_ascii=False) + "\n").encode()
                        member.size = len(data)
                        destination.addfile(member, io.BytesIO(data))
                    else:
                        destination.addfile(member, content)
with tarfile.open(output, mode="r:gz") as projected:
    assert {member.name: member.mode for member in projected} == modes
`;

const scratch = mkdtempSync(join(realpathSync(tmpdir()), "semctx-darwin-v8-selector-"));
try {
  const selector = join(scratch, "launcher");
  const consumer = join(scratch, "consumer");
  const tools = join(scratch, "tools");
  const home = join(scratch, "home");
  for (const directory of [selector, consumer, tools, home]) mkdirSync(directory);
  mkdirSync(join(selector, "dist"));
  for (const [command, executable] of [["node", node], ["git", git]] as const) symlinkSync(executable, join(tools, command));
  const runtimeEnv = { HOME: home, PATH: tools, NO_COLOR: "1", GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null", GIT_OPTIONAL_LOCKS: "0" };
  assert.equal(Bun.which("bun", {PATH: runtimeEnv.PATH}), null);
  const userConfig = join(home, ".npmrc");
  const globalConfig = join(scratch, "global.npmrc");
  for (const config of [userConfig, globalConfig]) writeFileSync(config, "", {flag: "wx"});
  const installEnv = { ...runtimeEnv, PATH: [tools, "/usr/bin", "/bin"].join(":"),
    npm_config_userconfig: userConfig, npm_config_globalconfig: globalConfig,
    npm_config_cache: join(scratch, "npm-cache"), npm_config_update_notifier: "false" };
  function run(argv: string[], cwd: string, env: Record<string, string> = installEnv, input?: string) {
    return Bun.spawnSync(argv, {cwd, env, stdin: input ? Buffer.from(input) : "ignore", stdout: "pipe", stderr: "pipe", timeout: 120_000});
  }
  function success(result: ReturnType<typeof run>) {
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  }
  assert.equal(success(run([node, "--version"], scratch)).trim(), "v22.12.0");
  assert.equal(success(run([npm, "--version"], scratch)).trim(), "10.9.0");
  const stable = z.object({name: z.literal("semctx"), version: z.literal(version), license: z.literal(license),
    bin: z.object({semctx: z.literal("./dist/index.js")}).strict()})
    .parse(JSON.parse(success(run([git, "show", `${head}:apps/cli/package.json`], source))));
  const optionalDependencies = { [name]: version };
  const bins = { semctx: "dist/index.js", "semctx-mcp": "dist/mcp.js" };
  writeFileSync(join(selector, "launch.mjs"), readFileSync(join(import.meta.dir, "native-preview-selector.mjs")));
  for (const [tool, file] of Object.entries(bins)) {
    writeFileSync(join(selector, file), `#!/usr/bin/env node\nimport { launch } from "../launch.mjs";\nlaunch(${JSON.stringify(tool)});\n`, {mode: 0o755});
  }
  const baselinePayload = join(prior, "node_modules", name);
  assert.equal(realpathSync(baselinePayload), baselinePayload);
  verifyDarwinV8ProductAssets(baselinePayload, build.v8, source);
  const executableModes = Object.fromEntries(["semctx", "semctx-mcp"].map(file => {
    const binary = join(baselinePayload, file);
    assert.equal(digest(bounded(binary, files.get("package/" + file)!.size)), build.artifactSha256);
    const mode = lstatSync(binary).mode & 0o777;
    assert(mode & 0o100, "baseline executable mode missing: " + file);
    return ["package/" + file, mode];
  }));
  const projectedPath = join(consumer, leafName);
  const projection = Bun.spawnSync([python, "-I", "-B", "-c", projectLeafWithoutAliases, projectedPath, JSON.stringify(executableModes)],
    {cwd: scratch, env: runtimeEnv, stdin: leaf, stdout: "pipe", stderr: "pipe", timeout: 120_000});
  assert.equal(projection.exitCode, 0, projection.stderr.toString());
  const projected = bounded(projectedPath, 64 * 1024 * 1024);
  const projectedSha256 = digest(projected);
  const projectedIntegrity = "sha512-" + digest(projected, "sha512", "base64");
  const projectedFiles = await hybridFiles(projected);
  assert.deepEqual([...projectedFiles.keys()].sort(), [...files.keys()].sort());
  const projectedManifest: unknown = JSON.parse(await projectedFiles.get("package/package.json")!.text());
  const expectedManifest = Object.fromEntries(Object.entries(leafManifest).filter(([key]) => key !== "bin"));
  assert.deepEqual(projectedManifest, expectedManifest, "Darwin selector leaf must differ only in alias ownership");
  for (const [member, sourceFile] of files) {
    if (member === "package/package.json") continue;
    assert.deepEqual(new Uint8Array(await projectedFiles.get(member)!.arrayBuffer()), new Uint8Array(await sourceFile.arrayBuffer()), member);
  }
  const selectorManifest = Buffer.from(JSON.stringify({...stable, gitHead: head, private: true, type: "module",
    bin: {semctx: stable.bin.semctx, "semctx-mcp": "./dist/mcp.js"}, files: ["dist", "launch.mjs"], optionalDependencies,
    semctxShadowLeaf: {name, leafSha256, projectedSha256, projectedIntegrity, receiptSha, sourceTree: build.v8.sourceTree},
  }));
  writeFileSync(join(selector, "package.json"), selectorManifest);
  const archive = "semctx-" + version + ".tgz";
  success(run([npm, "pack", "--offline", "--ignore-scripts", "--pack-destination", consumer, selector], scratch));
  const selectorArchive = bounded(join(consumer, archive), 1024 * 1024);
  const selectorIntegrity = "sha512-" + digest(selectorArchive, "sha512", "base64");
  const root = { name: "private-darwin-v8-selector-witness", version: "0.0.0", private: true, dependencies: {semctx: "file:" + archive} };
  const consumerLock = JSON.stringify({name: root.name, version: root.version, lockfileVersion: 3, requires: true, packages: {
    "": root, "node_modules/semctx": {version, resolved: root.dependencies.semctx, integrity: selectorIntegrity, bin: bins, optionalDependencies},
    [coordinate]: {...platformLock, integrity: projectedIntegrity, optional: true, os: leafManifest.os, cpu: leafManifest.cpu, license},
  }}) + "\n";
  writeFileSync(join(consumer, "package.json"), JSON.stringify(root) + "\n");
  writeFileSync(join(consumer, "package-lock.json"), consumerLock);
  const modules = join(consumer, "node_modules");
  const payload = join(consumer, coordinate);
  function aliases() {
    const installedRoot = join(modules, "semctx");
    assert.equal(realpathSync(installedRoot), installedRoot);
    assert.deepEqual(readdirSync(installedRoot).sort(), ["dist", "launch.mjs", "package.json"]);
    assert(lstatSync(join(installedRoot, "dist")).isDirectory());
    assert.deepEqual(readdirSync(join(installedRoot, "dist")).sort(), ["index.js", "mcp.js"]);
    assert.deepEqual(bounded(join(installedRoot, "package.json"), 64 * 1024), selectorManifest);
    for (const [tool, file] of Object.entries(bins)) {
      const expected = join(modules, "semctx", file);
      assert.equal(realpathSync(join(modules, ".bin", tool)), expected, "wrong npm bin owner: " + tool);
      assert.deepEqual(bounded(expected, 4096), bounded(join(selector, file), 4096));
    }
    assert.deepEqual(bounded(join(modules, "semctx/launch.mjs"), 64 * 1024), bounded(join(selector, "launch.mjs"), 64 * 1024));
  }
  async function verifyPayload() {
    assert.deepEqual(readdirSync(modules).filter(file => !file.startsWith(".")).sort(), ["semctx", name]);
    assert.equal(realpathSync(payload), payload);
    assert.deepEqual(readdirSync(payload).sort(), [...members.filter(file => !file.startsWith("libexec/")), "libexec", "package.json"].sort());
    verifyDarwinV8ProductAssets(payload, build.v8, source);
    for (const [member, file] of projectedFiles) {
      const relative = member.slice("package/".length);
      const installed = bounded(join(payload, relative), file.size);
      assert.deepEqual(new Uint8Array(installed), new Uint8Array(await file.arrayBuffer()), "Darwin installed member differs: " + relative);
      if (relative === "semctx" || relative === "semctx-mcp") {
        assert.equal(digest(installed), build.artifactSha256);
        assert.equal(lstatSync(join(payload, relative)).mode & 0o777, executableModes[member], relative + " installed mode differs");
      }
    }
    aliases();
  }
  const install = [npm, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund"];
  success(run(install, consumer));
  await verifyPayload();
  const cli = join(modules, ".bin/semctx");
  const mcp = join(modules, ".bin/semctx-mcp");
  assert.equal(success(run([cli, "--version"], scratch, runtimeEnv)).trim(), version);
  const rpc = [
    {jsonrpc: "2.0", id: 1, method: "initialize", params: {protocolVersion: "2025-11-25", capabilities: {},
      clientInfo: {name: "darwin-v8-selector-witness", version: "1"}}},
    {jsonrpc: "2.0", method: "notifications/initialized"},
    {jsonrpc: "2.0", id: 2, method: "tools/list", params: {}},
  ].map(request => JSON.stringify(request)).join("\n") + "\n";
  const inventory = success(run([mcp], scratch, runtimeEnv, rpc));
  assert.equal(inventory, success(run([join(payload, "semctx-mcp")], scratch, runtimeEnv, rpc)));
  z.object({id: z.literal(2), result: z.object({tools: z.array(z.unknown()).length(39)})}).parse(JSON.parse(inventory.trimEnd().split("\n")[1] ?? ""));

  const observed = join(scratch, "record");
  mkdirSync(observed);
  success(run([python, "-B", join(source, "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/record-cli-witness.py"),
    payload, resolve(fixture), resolve(reference), observed, "--closed-auto", "claimless", "--darwin-suspended",
    "--installed-cli-alias", cli, "--selector-node", node], dirname(source)));
  await verifyPayload();
  const replay = z.object({
    selectorNpmAliasExercised: z.literal(true), selectedProof: z.literal("claimless"),
    ordinaryClosedV8RecordMatchesBun: z.literal(true), fixtureRestored: z.literal(true),
  }).passthrough().parse(JSON.parse(bounded(join(observed, "receipt.json"), 64 * 1024).toString()));
  success(run([...install, "--omit=optional"], consumer));
  aliases();
  assert(!lstatSync(payload, {throwIfNoEntry: false}));
  for (const command of [cli, mcp]) {
    const refused = run([command, "--version"], scratch, runtimeEnv);
    assert.equal(refused.exitCode, 1);
    assert.equal(refused.stdout.length, 0);
    assert.match(refused.stderr.toString(), /required platform package .* is absent/u);
  }
  assert.equal(readFileSync(join(consumer, "package-lock.json"), "utf8"), consumerLock);
  assert.equal(digest(bounded(projectedPath, projected.length)), projectedSha256);
  assert.equal(digest(bounded(join(prior, leafName), leaf.length)), leafSha256);
  assert.equal(digest(bounded(join(prior, "product.json"), 64 * 1024)), receiptSha);
  assert.equal(digest(bounded(join(prior, "package-lock.json"), 64 * 1024)), npmLockSha256);
  assert.deepEqual(productSource(source), actualSource);
  console.log(JSON.stringify({profile: "private-darwin-arm64-v8-selector-witness", head, sourceTree: build.v8.sourceTree,
    leafSha256, projectedSha256, projectedIntegrity, receiptSha, selectorIntegrity, lockSha256: digest(Buffer.from(consumerLock)), replay, mcpTools: 39}));
} finally {
  rmSync(scratch, {recursive: true, force: true});
}
