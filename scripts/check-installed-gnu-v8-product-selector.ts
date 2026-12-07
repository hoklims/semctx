import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { selectorName } from "./build-native-preview-selector";
import { hybridFiles } from "./hybrid-product-archive";
import { gnu217ProductSource, gnu217ProductReceiptSchema, gnu217X64V8ProductReceiptSchema, gnuX64V8Readme, verifyGnuV8Assets } from "./native-product-preview";
import { projectV8SelectorLeaf } from "./project-v8-selector-leaf";
import { MCP_CONFIG_NAME } from "./semctx-mcp-config.mjs";

const [input, checkout, head, producerReceipt, producerSha, fixturePath, referencePath, python, ...extra] = process.argv.slice(2);
const arm64Zod = extra.length === 1 && extra[0] === "--gnu-arm64-zod";
const arch = arm64Zod ? "arm64" : "x64";
assert(input && checkout && head && producerReceipt && producerSha && fixturePath && referencePath && python
  && isAbsolute(python) && /^[a-f0-9]{64}$/u.test(producerSha) && (!extra.length || arm64Zod));
assert(process.platform === "linux" && process.arch === arch && Bun.version === "1.4.3");
assert.deepEqual(readdirSync("/sys/class/net").sort(), ["lo"], "expected network-none qualification");
const npm = Bun.which("npm"), node = Bun.which("node"), git = Bun.which("git");
assert(npm && node && git);
const source = realpathSync(checkout), prior = realpathSync(input);
const fixture = realpathSync(fixturePath), reference = realpathSync(referencePath);
const name = "semctx-native-preview-linux-" + arch, coordinate = "node_modules/" + name;
const digest = (data: Uint8Array, algorithm = "sha256", format: "hex" | "base64" = "hex") =>
  createHash(algorithm).update(data).digest(format);
function bounded(path: string, maximum: number) {
  const stat = lstatSync(path);
  assert(stat.isFile() && realpathSync(path) === path && stat.size <= maximum, "unexpected file: " + path);
  const bytes = readFileSync(path);
  assert.equal(bytes.length, stat.size);
  return bytes;
}
const fileSha = z.string().regex(/^[a-f0-9]{64}$/u);
const packedEntry = z.object({version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+$/u), resolved: z.string(),
  integrity: z.string().regex(/^sha512-[A-Za-z0-9+/]{86}==$/u)});
const producer = bounded(realpathSync(producerReceipt), 64 * 1024);
assert.equal(digest(producer), producerSha);
const handoff = z.object({profile: z.literal("cargo-release-locked-full-product-gnu217"),
  product: arm64Zod ? gnu217ProductReceiptSchema : gnu217X64V8ProductReceiptSchema, files: z.record(fileSha)}).strict().parse(JSON.parse(producer.toString()));
const build = handoff.product;
assert(build.v8 && build.target === (arm64Zod ? "aarch64-unknown-linux-gnu" : "x86_64-unknown-linux-gnu"));
const v8 = build.v8;
const expectedSource = gnu217ProductSource(source, head);
for (const key of ["head", "tree", "producerLibc", "cargoLockSha256", "bunLockSha256"] as const) {
  assert.equal(build[key], expectedSource[key], key);
}
const expectedFixture = "fixtures" in v8 ? v8.fixtures["ts-extras"] : v8;
assert(expectedFixture, "required measured GNU V8 reference");
if (arm64Zod) {
  assert.equal(expectedFixture.fixtureHead, "bc85638ef017bd7561b2b6332c54492cace2d69e");
  assert.equal(expectedFixture.fixtureTree, "cc36f7adb538b06b1eea12deccc77ed7eddeace6");
}
for (const [member, entry] of Object.entries(expectedFixture.bunReference)) {
  const bytes = bounded(join(reference, member), entry.size);
  assert.equal(bytes.length, entry.size, member);
  assert.equal(digest(bytes), entry.sha256, member);
}
const baselineLock = bounded(join(prior, "package-lock.json"), 64 * 1024);
const lock = z.object({lockfileVersion: z.literal(3), packages: z.record(z.unknown())}).parse(JSON.parse(baselineLock.toString()));
assert.deepEqual(Object.keys(lock.packages).sort(), ["", coordinate]);
const platformLock = packedEntry.parse(lock.packages[coordinate]);
const {version} = platformLock;
const leafName = `${name}-${version}.tgz`;
assert.equal(platformLock.resolved, "file:" + leafName);
const leaf = bounded(join(prior, leafName), 64 * 1024 * 1024);
assert.equal("sha512-" + digest(leaf, "sha512", "base64"), platformLock.integrity);
const files = await hybridFiles(leaf);
const nativeBin = {semctx: "semctx", "semctx-mcp": "semctx-mcp"};
const members = [...Object.values(nativeBin), MCP_CONFIG_NAME, "LICENSE", "NOTICE", ...(arm64Zod ? [] : ["README.md"]), ...Object.keys(v8.runtime)];
assert.deepEqual([...files.keys()].sort(), [...members, "package.json"].map(file => "package/" + file).sort());
const manifestFields = z.object({name: z.literal(name), version: z.literal(version), private: z.literal(true),
  description: z.literal("Local Semctx native preview"), license: z.literal("Apache-2.0"), os: z.tuple([z.literal("linux")]),
  cpu: z.tuple([z.literal(arch)]), libc: z.literal("glibc"), files: z.array(z.string()), bin: z.record(z.string())});
