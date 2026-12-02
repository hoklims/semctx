import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { canonicalJson } from "../../../packages/plane-a-internal/src/index";

const native = process.argv[2];
assert(native !== undefined && isAbsolute(native), "expected an absolute path to the installed sidecar");
const temporary = mkdtempSync(join(tmpdir(), "semctx-pinned-python-"));
const root = join(temporary, "repository");
const gitEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(key)),
);
gitEnv["GIT_CONFIG_GLOBAL"] = join(temporary, "gitconfig");
gitEnv["GIT_CONFIG_NOSYSTEM"] = "1";
const nativeEnv = process.platform === "win32" ? { SystemRoot: process.env["SystemRoot"], PATH: "" } : { PATH: "" };
const files = {
  "positive.py": "def positive(): return 1\n",
  "star.py": "from positive import *\nfrom external import *\ndef retained(): return 1\n",
  "truncated.py": "def retained(): return 1\ndef broken(\n",
  "dynamic.py": "from importlib import import_module\nvalue = import_module('positive')\ndef retained(): return 1\n",
  "sys_path.py": "import sys\nsys.path.append('src')\ndef retained(): return 1\n",
};
function run(args: string[], env = gitEnv): string {
  const result = Bun.spawnSync(args, { cwd: root, env });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}
async function runNative() {
  const process = Bun.spawn([native!, root], { cwd: root, env: nativeEnv, stdout: "pipe", stderr: "pipe" });
  assert(process.pid > 0, "expected a spawned native producer");
  const [exit, stdout, stderr] = await Promise.all([
    process.exited, new Response(process.stdout).text(), new Response(process.stderr).text(),
  ]);
  return { exit, stdout, stderr };
}

try {
  mkdirSync(join(root, ".semctx"), { recursive: true });
  const git = ["git", "-c", `core.hooksPath=${temporary}`];
  run([...git, "init", "-q", "-b", "main"]);
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, ".semctx/config.json"), JSON.stringify({
    version: 2,
    selectionMode: "globs-v1",
    languages: { python: "on" },
    include: ["**/*.py"],
    exclude: [],
    docsDirs: [],
    migrationsDirs: [],
    testGlobs: [],
    semanticProvider: "none",
    blockingRules: [],
  }));
  for (const [path, content] of Object.entries(files)) writeFileSync(join(root, path), content);
  run([...git, "add", "-f", ".gitignore", ...Object.keys(files)]);
  run([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);
  run([process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts"), "index", "--json"]);

  const database = new Database(join(root, ".semctx/semctx.db"), { readonly: true });
  try {
    const row = database.query<{ value: string }, [string]>("SELECT value FROM meta WHERE key = ?")
      .get("plane_a_index_snapshot_v1");
    assert(row);
    const snapshot: unknown = JSON.parse(row.value);
    assert(snapshot && typeof snapshot === "object" && "sidecar" in snapshot && "workspace" in snapshot);
    const { sidecar, workspace } = snapshot;
    const observed = await runNative();
    assert.equal(observed.exit, 0, observed.stderr);
    assert.equal(observed.stdout, canonicalJson({ sidecar, workspaceProjection: workspace }) + "\n");
  } finally {
    database.close();
  }

  const source = "#" + "x".repeat(600 * 1024) + "\n";
  writeFileSync(join(root, "over-limit-1.py"), source);
  writeFileSync(join(root, "over-limit-2.py"), source);
  const refused = await runNative();
  assert.equal(refused.exit, 1, refused.stderr);
  assert.equal(refused.stdout, "");
  assert.match(refused.stderr, /^Error: Parser\s*$/u);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
