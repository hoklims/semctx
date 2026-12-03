import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fingerprintPlaneAIndexSnapshot } from "../../../packages/app-services/src/freshness.ts";
import { serializeControlReport } from "../../../packages/control-model/src/canonical.ts";

const [binary, checkout, ...extra] = process.argv.slice(2);
assert(binary && checkout && extra.length===0,"expected installed semctx and pinned complete sort-array-objects");
const ordinary = false;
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
const preview = "--legacy-typescript-dirty-preview";
const database = join(fixture, ".semctx/semctx.db");
const verificationState = join(fixture, ".semctx/verification-state.json");
const hash = bytes => createHash("sha256").update(bytes).digest("hex");

const shellQuote = value => "'" + value.replaceAll("'", "'\\''") + "'";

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

function index(argv, record, replacing = false, text = false) {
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
  const report = text ? undefined : JSON.parse(result.out);
  let seal;
  if (report) {
    seal = report.freshnessSeal;
    assert.equal(report.claims,1);
  } else {
    const status = run([...bun,"status","--json"]);
    assert.equal(status.code,0,status.err);
    assert.deepEqual(inventory(fixture),after);
    seal = JSON.parse(status.out).freshnessSeal;
    assert(result.out.split("\n").includes(`seal ${seal.sealHash}`));
    if (record) assert.match(result.out,/Recovery verification/u);
    else assert.match(result.out,/Next: semctx verify diff --base /u);
  }
  const state = record ? readFileSync(verificationState,"utf8") : undefined;
  if (state !== undefined) {
    const parsed = JSON.parse(state);
    assert.equal(parsed.version,3);
    assert.equal(parsed.headCommit,head);
    assert.equal(parsed.recordedAt,seal.indexedAt);
    assert(["PASS","WARN"].includes(parsed.verdict));
    if (report) {
      assert.equal(report.verification.recorded,true);
      assert.equal(report.verification.report.verdict,parsed.verdict);
    }
  }
  return { out:result.out, mode:lstatSync(database).mode, seal, rows:sqlite(seal),
    verification:report?.verification?.report, state, stateMode:record ? lstatSync(verificationState).mode : undefined };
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

function compareRead(args, code) {
  const before = inventory(fixture);
  const reference = run([...bun,...args]);
  assert.equal(reference.code,code,reference.err);
  assert.deepEqual(inventory(fixture),before);
  assert.deepEqual(run([native,...args,...(ordinary ? [] : [preview])]),reference);
  assert.deepEqual(inventory(fixture),before);
  return reference;
}

function reads(current) {
  compareRead(["status","--json"],0);
  const verification = compareRead(["verify","diff","--json"],0);
  compareRead(["index-health","--json"],2);
  if (current.verification) assert.deepEqual(JSON.parse(verification.out),current.verification);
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

  const source = join(fixture,"src/index.ts");
  const original = readFileSync(source,"utf8");
  const recordArgs = ["index","--record","--json"];
  const nativeArgs = [native,...recordArgs,preview];
  for (const [mode, edited, verdict] of [
    ["additive", original+"\nexport function describeSortOrder(order: SortOrder): string {\n  return String(order);\n}\n", "PASS"],
    ["replacement", original.replace("SortOrder = 1 | -1;","SortOrder = 1 | -1 | 0;"), "WARN"],
  ]) {
    writeFileSync(source,original);
    gitOutput(fixture,"update-index","--refresh");
    const clean = index([...bun,...recordArgs],true);
    context(true);
    const incumbent = sqlite(clean.seal);
    assert.equal(incumbent.task_frames.length,1);
    assert.equal(incumbent.context_packs.length,1);
    const old = readFileSync(database);
    const oldState = readFileSync(verificationState);
    writeFileSync(source,edited);
    const expected = index([...bun,...recordArgs],true,true);
    assert.equal(expected.verification.verdict,verdict);
    assert.equal(expected.verification.changedFiles[0],"src/index.ts");
    assert.equal(expected.verification.changedSymbols.length,verdict==="WARN" ? 1 : 0);
    writeFileSync(database,old);
    writeFileSync(verificationState,oldState);
    const forged = {...JSON.parse(oldState.toString()),verdict:"WARN"};
    writeFileSync(verificationState,JSON.stringify(forged,null,2)+"\n");
    const beforeForged=inventory(fixture);
    const denied=run(nativeArgs);
    assert.equal(denied.code,1,denied.err);
    assert.equal(denied.out,"");
    assert.match(denied.err,/old canonical v3 does not bind/u);
    assert.deepEqual(inventory(fixture),beforeForged);
    writeFileSync(verificationState,oldState);

    const gitEntry = join(gitOnly,"git");
    const wal = database+"-wal";
    rmSync(gitEntry);
    writeFileSync(gitEntry, `#!/bin/sh
for staged in ${shellQuote(workspace)}/.verification-state-*; do
  if test -f "$staged"; then printf %s staged > ${shellQuote(wal)}; fi
done
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
    const beforePartial = inventory(fixture);
    const partial = run(nativeArgs);
    rmSync(gitEntry);
    symlinkSync(git,gitEntry);
    assert.equal(partial.code,1,partial.err);
    assert.match(partial.err,/index rebuilt but evidence was not recorded/u);
    assert.deepEqual(JSON.parse(partial.out),{
      indexRebuilt:true,evidenceRecorded:false,cause:"ActiveSidecars",
    });
    assert.equal(readFileSync(wal,"utf8"),"staged");
    rmSync(wal);
    assert.deepEqual(readFileSync(verificationState),oldState);
    assert.notDeepEqual(readFileSync(database),old);
    assert.deepEqual(withoutPublicationEffects(inventory(fixture)),withoutPublicationEffects(beforePartial));
    writeFileSync(database,old);

    if (mode==="replacement") {
      const wrongPatch = join(root,"other-analyzed.patch");
      writeFileSync(source,original+"\nexport function describeSortOrder(order: SortOrder): string {\n  return String(order);\n}\n");
      writeFileSync(wrongPatch,gitOutput(fixture,"diff","--relative","--unified=0","--no-color","--no-ext-diff","--no-textconv","HEAD","--"));
      writeFileSync(source,edited);
      rmSync(gitEntry);
      writeFileSync(gitEntry, `#!/bin/sh
case " $* " in
  *" diff --relative --unified=0 --no-color --no-ext-diff --no-textconv "*) exec /bin/cat ${shellQuote(wrongPatch)};;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
      const beforeMismatchedDiff=inventory(fixture);
      const mismatchedDiff=run(nativeArgs);
      rmSync(gitEntry);
      symlinkSync(git,gitEntry);
      assert.equal(mismatchedDiff.code,1,mismatchedDiff.err);
      assert.equal(mismatchedDiff.out,"");
      assert.match(mismatchedDiff.err,/analyzed TypeScript blob coordinates differ/u);
      assert.deepEqual(inventory(fixture),beforeMismatchedDiff);

      const semantic = join(workspace,"semantic");
      const verify_path = join(semantic,"goals.sem");
      for (const phase of ["database","v3"]) {
        rmSync(gitEntry);
        const guard = phase==="database"
          ? `for suffix in -wal -journal -shm; do if test -f ${shellQuote(database)}"$suffix"; then remembered=1; fi; done`
          : `for staged in ${shellQuote(workspace)}/.verification-state-*; do if test -f "$staged"; then remembered=1; fi; done`;
        writeFileSync(gitEntry, `#!/bin/sh
case " $* " in
  *" diff --binary --full-index --no-ext-diff --no-textconv --no-renames HEAD -- . "*)
    ${guard}
    if test "$remembered" = 1; then
      /bin/mkdir -p ${shellQuote(semantic)} || exit 78
      printf '%s\n' 'goal late-goal' > ${shellQuote(verify_path)}
    fi
    ;;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
        const beforeSemantic=inventory(fixture);
        const lateSemantic=run(nativeArgs);
        rmSync(gitEntry);
        symlinkSync(git,gitEntry);
        assert.equal(lateSemantic.code,1,lateSemantic.err);
        assert.equal(readFileSync(verify_path,"utf8"),"goal late-goal\n");
        rmSync(semantic,{recursive:true});
        assert.deepEqual(readFileSync(verificationState),oldState);
        if(phase==="database") {
          assert.equal(lateSemantic.out,"");
          assert.match(lateSemantic.err,/semantic inputs changed before database publication/u);
          assert.deepEqual(readFileSync(database),old);
        } else {
          assert.match(lateSemantic.err,/index rebuilt but evidence was not recorded: semantic inputs changed before verification state publication/u);
          assert.deepEqual(JSON.parse(lateSemantic.out), {
            indexRebuilt:true,evidenceRecorded:false,cause:"semantic inputs changed before verification state publication",
          });
          assert.notDeepEqual(readFileSync(database),old);
        }
        assert.deepEqual(withoutPublicationEffects(inventory(fixture)),withoutPublicationEffects(beforeSemantic));
        writeFileSync(database,old);
      }

      const journal = database+"-journal";
      const shm = database+"-shm";
      const config = join(workspace,"config.json");
      for (const [phase, mutation, reason] of [
        ["database","wal","ActiveSidecars"],
        ["database","shm","ActiveSidecars"],
        ["database","journal","SQLite rollback journal changed before database publication"],
        ["database","config","TypeScript configuration inode or bytes changed"],
        ["v3","config","TypeScript configuration inode or bytes changed"],
      ]) {
        const swapped = join(root,`swap-${phase}-${mutation}`);
        const marker = join(root,`trigger-${phase}-${mutation}`);
        const initialConfigInode = lstatSync(config,{bigint:true}).ino;
        const target = mutation==="journal" ? journal : config;
        const mutate = mutation==="wal" || mutation==="shm"
          ? `printf %s injected > ${shellQuote(mutation==="wal" ? wal : shm)}`
          : `/bin/cp -p ${shellQuote(target)} ${shellQuote(swapped)} && /bin/mv -f ${shellQuote(swapped)} ${shellQuote(target)}`;
        const authorized = phase==="database"
          ? `if test -f ${shellQuote(journal)}; then remembered=1; fi`
          : `for staged in ${shellQuote(workspace)}/.verification-state-*; do if test -f "$staged"; then remembered=1; fi; done`;
        rmSync(gitEntry);
        writeFileSync(gitEntry, `#!/bin/sh
case " $* " in
  *" diff --binary --full-index --no-ext-diff --no-textconv --no-renames HEAD -- . "*)
    ${authorized}
    if test "$remembered" = 1 && ! test -f ${shellQuote(marker)}; then
      ${mutate} || exit 78
      printf %s mutated > ${shellQuote(marker)}
    fi
    ;;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
        const beforeInput=inventory(fixture);
        const lateInput=run(nativeArgs);
        rmSync(gitEntry);
        symlinkSync(git,gitEntry);
        assert.equal(readFileSync(marker,"utf8"),"mutated");
        assert.equal(lateInput.code,1,lateInput.err);
        assert(lateInput.err.includes(reason),lateInput.err);
        assert.deepEqual(readFileSync(verificationState),oldState);
        if(mutation==="wal") rmSync(wal);
        if(mutation==="shm") rmSync(shm);
        if(mutation==="config") assert.notEqual(lstatSync(config,{bigint:true}).ino,initialConfigInode);
        if(phase==="database") {
          assert.equal(lateInput.out,"");
          assert.deepEqual(readFileSync(database),old);
        } else {
          assert.deepEqual(JSON.parse(lateInput.out),{indexRebuilt:true,evidenceRecorded:false,cause:reason});
          assert.notDeepEqual(readFileSync(database),old);
        }
        assert.deepEqual(withoutPublicationEffects(inventory(fixture)),withoutPublicationEffects(beforeInput));
        writeFileSync(database,old);
      }

      const ignored = join(fixture,"node_modules");
      rmSync(gitEntry);
      writeFileSync(gitEntry, `#!/bin/sh
case " $* " in
  *" diff --binary --full-index --no-ext-diff --no-textconv --no-renames HEAD -- . "*)
    for staged in ${shellQuote(workspace)}/.verification-state-*; do
      if test -f "$staged"; then /bin/mkdir -p ${shellQuote(ignored)} || exit 78; fi
    done
    ;;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
      const beforeLateSource=inventory(fixture);
      const lateSource=run(nativeArgs);
      rmSync(gitEntry);
      symlinkSync(git,gitEntry);
      assert.equal(lateSource.code,1,lateSource.err);
      assert.match(lateSource.err,/index rebuilt but evidence was not recorded: nontracked directory material refused: node_modules/u);
      assert.deepEqual(readFileSync(verificationState),oldState);
      assert.notDeepEqual(readFileSync(database),old);
      rmSync(ignored,{recursive:true});
      assert.deepEqual(withoutPublicationEffects(inventory(fixture)),withoutPublicationEffects(beforeLateSource));
      writeFileSync(database,old);
    }

    const actual = index(nativeArgs,true,true);
    compare(actual,expected);
    for(const table of ["task_frames","context_packs"]) assert.deepEqual(actual.rows[table],incumbent[table]);
    reads(actual);
    const inventoryBefore=inventory(fixture);
    const stale = run(nativeArgs);
    assert.equal(stale.code,1,stale.err);
    assert.equal(stale.out,"");
    assert.deepEqual(inventory(fixture),inventoryBefore);
    renameSync(database,join(root,mode+"-db"));
    renameSync(verificationState,join(root,mode+"-state"));
    renameSync(join(workspace,"context-packs"),join(root,mode+"-packs"));
    console.log(`sort-array-objects ${mode}: Bun/raw SQLite/v3 parity, ${verdict}, user rows retained, partial publication fenced and status/verify/health agree`);
  }
} finally {
  if (upstreamBefore !== undefined) assert.deepEqual(inventory(upstream),upstreamBefore);
  rmSync(root,{recursive:true,force:true});
}