const leafManifestSchema = arm64Zod
  ? manifestFields.extend({semctxGnu217ProductPreview: gnu217ProductReceiptSchema})
  : manifestFields.extend({semctxGnu217X64V8ProductPreview: gnu217X64V8ProductReceiptSchema});
const leafManifest = leafManifestSchema.strict().parse(JSON.parse(await files.get("package/package.json")!.text()));
assert.deepEqual(leafManifest.bin, nativeBin);
assert.deepEqual([...leafManifest.files].sort(), [...members].sort());
assert.deepEqual("semctxGnu217ProductPreview" in leafManifest
  ? leafManifest.semctxGnu217ProductPreview : leafManifest.semctxGnu217X64V8ProductPreview, build);
const baselinePayload = join(prior, coordinate);
assert.equal(realpathSync(baselinePayload), baselinePayload);
await verifyGnuV8Assets(baselinePayload, v8);
for (const member of members) {
  const file = files.get("package/" + member)!;
  const bytes = bounded(join(baselinePayload, member), file.size);
  assert.equal(digest(bytes), handoff.files[member], member);
  assert.equal(digest(await file.bytes()), handoff.files[member], member);
}
if (!arm64Zod) assert.equal(await files.get("package/README.md")!.text(), gnuX64V8Readme);
const baselineModes = Object.fromEntries(members.map(member =>
  ["package/" + member, lstatSync(join(baselinePayload, member)).mode & 0o777]));
const executableModes = Object.fromEntries(Object.values(nativeBin).map(member => {
  const path = "package/" + member;
  const mode = baselineModes[path]!;
  assert(mode & 0o100, "baseline executable mode missing: " + member);
  return [path, mode];
}));

