import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { closeSync, constants, copyFileSync, fstatSync, lstatSync, openSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { hybridFiles, monoLimit } from "./hybrid-product-archive";
import { nativePreviewPlatforms } from "./native-preview-selector.mjs";
import { darwinV8ProductReceiptSchema, gnu217ProductReceiptSchema, productReceiptSchema, windowsV8ProductReceiptSchema } from "./native-product-preview";
import { evaluateCliSmokeReport, installedMcpHandshake } from "./prove-stable-delivery";
import { inspectWindowsNpmArchive } from "./windows-global-npm-archive";
import { nativePreviewTarget } from "./semctx-mcp-config.mjs";

const args = process.argv.slice(2);
const hybrid = args[0] === "--product-hybrid-rehearsal";
const shadow = args[0] === "--release-shadow";
const product = hybrid || shadow || args[0] === "--product-rehearsal";
const rehearsal = args[0] === "--public-rehearsal";
const positionals = args.slice(rehearsal || product ? 1 : 0);
const [directory, head, lockSha256, archiveSha256, platform, npmCli, ...extra] = shadow
  ? [...positionals.slice(0, 2), undefined, positionals[3], ...positionals.slice(5)]
  : product ? [...positionals.slice(0, 2), undefined, ...positionals.slice(2)] : positionals;
const shadowVersion = shadow ? z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$/u).parse(positionals[2]) : undefined;
const shadowReceiptSha256 = shadow ? z.string().regex(/^[a-f0-9]{64}$/u).parse(positionals[4]) : undefined;
const windows = process.platform === "win32";
assert(directory && head && /^[a-f0-9]{40}$/u.test(head) && (product || lockSha256)
  && archiveSha256 && /^[a-f0-9]{64}$/u.test(archiveSha256) && extra.length === 0);
assert(windows ? npmCli && isAbsolute(npmCli) : npmCli === undefined, "expected the pinned npm JavaScript entry on Windows");
assert(platform && nativePreviewPlatforms.includes(platform) && platform === process.platform + "-" + process.arch);
assert.equal(Bun.version, "1.4.3");
const npm = windows ? npmCli : Bun.which("npm");
const node = Bun.which("node");
const git = Bun.which("git");
const cmd = windows && process.env["SystemRoot"] ? join(process.env["SystemRoot"], "System32", "cmd.exe") : undefined;
assert(node && git && npm);
if (windows) assert(cmd && lstatSync(cmd).isFile());
const npmCommand = windows ? [node, npm] : [npm];
const input = resolve(directory);
const hex = z.string().regex(/^[0-9a-f]{64}$/u);
const archiveIntegrity = z.string().regex(/^sha512-[A-Za-z0-9+/]{86}==$/u);
const archiveSchema = z.object({
  payloadHead: z.literal(head), archiveSha256: hex, launcherSha256: hex, licenseSha256: hex, noticeSha256: hex,
  integrity: archiveIntegrity,
  payloads: z.array(z.object({ host: z.string(), path: z.string(), sha256: hex, platformArchiveIntegrity: z.string() }).strict()),
});
const receiptFilename = hybrid ? "hybrid-product-receipt.json" : product ? "product-receipt.json" : "receipt.json";
const receiptPath = join(input, receiptFilename);
assert(lstatSync(receiptPath).isFile());
if (shadow) assert(lstatSync(receiptPath).size <= 64 * 1024, "producer receipt exceeds the shadow size limit");
const rawReceiptBytes = readFileSync(receiptPath);
if (shadow) assert.equal(createHash("sha256").update(rawReceiptBytes).digest("hex"), shadowReceiptSha256, "shadow producer receipt digest differs");
const rawReceipt: unknown = JSON.parse(rawReceiptBytes.toString("utf8"));
const installedInput = z.object({ host: z.enum(["darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64"]),
  npmLockSha256: hex, npmIntegrity: archiveIntegrity, noticePath: z.string(), noticeSha256: hex }).passthrough();
const inputSchema = z.array(installedInput);
const receipt = hybrid
  ? archiveSchema.extend({ hybridProductInputs: inputSchema }).strict().parse(rawReceipt)
  : product
    ? archiveSchema.extend({ productInputs: inputSchema }).strict().parse(rawReceipt)
    : archiveSchema.extend({ selectorLockSha256: z.literal(lockSha256) }).strict().parse(rawReceipt);
