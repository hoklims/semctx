import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fingerprintPlaneAIndexSnapshot } from "../../../packages/app-services/src/freshness.ts";
import { serializeControlReport } from "../../../packages/control-model/src/canonical.ts";

const [binary, checkout, ...extra] = process.argv.slice(2);
assert(binary && checkout && extra.length === 0, "expected <installed semctx> <sort-array-objects checkout>");
const native = realpathSync(binary);
const upstream = realpathSync(checkout);
const git = which("git");
assert(git);
assert.equal(process.versions.bun, "1.4.3");
const head = "03eb2100fc59b8f6e57c7e8f205a19a0634a3708";
const tree = "0d6294653ea793f5d1e047f56ed0e62ded0e80a5";
const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-public-typescript-")));
const fixture = join(root, "sort-array-objects");
const gitOnly = join(root, "git-only");
const temp = join(root, "tmp");
const workspaces = [temp, join(root, "cache"), join(root, "config"), join(root, "data"), join(root, "state")];
const env = { PATH:gitOnly, NO_COLOR:"1", GIT_CONFIG_NOSYSTEM:"1", GIT_CONFIG_GLOBAL:"/dev/null", GIT_OPTIONAL_LOCKS:"0", BUN_RUNTIME_TRANSPILER_CACHE_PATH:"0",
  TMPDIR:temp, XDG_CACHE_HOME:workspaces[1], XDG_CONFIG_HOME:workspaces[2], XDG_DATA_HOME:workspaces[3], XDG_STATE_HOME:workspaces[4] };
const repo = resolve(import.meta.dir, "../../..");
const bun = [process.execPath, join(repo, "apps/cli/src/index.ts")];
const preview = "--legacy-typescript-index-preview";
const database = join(fixture, ".semctx/semctx.db");
const verificationState = join(fixture, ".semctx/verification-state.json");
const hash = bytes => createHash("sha256").update(bytes).digest("hex");

function run(argv, cwd = fixture) {
  const result = spawnSync(argv, { cwd, env });
  return { code:result.exitCode, out:result.stdout.toString(), err:result.stderr.toString() };
}

function gitOutput(cwd, ...args) {
  const result = spawnSync([git, "-c", "maintenance.auto=false", ...args], { cwd, env });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  assert.equal(result.stderr.toString(), "");
  return result.stdout;
}

function inventory(dir) {
  return readdirSync(dir, {recursive:true}).sort().map(name => {
    const path = join(dir, name);
    const info = lstatSync(path, {bigint:true});
    assert(info.isDirectory() || info.isFile(), name);
    return [name, info.mode.toString(), info.mtimeNs.toString(), info.isFile() ? hash(readFileSync(path)) : null];
  });
}

function withoutPublicationEffects(rows, context = false, record = false) {
  return rows.filter(([name])=>name!==".semctx/semctx.db" && !(record && name===".semctx/verification-state.json") && !(context && (name===".semctx/context-packs" || name.startsWith(".semctx/context-packs/"))))
    .map(row=>row[0]===".semctx" ? [row[0],row[1],row[3]] : row);
}

function verifyCheckout(dir) {
  assert(lstatSync(join(dir, ".git")).isDirectory());
  assert.equal(gitOutput(dir, "rev-parse", "HEAD").toString().trimEnd(), head, "unexpected upstream HEAD");
  assert.equal(gitOutput(dir, "rev-parse", "HEAD^{tree}").toString().trimEnd(), tree, "unexpected upstream tree");
  assert.equal(gitOutput(dir, "rev-parse", "--is-shallow-repository").toString().trimEnd(), "false");
  assert.equal(gitOutput(dir, "status", "--porcelain", "--untracked-files=all").toString(), "");
  const entries = gitOutput(dir, "ls-tree", "-r", "-z", "HEAD").toString().split("\0").filter(Boolean);
  assert.equal(entries.length, 8);
  for (const entry of entries) {
    const match = /^100644 blob ([0-9a-f]{40})\t([^\r\n\t]+)$/u.exec(entry);
    assert(match, entry);
    const [, oid, name] = match;
    const info = lstatSync(join(dir, name));
    assert(info.isFile() && (info.mode & 0o111) === 0, name);
    assert.deepEqual(readFileSync(join(dir, name)), gitOutput(dir, "cat-file", "blob", oid));
  }
  assert.deepEqual(inventory(dir).filter(([name])=>name!==".git" && !name.startsWith(".git/")).map(([name])=>name),
    [".gitignore", ".npmignore", "LICENSE", "README.md", "package-lock.json", "package.json", "src", "src/index.ts", "tsconfig.json"]);
}