const scratch = mkdtempSync(join(realpathSync(tmpdir()), "semctx-gnu-x64-v8-selector-"));
try {
  const tools = join(scratch, "tools"), selector = join(scratch, "selector"), consumer = join(scratch, "consumer");
  const home = join(scratch, "home"), evidence = join(scratch, "evidence"), oracleTools = join(scratch, "oracle-tools");
  for (const dir of [tools, selector, consumer, home, evidence, oracleTools]) mkdirSync(dir);
  symlinkSync(git, join(tools, "git"));
  symlinkSync(git, join(oracleTools, "git"));
  symlinkSync(process.execPath, join(oracleTools, "bun"));
  const runtimeEnv = {HOME: home, PATH: tools, LC_ALL: "C", TZ: "UTC", GIT_OPTIONAL_LOCKS: "0", GIT_CONFIG_NOSYSTEM: "1"};
  for (const command of ["bun", "node", "semctx"]) assert.equal(Bun.which(command, {PATH: tools}), null);
  const installEnv = {...runtimeEnv, PATH: [tools, ...new Set([dirname(npm), dirname(node)]), "/usr/bin", "/bin"].join(":"),
    npm_config_cache: join(scratch, "npm-cache"), npm_config_userconfig: join(scratch, "user.npmrc"),
    npm_config_globalconfig: join(scratch, "global.npmrc")};
  for (const path of [installEnv.npm_config_userconfig, installEnv.npm_config_globalconfig]) writeFileSync(path, "");
  function run(argv: string[], cwd: string, env = runtimeEnv, stdin?: string) {
    const result = Bun.spawnSync(argv, {cwd, env, stdin: stdin === undefined ? "ignore" : Buffer.from(stdin), stdout: "pipe", stderr: "pipe", timeout: 240_000});
    return {code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString()};
  }
  function success(result: ReturnType<typeof run>) {
    assert.equal(result.code, 0, result.stderr);
    return result.stdout.trim();
  }
  assert.equal(success(run([npm, "--version"], scratch, installEnv)), "10.9.0");
  assert.equal(success(run([node, "--version"], scratch)), "v22.12.0");
  assert.equal(success(run([git, "rev-parse", "HEAD", "HEAD^{tree}"], fixture)), [expectedFixture.fixtureHead, expectedFixture.fixtureTree].join("\n"));
  const config = bounded(join(fixture, ".semctx/config.json"), expectedFixture.fixtureConfig.size);
  assert.equal(digest(config), expectedFixture.fixtureConfig.sha256);
  const projectedPath = join(consumer, leafName);
  const {projected, projectedFiles, projectedSha256, projectedIntegrity} = await projectV8SelectorLeaf({
    leaf, files, leafManifest, executableModes, projectedPath, python, scratch, runtimeEnv,
  });
  const bins = {semctx: "cli.mjs", "semctx-mcp": "mcp.mjs"};
  const optionalDependencies = {[name]: version};
  const selectorManifest = {name: selectorName, version, private: true, license: leafManifest.license, bin: bins,
    files: ["launch.mjs", ...Object.values(bins)], optionalDependencies};
  const launcher = bounded(join(import.meta.dir, "native-preview-selector.mjs"), 64 * 1024);
  writeFileSync(join(selector, "launch.mjs"), launcher);
  for (const [tool, file] of Object.entries(bins)) {
    writeFileSync(join(selector, file), `#!/usr/bin/env node\nimport { launch } from "./launch.mjs";\nlaunch(${JSON.stringify(tool)});\n`, {mode: 0o755});
  }
  writeFileSync(join(selector, "package.json"), JSON.stringify(selectorManifest));
  success(run([npm, "pack", "--offline", "--ignore-scripts", "--pack-destination", consumer, selector], scratch, installEnv));
  const filename = `${selectorName}-${version}.tgz`;
  const selectorIntegrity = "sha512-" + digest(bounded(join(consumer, filename), 1024 * 1024), "sha512", "base64");
  const root = {name: "private-gnu-x64-v8-selector-witness", version: "0.0.0", private: true, dependencies: {[selectorName]: "file:" + filename}};
  const consumerLock = JSON.stringify({name: root.name, version: root.version, lockfileVersion: 3, requires: true, packages: {
    "": root, ["node_modules/" + selectorName]: {version, resolved: "file:" + filename, integrity: selectorIntegrity, bin: bins, optionalDependencies},
    [coordinate]: {...platformLock, integrity: projectedIntegrity, optional: true, os: leafManifest.os, cpu: leafManifest.cpu, libc: leafManifest.libc},
  }}) + "\n";
  writeFileSync(join(consumer, "package.json"), JSON.stringify(root) + "\n");
  writeFileSync(join(consumer, "package-lock.json"), consumerLock);
  const modules = join(consumer, "node_modules"), payload = join(consumer, coordinate), installedSelector = join(modules, selectorName);
  const aliases = Object.entries(bins).map(([tool, file]) => [join(modules, ".bin", tool), file] as const);
  function verifyAliases() {
    for (const [alias, file] of aliases) {
      assert(lstatSync(alias).isSymbolicLink());
      const target = join(installedSelector, file);
      assert.equal(realpathSync(alias), target);
      assert.deepEqual(bounded(target, 4096), bounded(join(selector, file), 4096));
    }
    assert.deepEqual(bounded(join(installedSelector, "launch.mjs"), 64 * 1024), launcher);
  }
  async function verifyPayload() {
    verifyAliases();
    assert.deepEqual(readdirSync(modules).filter(member => !member.startsWith(".")).sort(), [selectorName, name].sort());
    assert.deepEqual(readdirSync(payload).sort(), [...members.filter(file => !file.startsWith("libexec/")), "libexec", "package.json"].sort());
    await verifyGnuV8Assets(payload, v8);
    for (const [member, file] of projectedFiles) {
      const path = join(payload, member.slice("package/".length));
      assert.equal(digest(bounded(path, file.size)), digest(await file.bytes()), member);
      if (baselineModes[member] !== undefined) assert.equal(lstatSync(path).mode & 0o777, baselineModes[member], member);
    }
  }
  const install = [npm, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund"];
  success(run(install, consumer, installEnv));
  await verifyPayload();
  const cli = join(modules, ".bin/semctx"), mcp = join(modules, ".bin/semctx-mcp");
  const directVersion = run([join(payload, "semctx"), "--version"], scratch);
  assert.equal(success(directVersion), version);
  assert.deepEqual(run([node, cli, "--version"], scratch), directVersion);
  const rpc = [
    {jsonrpc: "2.0", id: 1, method: "initialize", params: {protocolVersion: "2025-11-25", capabilities: {},
      clientInfo: {name: "gnu-x64-v8-selector-witness", version: "1"}}},
    {jsonrpc: "2.0", method: "notifications/initialized"},
    {jsonrpc: "2.0", id: 2, method: "tools/list", params: {}},
  ].map(request => JSON.stringify(request)).join("\n") + "\n";
  const inventory = run([node, mcp], scratch, runtimeEnv, rpc);
  assert.deepEqual(inventory, run([join(payload, "semctx-mcp")], scratch, runtimeEnv, rpc));
  const response = z.object({id: z.literal(2), result: z.object({tools: z.array(z.object({name:z.string()})).length(39)})})
    .parse(JSON.parse(success(inventory).split("\n")[1] ?? ""));
  assert.equal(new Set(response.result.tools.map(tool => tool.name)).size, 39);
  const ordinary = "tsExtrasRecordMode" in v8 && v8.tsExtrasRecordMode === "ordinary";
  const workspace = join(fixture, ".semctx");
  const witnessFlags = arm64Zod ? ["--dependency-free"] : [
    "--flat-dependency", "--flat-test-coverage", "--flat-test-ts-extras",
    "--linux-x64-flat-verdict", "direct-types", "--recorded-linux-flat-reader",
    ...(ordinary ? ["--flat-test-ordinary"] : []),
  ];
  if (arm64Zod) assert.deepEqual(readdirSync(workspace), ["config.json"]);
  success(run([python, "-B", join(source, "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/record-cli-witness.py"),
    payload, fixture, reference, evidence, ...witnessFlags, "--installed-cli-alias", cli, "--selector-node", node,
  ], scratch, {...runtimeEnv, PATH: oracleTools}));
  const replay = z.object({selectorNpmAliasExercised: z.literal(true), fixtureRestored: z.literal(true),
  }).passthrough().parse(JSON.parse(bounded(join(evidence, "receipt.json"), 64 * 1024).toString()));
  if (arm64Zod) {
    z.object({ordinaryRecordMatchesBun: z.literal(true), existingIndexPreserved: z.literal(true),
      missingClaimProofRefusedBeforeWrite: z.literal(true), alteredClaimProofRefusedBeforeWrite: z.literal(true)}).parse(replay);
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.deepEqual(bounded(join(workspace, "config.json"), config.length), config);
  } else {
    z.object({fullTsExtrasRecordMatchesBun: z.literal(true), fullRecordedStatusMatchesBun: z.literal(true),
      fullRecordedIndexHealthMatchesBun: z.literal(true)}).parse(replay);
  }
  if (ordinary) {
    z.object({ordinaryTsExtrasRecordMatchesBun: z.literal(true), ordinaryTsExtrasTextRecordMatchesBun: z.literal(true),
      linuxX64OrdinarySelectedAssetsRequiredBeforeWrite: z.literal(true)}).parse(replay);
  } else if (!arm64Zod) {
    z.object({ordinaryTsExtrasScopeRefusalPreserved: z.literal(true)}).parse(replay);
  }
  await verifyPayload();
  success(run([...install, "--omit=optional"], consumer, installEnv));
  verifyAliases();
  assert(!lstatSync(payload, {throwIfNoEntry: false}));
  for (const [alias] of aliases) {
    const result = run([node, alias, "--version"], scratch);
    assert.equal(result.code, 1);
    assert.equal(result.stdout, "");
    assert.match(result.stderr, /required platform package .* is absent/u);
  }
  assert.deepEqual(readFileSync(join(consumer, "package-lock.json")), Buffer.from(consumerLock));
  assert.equal(digest(bounded(projectedPath, projected.length)), projectedSha256);
  assert.equal(digest(bounded(join(prior, leafName), leaf.length)), digest(leaf));
  assert.equal(digest(bounded(join(prior, "package-lock.json"), 64 * 1024)), digest(baselineLock));
  assert.deepEqual(gnu217ProductSource(source, head), expectedSource);
  console.log(JSON.stringify({profile:arm64Zod ? "private-gnu-arm64-v8-zod-selector" : "private-gnu-x64-v8-ts-extras-selector", head, sourceTree: build.tree,
    leafSha256: digest(leaf), producerSha, projectedSha256, projectedIntegrity, selectorIntegrity, mcpTools: 39,
    ...(arm64Zod ? {} : {tsExtrasRecordMode: ordinary ? "ordinary" : "explicit"}), replay}));
} finally {
  rmSync(scratch, {recursive: true, force: true});
}