const productInputs = "hybridProductInputs" in receipt ? receipt.hybridProductInputs
  : "productInputs" in receipt ? receipt.productInputs : undefined;
const source = resolve(import.meta.dir, "..");
const gitEnvironment = shadow ? Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !name.toUpperCase().startsWith("GIT_"))) : process.env;
const fromGit = (args: string[]): Buffer => {
  const observation = Bun.spawnSync([git, "--no-replace-objects", ...args], { cwd: source, env: gitEnvironment, stdout: "pipe", stderr: "pipe" });
  assert.equal(observation.exitCode, 0, observation.stderr.toString());
  return observation.stdout;
};
const productSource: unknown = product ? JSON.parse(fromGit(["show", `${head}:apps/cli/package.json`]).toString()) : undefined;
const expectedProductVersion = product ? z.object({name: z.literal("semctx"), version: z.string()}).parse(productSource).version : undefined;
if (shadow) {
  assert.equal(fromGit(["rev-parse", "--verify", "HEAD"]).toString().trim(), head, "shadow checkout HEAD differs");
  assert.equal(expectedProductVersion, shadowVersion, "shadow release version differs from the checkout");
}
const targetToolCount = product ? 39 : 26;
const measuredRuntime = new Map<string, Readonly<{size: number; sha256: string}>>();
const targets = { "darwin-arm64": "aarch64-apple-darwin", "darwin-x64": "x86_64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-gnu", "linux-x64": "x86_64-unknown-linux-gnu", "win32-x64": "x86_64-pc-windows-msvc" };
if (productInputs) {
  assert.deepEqual(productInputs.map(({ host }) => host).sort(), [...nativePreviewPlatforms].sort());
  for (const productInput of productInputs) {
    const { host: inputHost, npmLockSha256: _lock, npmIntegrity: _integrity, noticePath: _notice, noticeSha256: _noticeSha, ...buildReceipt } = productInput;
    const checked = hybrid && inputHost === "darwin-arm64" ? darwinV8ProductReceiptSchema.parse(buildReceipt)
      : hybrid && inputHost === "win32-x64" ? windowsV8ProductReceiptSchema.parse(buildReceipt)
        : "producerLibc" in buildReceipt ? gnu217ProductReceiptSchema.parse(buildReceipt) : productReceiptSchema.parse(buildReceipt);
    if (shadow) assert.equal(checked.v8, undefined, "shadow npm release rehearsal expects a flat product");
    if (hybrid || shadow) {
      assert.equal(checked.target, targets[inputHost]);
      assert.equal(checked.cargoLockSha256,
        createHash("sha256").update(fromGit(["show", `${head}:rust/app/Cargo.lock`])).digest("hex"));
      if (checked.v8) {
        assert(["darwin-arm64", "win32-x64", "linux-arm64"].includes(inputHost));
        assert.equal(checked.v8.sourceTree, fromGit(["rev-parse", `${head}^{tree}`]).toString().trim());
        for (const [member, measurement] of Object.entries(checked.v8.runtime)) {
          measuredRuntime.set(`dist/native/${inputHost}/${member}`, measurement);
        }
      }
    }
    if ("producerLibc" in checked && checked.producerLibc !== undefined) {
      assert.equal(inputHost, "linux-arm64");
      assert.equal(checked.target, "aarch64-unknown-linux-gnu");
      assert.equal(checked.tree, fromGit(["rev-parse", `${head}^{tree}`]).toString().trim());
      for (const [path, digest] of [["bun.lock", checked.bunLockSha256], ["rust/app/Cargo.lock", checked.cargoLockSha256]] as const) {
        assert.equal(createHash("sha256").update(fromGit(["show", `${head}:${path}`])).digest("hex"), digest);
      }
    }
    const payload = receipt.payloads.find(row => row.host === productInput.host);
    assert(payload);
    assert.equal(checked.head, head);
    const executable = productInput.host === "win32-x64" ? "semctx.exe" : "semctx";
    assert.equal(payload.path, `dist/native/${productInput.host}/${executable}`);
    assert.equal(payload.sha256, checked.artifactSha256);
    assert.equal(payload.platformArchiveIntegrity, productInput.npmIntegrity);
    assert.equal(productInput.noticePath, `dist/native/${productInput.host}/NOTICE`);
    if (productInput.host === platform) assert.equal(checked.target, nativePreviewTarget);
  }
}
assert.equal(receipt.archiveSha256, archiveSha256);
assert.deepEqual(receipt.payloads.map(({ host }) => host).sort(), [...nativePreviewPlatforms].sort());
const packages = readdirSync(input).filter(name => /^semctx-[0-9][A-Za-z0-9.+-]*\.tgz$/u.test(name));
assert.equal(packages.length, 1);
const [filename] = packages;
assert(filename);
if (shadow) assert.equal(filename, `semctx-${shadowVersion}.tgz`, "shadow npm archive filename differs");
assert.deepEqual(readdirSync(input).sort(), [receiptFilename, filename].sort());
const archive = join(input, filename);
assert(lstatSync(archive).isFile());
if (hybrid || shadow) assert(lstatSync(archive).size <= monoLimit, "private product compressed archive exceeds its size limit");
function observeShadowArchive() {
  assert(constants.O_NOFOLLOW, "shadow archive requires no-follow file opens");
  const descriptor = openSync(archive, constants.O_RDONLY | constants.O_NOFOLLOW);
  try {
    const stat = fstatSync(descriptor, {bigint: true});
    assert(stat.isFile() && stat.size <= BigInt(monoLimit), "invalid ordinary shadow archive");
    const bytes = readFileSync(descriptor);
    const identity = ({dev, ino, size, mtimeNs, ctimeNs}: typeof stat) => ({dev, ino, size, mtimeNs, ctimeNs});
    assert.equal(BigInt(bytes.length), stat.size, "shadow archive length changed during read");
    assert.deepEqual(identity(fstatSync(descriptor, {bigint: true})), identity(stat), "shadow archive changed during read");
    return {bytes, identity: identity(stat)};
  } finally {
    closeSync(descriptor);
  }
}
const shadowArchive = shadow && !windows ? observeShadowArchive() : undefined;
const bytes = shadow && windows ? await inspectWindowsNpmArchive(archive, archiveSha256, monoLimit)
  : shadowArchive?.bytes ?? readFileSync(archive);