function sqlite(seal) {
  const reader = new Database(database, {readonly:true});
  try {
    const names = ["claims", "context_packs", "edges", "evidence", "meta", "nodes", "task_frames"];
    assert.deepEqual(reader.query("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").all().map(row=>row.name), names);
    const rows = Object.fromEntries(names.map(name=>[name, reader.query(`SELECT * FROM ${name} ORDER BY 1`).all()]));
    const metadata = Object.fromEntries(rows.meta.map(row=>[row.key,row.value]));
    assert.equal(Object.keys(metadata).length, 10);
    assert.equal(metadata.indexed_at, seal.indexedAt);
    assert.equal(fingerprintPlaneAIndexSnapshot(metadata.plane_a_index_snapshot_v1), seal.planeAIndexSnapshotHash);
    assert.equal(seal.indexedPlaneAIndexSnapshotHash, seal.planeAIndexSnapshotHash);
    assert.equal(metadata.indexed_repository_graph_hash, seal.repositoryGraphHash);
    const {sealHash,...payload} = seal;
    assert.equal(sealHash, "sha256:"+hash("semctx:control-freshness-seal:v1\0"+serializeControlReport(payload)));
    return rows;
  } finally { reader.close(); }
}

function index(argv, record, replacing = false) {
  const before = inventory(fixture);
  const result = run(argv);
  const after = inventory(fixture);
  if (result.code !== 0) assert.deepEqual(after, before, "refused index changed the fixture");
  assert.equal(result.code, 0, result.err);
  assert.equal(result.err, "");
  assert.deepEqual(withoutPublicationEffects(after,false,record), withoutPublicationEffects(before,false,record));
  const expectedFiles = ["config.json", "semctx.db"];
  if (record) expectedFiles.push("verification-state.json");
  if (replacing) expectedFiles.push("context-packs");
  assert.deepEqual(readdirSync(join(fixture,".semctx")).sort(), expectedFiles.sort());
  const report = JSON.parse(result.out);
  assert.deepEqual([report.nodes,report.edges,report.evidence,report.claims], [6,6,9,1]);
  const state = record ? readFileSync(verificationState,"utf8") : undefined;
  if (state !== undefined) {
    const parsed = JSON.parse(state);
    assert.equal(parsed.version,3);
    assert.equal(parsed.headCommit,head);
    assert.equal(parsed.recordedAt,report.freshnessSeal.indexedAt);
    assert.equal(parsed.verdict,"PASS");
    assert.equal(report.verification.recorded,true);
    assert.equal(report.verification.report.verdict,parsed.verdict);
  }
  return { out:result.out, mode:lstatSync(database).mode, seal:report.freshnessSeal, rows:sqlite(report.freshnessSeal),
    verification:report.verification?.report, state, stateMode:record ? lstatSync(verificationState).mode : undefined };
}

function compare(actual, expected) {
  assert.equal(actual.mode, expected.mode, "SQLite file mode");
  const normalize = text => ["indexedAt","planeAIndexSnapshotHash","sealHash"].reduce(
    (value,key)=>value.replaceAll(actual.seal[key],expected.seal[key]), text);
  assert.equal(normalize(actual.out), expected.out);
  assert.equal(actual.stateMode,expected.stateMode,"verification state file mode");
  assert.equal(actual.state === undefined ? undefined : normalize(actual.state), expected.state);
  for (const name of Object.keys(expected.rows)) {
    if (name!=="meta") assert.deepEqual(actual.rows[name], expected.rows[name], name);
  }
  for (const [i,row] of actual.rows.meta.entries()) {
    const expectedRow = expected.rows.meta[i];
    assert.equal(row.key, expectedRow.key);
    const value = normalize(row.value);
    if (row.key.endsWith("_v1")) assert.deepEqual(JSON.parse(value), JSON.parse(expectedRow.value), row.key);
    else assert.equal(value, expectedRow.value, row.key);
  }
}

