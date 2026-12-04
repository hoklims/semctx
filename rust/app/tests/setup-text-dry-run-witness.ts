import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const [binary, ...extra] = process.argv.slice(2);
const git = Bun.which("git");
assert(binary && extra.length === 0 && git);
assert.equal(Bun.version, "1.4.3");
const native = resolve(binary);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-setup-text-")));

function snapshot(root: string): unknown[] {
  return readdirSync(root).sort().map(name => {
    const path = join(root, name);
    const stat = lstatSync(path, { bigint: true });
    const contents = stat.isDirectory() ? snapshot(path) : readFileSync(path).toString("base64");
    return [name, stat.mode, stat.ino, stat.mtimeNs, contents];
  });
}

try {
  const gitConfig = join(scratch, "gitconfig");
  writeFileSync(gitConfig, "");
  const environment = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !/^(?:GIT$|GIT_|GCM_|SEMCTX_)/iu.test(name)),
  );
  const env = {
    ...environment, PATH: dirname(git), NO_COLOR: "1",
    GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
  };
  assert.equal(Bun.which("bun", env), null);
  for (const conflict of [false, true]) {
    const root = join(scratch, conflict ? "fixture conflict" : "fixture clean");
    mkdirSync(root);
    function run(command: string[]) {
      const result = Bun.spawnSync(command, { cwd: root, env, stdout: "pipe", stderr: "pipe", timeout: 15_000 });
      assert.equal(result.signalCode, undefined, command.join(" "));
      return { exit: result.exitCode, stdout: result.stdout, stderr: result.stderr };
    }
    const gitCommand = (...args: string[]) => {
      const result = run([git, ...args]);
      assert.equal(result.exit, 0, result.stderr.toString());
    };
    gitCommand("init", "--template=", "-q");
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    writeFileSync(join(root, "schema.sql"), "CREATE TABLE account (id integer);\n");
    gitCommand("add", "-f", ".gitignore", "schema.sql");
    gitCommand("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "commit.gpgsign=false", "commit", "-qm", "seed");
    if (conflict) writeFileSync(join(root, ".semctx"), "fixture conflict");
    const before = snapshot(root);
    const args = ["setup", "--dry-run", "--root", root];
    const reference = run([process.execPath, cli, ...args]);
    assert.equal(reference.exit, conflict ? 1 : 0, reference.stderr.toString());
    assert.deepEqual(snapshot(root), before);
    assert.deepEqual(run([native, ...args]), reference);
    assert.deepEqual(snapshot(root), before);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
