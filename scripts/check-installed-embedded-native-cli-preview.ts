import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { nativePreviewPlatforms } from "./native-preview-selector.mjs";

const [directory, head, lockSha256, archiveSha256, platform, npmCli, ...extra] = process.argv.slice(2);
const windows = process.platform === "win32";
assert(directory && head && /^[0-9a-f]{40}$/u.test(head) && lockSha256 && archiveSha256 && extra.length === 0);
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
const receipt = z.object({
  payloadHead: z.literal(head), selectorLockSha256: z.literal(lockSha256), archiveSha256: hex,
  launcherSha256: hex, licenseSha256: hex, noticeSha256: hex,
  integrity: z.string().regex(/^sha512-[A-Za-z0-9+/]{86}==$/u),
  payloads: z.array(z.object({ host: z.string(), path: z.string(), sha256: hex, platformArchiveIntegrity: z.string() }).strict()),
}).strict().parse(JSON.parse(readFileSync(join(input, "receipt.json"), "utf8")));
assert.equal(receipt.archiveSha256, archiveSha256);
assert.deepEqual(receipt.payloads.map(({ host }) => host).sort(), [...nativePreviewPlatforms].sort());
const packages = readdirSync(input).filter(name => /^semctx-[0-9][A-Za-z0-9.+-]*\.tgz$/u.test(name));
assert.equal(packages.length, 1);
const [filename] = packages;
assert(filename);
assert.deepEqual(readdirSync(input).sort(), ["receipt.json", filename].sort());
const archive = join(input, filename);
assert(lstatSync(archive).isFile());
const bytes = readFileSync(archive);
const sha256 = (value: Buffer) => createHash("sha256").update(value).digest("hex");
assert.equal(sha256(bytes), archiveSha256, "embedded package archive SHA-256");
assert.equal("sha512-" + createHash("sha512").update(bytes).digest("base64"), receipt.integrity);

const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-private-embedded-")));
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|NODE_PATH$|SEMCTX_|PATH$)/iu.test(key))),
  GIT_CONFIG_GLOBAL: join(root, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1",
  PATH: windows ? [dirname(git), dirname(node)].join(delimiter) : join(root, "tools"),
};
function run(command: string[], cwd: string, environment: NodeJS.ProcessEnv = env) {
  const result = Bun.spawnSync(command, { cwd, env: environment, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 60_000 });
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
  copyFileSync(archive, join(consumer, filename));
  pass([...npmCommand, "install", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", "./" + filename], consumer,
    { ...process.env, npm_config_cache: join(root, "npm cache") });
  const modules = join(consumer, "node_modules");
  assert.deepEqual(readdirSync(modules).filter(name => !name.startsWith(".")), ["semctx"]);
  const installed = join(modules, "semctx");
  const bin = join(modules, ".bin", "semctx" + (windows ? ".cmd" : ""));
  const launcher = [node, join(installed, "dist", "index.js")];
  const manifest = z.object({
    name: z.literal("semctx"), private: z.literal(true), version: z.string(),
    bin: z.object({ semctx: z.literal("./dist/index.js") }).strict(),
    engines: z.object({ node: z.literal(">=22.12.0") }).strict(),
    dependencies: z.undefined(), optionalDependencies: z.undefined(), scripts: z.undefined(),
  }).parse(JSON.parse(readFileSync(join(installed, "package.json"), "utf8")));
  assert.equal(filename, `semctx-${manifest.version}.tgz`);
  for (const [file, digest] of [["dist/launch.mjs", receipt.launcherSha256], ["LICENSE", receipt.licenseSha256], ["NOTICE", receipt.noticeSha256]] as const) {
    assert.equal(sha256(readFileSync(join(installed, file))), digest);
  }
  const embedded = "semctx" + (windows ? ".exe" : "");
  const payload = receipt.payloads.find(row => row.host === platform);
  assert(payload);
  assert.equal(payload.path, `dist/native/${platform}/${embedded}`);
  const native = join(installed, payload.path);
  assert.equal(sha256(readFileSync(native)), payload.sha256);
  const alias = windows ? [node, join(import.meta.dir, "check-native-selector-windows-alias.mjs"), cmd!, bin] : [bin];
  const version = run([native, "--version"], root);
  assert.equal(version.code, 0);
  assert.equal(version.out.trimEnd(), manifest.version);
  assert.equal(version.err, "");
  assert.deepEqual(run([...alias, "--version"], root), version);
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
  assert.deepEqual(before.map(file => readFileSync(file)), privateBytes);
  assert.equal(pass([git, "--no-optional-locks", "status", "--porcelain=v1"], fixture), "");
  const held = join(root, "inactive payload");
  renameSync(dirname(native), held);
  const missing = run([...alias, "--version"], root);
  renameSync(held, dirname(native));
  assert.deepEqual(missing, { code: 1, out: "", err: `semctx: native preview payload for ${platform} is absent or not an ordinary directory\n` });
  assert.deepEqual(run([...alias, "--version"], root), version);
  console.log(JSON.stringify({ platform, head, lockSha256, archiveSha256, nativeSha256: payload.sha256, alias: windows ? "cmd" : "symlink",
    recorded: report.verification.report.verdict, indexHealthExit: 2, missingPayloadExit: 1 }));
} finally {
  rmSync(root, { recursive: true, force: true });
}
