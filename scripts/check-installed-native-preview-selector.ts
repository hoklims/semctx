import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { buildNativePreviewSelector, selectorName } from "./build-native-preview-selector";
import { copyGnu217Preview } from "./native-preview-gnu217-handoff";
import { MCP_CONFIG_NAME, nativePreviewHost, nativePreviewPackageName, nativePreviewTarget } from "./semctx-mcp-config.mjs";

const plainProfile = "cargo-release-locked-native-only";
const installedReceipt = z.object({
  head: z.string().regex(/^[a-f0-9]{40}$/u),
  platform: z.enum(["darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64"]),
  profile: z.literal(plainProfile),
  version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/u),
  integrity: z.string().regex(/^sha512-[A-Za-z0-9+/]{86}==$/u),
}).strict();

function integrity(file: string) {
  return "sha512-" + createHash("sha512").update(readFileSync(file)).digest("base64");
}

function packageFilename(platform: string, version: string) {
  return `semctx-native-preview-${platform}-${version}.tgz`;
}

function verifyReceipt(directory: string, head: string, platform: string) {
  const root = resolve(directory);
  assert(lstatSync(root).isDirectory(), "expected an ordinary receipt directory");
  const receiptPath = join(root, "receipt.json");
  assert(lstatSync(receiptPath).isFile(), "expected an ordinary receipt file");
  const receipt = installedReceipt.parse(JSON.parse(readFileSync(receiptPath, "utf8")));
  assert.equal(receipt.head, head, "selector receipt source head");
  assert.equal(receipt.platform, platform, "selector receipt platform");
  const archive = join(root, packageFilename(receipt.platform, receipt.version));
  assert(lstatSync(archive).isFile(), "expected an ordinary platform archive");
  assert.equal(integrity(archive), receipt.integrity, "selector archive integrity");
}
const [mode, directory, ...args] = process.argv.slice(2);
if (mode === "--verify-receipt") {
  const [head, platform] = args;
  assert(directory && args.length === 2 && head && platform,
    "usage: --verify-receipt <receipt-directory> <expected-head> <expected-platform>");
  verifyReceipt(directory, head, platform);
  process.exit(0);
}
const shadow = mode === "--replay-stable-shadow";
const shadowHead = shadow ? args.shift() : undefined;
if (shadow) assert(shadowHead && /^[a-f0-9]{40}$/u.test(shadowHead), "expected shadow source commit");
const replay = mode === "--replay-matrix" || shadow;
const installedSelector = shadow ? "semctx" : selectorName;
const prebuilt = mode === "--retain-prebuilt-plain";
const retained = mode === "--retain-plain" || prebuilt;
const handoff = prebuilt ? args[0] : undefined;
assert(!prebuilt || (process.platform === "linux" && handoff && args.length === 1),
  "usage: --retain-prebuilt-plain <new-receipt-directory> <gnu217-handoff-directory>");
const output = retained ? directory : undefined;
const [input, option, ...extra] = retained || replay ? [directory, ...(prebuilt ? [] : args)] : [mode, directory, ...args];
const windows = process.platform === "win32";
const darwinIntel = process.platform === "darwin" && process.arch === "x64";
const expectedOption = windows ? option && isAbsolute(option)
  : darwinIntel ? option === "--darwin-x64-preview" : option === undefined;
assert(input && extra.length === 0 && expectedOption,
  "usage: bun scripts/check-installed-native-preview-selector.ts <native-preview | --retain-plain <new-receipt-directory> | --replay-matrix <lock-directory> | --replay-stable-shadow <lock-directory> <head>> [absolute-npm-cli.js on Windows | --darwin-x64-preview]");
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
const source = resolve(import.meta.dir, "..");
const packageInput = output || replay ? join(scratch, "plain") : resolve(input);
const seed = join(scratch, "seed");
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

