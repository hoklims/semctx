import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { z } from "../../../../packages/core/node_modules/zod";

const project = process.env.SEMCTX_ORIGINAL_CHECKOUT;
const fixtureRoot = process.env.SEMCTX_WITNESS_FIXTURE_ROOT;
const mcpAlias = process.env.SEMCTX_WITNESS_MCP_ALIAS;
const [variant, candidate, mode, ...extra] = process.argv.slice(2);
assert.ok(project && fixtureRoot && (variant === "direct" || variant === "rust-only"));
assert.ok((mode === undefined || mode === "--ordinary") && extra.length === 0);
assert.ok(!mcpAlias || mode === "--ordinary");
const ordinary = mode === "--ordinary";
const rustOnly = variant === "rust-only";
const sandbox = join(fixtureRoot, variant);
const root=join(sandbox,"fixture");
const gitOnly=join(sandbox,"git-only");
const git=Bun.which("git");
assert.ok(git);
const cli=resolve(project,"apps/cli/src/index.ts");
const {createGlobSelectionConfig}=await import(join(project,"packages/core/src/index.ts")) as typeof import("@semantic-context/core");
const {initWorkspace}=await import(join(project,"packages/repository-store/src/index.ts")) as typeof import("@semantic-context/repository-store");
assert.equal(Bun.version,"1.4.3");
rmSync(sandbox,{recursive:true,force:true});
mkdirSync(root,{recursive:true});
mkdirSync(gitOnly);
symlinkSync(git,join(gitOnly,"git"));
const write=(relative:string,text:string)=>{
 const target=join(root,relative);
 mkdirSync(dirname(target),{recursive:true});
 writeFileSync(target,text);
};
function run(command:string, args:string[], env=process.env) {
 const result=Bun.spawnSync([command,...args],{cwd:root,env:{
  ...env,NO_COLOR:"1",GIT_AUTHOR_DATE:"2026-01-03T04:05:06Z",GIT_COMMITTER_DATE:"2026-01-03T04:05:06Z",
 },stdout:"pipe",stderr:"pipe"});
 assert.equal(result.exitCode,0,result.stderr.toString());
 return result.stdout.toString();
}
write(".gitignore",".semctx/\ntarget/\n");
write("Cargo.toml",'[package]\nname = "ledger"\nversion = "0.1.0"\nedition = "2024"\n');
write("src/lib.rs", "// café 🐙\r\npub struct Ledger(pub u64);\r\npub fn amount() -> u64 { 1 }\r\n");
if (!rustOnly) {
 write("src/unowned.rs","pub fn not_a_member() {}\n");
 write("docs/use.mdx","# Use\n\n## Balance\n<Badge />\n");
 write("docs/policy.md","# Policy\n");
}
run(git,["init","-q"]);
run(git,["config","core.autocrlf","false"]);
run(git,["add","-f",".gitignore","Cargo.toml","src",...(rustOnly ? [] : ["docs"])]);
run(git,["-c","user.name=Fixture","-c","user.email=fixture@example.test","-c","commit.gpgsign=false","commit","-qm","single crate"]);
initWorkspace(root, {
 ...createGlobSelectionConfig(root),
 include: rustOnly ? ["src/**/*.rs"] : ["src/**/*.rs", "docs/**/*.md", "docs/**/*.mdx"],
 exclude:["**/target/**"],
 languages: rustOnly ? {rust:"on"} : {rust:"on",markdown:"on"},
});

