import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [launcher, mode] = process.argv.slice(2);
assert(typeof launcher === "string" && (mode === "staged" || mode === "unstaged" || mode === "mixed"));
const native = resolve(launcher);
const cli = resolve("apps/cli/src/index.ts");
const gitBinary = Bun.which("git");
assert(gitBinary);
const temporary = mkdtempSync(join(tmpdir(), "semctx-python-two-file-"));
const root = join(temporary, "fixture");
const gitPath = join(temporary, "bin");
const workspace = join(root, ".semctx");
const files = [
  ["helpers.py", "def helper(value):\n    return value * 7\n", "def helper(value):\n    return value * 8\n"],
  ["service.py", "def service(value):\n    return value\n", "def service(value):\n    return value + 1\n"],
] as const;
const paths = files.map(([path]) => path);
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name))),
  GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1",
};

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
    readFileSync(join(workspace, "semctx.db")),
    readFileSync(join(workspace, "verification-state.json")),
    readFileSync(join(root, ".git", "index")),
    ...files.map(([path]) => readFileSync(join(root, path))),
  ];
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
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  for (const [path, original] of files) writeFileSync(join(root, path), original);
  git("add", "-f", ".gitignore", ...paths);
  git("commit", "-qm", "initial");
  succeeds(reference("index", "--record", "--json"));
  for (const [path, , replacement] of files) writeFileSync(join(root, path), replacement);
  if (mode === "staged") git("add", ...paths);
  if (mode === "mixed") git("add", "service.py");
  const cleanIncumbent = retained();
  for (const args of mode === "mixed" ? [["index"], ["index", "--record", "--json"]] : [["index"]]) {
    assert.notEqual(rust(...args).exit, 0);
    assert.deepEqual(retained(), cleanIncumbent);
  }
  succeeds(reference("index", "--record", "--json"));
  assert.match(succeeds(reference("status", "--json")), /"verdict":\s*"DIRTY_KNOWN"/u);
  const known = retained();
  const report: unknown = JSON.parse(succeeds(reference("verify", "diff", "--json")));
  assert(report !== null && typeof report === "object");
  assert.deepEqual(Reflect.get(report, "changedFiles"), paths);
  assert.deepEqual(Reflect.get(report, "changedSymbols"), [
    { id: "sym:function:helpers.py:helper", name: "helper", kind: "function", file: "helpers.py" },
    { id: "sym:function:service.py:service", name: "service", kind: "function", file: "service.py" },
  ]);
  const source = mode === "unstaged" ? [] : ["--staged"];
  const sources = mode === "mixed" ? [[], source] : [source];
  if (mode === "mixed") {
    const stagedReport: unknown = JSON.parse(succeeds(reference("verify", "diff", "--staged", "--json")));
    assert(stagedReport !== null && typeof stagedReport === "object");
    assert.deepEqual(Reflect.get(stagedReport, "changedFiles"), ["service.py"]);
    assert.deepEqual(Reflect.get(stagedReport, "changedSymbols"), [
      { id: "sym:function:service.py:service", name: "service", kind: "function", file: "service.py" },
    ]);
  }
  for (const sourceFlags of sources) {
    for (const flags of [[], ["--json"], ["--strict", "--json"], ["--format", "github"]]) {
      const args = ["verify", "diff", ...sourceFlags, ...flags];
      const expected = reference(...args);
      assert.equal(expected.exit, flags.includes("--strict") ? 3 : 0);
      assert.deepEqual(rust(...args), expected);
      assert.deepEqual(retained(), known);
    }
  }
  for (const args of [
    ["index", "--record", "--json"], ["index"],
    ...(mode === "mixed" ? [["verify", "diff", "--record", "--json"], ["status", "--json"], ["index-health"]] : []),
  ]) {
    assert.notEqual(rust(...args).exit, 0);
    assert.deepEqual(retained(), known);
  }
  if (mode !== "unstaged") {
    const args = ["verify", "diff", "--staged", "--record", "--json"];
    assert.equal(reference(...args).exit, 1);
    assert.deepEqual(rust(...args), reference(...args));
    assert.deepEqual(retained(), known);
  }

  const [path, original, replacement] = files[0];
  writeFileSync(join(root, path), replacement.replace("* 8", "* 9"));
  const stale = retained();
  assert.equal(rust("verify", "diff", ...source, "--json").exit, 2);
  assert.deepEqual(retained(), stale);

  writeFileSync(join(root, path), original + "\n\ndef extra(value):\n    return value\n");
  if (mode === "staged") git("add", ...paths);
  assert.match(git("diff", "HEAD", "--unified=0"), /^@@ -\d+,0 \+\d+,\d+ @@/mu);
  succeeds(reference("index", "--record", "--json"));
  const unsupported = retained();
  assert.equal(rust("verify", "diff", ...source, "--json").exit, 2);
  assert.deepEqual(retained(), unsupported);

  if (mode === "mixed") {
    writeFileSync(join(root, path), replacement);
    const [stagedPath, , stagedReplacement] = files[1];
    writeFileSync(join(root, stagedPath), stagedReplacement.replace("+ 1", "+ 2"));
    assert.match(git("status", "--short"), /^MM service\.py$/mu);
    succeeds(reference("index", "--record", "--json"));
    const overlapping = retained();
    for (const sourceFlags of sources) {
      assert.equal(rust("verify", "diff", ...sourceFlags, "--json").exit, 2);
      assert.deepEqual(retained(), overlapping);
    }
  }
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