function reads(current) {
  for (const [args,code] of [[ ["status","--json"],0 ],[ ["verify","diff","--format","json","--fail-on","none"],0 ],[ ["index-health","--json"],2 ]]) {
    const before = inventory(fixture);
    const reference = run([...bun,...args]);
    assert.equal(reference.code,code,reference.err);
    assert.deepEqual(inventory(fixture),before);
    assert.deepEqual(run([native,...args,preview]),reference);
    assert.deepEqual(inventory(fixture),before);
    if (current.verification && args[0]==="verify") assert.deepEqual(JSON.parse(reference.out),current.verification);
  }
}

function context(record) {
  const before = inventory(fixture);
  const task = run([...bun,"task","create","--text","Check the exported public API contract for SortOrder"]);
  assert.equal(task.code,0,task.err);
  const prepared = run([...bun,"context","prepare","--json"]);
  assert.equal(prepared.code,0,prepared.err);
  const pack = JSON.parse(prepared.out);
  const workspace = join(fixture,".semctx");
  assert.deepEqual(readdirSync(workspace).sort(),record
    ? ["config.json","context-packs","semctx.db","verification-state.json"] : ["config.json","context-packs","semctx.db"]);
  assert.match(pack.taskFrame.id,/^task:[0-9a-f]{8}$/u);
  const taskFile = pack.taskFrame.id.replace(":", "_");
  assert.deepEqual(readdirSync(join(workspace,"context-packs")).sort(), [taskFile+".json",taskFile+".md"]);
  assert.deepEqual(withoutPublicationEffects(inventory(fixture),true),withoutPublicationEffects(before,true));
  assert.deepEqual(pack.authoritativeClaims.map(claim=>claim.id), ["claim:contract:exported-type-sortorder-is-a-public-comp-686626bb"]);
  return {claims:pack.authoritativeClaims, explanations:pack.priorityExplanations};
}

