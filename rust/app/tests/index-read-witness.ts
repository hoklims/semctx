import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";

const [, , launcher, bunFixture, flavor] = process.argv;
assert.ok(launcher && bunFixture && (flavor === "packaged" || flavor === "source" || flavor === "native-only"));
const cli = resolve("apps/cli/src/index.ts");
const temp = realpathSync(mkdtempSync(join(tmpdir(), "semctx-index-read-")));
const root = join(temp, "sql repository");
const workspace = join(root, ".semctx");
const executableSuffix = process.platform === "win32" ? ".exe" : "";
const commands = join(temp, "commands");
const gitConfig = join(temp, "gitconfig");
const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1" };
const native = join(commands, `semctx${executableSuffix}`);
const bundledEntrypoint = join(commands, "semctx.js");

function run(args: string[], environment: NodeJS.ProcessEnv = env) {
  const result = Bun.spawnSync(args, { cwd: root, env: environment, stdin: "ignore", stdout: "pipe", stderr: "pipe" });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function git(...args: string[]) {
  const output = run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args]);
  assert.equal(output.code, 0, output.stderr);
}

function commandWords(command: string) {
  return command === "verify" || command === "impact" ? [command, "diff"] : [command];
}

function argsFor(command: string, ...args: string[]) {
  return command === "inspect"
    ? [command, ...args, "--json", "--root", root]
    : [...commandWords(command), "--json", "--root", root, ...args];
}

function reference(command: string, ...args: string[]) {
  return run([process.execPath, cli, ...argsFor(command, ...args)]);
}

function nativeOnly(command: string, ...args: string[]) {
  const nativeArgs = command === "inspect"
    ? [command, ...args, "--root", root, "--json"]
    : [...commandWords(command), "--root", root, "--json", ...args];
  return run([native, ...nativeArgs], {
    ...env,
    PATH: [commands, process.env.PATH ?? ""].join(delimiter),
    ...(flavor === "packaged" ? { SEMCTX_EXPECT_ENTRYPOINT: bundledEntrypoint } : {}),
    SEMCTX_LAUNCHER_TEST: "bun fallback must be detected",
  });
}

function workspaceBytes() {
  return Object.fromEntries(readdirSync(workspace, { withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => [entry.name, readFileSync(join(workspace, entry.name))]));
}

function compareNativeRead(command: string, exit: number, ...args: string[]) {
  const expected = reference(command, ...args);
  assert.equal(expected.code, exit, expected.stderr);
  const before = workspaceBytes();
  assert.deepEqual(nativeOnly(command, ...args), expected);
  assert.deepEqual(workspaceBytes(), before);
}

function assertNativeRefusal(command: string) {
  const output = nativeOnly(command);
  if (flavor === "native-only") {
    assert.equal(output.code, 2, output.stderr);
    assert.equal(output.stdout, "");
    assert.match(output.stderr, /outside native preview scope/);
  } else {
    assert.equal(output.code, 37, output.stderr);
    assert.equal(output.stderr, "bun fallback must be detected\n");
  }
}

try {
  mkdirSync(root);
  mkdirSync(commands);
  copyFileSync(launcher, native);
  copyFileSync(bunFixture, join(commands, `bun${executableSuffix}`));
  writeFileSync(bundledEntrypoint, "");
  writeFileSync(gitConfig, "");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "001.sql"), "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n");
  writeFileSync(join(root, "002.sql"), "CREATE TABLE invoice (id integer);\n");
  writeFileSync(join(root, "caller-directory"), "");
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  git("add", ".");
  git("commit", "-qm", "fixture");
  const setup = reference("init");
  assert.equal(setup.code, 0, setup.stderr);
  git("add", "-f", ".gitignore", ".semctx/config.json");
  git("commit", "-qm", "initialize");
  const indexed = reference("index", "--record");
  assert.equal(indexed.code, 0, indexed.stderr);
  compareNativeRead("status", 0);
  compareNativeRead("index-health", 2);
  compareNativeRead("index-health", 2, "--summary");
  compareNativeRead("index-health", 2, "--section", "candidates", "--limit", "1");
  compareNativeRead("verify", 0);
  compareNativeRead("impact", 0);
  const baseline = join(workspace, "verification-state.json");
  const savedBaseline = readFileSync(baseline);
  rmSync(baseline);
  compareNativeRead("impact", 0);
  writeFileSync(baseline, savedBaseline);
  compareNativeRead("inspect", 0, "any", "");
  compareNativeRead("inspect", 0, "invariant", "ACCOUNT");
  compareNativeRead("inspect", 0, "symbol", "account");
  git("commit", "--allow-empty", "-qm", "head changed");
  compareNativeRead("status", 3);
  compareNativeRead("index-health", 3);

  const writable = new Database(join(workspace, "semctx.db"));
  try {
    writable.exec("PRAGMA journal_mode = WAL; BEGIN IMMEDIATE; UPDATE meta SET value = 'temporary' WHERE key = 'indexed_at';");
    const before = workspaceBytes();
    assert.ok(Object.hasOwn(before, "semctx.db-wal"));
    for (const command of ["status", "index-health", "verify", "impact"]) {
      assertNativeRefusal(command);
    }
    assert.deepEqual(workspaceBytes(), before);
    writable.exec("ROLLBACK");
  } finally {
    writable.close();
  }

  writeFileSync(join(root, ".gitattributes"), "001.sql filter=semctx-observation-test\n");
  git("add", ".gitattributes");
  git("commit", "-qm", "attribute assignment");
  git("config", "filter.semctx-observation-test.clean", "echo observed > .semctx/filter-invoked; cat");
  writeFileSync(join(root, "001.sql"), "CREATE TABLE changed (id integer);\n");
  const filterMarker = join(workspace, "filter-invoked");
  assert.equal(existsSync(filterMarker), false);
  assertNativeRefusal("status");
  assertNativeRefusal("index-health");
  assert.equal(existsSync(filterMarker), false);
  git("--no-optional-locks", "diff", "--binary", "--no-ext-diff", "HEAD", "--", "001.sql");
  assert.equal(existsSync(filterMarker), true);
} finally {
  rmSync(temp, { recursive: true, force: true });
}
