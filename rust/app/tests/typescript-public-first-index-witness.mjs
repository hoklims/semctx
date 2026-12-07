import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fingerprintPlaneAIndexSnapshot } from "../../../packages/app-services/src/freshness.ts";
import { serializeControlReport } from "../../../packages/control-model/src/canonical.ts";

const [binary, checkout, mode, ...extra] = process.argv.slice(2);
const ordinary = mode === "--ordinary-record";
assert(binary && checkout && extra.length === 0 && (ordinary || mode === undefined),
  "expected <installed semctx> <sort-array-objects checkout> [--ordinary-record]");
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

function index(argv, record, replacing = false, text = false, counts = [6,6,9,1]) {
  const before = inventory(fixture);
  const result = run(argv);
  const after = inventory(fixture);
  if (result.code !== 0) assert.deepEqual(after, before,
    `refused index changed the fixture: ${argv.join(" ")} (${result.code}) ${result.err}`);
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
    assert.deepEqual([report.nodes,report.edges,report.evidence,report.claims], counts);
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
    assert.equal(parsed.headCommit,gitOutput(fixture,"rev-parse","HEAD").toString().trim());
    assert.equal(parsed.recordedAt,seal.indexedAt);
    assert.equal(parsed.verdict,"PASS");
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
  const verification = compareRead(["verify","diff","--format","json","--fail-on","none"],0);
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
  if (ordinary) {
    const source = join(fixture,"src/index.ts");
    const bytes = readFileSync(source);
    const assertUnselected = () => {
      const before = inventory(fixture);
      for (const args of [["--json"],["--record","--json"]]) {
        assert.deepEqual(run([native,"index",...args]),{
          code:2,out:"",err:"semctx: command or repository outside native preview scope\n",
        });
      }
      assert.deepEqual(inventory(fixture),before);
    };
    writeFileSync(source,Buffer.concat([bytes,Buffer.from("\n")]));
    assertUnselected();
    rmSync(source);
    assertUnselected();
    writeFileSync(source,bytes);

    const commit = message => gitOutput(fixture,"-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","-qm",message);
    mkdirSync(join(fixture,"migrations"));
    const migration = "migrations/catalog-account.sql";
    const ddl = "CREATE TABLE account (id integer);\n";
    const migrationFile = join(fixture,migration);
    writeFileSync(migrationFile,ddl);
    gitOutput(fixture,"add","-f","--",migration);
    commit("One plain SQL migration beside the TypeScript compiler input");
    const mixedArgs = ["index","--record","--json"];
    const mixedCounts = [7,7,10,1];
    const expectedMixed = index([...bun,...mixedArgs],true,false,false,mixedCounts);
    assert.deepEqual(expectedMixed.rows.claims.map(claim=>claim.kind),["contract"]);
    assert(expectedMixed.rows.nodes.some(node=>node.kind==="migration" &&
      node.file_path===migration && JSON.parse(node.metadata).tables==="account"));
    rmSync(database);
    rmSync(verificationState);
    const beforeMixed = inventory(fixture);
    for (const args of [["index","--json"],[...mixedArgs,preview,"--legacy-typescript-record-preview"]]) {
      assert.notEqual(run([native,...args]).code,0);
      assert.deepEqual(inventory(fixture),beforeMixed);
    }
    writeFileSync(migrationFile,ddl+"\n");
    assertUnselected();
    writeFileSync(migrationFile,ddl);
    gitOutput(fixture,"update-index","--refresh");
    const mixedGit = join(gitOnly,"git");
    const lateSqlMarker = join(root,"mixed-first-late-sql");
    const lateSqlPhase = join(root,"mixed-first-late-sql-phase");
    rmSync(mixedGit);
    writeFileSync(mixedGit,`#!/bin/sh
phase=${shellQuote(lateSqlPhase)}
if ! test -f "$phase"; then printf %s git-started > "$phase" || exit 77; fi
for staged in .semctx/.verification-state-*; do
  if test -f "$staged" && ! test -f ${shellQuote(lateSqlMarker)}; then
    printf %s checkpoint-staged > "$phase" || exit 77
    test -f .semctx/semctx.db && ! test -f .semctx/verification-state.json || exit 78
    printf '%s\n' '-- changed after checkpoint staging' >> ${shellQuote(migrationFile)} || exit 79
    printf %s 'updated tracked migration with v3 staged' > ${shellQuote(lateSqlMarker)}
  fi
done
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
    const lateMixed = run([native,...mixedArgs]);
    rmSync(mixedGit);
    symlinkSync(git,mixedGit);
    const lateSqlDiagnostic = JSON.stringify({
      phase: existsSync(lateSqlPhase) ? readFileSync(lateSqlPhase,"utf8") : "git-not-started",
      database: existsSync(database),
      checkpoint: existsSync(verificationState),
      workspace: readdirSync(workspace).sort(),
      native: lateMixed,
    });
    assert(existsSync(lateSqlMarker), `late SQL actor did not mutate the fixture: ${lateSqlDiagnostic}`);
    assert.equal(readFileSync(lateSqlMarker,"utf8"),"updated tracked migration with v3 staged");
    assert.equal(lateMixed.code,1,lateSqlDiagnostic);
    assert.match(lateMixed.err,/index rebuilt but evidence was not recorded/u);
    assert.equal(JSON.parse(lateMixed.out).indexRebuilt,true);
    assert.equal(JSON.parse(lateMixed.out).evidenceRecorded,false);
    assert.equal(readFileSync(migrationFile,"utf8"),ddl+"-- changed after checkpoint staging\n");
    assert(existsSync(database) && !existsSync(verificationState));
    assert.deepEqual(readdirSync(workspace).sort(),["config.json","semctx.db"]);
    rmSync(database);
    writeFileSync(migrationFile,ddl);
    gitOutput(fixture,"update-index","--refresh");

    const actualMixed = index([native,...mixedArgs],true,false,false,mixedCounts);
    compare(actualMixed,expectedMixed);
    const mixedReads = [["status","--json"],["index-health","--json"]];
    const mixedStatus = JSON.parse(compareRead(mixedReads[0],0).out);
    const mixedHealth = JSON.parse(compareRead(mixedReads[1],2).out);
    assert.equal(mixedStatus.verdict,"FRESH");
    assert.equal(mixedHealth.binding.status,"valid");
    assert.equal(mixedHealth.coverage.status,"partial");
    const mixedDecisions = mixedHealth.evaluations.decisions.filter(decision=>decision.scope.language==="sql");
    assert.deepEqual(mixedDecisions.map(decision=>decision.factKind),["belongs_to","migration"]);
    for (const decision of mixedDecisions) {
      assert.deepEqual(decision.scope.selectedPaths,[migration]);
      assert.equal(decision.candidateIdentity,"sql:"+migration);
      assert.equal(decision.admissible,false);
      assert.equal(decision.primaryReason,"NEGATIVE_COMPLETENESS_MISSING");
    }

    const mixedCheckpoint = readFileSync(verificationState);
    const mixedDatabase = readFileSync(database);
    const mixedReadRefusal = {code:2,out:"",err:"semctx: command or repository outside native preview scope\n"};
    const rejectMixedReads = () => {
      const current = inventory(fixture);
      for (const args of mixedReads) assert.deepEqual(run([native,...args]),mixedReadRefusal);
      assert.deepEqual(inventory(fixture),current);
    };
    writeFileSync(verificationState,JSON.stringify({...JSON.parse(mixedCheckpoint.toString()),verdict:"BLOCK"}));
    rejectMixedReads();
    rmSync(verificationState);
    rejectMixedReads();
    writeFileSync(verificationState,mixedCheckpoint);
    {
      const writer = new Database(database);
      try {
        assert.equal(writer.run("UPDATE nodes SET metadata = ? WHERE kind = ?",
          ['{"tables":"forged"}',"migration"]).changes,1);
      } finally {
        writer.close();
      }
    }
    const mixedForgedInventory = inventory(fixture);
    const mixedForgedStatus = run([...bun,...mixedReads[0]]);
    const mixedForgedHealth = run([...bun,...mixedReads[1]]);
    assert.equal(mixedForgedStatus.code,3,mixedForgedStatus.err);
    assert.deepEqual(JSON.parse(mixedForgedStatus.out).reasons,["REPOSITORY_GRAPH_MISMATCH"]);
    assert.equal(mixedForgedHealth.code,3,mixedForgedHealth.err);
    assert.equal(JSON.parse(mixedForgedHealth.out).binding.status,"invalid");
    assert.deepEqual(inventory(fixture),mixedForgedInventory);
    rejectMixedReads();
    writeFileSync(database,mixedDatabase);
    const mixedReadGit = join(gitOnly,"git");
    const migrationBlob = gitOutput(fixture,"rev-parse","HEAD:"+migration).toString().trim();
    for (const [target,args] of [[database,mixedReads[0]],[verificationState,mixedReads[1]]]) {
      const marker = join(root,"mixed-read-replaced");
      const replacement = join(root,"mixed-read-copy");
      const before = inventory(fixture);
      rmSync(mixedReadGit);
      writeFileSync(mixedReadGit,`#!/bin/sh
case " $* " in
  *" cat-file blob ${migrationBlob} "*)
    if ! test -f ${shellQuote(marker)}; then
      /bin/cp ${shellQuote(target)} ${shellQuote(replacement)} || exit 78
      /bin/mv ${shellQuote(replacement)} ${shellQuote(target)} || exit 79
      printf %s replaced > ${shellQuote(marker)}
    fi
    ;;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
      const result = run([native,...args]);
      rmSync(mixedReadGit);
      symlinkSync(git,mixedReadGit);
      assert.equal(readFileSync(marker,"utf8"),"replaced");
      rmSync(marker);
      assert.deepEqual(result,mixedReadRefusal);
      assert.deepEqual(readFileSync(database),mixedDatabase);
      assert.deepEqual(readFileSync(verificationState),mixedCheckpoint);
      const unchanged = rows => rows.filter(([name])=>name!==".semctx" && join(fixture,name)!==target);
      assert.deepEqual(unchanged(inventory(fixture)),unchanged(before));
    }
    const recordedMixed = inventory(fixture);
    assert.notEqual(run([native,...mixedArgs]).code,0);
    assert.deepEqual(inventory(fixture),recordedMixed);
    rmSync(database);
    rmSync(verificationState);

    const mixedReadme = join(fixture,"README.md");
    const previousReadme = readFileSync(mixedReadme,"utf8");
    writeFileSync(mixedReadme,"---\ntype: adr\ndecision: Pick a sorting policy\n---\n# Sorting\n");
    gitOutput(fixture,"add","-f","--","README.md");
    commit("Markdown decision remains outside the plain SQL migration profile");
    const mixedNormative = inventory(fixture);
    const refusedMixedNormative = run([native,...mixedArgs]);
    assert.equal(refusedMixedNormative.code,1,refusedMixedNormative.out+refusedMixedNormative.err);
    assert.match(refusedMixedNormative.err,/unsupported claims in the TypeScript and SQL first index/u);
    assert.deepEqual(inventory(fixture),mixedNormative);
    writeFileSync(mixedReadme,previousReadme);

    writeFileSync(migrationFile,ddl+"-- @constraint account-id-stable: Each account keeps one stable identifier\n");
    gitOutput(fixture,"add","-f","--",migration,"README.md");
    commit("The authored SQL constraint is outside the first record profile");
    const constrained = inventory(fixture);
    const refusedConstraint = run([native,...mixedArgs]);
    assert.equal(refusedConstraint.code,1,refusedConstraint.out+refusedConstraint.err);
    assert.match(refusedConstraint.err,/unsupported claims in the TypeScript and SQL first index/u);
    assert.deepEqual(inventory(fixture),constrained);

    writeFileSync(migrationFile,ddl);
    writeFileSync(join(fixture,"migrations/ledger.sql"),"CREATE TABLE ledger (entry integer);\n");
    gitOutput(fixture,"add","-f","--",migration,"migrations/ledger.sql");
    commit("Two migrations are outside the first record profile");
    assertUnselected();
    gitOutput(fixture,"checkout","-q","--detach",head);
    console.log("One tracked SQL migration and the TypeScript contract match Bun on first ordinary record");

    gitOutput(fixture,"mv","--","src/index.ts","src/index.d.ts");
    commit("declarations only");
    assertUnselected();
    const declarations = gitOutput(fixture,"rev-parse","HEAD").toString().trim();
    gitOutput(fixture,"checkout","-q","--detach",head);
    const workspaceBefore = inventory(workspace);
    const gitEntry = join(gitOnly,"git");
    const switched = join(root,"switched-profile");
    rmSync(gitEntry);
    writeFileSync(gitEntry, `#!/bin/sh
case " $* " in
  *" rev-parse --verify HEAD "*)
    if ! test -f ${shellQuote(switched)}; then
      ${shellQuote(git)} checkout -q --detach ${shellQuote(declarations)} || exit 78
      printf %s switched > ${shellQuote(switched)}
    fi
    ;;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
    const result = run([native,"index","--json"]);
    rmSync(gitEntry);
    symlinkSync(git,gitEntry);
    assert.deepEqual(result,{
      code:1,out:"",err:"semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] tracked TypeScript publication inputs changed after route selection\n",
    });
    assert.equal(readFileSync(switched,"utf8"),"switched");
    assert.equal(gitOutput(fixture,"rev-parse","HEAD").toString().trim(),declarations);
    assert.deepEqual(inventory(workspace),workspaceBefore);
    gitOutput(fixture,"checkout","-q","--detach",head);

    const readme = join(fixture,"README.md");
    const plainReadme = readFileSync(readme,"utf8");
    const adr = "---\ntype: adr\ndecision: Keep sorting order explicit\n---\n# Sort order\n";
    writeFileSync(readme,adr + "\n" + plainReadme);
    gitOutput(fixture,"add","-f","--","README.md");
    commit("Record an explicit Markdown decision alongside the TypeScript contract");
    const adrArgs = ["index","--record","--json"];
    const counts = [7,7,9,2];
    const expectedAdr = index([...bun,...adrArgs],true,false,false,counts);
    assert.deepEqual(expectedAdr.rows.claims.map(claim=>[claim.kind, claim.verification_status]),
      [["contract","statically_verified"],["decision","documented"]]);
    rmSync(database);
    rmSync(verificationState);
    const beforeAdr = inventory(fixture);
    for (const args of [["index","--json"],[...adrArgs,preview,"--legacy-typescript-record-preview"]]) {
      assert.deepEqual(run([native,...args]), {
        code:1,out:"",err:"semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] unsupported legacy TypeScript first-index facts\n",
      });
      assert.deepEqual(inventory(fixture),beforeAdr);
    }

    const stageMarker = join(root,"root-adr-mutated");
    const mutateScript = join(root,"mutate-root-adr.ts");
    writeFileSync(mutateScript,[
      'import { Database } from "bun:sqlite";',
      'import { statSync, writeFileSync } from "node:fs";',
      'const [file, marker] = process.argv.slice(2);',
      'const before = statSync(file, { bigint: true });',
      'const db = new Database(file);',
      `const changes = db.run("UPDATE claims SET statement = 'forged' WHERE kind = 'decision'").changes;`,
      'db.close();',
      'const after = statSync(file, { bigint: true });',
      'if (changes !== 1 || before.dev !== after.dev || before.ino !== after.ino) process.exit(91);',
      'writeFileSync(marker, "same inode ADR claim altered");',
      "",
    ].join("\n"));
    rmSync(gitEntry);
    writeFileSync(gitEntry, `#!/bin/sh
for staged in .semctx/.python-index-*/semctx.db; do
  if test -f "$staged" && ! test -f ${shellQuote(stageMarker)}; then
    ${shellQuote(process.execPath)} ${shellQuote(mutateScript)} "$staged" ${shellQuote(stageMarker)} || exit 78
  fi
done
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
    const alteredStage = run([native,...adrArgs]);
    rmSync(gitEntry);
    symlinkSync(git,gitEntry);
    assert.equal(readFileSync(stageMarker,"utf8"),"same inode ADR claim altered");
    assert.equal(alteredStage.code,1,alteredStage.err);
    assert.equal(alteredStage.out,"");
    assert.match(alteredStage.err,/rebuilt index facts differ from the published generation/u);
    assert(!existsSync(database) && !existsSync(verificationState));
    assert.deepEqual(readdirSync(workspace).sort(),["config.json"]);
    assert.deepEqual(withoutPublicationEffects(inventory(fixture)),withoutPublicationEffects(beforeAdr));

    const actualAdr = index([native,...adrArgs],true,false,false,counts);
    compare(actualAdr,expectedAdr);
    const adrReads = [["status","--json"],["index-health","--json"]];
    const adrStatus = JSON.parse(compareRead(adrReads[0],0).out);
    const adrHealth = JSON.parse(compareRead(adrReads[1],2).out);
    assert.equal(adrStatus.verdict,"FRESH");
    assert.equal(adrHealth.binding.status,"valid");
    assert.equal(adrHealth.coverage.status,"partial");
    const dispositions = adrHealth.evaluations.decisions.filter(decision=>decision.scope.language==="markdown");
    assert.deepEqual(dispositions.map(decision=>decision.factKind),["belongs_to","decides","decision","document"]);
    assert(dispositions.every(decision=>decision.admissible===false && decision.primaryReason==="NEGATIVE_COMPLETENESS_MISSING"));

    const checkpoint = readFileSync(verificationState);
    const authenticDatabase = readFileSync(database);
    const refusedRead = {code:2,out:"",err:"semctx: command or repository outside native preview scope\n"};
    const rejectAdrReads = () => {
      const current = inventory(fixture);
      for (const args of adrReads) assert.deepEqual(run([native,...args]),refusedRead);
      assert.deepEqual(inventory(fixture),current);
    };
    writeFileSync(verificationState, JSON.stringify({...JSON.parse(checkpoint.toString()),verdict:"BLOCK"}));
    rejectAdrReads();
    rmSync(verificationState);
    rejectAdrReads();
    writeFileSync(verificationState, checkpoint);
    {
      const writer = new Database(database);
      try {
        assert.equal(writer.run("UPDATE claims SET statement = 'forged' WHERE kind = 'decision'").changes,1);
      } finally {
        writer.close();
      }
    }
    const forgedInventory = inventory(fixture);
    const forgedStatus = run([...bun,...adrReads[0]]);
    const forgedHealth = run([...bun,...adrReads[1]]);
    assert.equal(forgedStatus.code,3,forgedStatus.err);
    assert.deepEqual(JSON.parse(forgedStatus.out).reasons,["REPOSITORY_GRAPH_MISMATCH"]);
    assert.equal(forgedHealth.code,3,forgedHealth.err);
    assert.equal(JSON.parse(forgedHealth.out).binding.status,"invalid");
    assert.deepEqual(inventory(fixture),forgedInventory);
    rejectAdrReads();
    writeFileSync(database, authenticDatabase);

    const readmeBlob = gitOutput(fixture,"rev-parse","HEAD:README.md").toString().trim();
    for (const [target,args] of [[database,adrReads[0]],[verificationState,adrReads[1]]]) {
      const marker = join(root,"root-adr-read-replaced");
      const replacement = join(root,"root-adr-read-copy");
      const before = inventory(fixture);
      rmSync(gitEntry);
      writeFileSync(gitEntry,`#!/bin/sh
case " $* " in
  *" cat-file blob ${readmeBlob} "*)
    if ! test -f ${shellQuote(marker)}; then
      /bin/cp ${shellQuote(target)} ${shellQuote(replacement)} || exit 78
      /bin/mv ${shellQuote(replacement)} ${shellQuote(target)} || exit 79
      printf %s replaced > ${shellQuote(marker)}
    fi
    ;;
esac
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
      const result = run([native,...args]);
      rmSync(gitEntry);
      symlinkSync(git,gitEntry);
      assert.equal(readFileSync(marker,"utf8"),"replaced");
      rmSync(marker);
      assert.deepEqual(result,refusedRead);
      assert.deepEqual(readFileSync(database),authenticDatabase);
      assert.deepEqual(readFileSync(verificationState),checkpoint);
      const unchanged = rows => rows.filter(([name])=>name!==".semctx" && join(fixture,name)!==target);
      assert.deepEqual(unchanged(inventory(fixture)),unchanged(before));
    }

    const afterAdr = inventory(fixture);
    assert.notEqual(run([native,...adrArgs]).code,0);
    assert.deepEqual(inventory(fixture),afterAdr);
    rmSync(database);
    rmSync(verificationState);
    writeFileSync(readme,adr.replace("decision: Keep sorting order explicit\n",""));
    gitOutput(fixture,"add","-f","--","README.md");
    commit("Keep heading-only ADR outside the first record profile");
    const headingBefore = inventory(fixture);
    assert.deepEqual(run([native,...adrArgs]), {
      code:1,out:"",err:"semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] unsupported legacy TypeScript first-index facts\n",
    });
    assert.deepEqual(inventory(fixture),headingBefore);
    gitOutput(fixture,"checkout","-q","--detach",head);
    console.log("Explicit README ADR and TypeScript contract agree with Bun on first ordinary record");
  }
  if (ordinary) {
    const gitEntry = join(gitOnly,"git");
    const configPath = join(workspace,"config.json");
    const configBytes = readFileSync(configPath);
    const script = join(root,"mutate-direct-type-stage.mjs");
    writeFileSync(script,[
      'import {Database} from "bun:sqlite";',
      'import {statSync} from "node:fs";',
      'const stage = process.argv[2];',
      'const before = statSync(stage,{bigint:true});',
      'const db = new Database(stage);',
      `const changes = db.run("UPDATE claims SET statement = 'forged' WHERE kind = 'contract'").changes;`,
      'db.close();',
      'const after = statSync(stage,{bigint:true});',
      'if (changes !== 1 || before.dev !== after.dev || before.ino !== after.ino) process.exit(91);',
      '',
    ].join("\n"));
    for (const [kind, mutation, reason] of [
      ["rows",`${shellQuote(process.execPath)} ${shellQuote(script)} "$staged"`,/rebuilt index facts differ from the published generation/u],
      ["config",`printf '\\n' >> ${shellQuote(configPath)}`,/TypeScript analysis inputs changed before first publication/u],
    ]) {
      const marker = join(root,"direct-type-" + kind);
      const before = inventory(fixture);
      rmSync(gitEntry);
      writeFileSync(gitEntry,`#!/bin/sh
for staged in .semctx/.python-index-*/semctx.db; do
  if test -f "$staged" && ! test -f ${shellQuote(marker)}; then
    ${mutation} || exit 78
    printf changed > ${shellQuote(marker)}
  fi
done
exec ${shellQuote(git)} "$@"
`,{mode:0o755});
      const result = run([native,"index","--record","--json"]);
      rmSync(gitEntry);
      symlinkSync(git,gitEntry);
      assert.equal(readFileSync(marker,"utf8"),"changed");
      assert.equal(gitOutput(fixture,"status","--porcelain","--untracked-files=all").toString(),"");
      assert.equal(result.code,1,result.err);
      assert.equal(result.out,"");
      assert.match(result.err,reason);
      assert(!existsSync(database) && !existsSync(verificationState));
      assert.deepEqual(readdirSync(workspace).sort(),["config.json"]);
      if (kind === "config") {
        assert.deepEqual(readFileSync(configPath),Buffer.concat([configBytes,Buffer.from("\n")]));
        writeFileSync(configPath,configBytes);
      }
      const stable = rows => withoutPublicationEffects(rows).filter(([name])=>name!==".semctx/config.json");
      assert.deepEqual(stable(inventory(fixture)),stable(before));
    }
    const sourcePath = join(fixture,"src/index.ts");
    const extraSymbols = Array.from({length:800}, (_,i)=>
      `function extraSymbol${String(i).padStart(4,"0")}(): number { return ${i}; }\n`).join("");
    writeFileSync(sourcePath,readFileSync(sourcePath,"utf8") + "\n" + extraSymbols);
    gitOutput(fixture,"add","--","src/index.ts");
    gitOutput(fixture,"-c","user.name=Fixture","-c","user.email=fixture@example.invalid","-c","commit.gpgsign=false",
      "commit","-qm","Expand the local symbol graph within the same TypeScript profile");
    const largeArgs = ["index","--record","--json"];
    const largeCounts = [806,806,1609,1];
    const expectedLarge = index([...bun,...largeArgs],true,false,false,largeCounts);
    assert(lstatSync(database).size > 1024 * 1024);
    rmSync(database);
    rmSync(verificationState);
    const actualLarge = index([native,...largeArgs],true,false,false,largeCounts);
    assert(lstatSync(database).size > 1024 * 1024);
    compare(actualLarge,expectedLarge);
    rmSync(database);
    rmSync(verificationState);
    gitOutput(fixture,"checkout","-q","--detach",head);
  }
  for (const record of [false,true]) {
    const mode = record ? "record" : "plain";
    const recordArgs = record ? ["--record"] : [];
    const expected = index([...bun,"index","--json",...recordArgs],record);
    const expectedPack = context(record);
    renameSync(database,join(root,`reference-${mode}.db`));
    renameSync(join(workspace,"context-packs"),join(root,`reference-${mode}-packs`));
    if (record) renameSync(verificationState,join(root,"reference-v3.json"));
    const nativeRecordArgs = record && !ordinary ? [...recordArgs,"--legacy-typescript-record-preview"] : recordArgs;
    const nativeIndexArgs = ordinary ? nativeRecordArgs : [preview,...nativeRecordArgs];
    const actual = index([native,"index","--json",...nativeIndexArgs],record);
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
        const result = run([native,"index","--json",...args]);
        assert.equal(result.code,1);
        assert.equal(result.out,"");
        assert.match(result.err,reason);
        assert.deepEqual(inventory(fixture),before);
      };
      refuseWithoutEffects(ordinary ? [] : [preview],/first index requires/u);
      writeFileSync(verificationState,priorState.replace(actual.seal.indexedAt,"2020-01-01T00:00:00.000Z"));
      refuseWithoutEffects(nativeIndexArgs,/prior timestamp does not bind/u);
      writeFileSync(verificationState,priorState);
      const gitEntry = join(gitOnly,"git");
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
        const result = run([native,"index","--json",...nativeIndexArgs]);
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
      const actualReplacement = index([native,"index","--json",...nativeIndexArgs],true,true);
      assert(actualReplacement.seal.indexedAt > actual.seal.indexedAt);
      compare(actualReplacement,expectedReplacement);
      for (const table of ["task_frames","context_packs"]) assert.deepEqual(actualReplacement.rows[table],incumbent[table]);
      reads(actualReplacement);
    }
    renameSync(database,join(root,`native-${mode}.db`));
    renameSync(join(workspace,"context-packs"),join(root,`native-${mode}-packs`));
    if (record) renameSync(verificationState,join(root,"native-v3.json"));
  }
  if (ordinary) {
    const expectedPlain = index([...bun,"index"],false,false,true);
    renameSync(database,join(root,"reference-plain-text.db"));
    const actualPlain = index([native,"index"],false,false,true);
    compare(actualPlain,expectedPlain);
    reads(actualPlain);
    renameSync(database,join(root,"native-plain-text.db"));

    const expected = index([...bun,"index","--record"],true,false,true);
    renameSync(database,join(root,"reference-text.db"));
    renameSync(verificationState,join(root,"reference-text-v3.json"));
    const actual = index([native,"index","--record"],true,false,true);
    compare(actual,expected);
    reads(actual);
    compareRead(["status"],0);
    compareRead(["index-health"],2);
    compareRead(["index-health","--summary","--json"],2);
    compareRead(["verify","diff","--strict"],0);

    const indexedAt = actual.seal.indexedAt;
    const initialBaseline = readFileSync(verificationState);
    const renewalArgs = ["verify","diff","--record","--json"];
    const withoutBaseline = files => files.filter(([name])=>name!==".semctx/verification-state.json")
      .map(row=>row[0]===".semctx" ? [row[0],row[1],row[3]] : row);
    function renew(command, args) {
      const before = inventory(fixture);
      const prior = JSON.parse(readFileSync(verificationState,"utf8"));
      const result = run([...command,...args]);
      assert.equal(result.code,0,result.err);
      assert.equal(result.err,"");
      assert.deepEqual(withoutBaseline(inventory(fixture)),withoutBaseline(before));
      const renewed = JSON.parse(readFileSync(verificationState,"utf8"));
      assert(renewed.recordedAt > prior.recordedAt && renewed.recordedAt > indexedAt);
      assert.deepEqual({...renewed,recordedAt:prior.recordedAt},prior);
      return result;
    }

    const beforeRange = inventory(fixture);
    const rangeArgs = [...renewalArgs,"--base","HEAD^","--head","HEAD"];
    const rangeRefusal = run([...bun,...rangeArgs]);
    assert.deepEqual(rangeRefusal,{
      code:1,out:JSON.stringify({sourceKind:"range"},null,2)+"\n",err:"ERROR [INVALID_TASK_INPUT] --record is only valid for the current working tree; range, staged, and file inputs cannot authorize it\n",
    });
    assert.deepEqual(inventory(fixture),beforeRange);
    assert.deepEqual(run([native,...rangeArgs]),rangeRefusal);
    assert.deepEqual(inventory(fixture),beforeRange);
    const unsupportedHead = run([native,...renewalArgs,"--head","HEAD^"]);
    assert.equal(unsupportedHead.code,1,unsupportedHead.err);
    assert.equal(unsupportedHead.out,"");
    assert.match(unsupportedHead.err,/explicit head requires HEAD/u);
    assert.deepEqual(inventory(fixture),beforeRange);
    const expectedRenewal = renew(bun,[...renewalArgs,"--head","HEAD"]);
    const bunRenewed = readFileSync(verificationState);
    const evidence = readFileSync(database);
    assert.deepEqual(renew([native],[...renewalArgs,"--head","HEAD"]),expectedRenewal);
    assert.deepEqual(readFileSync(database),evidence);
    writeFileSync(verificationState,bunRenewed);
    const expectedTextRenewal = renew(bun,["verify","diff","--record"]);
    writeFileSync(verificationState,bunRenewed);
    assert.deepEqual(renew([native],["verify","diff","--record"]),expectedTextRenewal);
    writeFileSync(verificationState,initialBaseline);
    assert.deepEqual(renew([native],renewalArgs),expectedRenewal);
    reads(actual);
    const renewedBaseline = readFileSync(verificationState);
    for (const date of ["2020-01-01T00:00:00.000Z","2099-01-01T00:00:00.000Z"]) {
      const edited = {...JSON.parse(renewedBaseline),recordedAt:date};
      writeFileSync(verificationState,JSON.stringify(edited,null,2)+"\n");
      const before = inventory(fixture);
      const refusal = run([native,...renewalArgs]);
      assert.equal(refusal.code,1,refusal.err);
      assert.match(refusal.err,/prior timestamp does not bind/u);
      assert.equal(refusal.out,"");
      assert.deepEqual(inventory(fixture),before);
    }
    writeFileSync(verificationState,renewedBaseline);
    const baselineInode = lstatSync(verificationState,{bigint:true}).ino;
    const gitEntry = join(gitOnly,"git");
    const replacementState = join(root,"same-byte-v3");
    writeFileSync(replacementState,renewedBaseline,{mode:lstatSync(verificationState).mode});
    rmSync(gitEntry);
    writeFileSync(gitEntry, `#!/bin/sh
for staged in ${shellQuote(workspace)}/.verification-state-*; do
  if test -f "$staged" && test -f ${shellQuote(replacementState)}; then
    /bin/mv ${shellQuote(replacementState)} ${shellQuote(verificationState)} || exit 78
  fi
done
exec ${shellQuote(git)} "$@"
`, {mode:0o755});
    const beforeLate = inventory(fixture);
    const late = run([native,...renewalArgs]);
    rmSync(gitEntry);
    symlinkSync(git,gitEntry);
    assert.equal(late.code,1,late.err);
    assert.equal(late.out,"");
    assert.match(late.err,/could not renew verification evidence/u);
    assert.notEqual(lstatSync(verificationState,{bigint:true}).ino,baselineInode);
    assert.deepEqual(readFileSync(verificationState),renewedBaseline);
    assert.deepEqual(withoutBaseline(inventory(fixture)),withoutBaseline(beforeLate));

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
    const beforeLateSource = inventory(fixture);
    const lateSource = run([native,...renewalArgs]);
    rmSync(gitEntry);
    symlinkSync(git,gitEntry);
    assert.equal(lateSource.code,1,lateSource.err);
    assert.equal(lateSource.out,"");
    assert.match(lateSource.err,/could not renew verification evidence: nontracked directory material refused: node_modules/u);
    rmdirSync(ignored);
    assert.deepEqual(inventory(fixture).filter(([name])=>name!==".semctx"),beforeLateSource.filter(([name])=>name!==".semctx"));

    const expectedNext = index([...bun,"index","--record","--json"],true);
    writeFileSync(database,evidence);
    writeFileSync(verificationState,renewedBaseline);
    const actualNext = index([native,"index","--record","--json"],true);
    compare(actualNext,expectedNext);
    reads(actualNext);

    const recorded = readFileSync(verificationState);
    writeFileSync(verificationState,"{");
    const before = inventory(fixture);
    for (const args of [["status","--json"],["index-health","--json"],["verify","diff","--json"]]) {
      assert.deepEqual(run([native,...args]),{
        code:2,out:"",err:"semctx: command or repository outside native preview scope\n",
      });
      assert.deepEqual(inventory(fixture),before);
    }
    writeFileSync(verificationState,recorded);
  }
  assert.equal(gitOutput(fixture,"status","--porcelain").toString(), "");
  for (const path of workspaces) assert.deepEqual(readdirSync(path), [], path);
  console.log("sort-array-objects 03eb2100: plain and recorded first index, clean recorded replacement, SQLite, v3, status, verify, health and ContextPack agree with Bun");
} finally {
  if (upstreamBefore !== undefined) assert.deepEqual(inventory(upstream),upstreamBefore,"input checkout changed");
  rmSync(root,{recursive:true,force:true});
}