let upstreamBefore;
try {
  mkdirSync(gitOnly);
  for (const path of workspaces) mkdirSync(path);
  symlinkSync(git, join(gitOnly,"git"));
  assert.equal(which("bun",{PATH:gitOnly}), null);
  assert.equal(which("node",{PATH:gitOnly}), null);
  verifyCheckout(upstream);
  upstreamBefore = inventory(upstream);
  const clone = run([git,"-c","maintenance.auto=false","clone","-q","--template=","--local","--upload-pack=git upload-pack","--no-hardlinks","--no-tags","--no-checkout","--",upstream,fixture], root);
  assert.deepEqual(clone,{code:0,out:"",err:""});
  gitOutput(fixture,"checkout","-q","--detach",head);
  verifyCheckout(fixture);
  const workspace = join(fixture,".semctx");
  mkdirSync(workspace);
  copyFileSync(join(repo,"packages/core/src/config-defaults-v1.json"), join(workspace,"config.json"));
  mkdirSync(join(fixture,".git/hooks"),{recursive:true});
  mkdirSync(join(fixture,".git/info"),{recursive:true});
  writeFileSync(join(fixture,".git/info/exclude"),".semctx/\n");
  assert.equal(gitOutput(fixture,"status","--porcelain").toString(), "");
  for (const record of [false,true]) {
    const mode = record ? "record" : "plain";
    const recordArgs = record ? ["--record"] : [];
    const expected = index([...bun,"index","--json",...recordArgs],record);
    const expectedPack = context(record);
    renameSync(database,join(root,`reference-${mode}.db`));
    renameSync(join(workspace,"context-packs"),join(root,`reference-${mode}-packs`));
    if (record) renameSync(verificationState,join(root,"reference-v3.json"));
    const nativeRecordArgs = record ? [...recordArgs,"--legacy-typescript-record-preview"] : [];
    const actual = index([native,"index","--json",preview,...nativeRecordArgs],record);
    compare(actual,expected);
    reads(actual);
    assert.deepEqual(context(record),expectedPack);
    if (record) {
      const incumbent = sqlite(actual.seal);
      assert.equal(incumbent.task_frames.length,1);
      assert.equal(incumbent.context_packs.length,1);
      const originalDatabase = join(root,"incumbent.db");
      copyFileSync(database,originalDatabase);
      const priorState = readFileSync(verificationState,"utf8");
      const refuseWithoutEffects = (args, reason) => {
        const before = inventory(fixture);
        const result = run([native,"index","--json",preview,...args]);
        assert.equal(result.code,1);
        assert.equal(result.out,"");
        assert.match(result.err,reason);
        assert.deepEqual(inventory(fixture),before);
      };
      refuseWithoutEffects([],/first index requires/u);
      writeFileSync(verificationState,priorState.replace(actual.seal.indexedAt,"2020-01-01T00:00:00.000Z"));
      refuseWithoutEffects(nativeRecordArgs,/prior timestamp does not bind/u);
      writeFileSync(verificationState,priorState);
      const gitEntry = join(gitOnly,"git");
      const shellQuote = value => "'" + value.replaceAll("'", "'\\''") + "'";
      for (const suffix of ["-wal","-shm","-journal"]) {
        const sidecar = database + suffix;
        const marker = `staged v3 witness ${suffix}`;
        rmSync(gitEntry);
        writeFileSync(gitEntry, `#!/bin/sh
for staged in ${shellQuote(workspace)}/.verification-state-*; do
  if test -f "$staged"; then
    printf %s ${shellQuote(marker)} > ${shellQuote(sidecar)}
  fi
done
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
        const before = inventory(fixture);
        const result = run([native,"index","--json",preview,...nativeRecordArgs]);
        rmSync(gitEntry);
        symlinkSync(git,gitEntry);
        assert.equal(result.code,1);
        assert.match(result.err,/index rebuilt but evidence was not recorded: ActiveSidecars/u);
        assert.deepEqual(JSON.parse(result.out),{indexRebuilt:true,evidenceRecorded:false,cause:"ActiveSidecars"});
        assert.equal(readFileSync(sidecar,"utf8"),marker);
        rmSync(sidecar);
        assert.deepEqual(withoutPublicationEffects(inventory(fixture)),withoutPublicationEffects(before));
        assert.notEqual(hash(readFileSync(database)),hash(readFileSync(originalDatabase)));
        copyFileSync(originalDatabase,database);
      }
      const expectedReplacement = index([...bun,"index","--json",...recordArgs],true,true);
      copyFileSync(originalDatabase,database);
      writeFileSync(verificationState,priorState);
      const actualReplacement = index([native,"index","--json",preview,...nativeRecordArgs],true,true);
      assert(actualReplacement.seal.indexedAt > actual.seal.indexedAt);
      compare(actualReplacement,expectedReplacement);
      for (const table of ["task_frames","context_packs"]) assert.deepEqual(actualReplacement.rows[table],incumbent[table]);
      reads(actualReplacement);
    }
    renameSync(database,join(root,`native-${mode}.db`));
    renameSync(join(workspace,"context-packs"),join(root,`native-${mode}-packs`));
    if (record) renameSync(verificationState,join(root,"native-v3.json"));
  }
  assert.equal(gitOutput(fixture,"status","--porcelain").toString(), "");
  for (const path of workspaces) assert.deepEqual(readdirSync(path), [], path);
  console.log("sort-array-objects 03eb2100: plain and recorded first index, clean recorded replacement, SQLite, v3, status, verify, health and ContextPack agree with Bun");
} finally {
  if (upstreamBefore !== undefined) assert.deepEqual(inventory(upstream),upstreamBefore,"input checkout changed");
  rmSync(root,{recursive:true,force:true});
}
