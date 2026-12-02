import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const launcher = process.argv[2];
assert(typeof launcher === "string");
const native = resolve(launcher);
const cli = resolve("apps/cli/src/index.ts");
const gitBinary = Bun.which("git");
assert(gitBinary);
const temporary = mkdtempSync(join(tmpdir(), "semctx-python-dirty-impact-"));
const root = join(temporary, "fixture");
const gitPath = join(temporary, "git-bin");
const workspace = join(root, ".semctx");
const python = join(root, "service.py");
const ignore = join(root, ".gitignore");
const state = join(workspace, "verification-state.json");
const db = join(workspace, "semctx.db");
const output = join(temporary, "impact.json");
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name))),
  GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1",
};
const original = "def service(value):\n    return value\n";
const replacement = original.replace("return value", "return value + 1");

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
  return {
    bytes: [db, state, python, ignore, join(root, ".git", "index")].map(path => readFileSync(path)),
    entries: readdirSync(workspace).sort(),
  };
}
function readReport(result: ReturnType<typeof run>) {
  const report: unknown = JSON.parse(succeeds(result));
  assert(report !== null && typeof report === "object");
  return report;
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
  writeFileSync(ignore, ".semctx/\n");
  writeFileSync(python, original);
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  git("add", "-f", ".gitignore", "service.py");
  git("commit", "-qm", "initial");
  succeeds(reference("index", "--record", "--json"));
  writeFileSync(python, replacement);
  const stale = retained();
  assert.match(succeeds(reference("impact", "diff", "--json")), /"rangeSide": "old"/u);
  assert.equal(rust("impact", "diff", "--json").exit, 2);
  assert.deepEqual(retained(), stale);

  succeeds(reference("index", "--record", "--json"));
  assert.match(succeeds(reference("status", "--json")), /"verdict":\s*"DIRTY_KNOWN"/u);
  const bound = retained();
  const report = readReport(reference("impact", "diff", "--json"));
  assert.deepEqual(Reflect.get(report, "changes"), {
    files: [{ path: "service.py", status: "modified", hunks: 1, coverage: { status: "analyzed", language: "python" } }],
    units: [{
      id: "sym:function:service.py:service", kind: "symbol", file: "service.py", side: "new",
      lines: [{ start: 2, end: 2 }], names: ["service"], declarationKind: "function", exported: null, behavioral: true,
    }],
  });
  assert.deepEqual(Reflect.get(report, "explicitlyUnaffected"), []);
  assert.match(JSON.stringify(report), /"REVERSE_REACH_NOT_MODELED"/u);
  for (const flags of [[], ["--json"], ["--format", "text"], ["--format", "json"]]) {
    const args = ["impact", "diff", ...flags];
    assert.deepEqual(rust(...args), reference(...args));
    assert.deepEqual(retained(), bound);
  }
  for (const args of [
    ["impact", "diff", "--output", output],
    ["impact", "diff", "--base", "HEAD", "--json"],
    ["impact", "diff", "--staged", "--json"],
  ]) {
    assert.equal(rust(...args).exit, 2);
    assert.deepEqual(retained(), bound);
  }
  assert.equal(existsSync(output), false);

  writeFileSync(python, original.replace("value):", "value=0):"));
  succeeds(reference("index", "--record", "--json"));
  const unsupported = retained();
  assert.equal(rust("impact", "diff", "--json").exit, 2);
  assert.deepEqual(retained(), unsupported);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