function cleanHead() {
  assert.equal(pass([git!, "--no-optional-locks", "-c", "core.fsmonitor=false",
    "status", "--porcelain=v1", "--untracked-files=normal"], source), "",
    "plain selector witness requires a clean source checkout");
  return pass([git!, "rev-parse", "--verify", "HEAD"], source);
}

async function prepareMatrix(directory: string) {
  const targets = installedReceipt.shape.platform.options;
  const names = targets.map((target) => `semctx-native-preview-${target}`);
  const root = resolve(directory);
  assert(lstatSync(root).isDirectory(), "expected an ordinary lock directory");
  function copy(name: string) {
    const path = join(root, name);
    assert(lstatSync(path).isFile(), "expected an ordinary lock member: " + name);
    copyFileSync(path, join(seed, name), constants.COPYFILE_EXCL);
  }
  copy("package.json");
  copy("package-lock.json");
  const bin = shadow ? { semctx: "dist/index.js", "semctx-mcp": "dist/mcp.js" } as const
    : { semctx: "cli.mjs", "semctx-mcp": "mcp.mjs" } as const;
  const entry = z.object({
    version: installedReceipt.shape.version,
    resolved: z.string(),
    integrity: installedReceipt.shape.integrity,
  });
  const lock = z.object({
    lockfileVersion: z.literal(3),
    packages: z.record(z.unknown()),
  }).parse(JSON.parse(readFileSync(join(seed, "package-lock.json"), "utf8")));
  const selector = entry.extend({
    bin: z.object({ semctx: z.literal(bin.semctx), "semctx-mcp": z.literal(bin["semctx-mcp"]) }).strict(),
    optionalDependencies: z.record(z.string()),
  }).strict().parse(lock.packages[`node_modules/${installedSelector}`]);
  const rootManifest = z.object({
    name: z.literal("private-selector-matrix"), version: z.literal("0.0.0"),
    private: z.literal(true), dependencies: z.record(z.string()),
  }).strict()
    .parse(JSON.parse(readFileSync(join(seed, "package.json"), "utf8")));
  assert.deepEqual(rootManifest.dependencies, { [installedSelector]: selector.resolved });
  assert.deepEqual(lock.packages[""], rootManifest);
  assert.deepEqual(Object.keys(lock.packages).sort(), ["", ...[installedSelector, ...names].map((name) => `node_modules/${name}`)].sort());
  assert.deepEqual(selector.optionalDependencies, Object.fromEntries(names.map((name) => [name, selector.version])));
  function lockedArchive(name: string, locked: z.infer<typeof entry>) {
    const filename = `${name}-${selector.version}.tgz`;
    assert.equal(locked.version, selector.version);
    assert.equal(locked.resolved, "file:" + filename);
    if (shadow) assert(lstatSync(join(directory, filename)).size <= (name === installedSelector ? 1 : 64) * 1024 * 1024, "shadow archive exceeds its size limit");
    copy(filename);
    const archive = join(seed, filename);
    assert.equal(integrity(archive), locked.integrity, "matrix archive integrity: " + name);
    return archive;
  }
  const rootArchive = lockedArchive(installedSelector, selector);
  const rootMembers: ReadonlyMap<string, Blob> | undefined = shadow ? await new Bun.Archive(readFileSync(rootArchive)).files() : undefined;
  let shadowPlatformIntegrity: Record<string, string> | undefined;
  if (rootMembers) {
    const files = ["package.json", "launch.mjs", "LICENSE", "NOTICE", ...Object.values(bin)];
    assert.deepEqual([...rootMembers.keys()].sort(), files.map((name) => "package/" + name).sort());
    const manifest = rootMembers.get("package/package.json")!;
    const metadata = z.object({
      name: z.literal(installedSelector), version: z.literal(selector.version), private: z.literal(true),
      gitHead: z.literal(shadowHead!), bin: z.object({semctx: z.literal("./dist/index.js"), "semctx-mcp": z.literal("./dist/mcp.js")}).strict(),
      optionalDependencies: z.record(z.string()), scripts: z.never().optional(),
      semctxShadowInputs: z.record(installedReceipt.shape.integrity),
    }).parse(JSON.parse(await manifest.text()));
    shadowPlatformIntegrity = metadata.semctxShadowInputs;
    assert.deepEqual(Object.keys(shadowPlatformIntegrity).sort(), names.map((name) => "node_modules/" + name).sort());
    assert.deepEqual(metadata.optionalDependencies, selector.optionalDependencies);
    const launcher = rootMembers.get("package/launch.mjs")!;
    assert.deepEqual(new Uint8Array(await launcher.arrayBuffer()), new Uint8Array(readFileSync(join(import.meta.dir, "native-preview-selector.mjs"))));
    for (const [tool, path] of Object.entries(bin)) {
      const expected = `#!/usr/bin/env node\nimport { launch } from "../launch.mjs";\nlaunch(${JSON.stringify(tool)});\n`;
      assert.equal(await rootMembers.get("package/" + path)!.text(), expected);
    }
  }
  let reference: string | undefined;
  for (const [index, target] of targets.entries()) {
    const name = names[index]!;
    const [os, cpu] = target.split("-");
    const platform = entry.extend({
      os: z.tuple([z.literal(os)]), cpu: z.tuple([z.literal(cpu)]),
      libc: os === "linux" ? z.literal("glibc") : z.undefined(),
      optional: z.literal(true),
    }).strict().parse(lock.packages[`node_modules/${name}`]);
    if (shadowPlatformIntegrity) assert.equal(platform.integrity, shadowPlatformIntegrity[`node_modules/${name}`], "shadow platform lock differs from same-head package");
    const archive = lockedArchive(name, platform);
    if (target === nativePreviewHost) reference = archive;
  }
  assert(reference, "no matrix payload for " + nativePreviewHost);
  const files = ["package.json", executableName("semctx"), executableName("semctx-mcp"), MCP_CONFIG_NAME, "LICENSE", "NOTICE"];
  const members = await new Bun.Archive(readFileSync(reference)).files();
  assert.deepEqual([...members.keys()].sort(), files.map((name) => "package/" + name).sort());
  mkdirSync(packageInput);
  for (const file of files) {
    const member = members.get("package/" + file);
    assert(member);
    writeFileSync(join(packageInput, file), new Uint8Array(await member.arrayBuffer()));
  }
  return { bin, files, platformName: nativePreviewPackageName, version: selector.version, expectedIntegrity: undefined, rootMembers };
}

