import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const launcher = process.argv[2];
assert.ok(launcher);
const native = resolve(launcher);
const gitBinary = Bun.which("git");
assert.ok(gitBinary);
const cli = resolve("apps/cli/src/index.ts");
const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-python-dirty-read-")));
const gitPath = join(temporary, "git-bin");
const isolated = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name)));
const env = { ...isolated, GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1" };
const config = {
  version: 2, selectionMode: "globs-v1", languages: { python: "on" },
  include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
  semanticProvider: "none", blockingRules: [],
};

try {
  mkdirSync(gitPath);
  symlinkSync(gitBinary, join(gitPath, "git"));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  const root = join(temporary, "fixture");
  const workspace = join(root, ".semctx");
  mkdirSync(workspace, { recursive: true });
  const source = join(root, "service.py");
  writeFileSync(join(workspace, "config.json"), JSON.stringify(config));
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(source, "def edited(value):\n    x = value\n    y = value + 1\n    z = value + 2\n    u = value + 3\n    v = value + 4\n    return x + y + z + u + v\n\ndef neighbor():\n    return 32\n");

  function run(args: string[], nativePath?: string) {
    const result = Bun.spawnSync(args, {
      cwd: root, env: nativePath === undefined ? env : { ...env, PATH: nativePath }, timeout: 30_000,
    });
    return { exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  }
  function succeeds(args: string[]) {
    const result = run(args);
    assert.equal(result.exit, 0, result.stderr + result.stdout);
    return result;
  }
  function workspaceBytes() {
    return Object.fromEntries(readdirSync(workspace, { withFileTypes: true })
      .filter(entry => entry.isFile())
      .map(entry => [entry.name, readFileSync(join(workspace, entry.name))]));
  }
  succeeds(["git", "init", "-q"]);
  succeeds(["git", "config", "core.autocrlf", "false"]);
  succeeds(["git", "add", "-f", ".gitignore", "service.py"]);
  succeeds(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture"]);
  succeeds([process.execPath, cli, "index", "--record", "--json"]);

  const postimage = "def edited(value):\n    return 5 * value + 10\n\ndef neighbor():\n    return 32\n";
  writeFileSync(source, postimage);
  function refusesUnverifiedIndex() {
    const before = workspaceBytes();
    const refused = run([native, "verify", "diff", "--json"], gitPath);
    assert.equal(refused.exit, 2, refused.stderr + refused.stdout);
    assert.deepEqual(workspaceBytes(), before);
  }

  refusesUnverifiedIndex();
  succeeds([process.execPath, cli, "index", "--json"]);
  refusesUnverifiedIndex();
  succeeds([process.execPath, cli, "index", "--record", "--json"]);
  for (const [options, exit] of [[["--json"], 0], [[], 0], [["--strict"], 3], [["--format", "github"], 0]] as const) {
    const args = ["verify", "diff", ...options];
    const expected = run([process.execPath, cli, ...args]);
    assert.equal(expected.exit, exit, expected.stderr + expected.stdout);
    const before = workspaceBytes();
    const gitIndex = readFileSync(join(root, ".git", "index"));
    assert.deepEqual(run([native, ...args], gitPath), expected);
    assert.deepEqual(workspaceBytes(), before);
    assert.deepEqual(readFileSync(join(root, ".git", "index")), gitIndex);
    assert.equal(readFileSync(source, "utf8"), postimage);
  }
  const exact = JSON.parse(run([native, "verify", "diff", "--json"], gitPath).stdout);
  assert.equal(exact.verdict, "WARN");
  assert.deepEqual(exact.changedSymbols.map((item: { name: string }) => item.name), ["edited", "neighbor"]);

  const before = workspaceBytes();
  const incompatible = ["verify", "diff", "--staged", "--record", "--json"];
  const refused = run([process.execPath, cli, ...incompatible]);
  assert.equal(refused.exit, 1);
  assert.deepEqual(run([native, ...incompatible], gitPath), refused);
  assert.deepEqual(workspaceBytes(), before);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