const sha256 = (value: Buffer) => createHash("sha256").update(value).digest("hex");
assert.equal(sha256(bytes), archiveSha256, "embedded package archive SHA-256");
assert.equal("sha512-" + createHash("sha512").update(bytes).digest("base64"), receipt.integrity);

const hybridMembers = new Map([
  ...receipt.payloads.map(entry => [entry.path, {sha256: entry.sha256}] as const),
  ...(productInputs ?? []).map(entry => [entry.noticePath, {sha256: entry.noticeSha256}] as const),
  ...measuredRuntime,
]);
const archivedMembers = new Map<string, {size: number; sha256: string}>();
if (hybrid || shadow) {
  const members = await hybridFiles(bytes);
  const rootFiles = ["package.json", "README.md", "LICENSE", "NOTICE", "dist/index.js", "dist/mcp.js", "dist/launch.mjs"];
  assert.deepEqual([...members.keys()].sort(), [...rootFiles, ...hybridMembers.keys()]
    .map(path => "package/" + path).sort(), "hybrid archive inventory differs");
  if (shadow) {
    const packageJson = members.get("package/package.json");
    assert(packageJson && productSource && typeof productSource === "object");
    const manifest = z.object({name: z.literal("semctx"), private: z.literal(true), version: z.literal(shadowVersion),
      gitHead: z.literal(head), type: z.literal("module"),
      bin: z.object({semctx: z.literal("./dist/index.js"), "semctx-mcp": z.literal("./dist/mcp.js")}).strict(),
      engines: z.object({node: z.literal(">=22.12.0")}).strict(),
      files: z.tuple([z.literal("dist"), z.literal("LICENSE"), z.literal("NOTICE"), z.literal("README.md")]),
      exports: z.undefined(), dependencies: z.undefined(), optionalDependencies: z.undefined(),
      scripts: z.undefined()}).passthrough().parse(await packageJson.json());
    for (const name of ["license", "description", "author", "repository", "bugs", "homepage", "keywords"] as const) {
      assert.deepEqual(manifest[name], Reflect.get(productSource, name), "shadow manifest differs: " + name);
    }
    for (const [path, expected] of [["LICENSE", receipt.licenseSha256], ["NOTICE", receipt.noticeSha256]] as const) {
      const file = members.get("package/" + path);
      assert(file);
      const content = Buffer.from(await file.arrayBuffer());
      assert.equal(sha256(content), expected);
      assert.deepEqual(content, fromGit(["show", `${head}:${path}`]));
    }
  }
  for (const [memberPath, member] of members) {
    const path = memberPath.slice("package/".length);
    const measurement = hybridMembers.get(path);
    if (measurement && "size" in measurement) assert.equal(member.size, measurement.size, path);
    const digest = sha256(Buffer.from(await member.arrayBuffer()));
    if (measurement) assert.equal(digest, measurement.sha256, path);
    archivedMembers.set(path, {size: member.size, sha256: digest});
  }
}

