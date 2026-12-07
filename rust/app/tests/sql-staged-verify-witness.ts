import assert from "node:assert/strict";
import { chmodSync, copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [candidate, ...extra] = process.argv.slice(2);
assert(candidate && extra.length === 0);
assert(process.platform === "darwin" || process.platform === "linux");
assert.equal(Bun.version, "1.4.3");
const native = realpathSync.native(candidate);
const gitPath = Bun.which("git");
assert(gitPath);
const checkout = resolve(import.meta.dir, "../../..");
const original = [process.execPath, join(checkout, "apps/cli/src/index.ts")];
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-sql-staged-")));
const root = join(scratch, "fixture");
const gitOnly = join(scratch, "tools");
const git = join(gitOnly, "git");
const workspace = join(root, ".semctx");
const source = join(root, "schema.sql");
const environment = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_|FORCE_COLOR$)/iu.test(name)));
Object.assign(environment, {
  PATH: gitOnly, NO_COLOR: "1", GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
});

function run(command: string[]) {
  const result = Bun.spawnSync(command, { cwd: root, env: environment, stdin: "ignore", timeout: 30_000 });
  return { exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function invokeGit(...args: string[]) {
  const output = run([git, ...args]);
  assert.equal(output.exit, 0, output.stderr);
}

function snapshot() {
  const paths = [".git/index", ".git/config", ".git/HEAD", ".gitignore",
    ...readdirSync(join(root, ".git/refs/heads")).sort().map((name) => join(".git/refs/heads", name)),
    ...readdirSync(root).filter((name) => name.endsWith(".sql")).sort(),
    ...readdirSync(workspace).sort().map((name) => join(".semctx", name))];
  return paths.map((name) => {
    const path = join(root, name);
    const stat = lstatSync(path, { bigint: true });
    assert(stat.isFile(), name);
    return [name, stat.ino, stat.mode, stat.mtimeNs, readFileSync(path)];
  });
}

function compare(staged: string[], expectedExit: number, preview = false, formats = [[], ["--json"]]) {
  const flags = ["verify", "diff", "--staged", ...staged];
  for (const format of formats) {
    const before = snapshot();
    const expected = run([...original, ...flags, ...format]);
    assert.equal(expected.exit, expectedExit, expected.stderr);
    assert.deepEqual(snapshot(), before);
    const actual = run([native, ...flags, ...format, ...(preview ? ["--staged-sql-v1-preview"] : [])]);
    assert.deepEqual(actual, expected);
    assert.deepEqual(snapshot(), before);
  }
}

try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(gitOnly);
  const gitExecutable = "'" + gitPath.replaceAll("'", "'\\''") + "'";
  writeFileSync(git, `#!/bin/sh
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_NOSYSTEM=1
exec ${gitExecutable} "$@"
`, { mode: 0o755 });
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  copyFileSync(join(checkout, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"),
    join(workspace, "config.json"));
  writeFileSync(join(root, ".gitignore"), "/.semctx/\n");
  const baseline = [
    "CREATE TABLE account (id integer primary key);", "-- second hunk", "CREATE TABLE invoice (id integer primary key);",
  ].join("\n\n") + "\n";
  writeFileSync(source, baseline);
  invokeGit("init", "--template=", "-qb", "main");
  invokeGit("config", "core.autocrlf", "false");
  invokeGit("config", "diff.autoRefreshIndex", "false");
  invokeGit("add", "-f", "--", ".gitignore", "schema.sql");
  invokeGit("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture");
  const unindexed = snapshot();
  const missingHead = ["verify", "diff", "--head", "missing", "--json"];
  const referenceMissing = run([...original, ...missingHead]);
  assert.equal(referenceMissing.exit, 1);
  assert.match(referenceMissing.stderr, /REPO_NOT_INDEXED/u);
  const nativeMissing = run([native, ...missingHead]);
  assert.notEqual(nativeMissing.exit, 0);
  assert.doesNotMatch(nativeMissing.stderr, /GIT_ERROR/u);
  assert.deepEqual(snapshot(), unindexed);
  const indexed = run([...original, "index", "--record", "--json"]);
  assert.equal(indexed.exit, 0, indexed.stderr);
  const compareHead = (name: string, format: string, exit: number, extra: string[] = []) => {
    const args = ["verify", "diff", "--head", name, "--format", format, ...extra];
    const before = snapshot();
    const expected = run([...original, ...args]);
    assert.equal(expected.exit, exit, expected.stderr);
    assert.deepEqual(snapshot(), before);
    assert.deepEqual(run([native, ...args]), expected);
    assert.deepEqual(snapshot(), before);
  };
  compareHead("refs/heads/main", "json", 0);
  compareHead("missing", "json", 1);
  const head = run([git, "rev-parse", "HEAD"]);
  assert.equal(head.exit, 0, head.stderr);
  compareHead(head.stdout.trim(), "github", 0);
  compare([], 0);
  compare(["--record"], 1);

  const changed = baseline.replaceAll("primary key", "primary key, label text").replace("-- second hunk", "-- staged comment");
  writeFileSync(source, changed);
  invokeGit("add", "--", "schema.sql");
  compare(["--root", root], 0, false, [
    [], ["--json"], ["--format", "json"], ["--format", "text", "--json"],
    ["--format", "github", "--strict"], ["--format", "github", "--fail-on", "none"],
  ]);
  compare(["--root", root], 0, true);
  writeFileSync(source, changed.replace("label text", "worktree_only bigint"));
  compare(["--root", root], 0);
  compare(["--root", root], 0, true);

  writeFileSync(join(root, ".gitignore"), "/.semctx/\n# additional staged file\n");
  invokeGit("add", "--", ".gitignore");
  const multiplePaths = snapshot();
  const unsupportedPaths = run([native, "verify", "diff", "--staged", "--json"]);
  assert.equal(unsupportedPaths.exit, 2);
  assert.equal(unsupportedPaths.stdout, "");
  assert.deepEqual(snapshot(), multiplePaths);

  invokeGit("restore", "--source=HEAD", "--staged", "--worktree", "--", ".gitignore", "schema.sql");
  invokeGit("update-index", "--chmod=+x", "--", "schema.sql");
  chmodSync(source, 0o755);
  compare([], 1);
  const before = snapshot();
  const refused = run([native, "verify", "diff", "--staged", "--staged-sql-v1-preview"]);
  assert.equal(refused.exit, 2);
  assert.equal(refused.stdout, "");
  assert.deepEqual(snapshot(), before);

  writeFileSync(source, changed);
  invokeGit("add", "--", "schema.sql");
  const contentAndMode = snapshot();
  const unsupported = run([native, "verify", "diff", "--staged"]);
  assert.equal(unsupported.exit, 2);
  assert.equal(unsupported.stdout, "");
  assert.deepEqual(snapshot(), contentAndMode);

  invokeGit("restore", "--source=HEAD", "--staged", "--worktree", "--", "schema.sql");
  const second = join(root, "second.sql");
  const secondBaseline = "CREATE TABLE ledger (entry integer primary key);\n";
  writeFileSync(second, secondBaseline);
  invokeGit("add", "-f", "--", "second.sql");
  invokeGit("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", "commit", "-qm", "add second SQL migration");
  const indexedBoth = run([...original, "index", "--record", "--json"]);
  assert.equal(indexedBoth.exit, 0, indexedBoth.stderr);
  writeFileSync(source, changed);
  invokeGit("add", "--", "schema.sql");
  compare(["--root", root], 0);
  writeFileSync(second, secondBaseline.replace("primary key", "primary key, memo text"));
  invokeGit("add", "--", "second.sql");
  compare(["--root", root], 0);
  invokeGit("restore", "--source=HEAD", "--staged", "--worktree", "--", "schema.sql", "second.sql");
  invokeGit("branch", "older-different-tree", "HEAD~1");
  invokeGit("branch", "older");
  invokeGit("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "identical tree successor");
  const indexedSuccessor = run([...original, "index", "--record", "--json"]);
  assert.equal(indexedSuccessor.exit, 0, indexedSuccessor.stderr);
  compareHead("older", "json", 3);
  compareHead("older", "github", 0, ["--fail-on", "none"]);
  const tipTree = run([git, "rev-parse", "HEAD^{tree}"]);
  assert.equal(tipTree.exit, 0, tipTree.stderr);
  const unrelated = run([git, "-c", "commit.gpgsign=false", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", "commit-tree", tipTree.stdout.trim(), "-m", "unrelated identical tree"]);
  assert.equal(unrelated.exit, 0, unrelated.stderr);
  invokeGit("branch", "unrelated", unrelated.stdout.trim());
  compareHead("unrelated", "text", 3);
  const differentHead = ["verify", "diff", "--head", "older-different-tree", "--json"];
  const beforeDifferent = snapshot();
  const expectedDifferent = run([...original, ...differentHead]);
  assert.equal(expectedDifferent.exit, 3, expectedDifferent.stderr);
  assert.deepEqual(JSON.parse(expectedDifferent.stdout).changedFiles, ["second.sql"]);
  const actualDifferent = run([native, ...differentHead]);
  assert.equal(actualDifferent.exit, 2);
  assert.equal(actualDifferent.stdout, "");
  assert.deepEqual(snapshot(), beforeDifferent);
  invokeGit("branch", "prior-schema");
  writeFileSync(source, baseline + "-- additional schema note\n");
  invokeGit("add", "--", "schema.sql");
  invokeGit("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", "commit", "-qm", "ordinary SQL-only successor");
  const indexedEdited = run([...original, "index", "--record", "--json"]);
  assert.equal(indexedEdited.exit, 0, indexedEdited.stderr);
  compareHead("prior-schema", "json", 3);
  compareHead("prior-schema", "github", 0, ["--fail-on", "none"]);
  invokeGit("branch", "prior-mode");
  chmodSync(source, 0o755);
  invokeGit("update-index", "--chmod=+x", "--", "schema.sql");
  invokeGit("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=Fixture",
    "-c", "user.email=fixture@example.test", "commit", "-qm", "change SQL mode only");
  const indexedMode = run([...original, "index", "--record", "--json"]);
  assert.equal(indexedMode.exit, 0, indexedMode.stderr);
  const oldMode = ["verify", "diff", "--head", "prior-mode", "--json"];
  const beforeMode = snapshot();
  const expectedMode = run([...original, ...oldMode]);
  assert.equal(expectedMode.exit, 1);
  assert.match(expectedMode.stderr, /unified diff block has no canonical paths/u);
  const actualMode = run([native, ...oldMode]);
  assert.equal(actualMode.exit, 2);
  assert.equal(actualMode.stdout, "");
  assert.deepEqual(snapshot(), beforeMode);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