function prepareSingle() {
  if (darwinIntel) {
    const unselected = join(scratch, "unselected-intel");
    assert.throws(() => buildNativePreviewSelector(packageInput, unselected), /explicit macOS Intel/u);
    assert(!existsSync(unselected));
  }

  const incomplete = join(scratch, "incomplete");
  const failed = join(scratch, "failed");
  mkdirSync(incomplete);
  copyFileSync(join(packageInput, "package.json"), join(incomplete, "package.json"));
  assert.throws(() => buildNativePreviewSelector(incomplete, failed, options), /ENOENT/u);
  assert(!existsSync(failed));

  const occupied = join(scratch, "occupied");
  mkdirSync(occupied);
  const marker = join(occupied, "marker");
  writeFileSync(marker, "keep");
  assert.throws(() => buildNativePreviewSelector(packageInput, occupied, options), /EEXIST/u);
  assert.equal(readFileSync(marker, "utf8"), "keep");

  const { selector, platform, selectorManifest, platformManifest } = buildNativePreviewSelector(packageInput, join(scratch, "package"), options);
  const packs = join(scratch, "packs");
  mkdirSync(packs);
  const packed = receipts.parse(JSON.parse(pass([...npmCommand, "pack", "--offline", "--ignore-scripts", "--json", "--pack-destination", packs, selector, platform], scratch)));
  assert.equal(packed.length, 2);
  const packageEntries = Object.fromEntries([selectorManifest, platformManifest].map((manifest) => {
    const receipt = packed.find((pack) => pack.name === manifest.name);
    assert(receipt && receipt.version === manifest.version && receipt.filename === `${manifest.name}-${manifest.version}.tgz`);
    assert.deepEqual(receipt.files.map((file) => file.path).sort(), ["package.json", ...manifest.files].sort());
    assert.equal(receipt.integrity, integrity(join(packs, receipt.filename)));
    return [manifest.name, { version: manifest.version, resolved: "file:" + receipt.filename, integrity: receipt.integrity }];
  }));
  for (const { filename } of packed) copyFileSync(join(packs, filename), join(seed, filename));
  const lockedSelector = packageEntries[installedSelector];
  const native = packageEntries[platformManifest.name];
  assert(lockedSelector && native);
  const root = { name: "private-selector-witness", version: "0.0.0", private: true, dependencies: { [installedSelector]: lockedSelector.resolved } };
  const lock = {
    name: root.name, version: root.version, lockfileVersion: 3, requires: true,
    packages: {
      "": root,
      ["node_modules/" + selectorName]: { ...lockedSelector, bin: selectorManifest.bin, optionalDependencies: selectorManifest.optionalDependencies },
      ["node_modules/" + platformManifest.name]: {
        ...native, optional: true, os: platformManifest.os, cpu: platformManifest.cpu, libc: platformManifest.libc,
      },
    },
  };
  writeFileSync(join(seed, "package.json"), JSON.stringify(root) + "\n");
  writeFileSync(join(seed, "package-lock.json"), JSON.stringify(lock) + "\n");
  return {
    bin: selectorManifest.bin, files: [executableName("semctx"), executableName("semctx-mcp")],
    platformName: platformManifest.name, version: platformManifest.version,
    expectedIntegrity: packageEntries[platformManifest.name]?.integrity,
  };
}

