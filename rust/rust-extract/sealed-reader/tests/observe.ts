import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { z } from "../../../../packages/core/node_modules/zod";

const freshnessStatus = z.object({
 verdict: z.string(),
 freshnessSeal: z.record(z.unknown()),
});

const project = process.env.SEMCTX_ORIGINAL_CHECKOUT;
const fixtureRoot = process.env.SEMCTX_WITNESS_FIXTURE_ROOT;
const [variant, candidate, mode, ...extra] = process.argv.slice(2);
assert.ok(project && fixtureRoot && (variant === "direct" || variant === "module" || variant === "rust-only" || variant === "module-folder" || variant === "test-target"));
assert.ok(extra.length === 0 && (mode === undefined || mode === "first" || mode === "app-first"));
const moduleFolder = variant === "module-folder";
const testTarget = variant === "test-target";
const rustOnly = variant === "rust-only" || moduleFolder || testTarget;
const trackedSource = rustOnly ? "src/lib.rs" : "docs/use.mdx";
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
write("src/lib.rs", variant==="direct" || variant === "rust-only" || testTarget
 ? "// café 🐙\r\npub struct Ledger(pub u64);\r\npub fn amount() -> u64 { 1 }\r\n"
 : moduleFolder
  ? "mod ledger;\n// café 🐙\npub fn amount() -> u64 { ledger::value() }\n"
  : "mod tools;\n// café 🐙\npub fn amount() -> u64 { tools::add() }\n");
if (testTarget) write("tests/smoke.rs", "#[test]\nfn smoke() { ledger::amount(); }\n");
if (variant === "module") write("src/tools.rs","pub fn add() -> u64 { 1 }\n");
if (moduleFolder) write("src/ledger/mod.rs", "pub struct Ledger(pub u64);\npub fn value() -> u64 { 1 }\n");
if (!rustOnly) {
 write("src/unowned.rs","pub fn not_a_member() {}\n");
 write("docs/use.mdx","# Use\n\n## Balance\n<Badge />\n");
 write("docs/policy.md","# Policy\n");
}
run(git,["init","-q"]);
run(git,["config","core.autocrlf","false"]);
run(git,["add","-f",".gitignore","Cargo.toml","src",...(rustOnly ? [] : ["docs"]),...(testTarget ? ["tests"] : [])]);
run(git,["-c","user.name=Fixture","-c","user.email=fixture@example.test","-c","commit.gpgsign=false","commit","-qm","single crate"]);
initWorkspace(root, {
 ...createGlobSelectionConfig(root),
 include: testTarget ? ["src/**/*.rs", "tests/**/*.rs"] : rustOnly ? ["src/**/*.rs"] : ["src/**/*.rs", "docs/**/*.md", "docs/**/*.mdx"],
 exclude:["**/target/**"],
 languages: rustOnly ? {rust:"on"} : {rust:"on",markdown:"on"},
});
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
  return ["meta", "nodes", "edges", "evidence", "claims"].map(table =>
   db.query("SELECT * FROM " + table + " ORDER BY " + (table === "meta" ? "key" : "id")).all(),
  );
 } finally {
  db.close();
 }
}

const firstIndexSummary = z.object({
 indexed: z.literal(true),
 nodes: z.number(),
 edges: z.number(),
 evidence: z.number(),
 claims: z.number(),
 nodeKinds: z.record(z.number()),
 claimKinds: z.record(z.number()),
 unresolvedReferences: z.array(z.unknown()),
 parallelism: z.record(z.unknown()),
});