assert.ok(candidate);
const binary = candidate;
const db = join(root,".semctx/semctx.db");
const state = join(root,".semctx/verification-state.json");
const config = join(root,".semctx/config.json");
const originalConfig = readFileSync(config);
const gitCommand = join(gitOnly,"git");
function native(text = false) {
 return Bun.spawnSync([binary,"index","--record",...(text ? [] : ["--json"]),
  ...(ordinary ? [] : ["--rust-index-preview"]),"--root",root],
  {cwd:root,env:{...process.env,PATH:gitOnly,NO_COLOR:"1"},stdout:"pipe",stderr:"pipe"});
}
function inventory(directory: string): Array<[string, number, string]> {
 return readdirSync(directory).sort().flatMap(name => {
  const path = join(directory, name);
  const meta = lstatSync(path);
  if (meta.isDirectory()) return [[path, meta.mode, "directory"], ...inventory(path)];
  const content = meta.isSymbolicLink() ? readlinkSync(path)
   : createHash("sha256").update(readFileSync(path)).digest("hex");
  return [[path, meta.mode, content]];
 });
}
function databaseRows(path: string) {
 const db = new Database(path, { readonly: true });
 try {
  return ["meta","nodes","edges","evidence","claims"].map(table =>
   db.query("SELECT * FROM " + table + " ORDER BY " + (table === "meta" ? "key" : "id")).all(),
  );
 } finally { db.close(); }
}
const initial = inventory(root);
const marker = join(sandbox, "post-index-race");
const poisonTool = join(sandbox, "poison.ts");
writeFileSync(poisonTool, [
 'import { Database } from "bun:sqlite";',
 'const db = new Database(".semctx/semctx.db");',
 "db.run(\"UPDATE nodes SET name = 'tampered' WHERE kind = 'type'\");",
 'db.run("PRAGMA journal_mode=DELETE");',
 'db.close();',
].join("\n"));
const races = [
 ["printf '%s' '{}' > .semctx/config.json","config"],
 ["printf '%s' 'incumbent' > .semctx/verification-state.json","baseline"],
 [JSON.stringify(process.execPath) + " " + JSON.stringify(poisonTool),"graph"],
] as const;
for (const [effect, kind] of races) {
 const instructions = [
  "#!/bin/sh",
  'if [ -f .semctx/semctx.db ] && [ ! -f ../post-index-race ]; then',
  ' case " $* " in',
  ' *" --unified=0 "*)',
  '  count=0',
  '  if [ -f ../post-index-analysis ]; then read count < ../post-index-analysis; fi',
  '  count=$((count + 1))',
  '  printf "%s\n" "$count" > ../post-index-analysis',
  '  if [ "$count" -eq 3 ]; then',
  '   printf called > ../post-index-race',
  "   " + effect,
  "  fi",
  "  ;;",
  " esac",
  "fi",
  'exec ' + JSON.stringify(git) + ' "$@"',
 ].join("\n") + "\n";
 rmSync(gitCommand);
 writeFileSync(gitCommand,instructions,{mode:0o755});
 const result = native();
 assert.equal(result.exitCode,1,result.stderr.toString());
 if (ordinary) {
  z.object({indexRebuilt:z.literal(true),evidenceRecorded:z.literal(false)}).parse(JSON.parse(result.stdout.toString()));
 } else {
  assert.equal(result.stdout.toString(),"");
 }
 assert.match(result.stderr.toString(),/index rebuilt but evidence was not recorded/);
 assert.equal(readFileSync(marker,"utf8"),"called");
 assert.ok(existsSync(db));
 if (kind === "baseline") {
  assert.equal(readFileSync(state,"utf8"),"incumbent");
  rmSync(state);
 } else {
  assert.equal(existsSync(state),false);
 }
 if (kind === "graph") {
  const poisoned = new Database(db,{readonly:true});
  assert.ok(poisoned.query("SELECT id FROM nodes WHERE name = 'tampered'").get());
  poisoned.close();
 }
 if (kind === "config") {
  assert.equal(readFileSync(config,"utf8"),"{}");
  writeFileSync(config,originalConfig);
 }
 rmSync(db);
 rmSync(marker);
 rmSync(join(sandbox, "post-index-analysis"));
 rmSync(gitCommand);
 symlinkSync(git,gitCommand);
 assert.deepEqual(inventory(root),initial);
}
if (ordinary) {
 for (const [pattern, published] of [
  [".semctx/.python-index-*/semctx.db", false],
  [".semctx/.verification-state-*", true],
 ] as const) {
  rmSync(gitCommand);
  writeFileSync(gitCommand, `#!/bin/sh
for item in ${pattern}; do
 if [ -f "$item" ] && [ ! -e "${marker}" ]; then
  ( /bin/cp "${config}" "${config}.copy" && /usr/bin/cmp "${config}" "${config}.copy" && /bin/mv "${config}.copy" "${config}" ) || exit 1
  : > "${marker}"
 fi
done
exec "${git}" "$@"
`,{mode:0o755});
  const result = native();
  assert(existsSync(marker), result.stderr.toString());
  assert.equal(result.exitCode,1,result.stderr.toString());
  assert.match(result.stderr.toString(),/Rust configuration changed during observation/u);
  assert.equal(existsSync(db),published);
  assert(!existsSync(state));
  if (published) {
   z.object({indexRebuilt:z.literal(true),evidenceRecorded:z.literal(false)}).parse(JSON.parse(result.stdout.toString()));
   rmSync(db);
  } else {
   assert.equal(result.stdout.toString(),"");
  }
  rmSync(marker);
  rmSync(gitCommand);
  symlinkSync(git,gitCommand);
  assert.deepEqual(inventory(root),initial);
 }
}
const result = native();
assert.equal(result.exitCode,0,result.stderr.toString());
assert.equal(result.stderr.toString(),"");
assert.deepEqual(inventory(root).filter(([filename]) => filename !== db && filename !== state),initial);
const rawState = readFileSync(state,"utf8");
const nativeRows = databaseRows(db);
assert.equal(nativeRows[0]?.length,10);
const report: unknown = JSON.parse(result.stdout.toString());
const recorded = z.object({freshnessSeal:z.object({indexedAt:z.string()})}).parse(report);
const beforeRead = inventory(root);
const read = Bun.spawnSync([binary,"status","--json","--rust-index-preview","--root",root],
 {cwd:root,env:{...process.env,PATH:gitOnly},stdout:"pipe",stderr:"pipe"});