function verifyHybridRuntime(installed: string): void {
  if (!hybrid && !shadow) return;
  const observed = new Set<string>();
  function visit(path: string) {
    const absolute = join(installed, path);
    const facts = lstatSync(absolute);
    if (facts.isDirectory()) {
      if (path) {
        assert([...archivedMembers.keys()].some(member => member.startsWith(path + "/")),
          "unexpected installed hybrid directory: " + path);
      }
      for (const name of readdirSync(absolute)) visit(path ? path + "/" + name : name);
      return;
    }
    const measurement = archivedMembers.get(path);
    assert(facts.isFile() && measurement, "unexpected installed hybrid member: " + path);
    assert.equal(facts.size, measurement.size, path);
    assert.equal(sha256(readFileSync(absolute)), measurement.sha256, path);
    observed.add(path);
  }
  assert(lstatSync(installed).isDirectory(), "expected an ordinary installed hybrid package root");
  visit("");
  assert.deepEqual(observed, new Set(archivedMembers.keys()), "installed hybrid inventory differs");
}

const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-private-embedded-")));
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|NODE_PATH$|SEMCTX_|PATH$)/iu.test(key))),
  GIT_CONFIG_GLOBAL: join(root, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1",
  PATH: windows ? [dirname(git), dirname(node)].join(delimiter) : join(root, "tools"),
};
function run(command: string[], cwd: string, environment: NodeJS.ProcessEnv = env, input?: string) {
  const result = Bun.spawnSync(command, { cwd, env: environment, stdin: input === undefined ? "ignore" : Buffer.from(input), stdout: "pipe", stderr: "pipe", timeout: 60_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}
function pass(command: string[], cwd: string, environment: NodeJS.ProcessEnv = env) {
  const result = run(command, cwd, environment);
  assert.equal(result.code, 0, JSON.stringify({ command, result }));
  return result.out;
}
try {
  assert.equal(pass([node, "--version"], root, process.env).trim(), "v22.12.0");
  assert.equal(pass([...npmCommand, "--version"], root, process.env).trim(), "10.9.0");
  if (!windows) {
    mkdirSync(env.PATH);
    symlinkSync(git, join(env.PATH, "git"));
    symlinkSync(node, join(env.PATH, "node"));
  }
  assert.equal(Bun.which("bun", { PATH: env.PATH }), null);
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  const consumer = join(root, "npm consumer");
  mkdirSync(consumer);
  writeFileSync(join(consumer, "package.json"), '{"private":true}\n');
  if (hybrid) writeFileSync(join(consumer, filename), bytes, {flag: "wx"});
  else if (!shadow) copyFileSync(archive, join(consumer, filename));
  const install = () => {
    pass([...npmCommand, "install", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", shadow ? archive : "./" + filename], consumer,
      { ...process.env, npm_config_cache: join(root, "npm cache") });
  };
  if (shadow && windows) await inspectWindowsNpmArchive(archive, archiveSha256, monoLimit, install);
  else install();
  if (shadowArchive) {
    const observed = observeShadowArchive();
    assert.deepEqual(observed.identity, shadowArchive.identity, "shadow archive identity changed during npm install");
    assert.equal(sha256(observed.bytes), archiveSha256, "shadow archive digest changed during npm install");
  }
  if (shadow) {
    const installedLock = z.object({lockfileVersion: z.literal(3), packages: z.record(z.unknown())}).parse(
      JSON.parse(readFileSync(join(consumer, "package-lock.json"), "utf8")));
    assert.deepEqual(Object.keys(installedLock.packages).sort(), ["", "node_modules/semctx"]);
    z.object({version: z.literal(shadowVersion), integrity: z.literal(receipt.integrity)}).parse(installedLock.packages["node_modules/semctx"]);
  }
  const modules = join(consumer, "node_modules");
  assert.deepEqual(readdirSync(modules).filter(name => !name.startsWith(".")), ["semctx"]);
  const installed = join(modules, "semctx");
  verifyHybridRuntime(installed);
  const bin = (tool: string) => join(modules, ".bin", tool + (windows ? ".cmd" : ""));
  const launcher = [node, join(installed, "dist", "index.js")];
  const manifest = z.object({
    name: z.literal("semctx"), version: z.string(),
    private: z.literal(true),
    gitHead: rehearsal || product ? z.literal(head) : z.undefined(),
    bin: z.object({ semctx: z.literal("./dist/index.js"), "semctx-mcp": z.literal("./dist/mcp.js") }).strict(),
    engines: z.object({ node: z.literal(">=22.12.0") }).strict(),
    dependencies: z.undefined(), optionalDependencies: z.undefined(), scripts: z.undefined(),
  }).parse(JSON.parse(readFileSync(join(installed, "package.json"), "utf8")));
  assert.equal(filename, `semctx-${manifest.version}.tgz`);
  if (expectedProductVersion !== undefined) assert.equal(manifest.version, expectedProductVersion);
  for (const [file, digest] of [["dist/launch.mjs", receipt.launcherSha256], ["LICENSE", receipt.licenseSha256], ["NOTICE", receipt.noticeSha256]] as const) {
    assert.equal(sha256(readFileSync(join(installed, file))), digest);
  }
  for (const input of productInputs ?? []) {
    assert.equal(sha256(readFileSync(join(installed, input.noticePath))), input.noticeSha256);
  }
  const embedded = "semctx" + (windows ? ".exe" : "");
  const payload = receipt.payloads.find(row => row.host === platform);
  assert(payload);
  assert.equal(payload.path, `dist/native/${platform}/${embedded}`);
  const native = join(installed, payload.path);
  assert.equal(sha256(readFileSync(native)), payload.sha256);
  const throughAlias = (tool: string) => windows
    ? [node, join(import.meta.dir, "check-native-selector-windows-alias.mjs"), cmd!, bin(tool)]
    : [bin(tool)];
  const alias = throughAlias("semctx");
  const mcpAlias = throughAlias("semctx-mcp");
  if (!windows) assert.equal(realpathSync(bin("semctx-mcp")), join(installed, manifest.bin["semctx-mcp"]));
  const version = run([native, "--version"], root);
  assert.equal(version.code, 0);
  assert.equal(version.out.trimEnd(), manifest.version);
  assert.equal(version.err, "");
  assert.deepEqual(run([...alias, "--version"], root), version);
  assert.deepEqual(run([...mcpAlias, "--version"], root), version);
  const args = ["unsupported-embedded-preview-test"];
  const refused = run([native, ...args], root);
  assert.equal(refused.code, 2);
  assert.deepEqual(run([...launcher, ...args], root), refused);

  const fixture = join(root, "SQL repo & [é]");
  const workspace = join(fixture, ".semctx");
  mkdirSync(workspace, { recursive: true });
  const config = join(workspace, "config.json");
  copyFileSync(join(import.meta.dir, "../rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), config);
  writeFileSync(join(fixture, ".gitignore"), ".semctx/\n");
  writeFileSync(join(fixture, "schema.sql"), "CREATE TABLE account (id integer primary key);\n");
  pass([git, "init", "-q"], fixture);
  pass([git, "config", "core.autocrlf", "false"], fixture);
  pass([git, "add", ".gitignore", "schema.sql"], fixture);
  pass([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "schema"], fixture);
  const index = pass([...launcher, "index", "--record", "--json", "--root", fixture], root);
  const report = z.object({ verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS") }) }) }).parse(JSON.parse(index));
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
  const before = [config, join(workspace, "semctx.db"), join(workspace, "verification-state.json"), join(fixture, ".git", "index")];
  const privateBytes = before.map(file => readFileSync(file));
  for (const [command, code] of [["status", 0], ["index-health", 2]] as const) {
    const read = [command, "--json", "--root", fixture];
    const expected = run([native, ...read], root);
    assert.equal(expected.code, code);
    assert.equal(expected.err, "");
    assert.deepEqual(run([...launcher, ...read], root), expected);
  }
  const gitOnly = windows ? dirname(git) : join(root, "git-only");
  if (!windows) {
    mkdirSync(gitOnly);
    symlinkSync(git, join(gitOnly, "git"));
  }
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  assert.equal(Bun.which("node", { PATH: gitOnly }), null);
  const directMcp = [native, "--semctx-mcp-native-preview"];
  const mcpEnv = { ...env, PATH: gitOnly };
  const mcpMessages = (protocolVersion: string) => [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {
      protocolVersion, capabilities: {}, clientInfo: { name: "embedded-witness", version: "1" },
    } },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 2, method: "tools/list", params: {} },
    { jsonrpc: "2.0", id: 3, method: "unknown-embedded-test" },
  ].map(message => JSON.stringify(message) + "\n").join("");
  for (const protocol of ["2024-11-05", "2025-11-25"]) {
    const input = mcpMessages(protocol);
    const expected = run(directMcp, fixture, mcpEnv, input);
    assert.equal(expected.code, 0);
    assert.deepEqual(run(mcpAlias, fixture, env, input), expected);
    assert.deepEqual(run([node, join(installed, manifest.bin["semctx-mcp"])], fixture, mcpEnv, input), expected);
    const responses = z.tuple([
      z.object({ id: z.literal(1), result: z.object({ protocolVersion: z.literal(protocol) }) }),
      z.object({ id: z.literal(2), result: z.object({ tools: z.array(z.object({ name: z.string() })).length(targetToolCount) }) }),
      z.object({ id: z.literal(3), error: z.object({ code: z.literal(-32601) }) }),
    ]).parse(expected.out.trimEnd().split("\n").map((line): unknown => JSON.parse(line)));
    assert.equal(new Set(responses[1].result.tools.map(tool => tool.name)).size, targetToolCount);
  }
  const eof = run(directMcp, fixture, mcpEnv, "");
  assert.equal(eof.code, 0);
  assert.equal(eof.out, "");
  assert.deepEqual(run(mcpAlias, fixture, env, ""), eof);
  let releasePreparation: { doctor: true; mcpTools: number; controlStatusVerdict: string | null } | undefined;
  if (expectedProductVersion !== undefined) {
    const installedCli = windows ? launcher : alias;
    const installedMcp = windows ? [node, join(installed, manifest.bin["semctx-mcp"])] : mcpAlias;
    const doctor = run([...installedCli, "doctor", "--root", fixture, "--json"], root);
    assert(doctor.code === 0 || doctor.code === 1, JSON.stringify(doctor));
    assert.equal(doctor.err, "");
    const evaluated = evaluateCliSmokeReport(doctor.out, expectedProductVersion, "installed semctx doctor");
    assert(evaluated.ok, evaluated.detail);
    const handshake = await installedMcpHandshake(installedMcp, fixture, fixture, env);
    assert(handshake.ok, handshake.detail);
    assert.equal(handshake.toolCount, targetToolCount);
    releasePreparation = { doctor: true, mcpTools: handshake.toolCount, controlStatusVerdict: handshake.verdict };
  }
  assert.deepEqual(before.map(file => readFileSync(file)), privateBytes);
  assert.equal(pass([git, "--no-optional-locks", "status", "--porcelain=v1"], fixture), "");
  const held = join(root, "inactive payload");
  renameSync(dirname(native), held);
  const missing = run([...alias, "--version"], root);
  const missingMcp = run(mcpAlias, fixture, env, "");
  renameSync(held, dirname(native));
  assert.deepEqual(missing, { code: 1, out: "", err: `semctx: native preview payload for ${platform} is absent or not an ordinary directory\n` });
  assert.deepEqual(missingMcp, missing);
  assert.deepEqual(run([...alias, "--version"], root), version);
  verifyHybridRuntime(installed);
  console.log(JSON.stringify({ platform, head, lockSha256, archiveSha256, nativeSha256: payload.sha256, alias: windows ? "cmd" : "symlink",
    ...(product ? { profile: shadow ? "private-stable-npm-shadow" : hybrid ? "private-hybrid-product" : "private-product", npmLockSha256: productInputs?.find(row => row.host === platform)?.npmLockSha256 } : {}),
    ...(shadow ? { version: shadowVersion, producerReceiptSha256: shadowReceiptSha256, integrity: receipt.integrity } : {}),
    ...(releasePreparation ? { releasePreparation } : {}),
    recorded: report.verification.report.verdict, indexHealthExit: 2, mcpTools: targetToolCount, mcpEofExit: eof.code, missingPayloadExit: 1 }));
} finally {
  rmSync(root, { recursive: true, force: true });
}