if (mode === "first" || mode === "app-first") {
 const db = join(root, ".semctx/semctx.db");
 if (!candidate) {
  const expected: unknown = JSON.parse(run(process.execPath, ["--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--json"],
   {...process.env,SEMCTX_FIXTURE_CAPTURED_AT:"2026-01-03T04:05:06.789Z"}));
  assert.equal(databaseRows(db)[0]?.length, 10);
  assert.equal(existsSync(join(root, ".semctx/verification-state.json")), false);
  process.stdout.write(JSON.stringify(firstIndexSummary.parse(expected)) + "\n");
  process.exit(0);
 }
 const binary = candidate;
 const sidecar = db + "-wal";
 const baseline = join(root, ".semctx/verification-state.json");
 const unsupported = rustOnly ? trackedSource : "docs/policy.md";
 const authored = join(root, unsupported);
 const nativeArgs = mode === "app-first"
  ? ["index", "--json", "--rust-index-preview", ...(variant === "rust-only" ? [] : ["--root", root])]
  : ["--index-first", root];
 function execute(args: string[]) {
  return Bun.spawnSync([binary, ...args], {cwd:root, env:{...process.env,PATH:gitOnly},
   stdout:"pipe", stderr:"pipe"});
 }
 function refuses(args=nativeArgs, diagnostic?: RegExp, exitCode=1) {
  const before = inventory(root);
  const observed = execute(args);
  assert.equal(observed.exitCode, exitCode, observed.stderr.toString());
  assert.equal(observed.stdout.toString(), "");
  if (diagnostic) assert.match(observed.stderr.toString(), diagnostic);
  assert.deepEqual(inventory(root), before);
 }
 assert.equal(existsSync(db), false);
 writeFileSync(db, "occupied");
 refuses();
 assert.equal(readFileSync(db, "utf8"), "occupied");
 rmSync(db);
 writeFileSync(sidecar, "occupied sidecar");
 refuses();
 rmSync(sidecar);
 writeFileSync(baseline, "{}");
 refuses();
 rmSync(baseline);
 const original = readFileSync(authored);
 writeFileSync(authored, rustOnly ? "pub fn changed() {}\n" : "# Dirty source\n");
 refuses();
 writeFileSync(authored, original);
 const changedConfig = join(root, ".semctx/config.json");
 const originalConfig = readFileSync(changedConfig);
 const gitCommand = join(gitOnly, "git");
 const marker = join(sandbox, "staging-race");
 const raceScript = [
  "#!/bin/sh",
  'for stage in .semctx/*/semctx.db .semctx/.*/semctx.db; do',
  ' if [ -f "$stage" ]; then',
  "  printf '%s' '{}' > .semctx/config.json",
  "  printf '%s' 'called' > ../staging-race",
  "  break",
  " fi",
  "done",
  'exec ' + JSON.stringify(git) + ' "$@"',
 ].join("\n") + "\n";
 rmSync(gitCommand);
 writeFileSync(gitCommand, raceScript, {mode:0o755});
 const inventoryBeforeRace = inventory(root);
 const raced = execute(nativeArgs);
 assert.equal(raced.exitCode, 1, raced.stderr.toString());
 assert.equal(raced.stdout.toString(), "");
 assert.equal(readFileSync(marker, "utf8"), "called");
 assert.equal(readFileSync(changedConfig, "utf8"), "{}");
 writeFileSync(changedConfig, originalConfig);
 assert.deepEqual(inventory(root), inventoryBeforeRace);
 rmSync(gitCommand);
 symlinkSync(git, gitCommand);
 if (mode === "app-first") {
  refuses([...nativeArgs, "--record", "--record"], /expected index/, 2);
  refuses([...nativeArgs, "--workers", "1"], /expected index/, 2);
  refuses([...nativeArgs, "--json"], /expected index/, 2);
  refuses(nativeArgs.filter(arg => arg !== "--json"), /expected index/, 2);
 } else {
  refuses([...nativeArgs, "--record"]);
 }
 const before = inventory(root);
 const result = execute(nativeArgs);
 assert.equal(result.exitCode, 0, result.stderr.toString());
 assert.equal(result.stderr.toString(), "");
 const observed: unknown = JSON.parse(result.stdout.toString());
 const timestamp = z.object({freshnessSeal:z.object({indexedAt:z.string()})}).parse(observed).freshnessSeal.indexedAt;
 assert.deepEqual(inventory(root).filter(([path]) => path !== db), before);
 assert.equal(existsSync(baseline), false);
 assert.equal(existsSync(db), true);
 if (mode === "first") {
  const published = inventory(root);
  const reread = execute([root]);
  assert.equal(reread.exitCode, 0, reread.stderr.toString());
  assert.deepEqual(JSON.parse(reread.stdout.toString()), freshnessStatus.shape.freshnessSeal.parse(
   z.object({freshnessSeal:z.unknown()}).parse(observed).freshnessSeal,
  ));
  assert.deepEqual(inventory(root), published);
 }
 const healthArgs = ["index-health", "--rust-index-preview", "--root", root];
 function healthParities() {
  for (const flags of [[], ["--json"], ["--json", "--summary"]]) {
   const expected = Bun.spawnSync([process.execPath, cli, "index-health", ...flags], { cwd: root });
   assert.equal(expected.exitCode, 2, expected.stderr.toString());
   assert.equal(expected.stderr.toString(), "");
   const before = inventory(root);
   const native = execute([...healthArgs, ...flags]);
   assert.equal(native.exitCode, expected.exitCode, native.stderr.toString());
   assert.equal(native.stderr.toString(), "");
   assert.equal(native.stdout.toString(), expected.stdout.toString());
   assert.deepEqual(inventory(root), before);
  }
 }
 if (mode === "app-first" && variant === "rust-only") {
  healthParities();
  refuses([...healthArgs, "--summary"], /expected index-health/, 2);
  refuses([...healthArgs, "--record"], /expected index-health/, 2);
 } else if (mode === "app-first" && variant === "direct") {
  refuses(healthArgs, /unsupported index-health producer scope|unsupported Rust index-health coverage scope/);
 }
 const verifyWitness = variant === "rust-only" || variant === "direct";
 const verifyArgs = ["verify", "diff", "--rust-index-preview", "--root", root];
 function verifyParities() {
  for (const flags of [[], ["--json"], ["--json", "--strict"]]) {
   const expected = Bun.spawnSync([process.execPath, cli, "verify", "diff", ...flags], { cwd: root });
   assert.equal(expected.exitCode, 0, expected.stderr.toString());
   const before = inventory(root);
   const native = execute([...verifyArgs, ...flags]);
   assert.equal(native.exitCode, expected.exitCode, native.stderr.toString());
   assert.equal(native.stdout.toString(), expected.stdout.toString());
   assert.equal(native.stderr.toString(), expected.stderr.toString());
   assert.deepEqual(inventory(root), before);
  }
 }
 if (mode === "app-first" && verifyWitness) {
  refuses(verifyArgs, /expected current recorded verification baseline/);
  refuses([...verifyArgs, "--record"], /expected verify diff/, 2);
  refuses([...verifyArgs, "--staged"], /expected verify diff/, 2);
  refuses([...verifyArgs, "--base", "HEAD"], /expected verify diff/, 2);
 }
 const statusArgs = ["status", "--rust-index-preview", ...(rustOnly ? [] : ["--root", root])];
 const outputs = mode === "app-first" ? [[], ["--json"]].map(flags => {
  const snapshot = inventory(root);
  const status = execute([...statusArgs, ...flags]);
  assert.equal(status.exitCode, 0, status.stderr.toString());
  assert.equal(status.stderr.toString(), "");
  assert.deepEqual(inventory(root), snapshot);
  return status.stdout.toString();
 }) : undefined;
 if (mode === "app-first") {
  refuses([...statusArgs, "--record"], /expected status/, 2);
  refuses([...statusArgs, "--budget-ms", "1000"], /expected status/, 2);
  refuses([...statusArgs, "--json", "--json"], /expected status/, 2);
  const statusRaceMarker = join(sandbox, "status-race");
  const statusRace = [
   "#!/bin/sh",
   'case " $* " in',
   ' *" ls-files -v -z ")',
   '  if [ -f ../status-race ]; then',
   "   printf '%s' '{}' > .semctx/config.json",
   "   printf '%s' 'changed' > ../status-race",
   "  else",
   "   printf '%s' 'seen' > ../status-race",
   "  fi",
   "  ;;",
   "esac",
   'exec ' + JSON.stringify(git) + ' "$@"',
  ].join("\n") + "\n";
  const beforeStatusRace = inventory(root);
  rmSync(gitCommand);
  writeFileSync(gitCommand, statusRace, {mode:0o755});
  const racedStatus = execute([...statusArgs, "--json"]);
  assert.equal(racedStatus.exitCode, 1, racedStatus.stderr.toString());
  assert.equal(racedStatus.stdout.toString(), "");
  assert.equal(readFileSync(statusRaceMarker, "utf8"), "changed");
  assert.equal(readFileSync(changedConfig, "utf8"), "{}");
  writeFileSync(changedConfig, originalConfig);
  rmSync(gitCommand);
  symlinkSync(git, gitCommand);
  assert.deepEqual(inventory(root), beforeStatusRace);
 }
 const rows = databaseRows(db);
 assert.equal(rows[0]?.length, 10);
 refuses();
 rmSync(db);
 const expectedOutput = run(process.execPath, ["--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--json"],
  {...process.env,SEMCTX_FIXTURE_CAPTURED_AT:timestamp});
 const expected: unknown = JSON.parse(expectedOutput);
 assert.deepEqual(observed, expected);
 if (mode === "app-first") assert.equal(result.stdout.toString(), expectedOutput);
 assert.deepEqual(rows, databaseRows(db));
 assert.equal(existsSync(baseline), false);
 if (outputs) {
  const snapshot = inventory(root);
  for (const [ordinal, flags] of [[], ["--json"]].entries()) {
   assert.equal(outputs[ordinal], run(process.execPath, [cli, "status", ...flags]));
   assert.deepEqual(inventory(root), snapshot);
  }
  const recordedState = z.object({version:z.literal(3),recordedAt:z.string(),headCommit:z.string(),verdict:z.string()}).passthrough();
  const fixedClock = { ...process.env, SEMCTX_FIXTURE_CAPTURED_AT: "2026-01-03T04:05:06.789Z" };
  run(process.execPath, ["--preload",join(import.meta.dir,"clock.mjs"),cli,"verify","diff","--record","--json"],
   {...fixedClock, SEMCTX_FIXTURE_CAPTURED_AT: new Date(Date.parse(timestamp) + 1_000).toISOString()});
  assert.notEqual(recordedState.parse(JSON.parse(readFileSync(baseline,"utf8"))).recordedAt, timestamp);
  refuses([...statusArgs, "--json"], /differs from independently verified generation/);
  rmSync(baseline);
  if (variant === "direct" || variant === "rust-only") {
   const statusParities = () => {
    const beforeRead = inventory(root);
    for (const flags of [[], ["--json"]]) {
     const native = execute([...statusArgs, ...flags]);
     assert.equal(native.exitCode, 0, native.stderr.toString());
     assert.equal(native.stderr.toString(), "");
     assert.equal(native.stdout.toString(), run(process.execPath, [cli, "status", ...flags]));
     assert.deepEqual(inventory(root), beforeRead);
    }
   };
   rmSync(db);
   run(process.execPath, ["--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--record","--json"], fixedClock);
   const bunEvidence = readFileSync(baseline);
   if (verifyWitness) verifyParities();
   assert.equal(recordedState.parse(JSON.parse(bunEvidence.toString())).recordedAt, fixedClock.SEMCTX_FIXTURE_CAPTURED_AT);
   statusParities();
   if (variant === "rust-only") healthParities();
   writeFileSync(baseline, "{");
   refuses([...statusArgs, "--json"]);
   if (verifyWitness) refuses(verifyArgs);
   if (variant === "rust-only") refuses([...healthArgs, "--json"]);
   writeFileSync(baseline, bunEvidence);
   const mismatched = recordedState.parse(JSON.parse(bunEvidence.toString()));
   writeFileSync(baseline, JSON.stringify({...mismatched, verdict: "WARN"}, null, 2) + "\n");
   refuses([...statusArgs, "--json"], /differs from independently verified generation/);
   rmSync(baseline);
   const outside = join(sandbox, "baseline-link-target");
   writeFileSync(outside, bunEvidence);
   symlinkSync(outside, baseline);
   refuses([...statusArgs, "--json"]);
   assert.deepEqual(readFileSync(outside), bunEvidence);
   rmSync(baseline);
   writeFileSync(baseline, bunEvidence);
   const replacementMarker = join(sandbox, "baseline-race");
   const replaceDuringRead = [
    "#!/bin/sh",
    'case " $* " in',
    ' *" ls-files -v -z ")',
    '  if [ -f ../baseline-race ]; then',
    '   /bin/cp .semctx/verification-state.json ../incumbent',
    '   /bin/mv ../incumbent .semctx/verification-state.json',
    "   printf '%s' 'replaced' > ../baseline-race",
    "  else",
    "   printf '%s' 'seen' > ../baseline-race",
    "  fi",
    "  ;;",
    "esac",
    'exec ' + JSON.stringify(git) + ' "$@"',
   ].join("\n") + "\n";
   rmSync(gitCommand);
   writeFileSync(gitCommand, replaceDuringRead, {mode:0o755});
   refuses([...statusArgs, "--json"], /prior verification baseline changed/);
   assert.equal(readFileSync(replacementMarker, "utf8"), "replaced");
   rmSync(gitCommand);
   symlinkSync(git, gitCommand);

   const nativeRecord = [...nativeArgs, "--record"];
   rmSync(db);
   rmSync(baseline);
   const recorded = execute(nativeRecord);
   assert.equal(recorded.exitCode, 0, recorded.stderr.toString());
   assert.equal(recorded.stderr.toString(), "");
   const nativeEvidence = readFileSync(baseline);
   if (verifyWitness) verifyParities();
   statusParities();
   if (variant === "rust-only") healthParities();

   const nativeDb = readFileSync(db);
   const originalHead = run(git, ["rev-parse","HEAD"]).trim();
   rmSync(db);
   rmSync(baseline);
   run(git, ["-c","user.name=Fixture","-c","user.email=fixture@example.test",
    "-c","commit.gpgsign=false","commit","--allow-empty","-qm","foreign generation"]);
   run(process.execPath, ["--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--record","--json"],
    {...fixedClock, SEMCTX_FIXTURE_CAPTURED_AT: recordedState.parse(JSON.parse(nativeEvidence.toString())).recordedAt});
   assert.notEqual(recordedState.parse(JSON.parse(readFileSync(baseline,"utf8"))).headCommit, originalHead);
   run(git, ["reset","--hard",originalHead]);
   writeFileSync(db, nativeDb);
   refuses([...statusArgs, "--json"], /differs from independently verified generation/);
   if (variant === "rust-only") refuses(healthArgs, /differs from independently verified generation/);
   if (verifyWitness) refuses(verifyArgs, /differs from independently verified generation/);
   writeFileSync(baseline, nativeEvidence);
   statusParities();
   if (verifyWitness) {
    const source = join(root, trackedSource);
    const original = readFileSync(source);
    writeFileSync(source, rustOnly ? "pub fn changed() {}\n" : "# Changed\n");
    refuses(verifyArgs);
    writeFileSync(source, original);
   }
   rmSync(baseline);
  }
 }
 rmSync(db);
 if (moduleFolder) {
  const commit = (message: string) => {
   run(git, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "commit", "-qm", message]);
   assert.equal(run(git, ["status", "--porcelain"]), "");
  };
  for (const [path, diagnostic] of [
   ["src/ledger.rs", /unsupported Cargo module ownership/],
   ["src/orphan/mod.rs", /Rust module directory has no declared owner/],
   ["src/bin/mod.rs", /unsupported Rust module directory/],
  ] as const) {
   write(path, "pub fn value() -> u64 { 2 }\n");
   run(git, ["add", path]);
   commit("unsupported module path");
   refuses(nativeArgs, diagnostic);
   run(git, ["rm", path]);
   commit("restore unambiguous ownership");
  }
  const module = join(root, "src/ledger/mod.rs");
  const outside = join(sandbox, "transient-mod.rs");
  renameSync(module, outside);
  symlinkSync(outside, module);
  refuses(nativeArgs, /unsupported file layout/);
  rmSync(module);
  renameSync(outside, module);
 }

 if (testTarget) {
  const commit = (path: string, message: string) => {
   run(git, ["add", path]);
   run(git, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "commit", "-qm", message]);
   assert.equal(run(git, ["status", "--porcelain"]), "");
  };
  const manifest = join(root, "Cargo.toml");
  const originalManifest = readFileSync(manifest, "utf8");
  writeFileSync(manifest, originalManifest + "autotests = false\n");
  commit("Cargo.toml", "disable automatic integration tests");
  refuses(nativeArgs, /unsupported Cargo target configuration/);
  writeFileSync(manifest, originalManifest);
  commit("Cargo.toml", "restore automatic integration tests");

  const smoke = join(root, "tests/smoke.rs");
  const originalSmoke = readFileSync(smoke, "utf8");
  writeFileSync(smoke, "#[test]\nfn smoke() { assert_eq!(ledger::amount(), 1); }\n");
  commit("tests/smoke.rs", "test contains a macro");
  refuses(nativeArgs, /unsupported Rust source limitations/);
  run(process.execPath, ["--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--json"],
   {...process.env,SEMCTX_FIXTURE_CAPTURED_AT:timestamp});
  const reference = new Database(db, {readonly:true});
  try {
   const {value} = z.object({value:z.string()}).parse(reference.query(
    "SELECT value FROM meta WHERE key = 'plane_a_index_snapshot_v1'",
   ).get());
   const snapshot = z.object({sidecar:z.object({discoveryLedger:z.array(z.object({
    candidateIdentity:z.string(), analysisReasons:z.array(z.string()),
   }))})}).parse(JSON.parse(value));
   const target = snapshot.sidecar.discoveryLedger.find(entry => entry.candidateIdentity === "rust:tests/smoke.rs");
   assert.ok(target);
   assert.ok(target.analysisReasons.includes("rust:macro-expansion:2"));
   assert.ok(target.analysisReasons.includes("RUST_NAVIGATION_DISABLED"));
  } finally {
   reference.close();
  }
  rmSync(db);
  writeFileSync(smoke, originalSmoke);
  commit("tests/smoke.rs", "restore bounded test source");
 }
 writeFileSync(authored, rustOnly ? "pub enum Unsupported { Value }\n" :
  "---\ncontradicts: [docs/use.mdx#balance]\n---\n# Authored\n");
 run(git, ["add", unsupported]);
 run(git, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
  "-c", "commit.gpgsign=false", "commit", "-qm", rustOnly ? "unsupported Rust declaration" : "unsupported authored Markdown"]);
 refuses();
 process.stdout.write(JSON.stringify(firstIndexSummary.parse(observed)) + "\n");
 process.exit(0);
}
const at="2026-01-03T04:05:06.789Z";
const indexed=run(process.execPath,["--preload",join(import.meta.dir,"clock.mjs"),cli,"index","--json"],{...process.env,SEMCTX_FIXTURE_CAPTURED_AT:at});
if (process.env.SEMCTX_SAVE_RECORDED === "1") {
 writeFileSync(join(import.meta.dir,variant+"-report.json"),indexed);
 const proof=run(git,["status","--porcelain=v2","--branch","-z","--untracked-files=all","--ignore-submodules=none","--","."]);
 writeFileSync(join(import.meta.dir,variant+"-git-status.txt"),proof);
}
const args=["status","--json","--root",root];
const expected=run(process.execPath,[cli,...args]);
const status=freshnessStatus.parse(JSON.parse(expected));
const seal=status.freshnessSeal;
assert.equal(status.verdict,"FRESH");
if (candidate) {
 const binary = candidate;
 function native() {
  const before = inventory(root);
  const output = Bun.spawnSync([binary,root],{cwd:root,env:{...process.env,PATH:gitOnly},
    stdout:"pipe",stderr:"pipe"});
  const after = inventory(root);
  const old = new Map(before.map(row => [row[0], JSON.stringify(row.slice(1))]));
  const current = new Map(after.map(row => [row[0], JSON.stringify(row.slice(1))]));
  const changed = [...new Set([...old.keys(), ...current.keys()])]
   .filter(path => old.get(path) !== current.get(path));
  assert.deepEqual(changed, [], "candidate changed repository inventory or contents; " + output.stderr.toString());
  return output;
 }
 function unchanged(before:Buffer) {
  assert.deepEqual(readFileSync(join(root,".semctx/semctx.db")),before);
  for (const suffix of ["-wal","-shm","-journal"]) {
   assert.equal(existsSync(join(root,".semctx/semctx.db"+suffix)),false);
  }
 }
 const databasePath=join(root,".semctx/semctx.db");
 let before=readFileSync(databasePath);
 const observed=native();
 assert.equal(observed.exitCode,0,observed.stderr.toString());
 assert.deepEqual(JSON.parse(observed.stdout.toString()),seal);
 assert.equal(observed.stderr.toString(),"");
 unchanged(before);
 const configPath=join(root,".semctx/config.json");
 const configBefore=readFileSync(configPath);
 const config=z.record(z.unknown()).parse(JSON.parse(configBefore.toString()));
 config.rust={
   mode:"navigation", trusted:false, rustAnalyzerPath:"/nonexistent-rust-analyzer",
   rustAnalyzerSha256:"0".repeat(64),toolchainRoot:"/nonexistent-toolchain",
   target:"aarch64-apple-darwin",features:[],budgetMs:1000,
 };
 function refuses(diagnostic?: RegExp) {
  const outcome=native();
  assert.equal(outcome.exitCode,1,outcome.stderr.toString());
  assert.equal(outcome.stdout.toString(),"");
  if (diagnostic) assert.match(outcome.stderr.toString(), diagnostic);
  unchanged(before);
 }
 writeFileSync(configPath,JSON.stringify(config));
 refuses();
 writeFileSync(configPath,configBefore);
 const sourcePath=join(root,trackedSource);
 const source=readFileSync(sourcePath);
 writeFileSync(sourcePath,source.toString()+"\nchanged\n");
 refuses();
 writeFileSync(sourcePath,source);
 for (const flag of ["assume-unchanged", "skip-worktree"]) {
  run(git, ["update-index", "--" + flag, trackedSource]);
  writeFileSync(sourcePath, source.toString() + "\nlocally hidden bytes\n");
  assert.equal(run(git, ["status", "--porcelain"]), "");
  refuses(/unsupported local Git index flags/);
  writeFileSync(sourcePath, source);
  run(git, ["update-index", "--no-" + flag, trackedSource]);
 }
 const marker = join(root, ".semctx/filter-ran");
 const attributes = join(root, ".git/info/attributes");
 writeFileSync(attributes, trackedSource + " filter=semctx-proof\n");
 run(git, ["config", "filter.semctx-proof.clean", "printf called > .semctx/filter-ran; /bin/cat"]);
 run(git, ["config", "filter.semctx-proof.required", "true"]);
 refuses(/unsupported Git attributes/);
 assert.equal(existsSync(marker), false);
 run(git, ["hash-object", "--path=" + trackedSource, trackedSource]);
 assert.equal(readFileSync(marker, "utf8"), "called");
 rmSync(marker);
 rmSync(attributes);
 run(git, ["config", "--remove-section", "filter.semctx-proof"]);
 const baseline=join(root,".semctx/verification-state.json");
 assert.equal(existsSync(baseline),false);
 writeFileSync(baseline,"{}");
 refuses();
 assert.equal(readFileSync(baseline,"utf8"),"{}");
 rmSync(baseline);
 const db=new Database(databasePath);
 try {
  db.run("UPDATE nodes SET name = 'changed' WHERE kind = 'type'");
  db.run("PRAGMA journal_mode=DELETE");
 } finally {db.close();}
 before=readFileSync(databasePath);
 if (variant==="direct" || rustOnly) refuses();
 else {
  const db2=new Database(databasePath);
  try {
   db2.run("UPDATE edges SET metadata = 'null' WHERE kind = 'imports'");
   db2.run("PRAGMA journal_mode=DELETE");
  } finally {db2.close();}
  before=readFileSync(databasePath);
  refuses();
 }
 const unsupported = rustOnly ? trackedSource : "docs/policy.md";
 write(unsupported, rustOnly ? "pub enum Unsupported { Value }\n" :
  "---\ncontradicts: [docs/use.mdx#balance]\n---\n# Policy\n");
 run(git, ["add", unsupported]);
 run(git, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
   "-c", "commit.gpgsign=false", "commit", "-qm", rustOnly ? "unsupported Rust declaration" : "authored Markdown"]);
 run(process.execPath, ["--preload", join(import.meta.dir, "clock.mjs"), cli, "index", "--json"],
   { ...process.env, SEMCTX_FIXTURE_CAPTURED_AT: at });
 assert.equal(freshnessStatus.parse(JSON.parse(run(process.execPath, [cli, ...args]))).verdict, "FRESH");
 before = readFileSync(databasePath);
 refuses();
 assert.equal(existsSync(baseline),false);
}
process.stdout.write(JSON.stringify(seal)+"\n");
