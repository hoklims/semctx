import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { indexRepository, proposeTargetArchitecture } from "@semantic-context/app-services";
import { initWorkspace } from "@semantic-context/repository-store";

const [, scenario] = process.argv.slice(2);
const fixed = process.env.SEMCTX_TARGET_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-target-proposal-")));
const root = join(scratch, "repository");
assert.equal(Bun.version, "1.4.3");
assert.ok(["workspace", "scaffold", "empty-dirs", "valid-target", "out-of-schema-json", "authored-sem", "linked-json"].includes(scenario ?? ""));
for (const name of Object.keys(process.env)) {
  if (/^(?:GIT$|GIT_|GCM_)/iu.test(name)) delete process.env[name];
}
const gitConfig = join(scratch, "gitconfig");
writeFileSync(gitConfig, "");
Object.assign(process.env, { GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });
const indexedAt = "2026-03-04T05:06:07.000Z";
const proposal = (elements: Parameters<typeof proposeTargetArchitecture>[1]["elements"]): Parameters<typeof proposeTargetArchitecture>[1] => ({
  schemaVersion: 1, targetId: "target.account", revision: 1, statement: "  Preserve account identity  ",
  elements, relations: [], preservedInvariantIds: [],
});
const artifactPath = ".semctx/semantic/targets/target.account/r1.target.json";
function seed() {
  const git = Bun.which("git");
  assert.ok(git);
  const run = (...args: string[]) => {
    const result = Bun.spawnSync([git, ...args], { cwd: root, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
    });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  };
  mkdirSync(join(root, "src"), { recursive: true });
  writeFileSync(join(root, "src/schema.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n/.semctx/semantic/targets/\n");
  run("init", "-qb", "main");
  run("config", "core.autocrlf", "false");
  initWorkspace(root);
  if (scenario === "scaffold") {
    const semantic = join(root, ".semctx/semantic");
    mkdirSync(join(semantic, "changes"), { recursive: true });
    mkdirSync(join(root, ".semctx/working"));
    for (const kind of ["assumptions", "decisions", "evidence", "goals", "invariants", "unknowns"]) {
      writeFileSync(join(semantic, kind + ".sem"), "# Empty fixture scaffold\n");
    }
  }
  run("add", "-f", ".gitignore", ".semctx/config.json", "src",
    ...(scenario === "scaffold" ? [".semctx/semantic"] : []));
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  indexRepository(root, indexedAt);
  return run;
}

function contents(directory = root, prefix = ""): Map<string, string> {
  const values = new Map<string, string>();
  for (const entry of readdirSync(directory, { withFileTypes: true }).sort((a, b) => a.name < b.name ? -1 : a.name === b.name ? 0 : 1)) {
    const path = prefix + entry.name;
    if (path === ".git") continue;
    const location = join(directory, entry.name);
    if (entry.isDirectory()) {
      values.set(path + "/", "directory");
      for (const [nested, bytes] of contents(location, path + "/")) values.set(nested, bytes);
    } else if (entry.isSymbolicLink()) {
      values.set(path, readlinkSync(location));
    } else {
      assert.ok(entry.isFile());
      values.set(path, readFileSync(location).toString("base64"));
    }
  }
  return values;
}
try {
  const git = seed();
  const native = process.env["SEMCTX_STATUS_PROOF"];
  const gitExecutable = Bun.which("git");
  assert.ok(gitExecutable);
  const gitOnly = join(scratch, "git-only");
  mkdirSync(gitOnly);
  symlinkSync(realpathSync.native(gitExecutable), join(gitOnly, "git"));
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  const targetDir = join(root, ".semctx/semantic/targets/target.account");
  if (scenario !== "workspace" && scenario !== "scaffold") mkdirSync(targetDir, { recursive: true });
  if (["valid-target", "out-of-schema-json", "authored-sem", "linked-json"].includes(scenario ?? "")) {
    assert.equal(proposeTargetArchitecture(root, proposal([])).relativePath, artifactPath);
  }
  if (scenario === "out-of-schema-json") writeFileSync(join(targetDir, "r2.target.json"), "{\"schemaVersion\":999}\n");
  if (scenario === "authored-sem") writeFileSync(join(targetDir, "actual.sem"), "goal goal.fixture.account\n  statement: Keep account identity\n");
  if (scenario === "linked-json") symlinkSync("r1.target.json", join(targetDir, "r2.target.json"));
  assert.equal(git("status", "--porcelain", "--untracked-files=all"), "");
  const head = git("rev-parse", "HEAD");
  const index = readFileSync(join(root, ".git/index"));
  const database = readFileSync(join(root, ".semctx/semctx.db"));
  const before = contents();
  const args = ["status", "--json"];
  const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
  const child = native === undefined
    ? Bun.spawnSync([process.execPath, cli, ...args], { cwd: root, stdout: "pipe", stderr: "pipe" })
    : Bun.spawnSync([native, ...args], { cwd: root, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, PATH: gitOnly } });
  if (scenario === "authored-sem" || scenario === "linked-json") {
    if (native !== undefined) {
      assert.equal(child.exitCode, 2);
      assert.equal(child.stdout.toString(), "");
      assert.match(child.stderr.toString(), /outside native preview scope/);
    } else if (scenario === "authored-sem") {
      assert.equal(child.exitCode, 3);
      const report = JSON.parse(child.stdout.toString());
      assert.equal(report.verdict, "STALE");
      assert.deepEqual(report.reasons, ["SEMANTIC_MODEL_MISMATCH"]);
    } else {
      assert.equal(child.exitCode, 1);
      assert.match(child.stderr.toString(), /CONFIG_INVALID.*semantic model symlinks are unsupported/);
    }
    console.log(JSON.stringify({ admitted: false }));
    if (process.env["SEMCTX_REFUSAL_TRACE"] === "1") console.error(JSON.stringify({ scenario, exit: child.exitCode, stdout: child.stdout.toString(),
      stderr: child.stderr.toString() }));
  } else {
    assert.equal(child.exitCode, 0, child.stderr.toString() + child.stdout.toString());
    assert.equal(child.stderr.toString(), "");
    const report = JSON.parse(child.stdout.toString());
    assert.equal(report.verdict, "FRESH");
    console.log(JSON.stringify(report));
  }
  if (native !== undefined && scenario === "valid-target") {
    const record = Bun.spawnSync([native, "verify", "diff", "--record", "--json"], {
      cwd: root, stdout: "pipe", stderr: "pipe", env: { ...process.env, PATH: gitOnly },
    });
    assert.equal(record.exitCode, 2);
    assert.equal(record.stdout.toString(), "");
    assert.match(record.stderr.toString(), /outside native preview scope/);
  }
  assert.equal(git("rev-parse", "HEAD"), head);
  assert.deepEqual(readFileSync(join(root, ".git/index")), index);
  assert.deepEqual(readFileSync(join(root, ".semctx/semctx.db")), database);
  assert.deepEqual(contents(), before);
  assert.equal(git("status", "--porcelain", "--untracked-files=all"), "");
} finally { rmSync(scratch, { recursive: true, force: true }); }
