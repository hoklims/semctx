import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [binary, mode, ...extra] = process.argv.slice(2);
const ordinary = mode === "--ordinary-read";
assert(binary && extra.length === 0 && (ordinary || mode === undefined),
  "expected installed semctx binary path [--ordinary-read]");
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

function reference(...args) {
  return run([...bunReference,...args],fixture,{PATH:"/usr/bin:/bin"});
}

function preview(command,...flags) {
  return run([native,command,"--legacy-typescript-index-preview","--json","--root",fixture,...flags],root,{PATH:gitPath});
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
  succeeds([git,"branch","range-base"],fixture);
  const added=files["src/cart.ts"]+"\nexport function discountTotal(): Total { return makeTotal(1); }\n";
  writeFileSync(join(fixture,"src/cart.ts"),added);
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"add a discount total"],fixture);
  const range=["--base","range-base","--head","HEAD"];
  const first=reference("index","--record","--json");
  assert.equal(first.code,0,first.err);
  assert.equal(JSON.parse(first.out).verification.report.verdict,"PASS");
  const baseline=join(fixture,".semctx/verification-state.json");
  const genuine=readFileSync(baseline,"utf8");
  assert.equal(JSON.parse(genuine).version,3);

  function comparePrior(verdict, reason) {
    const before=inventory();
    const status=reference("status","--json");
    const health=reference("index-health","--json");
    assert.deepEqual(inventory(),before);
    assert.deepEqual(preview("status"),status);
    assert.deepEqual(preview("index-health"),health);
    assert.deepEqual(preview("index-health","--summary"),reference("index-health","--json","--summary"));
    const text=run([native,"status","--legacy-typescript-index-preview","--root",fixture],root,{PATH:gitPath});
    assert.deepEqual(text,reference("status"));
    const reported=JSON.parse(status.out);
    assert.equal(reported.verdict,verdict);
    assert.equal(reported.canRunHighRiskControl,verdict==="FRESH");
    if (reason===null) {
      assert.equal(status.code,0);
      assert.equal(health.code,2);
    } else {
      assert.equal(status.code,3);
      assert.equal(health.code,3);
      assert.deepEqual(reported.reasons,["SEMANTIC_LIFECYCLE_INVALID"]);
      assert.equal(reported.explanation[0].code,reason);
    }
    const defaultRoute=run([native,"status","--json","--root",fixture],root,{PATH:gitPath});
    if (ordinary && reason !== "EVIDENCE_BASELINE_INVALID") {
      assert.deepEqual(defaultRoute,status);
    } else {
      assert.notEqual(defaultRoute.code,0);
    }
    assert.deepEqual(inventory(),before);
  }

  function verify(...flags) {
    return run([native,"verify","diff","--legacy-typescript-index-preview","--root",fixture,...flags],root,{PATH:gitPath});
  }

  function refusesVerify(...flags) {
    const before=inventory();
    const refused=verify("--json",...flags);
    assert.equal(refused.code,1,refused.err);
    assert.equal(refused.out,"");
    assert.match(refused.err,/LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED/);
    assert.deepEqual(inventory(),before);
  }

  comparePrior("FRESH",null);
  for (const flags of [["--json"],[],["--strict"]]) {
    const before=inventory();
    const expected=reference("verify","diff",...flags);
    assert.equal(expected.code,0,expected.err);
    assert.deepEqual(inventory(),before);
    assert.deepEqual(verify(...flags),expected,JSON.stringify(flags));
    assert.deepEqual(inventory(),before);
  }
  const defaultVerify=run([native,"verify","diff","--json","--root",fixture],root,{PATH:gitPath});
  if (ordinary) assert.deepEqual(defaultVerify,reference("verify","diff","--json"));
  else assert.notEqual(defaultVerify.code,0);
  const beforeRange=inventory();
  const expectedRange=reference("verify","diff","--json",...range);
  assert.equal(expectedRange.code,0,expectedRange.err);
  assert.equal(JSON.parse(expectedRange.out).verdict,"PASS");
  assert.deepEqual(JSON.parse(expectedRange.out).changedFiles,["src/cart.ts"]);
  assert.deepEqual(JSON.parse(expectedRange.out).changedSymbols.map(symbol=>symbol.name),["discountTotal"]);
  assert.deepEqual(inventory(),beforeRange);
  assert.deepEqual(verify("--json",...range),expectedRange);
  assert.deepEqual(inventory(),beforeRange);
  const unknown=["--base","nonexistent-ts-range","--head","HEAD"];
  const expectedUnknown=reference("verify","diff","--json",...unknown);
  assert.equal(expectedUnknown.code,1);
  assert.deepEqual(inventory(),beforeRange);
  assert.deepEqual(verify("--json",...unknown),expectedUnknown);
  assert.deepEqual(inventory(),beforeRange);
  const expectedRecordRefusal=reference("verify","diff","--json",...range,"--record");
  assert.equal(expectedRecordRefusal.code,1);
  assert.match(expectedRecordRefusal.err,/--record is only valid for the current working tree/u);
  assert.deepEqual(inventory(),beforeRange);
  refusesVerify(...range,"--record");
  refusesVerify("--record");
  refusesVerify("--base","HEAD");
  const future=new Date(Date.now()+2000);
  utimesSync(join(fixture,"src/cart.ts"),future,future);
  const untouched=inventory();
  assert.equal(preview("status").code,0);
  assert.equal(verify("--json").code,0);
  assert.deepEqual(inventory(),untouched);
  const altered=JSON.parse(genuine);
  altered.verdict="WARN";
  const changedBaseline=JSON.stringify(altered,null,2)+"\n";
  const driftPath=mkdirSync(join(root,"Git with late baseline edit"),{recursive:true});
  const marker=join(driftPath,"observed-status-count");
  const shell=value=>"'"+value.replaceAll("'", `'"'"'`)+"'";
  const replacement=join(fixture,".semctx/replacement-state");
  const baselineInode=lstatSync(baseline,{bigint:true}).ino;
  const lateChange=ordinary
    ? `printf '%s' ${shell(genuine)} > ${shell(replacement)}
       /bin/mv ${shell(replacement)} ${shell(baseline)}`
    : `printf '%s' ${shell(changedBaseline)} > ${shell(baseline)}`;
  writeFileSync(join(driftPath,"git"),`#!/bin/sh
for argument do
  if [ "$argument" = --porcelain=v2 ]; then
    ${shell(git)} "$@" || exit $?
    count=0
    if [ -f ${shell(marker)} ]; then read -r count < ${shell(marker)}; fi
    count=$((count + 1))
    printf '%s\\n' "$count" > ${shell(marker)}
    if [ "$count" -eq 4 ]; then ${lateChange}; fi
    exit 0
  fi
done
exec ${shell(git)} "$@"
`,{mode:0o700});
  const unaffected=()=>inventory().filter(([path])=>
    path!==".semctx/verification-state.json" && (!ordinary || path!==".semctx"));
  const beforeLate=unaffected();
  const late=run([native,"verify","diff",...(ordinary ? [] : ["--legacy-typescript-index-preview"]),
    "--json","--root",fixture],root,{PATH:driftPath});
  assert.equal(late.code,1,late.err);
  assert.equal(late.out,"");
  assert.match(late.err,/verified index inputs changed during evaluation/);
  assert.equal(readFileSync(marker,"utf8"),"4\n");
  assert.equal(readFileSync(baseline,"utf8"),ordinary ? genuine : changedBaseline);
  if (ordinary) assert.notEqual(lstatSync(baseline,{bigint:true}).ino,baselineInode);
  assert.deepEqual(unaffected(),beforeLate);
  if (ordinary) writeFileSync(baseline,changedBaseline);
  const beforeAltered=inventory();
  const refused=preview("status");
  assert.equal(refused.code,2);
  assert.equal(refused.out,"");
  assert.match(refused.err,/outside native preview scope/);
  assert.deepEqual(inventory(),beforeAltered);
  refusesVerify();
  const foreign=join(root,"foreign");
  mkdirSync(join(foreign,".semctx"),{recursive:true});
  mkdirSync(join(foreign,"src"));
  copyFileSync(join(fixture,".semctx/config.json"),join(foreign,".semctx/config.json"));
  for (const [file,text] of Object.entries(files)) {
    writeFileSync(join(foreign,file),file==="src/cart.ts"?text.replace("makeTotal(42)","makeTotal(43)"):text);
  }
  succeeds([git,"init","-q"],foreign);
  succeeds([git,"add","-f","--",...Object.keys(files)],foreign);
  succeeds([...commit,"foreign fixture"],foreign);
  succeeds([...bunReference,"index","--record","--json"],foreign);
  copyFileSync(join(foreign,".semctx/verification-state.json"),baseline);
  refusesVerify();
  writeFileSync(baseline,genuine);

  writeFileSync(join(fixture,"src/cart.ts"),added+"\n");
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"add newline"],fixture);
  assert.equal(reference("index","--json").code,0);
  assert.equal(readFileSync(baseline,"utf8"),genuine);
  function refusesUnverifiedRange() {
    const before=inventory();
    const referenceRange=reference("verify","diff","--json",...range);
    assert.equal(referenceRange.code,0,referenceRange.err);
    assert.equal(JSON.parse(referenceRange.out).verdict,"PASS");
    assert.deepEqual(inventory(),before);
    refusesVerify(...range);
  }
  comparePrior("UNSEALED","EVIDENCE_BASELINE_STALE");
  refusesVerify();
  refusesUnverifiedRange();

  writeFileSync(baseline,"{");
  comparePrior("UNSEALED","EVIDENCE_BASELINE_INVALID");
  refusesVerify();
  refusesUnverifiedRange();
  console.log("private verify: exact Bun JSON/text/strict and additive range; late drift, foreign, stale, malformed and recording refusals preserved");
  console.log(ordinary
    ? "ordinary prior evidence: exact current Bun status and verify; late same-byte v3 replacement refused without semctx writes"
    : "private explicit prior evidence: exact Bun current/stale/malformed status and index-health; ordinary default remains unavailable");
} finally {
  rmSync(root,{recursive:true,force:true});
}
