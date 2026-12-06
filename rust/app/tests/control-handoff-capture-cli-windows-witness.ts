import assert from "node:assert/strict";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";

const [candidate, ...extra] = process.argv.slice(2);
assert(extra.length === 0 && (candidate === undefined || isAbsolute(candidate)));
assert.equal(Bun.version, "1.4.3");
const git = Bun.which("git");
assert(git);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-handoff-capture-cli-")));
const fixture = join(scratch, "fixture");
const gitExecutable = realpathSync.native(git);
const gitOnly = process.platform === "win32" ? dirname(gitExecutable) : join(scratch, "git-only");
if (process.platform !== "win32") {
  mkdirSync(gitOnly);
  symlinkSync(gitExecutable, join(gitOnly, "git"));
}
assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
assert.equal(Bun.which("node", { PATH: gitOnly }), null);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const reference = [process.execPath, cli];
const witness = resolve(import.meta.dir, "../../../packages/mcp-server/test/control-resume-v2-witness.ts");
const sanitized = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_ROOT$|SEMCTX_CONTROL_RESUME_V2_)/iu.test(name)));
const emptyGitConfig = join(scratch, "empty.gitconfig");
writeFileSync(emptyGitConfig, "");
const env = { ...sanitized, NO_COLOR: "1", PATH: gitOnly,
  GIT_CONFIG_GLOBAL: emptyGitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" };

function run(command: string[], input: string, root: string | undefined, cwd: string, json: boolean) {
  const result = Bun.spawnSync([...command, "control", "handoff", input,
    ...(root === undefined ? [] : ["--root", root]), ...(json ? ["--json"] : [])],
  { cwd, env, stdout: "pipe", stderr: "pipe", timeout: 30_000 });
  assert.equal(result.signalCode, undefined);
  return { exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function expect(result: ReturnType<typeof run>, exit: number, status: string, reasons: string[] = []) {
  assert.equal(result.exit, exit, result.stderr);
  assert.equal(result.stderr, "");
  const report = JSON.parse(result.stdout);
  assert.equal(report.operation, "capture");
  assert.equal(report.status, status);
  assert.deepEqual(report.reasonCodes, reasons);
  return report;
}

try {
  const seeded = Bun.spawnSync([process.execPath, witness, "legacy", "seed-capture"], {
    cwd: scratch, env: { ...env, SEMCTX_CONTROL_RESUME_V2_FIXTURE: fixture }, timeout: 30_000,
  });
  assert.equal(seeded.exitCode, 0, seeded.stderr.toString());
  const { root, request } = JSON.parse(seeded.stdout.toString());
  const external = join(scratch, "request.json");
  const relative = join(".semctx", "working", "fixture-command.json");
  const internal = join(root, relative);
  for (const filename of [external, internal]) writeFileSync(filename, JSON.stringify(request));
  const destination = join(root, ".semctx", "working", "handoffs", "v2");
  const empty = join(scratch, "empty");
  mkdirSync(empty);
  const none = run(reference, external, empty, scratch, true);
  expect(none, 0, "NO_OP", ["NON_SEMCTX_REPOSITORY"]);
  if (candidate) assert.deepEqual(run([candidate], external, empty, scratch, true), none);
  assert.deepEqual(readdirSync(empty), []);
  mkdirSync(join(empty, ".semctx", "semantic"), { recursive: true });
  const unready = run(reference, external, empty, scratch, true);
  expect(unready, 3, "REFUSED", ["SEMCTX_REPOSITORY_UNREADY"]);
  if (candidate) assert.deepEqual(run([candidate], external, empty, scratch, true), unready);
  assert.deepEqual(readdirSync(join(empty, ".semctx")), ["semantic"]);

  const observed = ["src/value.sql", ".git/index", ".semctx/config.json", ".semctx/semctx.db", relative];
  const snapshot = () => observed.map(file => readFileSync(join(root, file)));
  const before = snapshot();
  const captured = run(reference, external, root, scratch, true);
  const { capsule } = expect(captured, 0, "CAPTURED");
  assert.equal(capsule.executionAuthority, "none");
  const record = join(destination, capsule.capsuleHash.slice(7) + ".json");
  const bytes = readFileSync(record);
  assert.deepEqual(run(reference, relative, undefined, root, false), captured);
  rmSync(record);
  assert.deepEqual(readdirSync(destination), []);
  if (candidate) {
    assert.deepEqual(run([candidate], external, root, scratch, true), captured);
    assert.deepEqual(readFileSync(record), bytes);
    const published = lstatSync(record, { bigint: true });
    assert.deepEqual(run([candidate], relative, undefined, root, false), captured);
    const repeated = lstatSync(record, { bigint: true });
    assert.equal(repeated.ino, published.ino);
    assert.equal(repeated.mtimeNs, published.mtimeNs);
    assert.deepEqual(readFileSync(record), bytes);
  } else {
    assert.deepEqual(run(reference, external, root, scratch, true), captured);
  }
  writeFileSync(record, "{}");
  const bad = run(reference, external, root, scratch, true);
  expect(bad, 3, "REFUSED", ["HANDOFF_RECORD_INVALID"]);
  if (candidate) assert.deepEqual(run([candidate], external, root, scratch, true), bad);
  assert.equal(readFileSync(record, "utf8"), "{}");
  assert.deepEqual(readdirSync(destination), [basename(record)]);
  assert.deepEqual(snapshot(), before);
  assert(!existsSync(join(root, ".semctx", "verification-state.json")));
  console.log(JSON.stringify({ explicitRoot: true, cwdRelative: true, noOp: true, unready: true, immutableRecord: true }));
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
