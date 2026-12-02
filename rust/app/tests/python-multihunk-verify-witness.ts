import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [launcher, sourceMode] = process.argv.slice(2);
assert(typeof launcher === "string");
assert(sourceMode === "staged" || sourceMode === "unstaged");
const staged = sourceMode === "staged";
const native = resolve(launcher);
const cli = resolve("apps/cli/src/index.ts");
const gitBinary = Bun.which("git");
assert(gitBinary);
const temporary = mkdtempSync(join(tmpdir(), "semctx-python-multihunk-"));
const root = join(temporary, "fixture");
const gitPath = join(temporary, "bin");
const workspace = join(root, ".semctx");
const python = join(root, "service.py");
const ignore = join(root, ".gitignore");
const state = join(workspace, "verification-state.json");
const db = join(workspace, "semctx.db");
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name))),
  GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1",
};
const original = "def north(value):\n    return value\n" + "\n".repeat(9)
  + "def middle(value):\n    return value * 7\n" + "\n".repeat(9)
  + "def south(value):\n    return value\n";
const ordinaryReplacement = original.replaceAll("return value\n", "return value + 1\n");
const replacement = staged
  ? ordinaryReplacement.replace("    return value + 1\n", "    adjusted = value + 1\n    result = adjusted\n    return result\n")
  : ordinaryReplacement;

function run(args: string[], path?: string) {
  const result = Bun.spawnSync(args, {
    cwd: root, env: path === undefined ? env : { ...env, PATH: path }, timeout: 30_000,
  });
  return { exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}
function succeeds(result: ReturnType<typeof run>) {
  assert.equal(result.exit, 0, result.stderr + result.stdout);
  return result.stdout;
}
function git(...args: string[]) {
  return succeeds(run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args]));
}
function reference(...args: string[]) {
  return run([process.execPath, cli, ...args]);
}
function rust(...args: string[]) {
  return run([native, ...args], gitPath);
}
function retained() {
  return [
    readFileSync(state), readFileSync(db), readFileSync(join(root, ".git", "index")),
    readFileSync(python), readFileSync(ignore),
  ] as const;
}

try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(gitPath);
  symlinkSync(gitBinary, join(gitPath, "git"));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  writeFileSync(ignore, ".semctx/\n# Initial config\n");
  writeFileSync(python, original.replace("* 7", "* 6"));
  git("add", "-f", ".gitignore", "service.py");
  git("commit", "-qm", "initial");
  writeFileSync(ignore, ".semctx/\n");
  writeFileSync(python, original);
  git("add", ".gitignore", "service.py");
  git("commit", "-qm", "update service");
  succeeds(reference("index", "--record", "--json"));
  writeFileSync(python, replacement);
  if (staged) git("add", "service.py");
  assert.equal(git("diff", "HEAD", "--unified=0").match(/^@@ /gmu)?.length, 2);
  succeeds(reference("index", "--record", "--json"));
  assert.match(succeeds(reference("status", "--json")), /"verdict":\s*"DIRTY_KNOWN"/u);
  const known = retained();
  const report: unknown = JSON.parse(succeeds(reference("verify", "diff", "--json")));
  assert(report !== null && typeof report === "object");
  assert.deepEqual(Reflect.get(report, "changedFiles"), ["service.py"]);
  const north = { id: "sym:function:service.py:north", name: "north", kind: "function", file: "service.py" };
  const south = { id: "sym:function:service.py:south", name: "south", kind: "function", file: "service.py" };
  assert.deepEqual(Reflect.get(report, "changedSymbols"), staged ? [north] : [north, south]);
  assert.deepEqual(Reflect.get(report, "coChangedFiles"), [
    { file: "service.py", coChanged: [{ file: ".gitignore", commits: 2 }] },
  ]);
  for (const flags of [[], ["--json"], ["--strict", "--json"], ["--format", "github"]]) {
    const sourceFlags = staged ? ["--staged"] : [];
    const expected = reference("verify", "diff", ...sourceFlags, ...flags);
    assert.equal(expected.exit, flags.includes("--strict") ? 3 : 0);
    assert.deepEqual(rust("verify", "diff", ...sourceFlags, ...flags), expected);
    assert.deepEqual(retained(), known);
  }
  function recordedDiff(result: ReturnType<typeof run>) {
    const [current, ...other] = retained();
    assert.deepEqual(other, known.slice(1));
    const clockPattern = /"recordedAt": "(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z)"/u;
    const previous = known[0].toString();
    const next = current.toString();
    const stamp = next.match(clockPattern)?.[1];
    assert(typeof stamp === "string");
    assert.notEqual(stamp, previous.match(clockPattern)?.[1]);
    assert.match(next, /"verdict": "WARN"/u);
    assert.equal(next.replace(clockPattern, "<clock>"), previous.replace(clockPattern, "<clock>"));
    return result;
  }
  for (const flags of [[], ["--json"], ["--strict", "--json"], ["--format", "github"]]) {
    const args = ["verify", "diff", "--record", ...flags];
    const expected = recordedDiff(reference(...args));
    assert.equal(expected.exit, flags.includes("--strict") ? 3 : 0);
    writeFileSync(state, known[0]);
    assert.deepEqual(recordedDiff(rust(...args)), expected);
    writeFileSync(state, known[0]);
  }
  assert.notEqual(rust("index", "--record", "--json").exit, 0);
  assert.deepEqual(retained(), known);

  writeFileSync(state, known[0].toString().trim());
  const reformatted = retained();
  assert.notEqual(rust("verify", "diff", "--record", "--json").exit, 0);
  assert.deepEqual(retained(), reformatted);
  writeFileSync(state, known[0]);

  writeFileSync(python, replacement.replace("return value + 1", "return value + 2"));
  const stale = retained();
  assert.notEqual(rust("verify", "diff", "--record", "--json").exit, 0);
  assert.deepEqual(retained(), stale);
  writeFileSync(python, replacement);
  if (staged) {
    const args = ["verify", "diff", "--staged", "--record", "--json"];
    assert.equal(reference(...args).exit, 1);
    assert.deepEqual(rust(...args), reference(...args));
    assert.deepEqual(retained(), known);
  }

  writeFileSync(python, replacement.replace("def middle", "def extra(value):\n    return value\n\ndef middle"));
  if (staged) git("add", "service.py");
  const mixedPatch = git("diff", "HEAD", "--unified=0");
  assert.equal(mixedPatch.match(/^@@ /gmu)?.length, 3);
  assert.match(mixedPatch, /^@@ -\d+,0 \+\d+,\d+ @@/mu);
  succeeds(reference("index", "--record", "--json"));
  const unsupported = retained();
  assert.equal(rust("verify", "diff", "--json").exit, 2);
  assert.notEqual(rust("verify", "diff", "--record", "--json").exit, 0);
  assert.deepEqual(retained(), unsupported);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
