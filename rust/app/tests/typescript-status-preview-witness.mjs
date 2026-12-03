import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [binary] = process.argv.slice(2);
assert(binary, "expected installed semctx binary path");
const native = resolve(binary);
const checkout = resolve(import.meta.dir, "../../..");
const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-typescript-status-")));
const fixture = join(root, "fixture");
const git = which("git");
const gitPath = join(root, "Git only");
const bunReference = [process.execPath, join(checkout, "apps/cli/src/index.ts")];

function run(command, cwd, env = process.env) {
  const result = spawnSync(command, {cwd, env});
  return {code:result.exitCode, out:result.stdout.toString(), err:result.stderr.toString()};
}

function succeeds(command, cwd) {
  const result = run(command,cwd);
  assert.equal(result.code,0,result.err);
}

function inventory() {
  return readdirSync(fixture,{recursive:true}).sort().map(name=>{
    const path=join(fixture,name);
    const stat=lstatSync(path,{bigint:true});
    return [name,stat.mtimeNs.toString(),stat.isFile()?createHash("sha256").update(readFileSync(path)).digest("hex"):null];
  });
}

function refusesHealth() {
  const before=inventory();
  const actual=run([native,"index-health","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:gitPath});
  assert.equal(actual.code,2);
  assert.equal(actual.out,"");
  assert.match(actual.err,/outside native preview scope/);
  assert.deepEqual(inventory(),before);
}

function compare(label, verdict, reasons, authority) {
  const before=inventory();
  const expected=run([...bunReference,"status","--json"],fixture,{PATH:"/usr/bin:/bin"});
  assert.deepEqual(inventory(),before);
  const actual=run([native,"status","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:gitPath});
  assert.equal(actual.code,expected.code,actual.err);
  assert.equal(actual.out,expected.out);
  assert.equal(actual.err,expected.err);
  const report=JSON.parse(actual.out);
  assert.equal(report.verdict,verdict);
  assert.equal(report.canRunHighRiskControl,authority);
  assert.deepEqual(report.reasons,reasons);
  assert.equal(report.freshnessSeal !== null,verdict !== "UNSEALED");
  assert.deepEqual(inventory(),before);
  const explained=run([...bunReference,"status"],fixture,{PATH:"/usr/bin:/bin"});
  assert.deepEqual(inventory(),before);
  const actualHuman=run([native,"status","--legacy-typescript-index-preview","--root",fixture],root,{PATH:gitPath});
  assert.equal(actualHuman.code,explained.code,actualHuman.err);
  assert.equal(actualHuman.out,explained.out);
  assert.equal(actualHuman.err,explained.err);
  assert.deepEqual(inventory(),before);
  console.log(label + ": exact " + verdict + " report and exit " + actual.code + ", " + before.length + " unchanged paths");
}

try {
  assert(git);
  mkdirSync(join(fixture,".semctx"),{recursive:true});
  mkdirSync(join(fixture,"src"));
  mkdirSync(gitPath);
  symlinkSync(git,join(gitPath,"git"));
  assert.equal(which("bun",{PATH:gitPath}),null);
  assert.equal(which("node",{PATH:gitPath}),null);
  copyFileSync(join(checkout,"rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"),join(fixture,".semctx/config.json"));
  const files={
    ".gitignore":".semctx/\n",
    "package.json":'{"name":"@witness/cart","version":"1.0.0","type":"module"}\n',
    "tsconfig.json":'{"compilerOptions":{"moduleResolution":"bundler","baseUrl":".","paths":{"@domain/*":["src/*"]}}}\n',
    "src/types.d.ts":"export interface Total { cents: number }\n",
    "src/math.ts":'import type { Total } from "@domain/types";\nexport function makeTotal(cents: number): Total { return { cents }; }\n',
    "src/cart.ts":'import type { Total } from "@domain/types";\nimport { makeTotal } from "@domain/math";\nexport function cartTotal(): Total { return makeTotal(42); }\n',
    "src/cart.test.ts":"export function cartCheck(): boolean { return true; }\n",
  };
  for (const [file,text] of Object.entries(files)) writeFileSync(join(fixture,file),text);
  succeeds([git,"init","-q"],fixture);
  succeeds([git,"add","-f","--",...Object.keys(files)],fixture);
  const commit=[git,"-c","maintenance.auto=false","-c","user.name=Fixture","-c","user.email=fixture@example.test","commit","-qm"];
  succeeds([...commit,"fixture"],fixture);
  compare("missing DB","UNSEALED",["REPOSITORY_NOT_INDEXED"],false);
  refusesHealth();
  const storeFile=join(checkout,"packages/repository-store/src/workspace.ts");
  succeeds([process.execPath,"-e",'const {openStore} = await import(process.argv[1]); openStore(process.cwd()).close();',storeFile],fixture);
  compare("empty DB","UNSEALED",["REPOSITORY_NOT_INDEXED"],false);
  succeeds([...bunReference,"index","--json"],fixture);
  compare("indexed","FRESH",[],true);
  const beforeHealth=inventory();
  const expectedHealth=run([...bunReference,"index-health","--json"],fixture,{PATH:"/usr/bin:/bin"});
  assert.deepEqual(inventory(),beforeHealth);
  const actualHealth=run([native,"index-health","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:gitPath});
  assert.equal(actualHealth.code,2,actualHealth.err);
  assert.deepEqual(actualHealth,expectedHealth);
  assert.deepEqual(inventory(),beforeHealth);
  const health=JSON.parse(actualHealth.out);
  assert.deepEqual(health.coverage,{status:"partial",candidates:6,selected:4,excluded:2,analyzed:4,disabled:0,unsupported:0,failed:0});
  assert.equal(health.capabilities.length,18);
  assert.equal(health.evaluations.decisions.length,17);
  assert.deepEqual(health.reasonSummary,["NEGATIVE_COMPLETENESS_MISSING"]);
  console.log("index-health: exact valid partial report, 18 capabilities and 17 decisions");
  const expectedSummary=run([...bunReference,"index-health","--json","--summary"],fixture,{PATH:"/usr/bin:/bin"});
  assert.deepEqual(inventory(),beforeHealth);
  const actualSummary=run([native,"index-health","--legacy-typescript-index-preview","--json","--summary","--root",fixture],root,{PATH:gitPath});
  assert.equal(actualSummary.code,2,actualSummary.err);
  assert.deepEqual(actualSummary,expectedSummary);
  assert.equal(JSON.parse(actualSummary.out).schemaVersion,2);
  assert.deepEqual(inventory(),beforeHealth);
  console.log("index-health --summary: exact Bun v2 projection");
  writeFileSync(join(fixture,"src/cart.ts"),files["src/cart.ts"]+"\n// Later ordinary maintenance.\n");
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"advance fixture"],fixture);
  compare("committed head advanced","STALE",["HEAD_MISMATCH","ANALYSIS_INPUT_MISMATCH"],false);
  refusesHealth();
  const database = new Database(join(fixture,".semctx/semctx.db"));
  try {
    database.query("UPDATE meta SET value=? WHERE key=?").run("{","control_observed_hunks_v1");
  } finally { database.close(); }
  compare("malformed persisted observed hunk index","UNSEALED",["INDEX_SNAPSHOT_INVALID"],false);
} finally {
  rmSync(root,{recursive:true,force:true});
}
