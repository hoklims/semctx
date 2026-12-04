import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [candidate, ...extra] = process.argv.slice(2);
assert(candidate && extra.length === 0 && process.platform !== "win32");
assert.equal(Bun.version, "1.4.3");
const binary = resolve(candidate);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const git = Bun.which("git");
assert(git);
const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-reserved-report-")));
const root = join(temporary, "fixture repo");
const workspace = join(root, ".semctx");
const reports = join(workspace, "reports");
const report = join(reports, "verify.json");
const tools = join(temporary, "tools");
const user = join(temporary, "home");
const env = { PATH: tools, HOME: user, NO_COLOR: "1", GIT_OPTIONAL_LOCKS: "0", GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: "/dev/null", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0", SEMCTX_FIXTURE_GIT: git };
const launch = (executable: string, args: string[], lane: Record<string, string> = {}) =>
  Bun.spawnSync([executable, ...args], { cwd: temporary, env: { ...env, ...lane }, stdout: "pipe", stderr: "pipe", timeout: 30_000 });
const runGit = (...args: string[]) => {
  const result = launch(git, ["-C", root, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "maintenance.auto=false", ...args]);
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString().trim();
};
const mask = process.umask(0o027);
try {
  mkdirSync(root);
  mkdirSync(tools);
  mkdirSync(user);
  writeFileSync(join(tools, "git"), `#!/bin/sh
for arg do
    if [ "$arg" = check-ignore ]; then
        for stage in .semctx/reports/.semctx-report-*.tmp; do
            if [ -f "$stage" ]; then
                case "$SEMCTX_FIXTURE_ACTOR" in
                    include) "$SEMCTX_FIXTURE_GIT" config --local --add include.path "$PWD/.semctx/reports/verify.json" || exit 91 ;;
                    report) printf '%s\\n' 'foreign report' > .semctx/reports/verify.json ;;
                esac
                break
            fi
        done
        break
    fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
`, { mode: 0o755 });
  assert.equal(Bun.which("bun", { PATH: tools }), null);
  runGit("init", "-q");
  runGit("config", "core.autocrlf", "false");
  const init = launch(process.execPath, [cli, "init", "--root", root, "--json"]);
  assert.equal(init.exitCode, 0, init.stderr.toString());
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  const schema = join(root, "schema.sql");
  const sql = "CREATE TABLE account (id integer);\n";
  writeFileSync(schema, sql);
  runGit("add", "--force", ".gitignore", "schema.sql");
  runGit("commit", "-qm", "Base");
  const base = runGit("rev-parse", "HEAD");
  writeFileSync(schema, sql + "CREATE TABLE invoice (id integer);\n");
  runGit("commit", "-qam", "Head");
  const index = launch(binary, ["index", "--root", root, "--record", "--json"]);
  assert.equal(index.exitCode, 0, index.stderr.toString());
  mkdirSync(reports);
  const watched = [".git/index", ".semctx/config.json", ".semctx/semctx.db", ".semctx/verification-state.json", "schema.sql"];
  const snapshot = () => watched.map(path => readFileSync(join(root, path)));
  const before = snapshot();
  const args = ["verify", "diff", "--root", root, "--base", base, "--head", "HEAD", "--format", "json", "--output", report, "--fail-on", "none"];
  const bun = launch(process.execPath, [cli, ...args]);
  assert.equal(bun.exitCode, 0, bun.stderr.toString());
  assert.deepEqual(readFileSync(report), bun.stdout);
  assert.equal(statSync(report).mode & 0o777, 0o640);
  assert.deepEqual(snapshot(), before);
  rmSync(report);
  const native = launch(binary, args);
  assert.equal(native.exitCode, bun.exitCode, native.stderr.toString());
  assert.deepEqual(native.stdout, bun.stdout);
  assert.deepEqual(native.stderr, bun.stderr);
  assert.deepEqual(readFileSync(report), native.stdout);
  assert.equal(statSync(report).mode & 0o777, 0o640);
  assert.deepEqual(snapshot(), before);
  assert.equal(runGit("status", "--porcelain"), "");
  rmSync(report);

  const refuse = (diagnostic: RegExp, actor = "") => {
    const result = launch(binary, args, { SEMCTX_FIXTURE_ACTOR: actor });
    assert.equal(result.exitCode, 1, result.stderr.toString());
    assert.equal(result.stdout.toString(), "");
    assert.match(result.stderr.toString(), diagnostic);
    assert.deepEqual(snapshot(), before);
  };
  runGit("config", "--local", "--add", "include.path", report);
  refuse(/verification report would change a Git input/u);
  assert.deepEqual(readdirSync(reports), []);
  runGit("config", "--local", "--unset-all", "include.path");
  refuse(/verification report would change a Git input/u, "include");
  assert.equal(runGit("config", "--local", "--get", "include.path"), report);
  assert.deepEqual(readdirSync(reports), []);
  runGit("config", "--local", "--unset-all", "include.path");
  refuse(/report destination changed before publication/u, "report");
  assert.deepEqual(readdirSync(reports), ["verify.json"]);
  assert.equal(readFileSync(report, "utf8"), "foreign report\n");
  console.log("Reserved fresh ignored report matches Bun. Existing and late Git inputs and late report creation refused.");
} finally {
  process.umask(mask);
  rmSync(temporary, { recursive: true, force: true });
}