assert.equal(read.exitCode,0,read.stderr.toString());
assert.equal(read.stderr.toString(),"");
const referenceStatus = run(process.execPath,[cli,"status","--json"]);
assert.equal(read.stdout.toString(),referenceStatus);
assert.equal(z.object({verdict:z.string()}).parse(JSON.parse(referenceStatus)).verdict,"FRESH");
assert.deepEqual(inventory(root),beforeRead);
const complete = inventory(root);
const originalDbIdentity = lstatSync(db).ino;
const originalStateIdentity = lstatSync(state).ino;
const repeated = native();
if (ordinary) {
 assert.equal(repeated.exitCode,0,repeated.stderr.toString());
 assert.equal(lstatSync(db).ino,originalDbIdentity);
 assert.notEqual(lstatSync(state).ino,originalStateIdentity);
 const repeatedRaw = readFileSync(state,"utf8");
 const repeatedFacts = databaseRows(db);
 assert.deepEqual(repeatedFacts.slice(1),nativeRows.slice(1));
 const repeatedPayload: unknown = JSON.parse(repeated.stdout.toString());
 const repeatedTime = z.object({recordedAt:z.string()}).parse(JSON.parse(repeatedRaw)).recordedAt;
 const referenceRepeat = Bun.spawnSync([process.execPath, "--preload", join(import.meta.dir,"clock.mjs"), cli, "index", "--record", "--json"], {
  cwd:root,env:{...process.env,SEMCTX_FIXTURE_CAPTURED_AT:repeatedTime,NO_COLOR:"1"},stdout:"pipe",stderr:"pipe",
 });
 assert.equal(referenceRepeat.exitCode,0,referenceRepeat.stderr.toString());
 assert.deepEqual(repeatedPayload,JSON.parse(referenceRepeat.stdout.toString()));
 assert.equal(readFileSync(state,"utf8"),repeatedRaw);
 assert.deepEqual(databaseRows(db),repeatedFacts);
 assert.deepEqual(inventory(root).filter(([filename]) => filename !== db && filename !== state),initial);
 const sampleDb = join(sandbox,"sample-wal.db");
 writeFileSync(sampleDb,readFileSync(db));
 const walSample = sampleDb+"-wal-sample";
 const shmSample = sampleDb+"-shm-sample";
 const sidecars = new Database(sampleDb);
 try {
  assert.deepEqual(sidecars.query("PRAGMA journal_mode=WAL").get(),{journal_mode:"wal"});
  sidecars.run("UPDATE meta SET value = 'wal sample' WHERE key = 'indexed_at'");
  const wal = readFileSync(sampleDb+"-wal");
  const shm = readFileSync(sampleDb+"-shm");
  assert([0x377f0682,0x377f0683].includes(wal.readUInt32BE(0)));
  assert(shm.some(byte => byte !== 0));
  writeFileSync(walSample,wal);
  writeFileSync(shmSample,shm);
 } finally {
  sidecars.close();
 }
 const beforeRepeatDb = readFileSync(db);
 const beforeRepeatState = readFileSync(state);
 const beforeRepeatIndex = databaseRows(db);
 for (const [pattern,published] of [
  [".semctx/semctx.db-journal",false],
  [".semctx/.verification-state-*",true],
 ] as const) {
  const substitutions = [
   ["config",`/bin/cp "${config}" "${config}.copy" && /usr/bin/cmp "${config}" "${config}.copy" && /bin/mv "${config}.copy" "${config}"`],
   ["semantic","/bin/mkdir -p .semctx/working"],
   ["wal",`/bin/cp "${walSample}" "${db}-wal"`],
   ["shm",`/bin/cp "${shmSample}" "${db}-shm"`],
  ] as const;
  const journalReplacement = [
   "journal",
   '/bin/cp "$item" "$item.copy" && /usr/bin/cmp "$item" "$item.copy" && /bin/mv "$item.copy" "$item"',
  ] as const;
  for (const [cause,effect] of published ? substitutions : [...substitutions,journalReplacement]) {
   rmSync(gitCommand);
   writeFileSync(gitCommand,`#!/bin/sh
for item in ${pattern}; do
 if [ -f "$item" ] && [ ! -e "${marker}" ]; then
  ( ${effect} ) || exit 1
  : > "${marker}"
 fi
done
exec "${git}" "$@"
`,{mode:0o755});
   const failed = native();
   assert(existsSync(marker),`repeat ${cause}: ${failed.stderr.toString()}`);
   assert.equal(failed.exitCode,1,`repeat ${cause}: ${failed.stderr.toString()}`);
   assert.deepEqual(readFileSync(state),beforeRepeatState);
   if (cause === "wal" || cause === "shm") {
    const expected = cause === "wal" ? walSample : shmSample;
    assert.deepEqual(readFileSync(`${db}-${cause}`),readFileSync(expected));
    rmSync(`${db}-${cause}`);
   } else if (cause === "journal") {
    assert.match(failed.stderr.toString(),/Rust replacement rollback journal changed/u);
   }
   if (published) {
    z.object({indexRebuilt:z.literal(true),evidenceRecorded:z.literal(false)}).parse(JSON.parse(failed.stdout.toString()));
    assert.notDeepEqual(databaseRows(db)[0],beforeRepeatIndex[0]);
    assert.deepEqual(databaseRows(db).slice(1),beforeRepeatIndex.slice(1));
    writeFileSync(db,beforeRepeatDb);
   } else {
    assert.equal(failed.stdout.toString(),"");
    assert.deepEqual(databaseRows(db),beforeRepeatIndex);
   }
   if (cause === "semantic") rmSync(join(root,".semctx/working"),{recursive:true});
   assert.deepEqual(readFileSync(config),originalConfig);
   assert.deepEqual(readdirSync(join(root,".semctx")).sort(),["config.json","context-packs","semctx.db","verification-state.json"]);
   rmSync(marker);
   rmSync(gitCommand);
   symlinkSync(git,gitCommand);
  }
 }
} else {
 assert.equal(repeated.exitCode,1,repeated.stderr.toString());
 assert.equal(repeated.stdout.toString(),"");
 assert.deepEqual(inventory(root),complete);
}
rmSync(state);
rmSync(db);
const bun = Bun.spawnSync([process.execPath, "--preload", join(import.meta.dir,"clock.mjs"), cli, "index", "--record", "--json"], {
  cwd:root,env:{...process.env,SEMCTX_FIXTURE_CAPTURED_AT:recorded.freshnessSeal.indexedAt,NO_COLOR:"1"},stdout:"pipe",stderr:"pipe",
});
assert.equal(bun.exitCode,0,bun.stderr.toString());
assert.deepEqual(report,JSON.parse(bun.stdout.toString()));
assert.equal(readFileSync(state,"utf8"),rawState);
assert.deepEqual(databaseRows(db),nativeRows);
if (ordinary) {
 rmSync(state);
 rmSync(db);
 const indexed = native(true);
 assert.equal(indexed.exitCode,0,indexed.stderr.toString());
 assert.equal(indexed.stderr.toString(),"");
 const observedState = readFileSync(state,"utf8");
 const {recordedAt} = z.object({recordedAt:z.string()}).parse(JSON.parse(observedState));
 const observedRows = databaseRows(db);
 rmSync(state);
 rmSync(db);
 const expected = Bun.spawnSync([process.execPath,"--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--record"], {
  cwd:root,env:{...process.env,SEMCTX_FIXTURE_CAPTURED_AT:recordedAt,NO_COLOR:"1"},stdout:"pipe",stderr:"pipe",
 });
 assert.equal(expected.exitCode,0,expected.stderr.toString());
 assert.deepEqual(indexed.stdout,expected.stdout);
 assert.equal(readFileSync(state,"utf8"),observedState);
 assert.deepEqual(databaseRows(db),observedRows);
 assert.deepEqual(inventory(root).filter(([filename]) => filename !== db && filename !== state),initial);
 const commands = [["status"], ["index-health"], ["verify","diff"]] as const;
 const readCommand = (selected: string[], reference = false) => Bun.spawnSync(
  reference ? [process.execPath,cli,...selected] : [binary,...selected],
  {cwd:root,env:{...process.env,PATH:gitOnly,NO_COLOR:"1"},stdout:"pipe",stderr:"pipe"},
 );
 const beforeOrdinaryReads = inventory(root);
 for (const command of commands) {
  for (const format of [[],["--json"]]) {
   const nativeRead = readCommand([...command,...format]);
   const bunRead = readCommand([...command,...format],true);
   assert.equal(bunRead.exitCode,command[0] === "index-health" ? (rustOnly ? 2 : 3) : 0,bunRead.stderr.toString());
   assert.equal(nativeRead.exitCode,bunRead.exitCode,nativeRead.stderr.toString());
   assert.equal(nativeRead.stderr.toString(),bunRead.stderr.toString());
   assert.equal(nativeRead.stdout.toString(),bunRead.stdout.toString(),command.join(" "));
   assert.deepEqual(inventory(root),beforeOrdinaryReads);
  }
 }
 if (mcpAlias) {
  const pkg = join(project, "packages/mcp-server");
  const { Client } = await import(Bun.resolveSync("@modelcontextprotocol/client", pkg)) as
   typeof import("../../../../packages/mcp-server/node_modules/@modelcontextprotocol/client/dist/index.mjs");
  const { StdioClientTransport } = await import(Bun.resolveSync("@modelcontextprotocol/client/stdio", pkg)) as
   typeof import("../../../../packages/mcp-server/node_modules/@modelcontextprotocol/client/dist/stdio.mjs");
  const env = Object.fromEntries(Object.entries(process.env)
   .filter((entry): entry is [string, string] => entry[1] !== undefined
    && !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_|FORCE_COLOR$)/iu.test(entry[0])));
  const childEnv = {...env, PATH:gitOnly, NO_COLOR:"1", SEMCTX_ROOT:root,
   GIT_CONFIG_GLOBAL:"/dev/null", GIT_CONFIG_NOSYSTEM:"1", GIT_OPTIONAL_LOCKS:"0"};
  assert.equal(Bun.which("bun", {PATH:gitOnly}), null);
  const connect = (command:string, args:string[]) =>
   new StdioClientTransport({command,args,cwd:sandbox,env:childEnv,stderr:"pipe"});
  for (const protocol of ["legacy", {pin:"2026-07-28"}] as const) {
   const client = () => new Client({name:"semctx-rust-mcp-read-witness",version:"0.1.0"},
    {versionNegotiation:{mode:protocol,probe:{timeoutMs:10_000}}});
   const [stock, installed] = [client(), client()];
   try {
    await stock.connect(connect(process.execPath,[join(pkg,"src/index.ts")]));
    await installed.connect(connect(mcpAlias,[]));
    const same = async (name:string, args:Record<string,unknown> = {}, protectedInputs = beforeOrdinaryReads) => {
     const request = {name,arguments:{repositoryRoot:root,...args}};
     const expected = await stock.callTool(request);
     assert.deepEqual(await installed.callTool(request),expected,name);
     assert.deepEqual(inventory(root),protectedInputs);
     return expected;
    };
    const status = await same("semctx_control_status");
    z.object({verdict:z.literal("FRESH")}).parse(status.structuredContent);
    const verification = await same("semctx_verify_change");
    z.object({verdict:z.literal("PASS"),changedFiles:z.array(z.string()).length(0)})
     .parse(verification.structuredContent);
    const providedRust = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -3 +3 @@\n-pub fn amount() -> u64 { 1 }\n+pub fn amount() -> u64 { 2 }\n";
    for (const [path, priorities] of [
     ["src/lib.rs",["index_binding_stale","analysis_scope_incomplete"]],
     ["excluded.rs",["index_binding_stale"]],
    ] as const) {
     const supplied = await same("semctx_verify_change",{gitDiff:providedRust.replaceAll("src/lib.rs",path)});
     const report = z.object({
      head:z.literal("(provided)"),verdict:z.literal("BLOCK"),changedFiles:z.array(z.string()),
      findings:z.array(z.object({rule:z.string()})),
     }).parse(supplied.structuredContent);
     assert.deepEqual(report.changedFiles,[path]);
     assert.deepEqual(report.findings.map(({rule}) => rule),priorities);
    }
    const header = "diff --git a/src/lib.rs b/src/lib.rs";
    const diagnostic = (reply: Awaited<ReturnType<typeof same>>) => {
     assert.equal(reply.isError,true);
     const [item] = z.array(z.object({type:z.literal("text"),text:z.string()})).length(1).parse(reply.content);
     return JSON.parse(item?.text ?? "") as unknown;
    };
    for (const gitDiff of [
     header,
     providedRust.replace("+++ b/src/lib.rs\n",""),
     `${header}\n${header}\n`,
     `${header}\n--- a/src/lib.rs`,
     `${providedRust}diff --git a/excluded.rs b/excluded.rs\n--- a/excluded.rs`,
    ]) {
     const malformed = await same("semctx_verify_change",{gitDiff});
     assert.deepEqual(diagnostic(malformed),{code:"INVALID_TASK_INPUT",error:"Tool input is invalid"});
    }
    if (rustOnly) {
     const heldState = join(sandbox,"held-mcp-v3");
     const heldDatabase = join(sandbox,"held-mcp-database");
     renameSync(state,heldState);
     try {
      const provided = {gitDiff:providedRust};
      const missingState = await same("semctx_verify_change",provided,inventory(root));
      z.object({head:z.literal("(provided)"),verdict:z.literal("BLOCK")}).parse(missingState.structuredContent);
      renameSync(db,heldDatabase);
      try {
       const missingDatabase = await same("semctx_verify_change",provided,inventory(root));
       assert.deepEqual(diagnostic(missingDatabase),{code:"REPO_NOT_INDEXED",error:"Repository is not indexed"});
      } finally {
       renameSync(heldDatabase,db);
      }
     } finally {
      renameSync(heldState,state);
     }
     assert.deepEqual(inventory(root),beforeOrdinaryReads);
    }
    const health = await same("semctx_index_health");
    assert.ok(z.object({binding:z.unknown()}).parse(health.structuredContent).binding);
    const first = await same("semctx_index_health",{section:"candidates",limit:1});
    const {page:{nextCursor}} = z.object({page:z.object({nextCursor:z.string()})}).parse(first.structuredContent);
    await same("semctx_index_health",{section:"candidates",limit:1,cursor:nextCursor});
    const refused = await same("semctx_index_health",{section:"capabilities",cursor:nextCursor});
    assert.equal(refused.isError,true);
    assert.ok(refused.content.some(item => item.type === "text" && item.text.includes("INDEX_HEALTH_CURSOR_INVALID")));
    for (const [kind, query, expectedIds] of [
     ["symbol", "amount", ["sym:function:src/lib.rs:amount"]],
     ["symbol", "Ledger", ["sym:type:src/lib.rs:Ledger"]],
     ["any", "definitely-absent", []],
    ] as const) {
     const inspected = await same("semctx_inspect", {kind,query});
     const {matchedNodes} = z.object({matchedNodes:z.array(z.object({id:z.string()}))})
      .parse(inspected.structuredContent);
     assert.deepEqual(matchedNodes.map(({id}) => id), expectedIds);
    }
   } finally {
    await Promise.all([stock.close(),installed.close()]);
   }
  }
  console.log(`Matched ordinary ${variant} MCP status, health, cursor refusals, inspection and verification against Bun in both protocol eras`);
 }
 const goodState = readFileSync(state);
 const goodDb = readFileSync(db);
 const wal = `${db}-wal`;
 for (const change of ["missing-v3","foreign-v3","metadata","facts","wal"] as const) {
  switch (change) {
   case "missing-v3":
    rmSync(state);
    break;
   case "foreign-v3": {
    const foreign = JSON.parse(goodState.toString()) as Record<string,unknown>;
    foreign.verdict = "BLOCK";
    writeFileSync(state,JSON.stringify(foreign, null, 2)+"\n");
    break;
   }
   case "metadata":
   case "facts": {
    const changed = new Database(db);
    try {
     changed.run(change === "metadata" ? "UPDATE meta SET value = '7' WHERE key = 'node_count'"
      : "UPDATE nodes SET name = 'changed' WHERE kind = 'repository'");
    } finally { changed.close(); }
    break;
   }
   case "wal":
    writeFileSync(wal,"");
    break;
  }
  const changed = inventory(root);
  for (const command of commands) {
   const rejected = readCommand([...command,"--json"]);
   assert.equal(rejected.exitCode,2,`${change}: ${rejected.stderr.toString()}`);
   assert.equal(rejected.stdout.toString(),"",change);
   assert.deepEqual(inventory(root),changed);
  }
  if (change === "metadata" || change === "facts") writeFileSync(db,goodDb);
  if (change === "missing-v3" || change === "foreign-v3") writeFileSync(state,goodState);
  if (change === "wal") rmSync(wal);
 }
 const substitute = join(sandbox,"ordinary-read-substituted");
 for (const file of [db,state,config]) {
  rmSync(gitCommand);
  writeFileSync(gitCommand,`#!/bin/sh
case " $* " in
*" ls-files -v -z "*)
  if [ ! -e "${substitute}" ]; then
    ( /bin/cp "${file}" "${file}.copy" && /usr/bin/cmp "${file}" "${file}.copy" && /bin/mv "${file}.copy" "${file}" ) || exit 1
    : > "${substitute}"
  fi
  ;;
esac
exec "${git}" "$@"
`,{mode:0o755});
  const expectedInventory = inventory(root);
  const observed = readCommand(["verify","diff","--json"]);
  assert(existsSync(substitute),observed.stderr.toString());
  assert.equal(observed.exitCode,2,observed.stderr.toString());
  assert.equal(observed.stdout.toString(),"");
  assert.deepEqual(inventory(root),expectedInventory);
  rmSync(substitute);
 }
}
const reference = z.object({verification:z.object({report:z.unknown()})}).parse(JSON.parse(bun.stdout.toString()));
console.log(JSON.stringify({fixture:variant,bunReport:reference.verification.report,rawState,nativeRows,
 readback:"FRESH matches Bun with no effects"}));