try {
  const head = output ? cleanHead() : undefined;
  if (output) {
    assert(!existsSync(output), "receipt output already exists");
    assert.equal(Bun.version, "1.4.3");
    assert.equal(pass([node, "-p", "process.platform + '-' + process.arch"], source), nativePreviewHost);
    if (handoff && head) {
      copyGnu217Preview(resolve(handoff), packageInput, head);
    } else {
      const rust = pass(["rustc", "-Vv"], source).split(/\r?\n/u);
      assert(rust.includes("release: 1.95.0") && rust.includes(`host: ${nativePreviewTarget}`));
      const build = Bun.spawnSync([process.execPath, join(import.meta.dir, "build-native-preview-package.ts"), packageInput],
        { cwd: source, env: environment, stdin: "ignore", stdout: "inherit", stderr: "inherit", timeout: 1_800_000 });
      assert.equal(build.exitCode, 0, "plain native package build");
    }
  }
  mkdirSync(seed);
  const preview = replay ? await prepareMatrix(input) : prepareSingle();
  function install(consumer: string, omitOptional = false) {
    mkdirSync(consumer);
    for (const file of readdirSync(seed)) copyFileSync(join(seed, file), join(consumer, file));
    pass([...npmCommand, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", ...(omitOptional ? ["--omit=optional"] : [])], consumer);
    return join(consumer, "node_modules");
  }

  const installed = install(join(scratch, "installed"));
  const omitted = install(join(scratch, "omitted"), true);
  const payload = join(installed, preview.platformName);
  if (replay) {
    for (const [modules, packages] of [[installed, [installedSelector, preview.platformName]], [omitted, [installedSelector]]] as const) {
      assert.deepEqual(readdirSync(modules).filter((entry) => !entry.startsWith(".")).sort(), [...packages].sort());
      assert(!existsSync(join(modules, installedSelector, "node_modules")), "unexpected nested selector dependency");
    }
  }
  for (const file of preview.files) {
    assert(lstatSync(join(payload, file)).isFile());
    assert.deepEqual(readFileSync(join(payload, file)), readFileSync(join(packageInput, file)));
  }
  const shadowRootMembers: ReadonlyMap<string, Blob> | undefined = "rootMembers" in preview ? preview.rootMembers : undefined;
  if (shadowRootMembers) {
    for (const modules of [installed, omitted]) {
      const directory = join(modules, installedSelector);
      assert(lstatSync(directory).isDirectory());
      assert.deepEqual(readdirSync(directory).sort(), ["LICENSE", "NOTICE", "dist", "launch.mjs", "package.json"]);
      assert(lstatSync(join(directory, "dist")).isDirectory());
      assert.deepEqual(readdirSync(join(directory, "dist")).sort(), ["index.js", "mcp.js"]);
      for (const [name, member] of shadowRootMembers) {
        const path = join(directory, name.slice("package/".length));
        assert(lstatSync(path).isFile());
        assert.deepEqual(new Uint8Array(readFileSync(path)), new Uint8Array(await member.arrayBuffer()));
      }
    }
  }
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
  const launcher = (modules: string, tool: keyof typeof preview.bin) =>
    windows ? [node, join(modules, installedSelector, preview.bin[tool])] : [join(modules, ".bin", tool)];
  for (const [tool, entry] of Object.entries(preview.bin)) {
    if (windows) {
      assert(lstatSync(join(installed, ".bin", tool + ".cmd")).isFile());
      assert(lstatSync(join(omitted, ".bin", tool + ".cmd")).isFile());
    } else {
      assert.equal(realpathSync(join(installed, ".bin", tool)), join(installed, installedSelector, entry));
    }
    const absent = observe([...launcher(omitted, tool as keyof typeof preview.bin), "--version"], root, {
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
  if (shadow) {
    const inventoryInput = inputLine + JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n"
      + JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} }) + "\n";
    const inventory = observe(launcher(installed, "semctx-mcp"), root, env, inventoryInput);
    assert.deepEqual(inventory, observe([join(payload, executableName("semctx-mcp"))], root, env, inventoryInput));
    assert.equal(inventory.code, 0, inventory.stderr);
    const tools = z.object({ id: z.literal(2), result: z.object({tools: z.array(z.object({name: z.string()})).length(26)}) })
      .parse(JSON.parse(inventory.stdout.trimEnd().split("\n")[1] ?? ""));
    assert.equal(new Set(tools.result.tools.map(({name}) => name)).size, 26);
  }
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
  } else if (!shadow) {
    pass([
      node, join(import.meta.dir, "check-native-selector-cancellation.mjs"),
      process.execPath, join(import.meta.dir, "../packages/mcp-server/src/index.ts"),
      join(payload, "semctx-mcp"), join(installed, ".bin", "semctx-mcp"), root, ps!, mkfifo!,
    ], root, env);
  }
  if (replay && !shadow && !process.env.SEMCTX_CHINOOK_FIXTURE && !process.env.SEMCTX_STYLEGUIDE_FIXTURE) {
    const compareInstalledControl = (witness: string, binaryVariable: string, surface: "cli" | "coverage-cli" | "trace-cli", scenarios: string[]) => {
      const fixture = join(source, "packages/mcp-server/test", `control-${witness}-witness.ts`);
      const controlEnvironment = { ...environment, [binaryVariable]: join(payload, executableName("semctx")) };
      for (const scenario of scenarios) {
        const result = Bun.spawnSync([process.execPath, fixture, "legacy", scenario, surface],
          { cwd: source, env: controlEnvironment, stdin: "ignore", stdout: "inherit", stderr: "inherit", timeout: 90_000 });
        assert.equal(result.exitCode, 0, `offline-installed control parity: ${witness} ${surface} ${scenario}`);
      }
    };
    compareInstalledControl("traversal", "SEMCTX_CONTROL_TRAVERSAL_NATIVE", "cli",
      ["lower", "lift", "bounded", "stale", "untracked-proof", "proof-drift", "tampered-index"]);
    compareInstalledControl("traversal", "SEMCTX_CONTROL_COVERAGE_NATIVE", "coverage-cli",
      ["lower", "lift", "bounded", "stale", "seal-mismatch-outside-hop", "index-seal-mismatch"]);
    if (!windows) {
      compareInstalledControl("traversal", "SEMCTX_CONTROL_TRAVERSAL_NATIVE", "trace-cli",
        ["lower", "wrong-direction", "bounded", "stale"]);
      compareInstalledControl("architecture", "SEMCTX_CONTROL_ARCHITECTURE_NATIVE", "cli", ["authored-change"]);
      compareInstalledControl("plan", "SEMCTX_CONTROL_PLAN_NATIVE", "cli", ["missing-target", "blocked", "stale", "recorded"]);
    }
  }
  if (replay && windows) {
    const sql = Bun.spawnSync([
      process.execPath, join(source, "rust/app/tests/index-record-witness.ts"),
      join(payload, executableName("semctx")), "--sql-first-only",
    ], { cwd: source, env: environment, stdin: "ignore", stdout: "inherit", stderr: "inherit", timeout: 180_000 });
    assert.equal(sql.exitCode, 0, "offline-installed Windows first SQL record parity");
    const chinookFixture = process.env["SEMCTX_CHINOOK_FIXTURE"];
    const chinookOutput = process.env["SEMCTX_CHINOOK_OUTPUT"];
    if (chinookFixture !== undefined || chinookOutput !== undefined) {
      assert(chinookFixture && chinookOutput && isAbsolute(chinookFixture) && isAbsolute(chinookOutput),
        "Chinook replay requires the absolute local fixture and output paths");
      const { checkInstalledChinookFirstRecord } = await import("./check-installed-chinook-first-record");
      const lockSha256 = createHash("sha256").update(readFileSync(join(seed, "package-lock.json"))).digest("hex");
      checkInstalledChinookFirstRecord(source, join(payload, executableName("semctx")), chinookFixture, chinookOutput, lockSha256);
    }
    const styleguideFixture = process.env["SEMCTX_STYLEGUIDE_FIXTURE"];
    const styleguideOutput = process.env["SEMCTX_STYLEGUIDE_OUTPUT"];
    if (styleguideFixture !== undefined || styleguideOutput !== undefined) {
      assert(styleguideFixture && styleguideOutput && isAbsolute(styleguideFixture) && isAbsolute(styleguideOutput),
        "Styleguide replay requires the absolute local fixture and output paths");
      const { checkInstalledStyleguideFirstRecord } = await import("./check-installed-chinook-first-record");
      const lockSha256 = createHash("sha256").update(readFileSync(join(seed, "package-lock.json"))).digest("hex");
      checkInstalledStyleguideFirstRecord(source, join(payload, executableName("semctx")), styleguideFixture, styleguideOutput, lockSha256);
    }
  }
  assert.deepEqual(bytes(), before);
  if (shadow) console.log(JSON.stringify({
    profile: "private-stable-plain-selector-shadow", head: shadowHead, version: preview.version, platform: nativePreviewHost,
    selectorIntegrity: integrity(join(seed, `${installedSelector}-${preview.version}.tgz`)), mcpTools: 26, unchanged: true,
  }));
  if (output && head) {
    assert.equal(cleanHead(), head);
    const consumed = join(dirname(installed), packageFilename(nativePreviewHost, preview.version));
    const receipt = installedReceipt.parse({
      head, platform: nativePreviewHost, profile: plainProfile,
      version: preview.version, integrity: integrity(consumed),
    });
    assert.equal(receipt.integrity, preview.expectedIntegrity);
    z.object({ bin: z.never().optional() }).parse(JSON.parse(readFileSync(join(payload, "package.json"), "utf8")));
    mkdirSync(output);
    copyFileSync(consumed, join(output, packageFilename(receipt.platform, receipt.version)), constants.COPYFILE_EXCL);
    writeFileSync(join(output, "receipt.json"), JSON.stringify(receipt, null, 2) + "\n", { flag: "wx" });
    verifyReceipt(output, head, nativePreviewHost);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
