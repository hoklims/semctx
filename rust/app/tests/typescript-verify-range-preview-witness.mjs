import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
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

function reference(...args) {
  return run([...bunReference,...args],fixture,{PATH:"/usr/bin:/bin"});
}

function preview(...flags) {
  return run([native,"verify","diff","--legacy-typescript-index-preview","--json","--root",fixture,...flags],root,{PATH:gitPath});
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
  succeeds([git,"branch","base"],fixture);
  const added=files["src/cart.ts"]+"\nexport function discountTotal(): Total { return makeTotal(1); }\n";
  writeFileSync(join(fixture,"src/cart.ts"),added);
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"add a discount total"],fixture);
  const first=run([native,"index","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:gitPath});
  assert.equal(first.code,0,first.err);

  const range=["--base","base","--head","HEAD"];
  const indexed=inventory();
  const expected=reference("verify","diff","--json",...range);
  assert.equal(expected.code,0,expected.err);
  const report=JSON.parse(expected.out);
  assert.equal(report.verdict,"PASS");
  assert.deepEqual(report.changedFiles,["src/cart.ts"]);
  assert.deepEqual(report.changedSymbols.map(symbol=>symbol.name),["discountTotal"]);
  assert.deepEqual(inventory(),indexed);
  assert.deepEqual(preview(...range),expected);
  assert.deepEqual(inventory(),indexed);

  const missing=["--base","nonexistent-ts-range","--head","HEAD"];
  const expectedRefusal=reference("verify","diff","--json",...missing);
  assert.equal(expectedRefusal.code,1);
  assert.deepEqual(preview(...missing),expectedRefusal);
  assert.deepEqual(inventory(),indexed);

  for (const flags of [[...range,"--record"],["--base","HEAD","--head","base"]]) {
    const declined=preview(...flags);
    assert.equal(declined.code,1);
    assert.equal(declined.out,"");
    assert.match(declined.err,/LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED/);
  }
  assert.deepEqual(inventory(),indexed);

  const driftPath=mkdirSync(join(root,"Git with late base advance"),{recursive:true});
  const marker=join(driftPath,"base-advanced");
  const shell=value=>"'"+value.replaceAll("'", `'"'"'`)+"'";
  writeFileSync(join(driftPath,"git"),`#!/bin/sh
for argument do
  if [ "$argument" = 'base^{commit}' ] && [ ! -e ${shell(marker)} ]; then
    ${shell(git)} "$@" || exit $?
    ${shell(git)} update-ref refs/heads/base HEAD || exit $?
    printf '%s\\n' advanced > ${shell(marker)}
    exit 0
  fi
done
exec ${shell(git)} "$@"
`,{mode:0o700});
  const nonGitInventory=()=>inventory().filter(([path])=>path!==".git"&&!path.startsWith(".git/"));
  const beforeRefDrift=nonGitInventory();
  const drift=run([native,"verify","diff","--legacy-typescript-index-preview","--json","--root",fixture,...range],root,{PATH:driftPath});
  assert.equal(drift.code,1,drift.err);
  assert.equal(drift.out,"");
  assert.match(drift.err,/verified range inputs changed during evaluation/);
  assert.equal(readFileSync(marker,"utf8"),"advanced\n");
  assert.deepEqual(nonGitInventory(),beforeRefDrift);

  writeFileSync(join(fixture,"src/cart.ts"),added.replace("makeTotal(1)","makeTotal(2)"));
  succeeds([git,"add","--","src/cart.ts"],fixture);
  const parent=run([git,"rev-parse","HEAD"],fixture).out.trim();
  succeeds([...commit,"adjust a discount total"],fixture);
  succeeds([...bunReference,"index","--json"],fixture);
  const replaced=inventory();
  const unsupported=preview("--base",parent,"--head","HEAD");
  assert.equal(unsupported.code,1);
  assert.equal(unsupported.out,"");
  assert.match(unsupported.err,/unsupported additive TypeScript verification range/);
  assert.deepEqual(inventory(),replaced);
  console.log("verify diff range: exact Bun additive committed TypeScript report and unknown-ref refusal; historical destination, moving base, replacement and recording declined without effects");
} finally {
  rmSync(root,{recursive:true,force:true});
}
