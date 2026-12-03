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
  const absent=inventory();
  const missing=reference("verify","diff","--json");
  assert.equal(missing.code,1);
  assert.deepEqual(preview(),missing);
  assert.deepEqual(inventory(),absent);

  const first=run([native,"index","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:gitPath});
  assert.equal(first.code,0,first.err);
  const indexed=inventory();
  const expected=reference("verify","diff","--json");
  assert.equal(expected.code,0,expected.err);
  assert.equal(JSON.parse(expected.out).verdict,"PASS");
  assert.deepEqual(JSON.parse(expected.out).unknowns,["No changes detected in the diff."]);
  assert.deepEqual(inventory(),indexed);
  assert.deepEqual(preview(),expected);
  assert.deepEqual(inventory(),indexed);
  for (const options of [[],["--format","text"],["--format","github"],["--strict"],["--fail-on","none"],["--json","--format","github","--strict"]]) {
    const expectedRender=reference("verify","diff",...options);
    assert.equal(expectedRender.code,0,expectedRender.err);
    assert.deepEqual(inventory(),indexed);
    const actualRender=run([native,"verify","diff","--legacy-typescript-index-preview","--root",fixture,...options],root,{PATH:gitPath});
    assert.deepEqual(actualRender,expectedRender,JSON.stringify(options));
    assert.deepEqual(inventory(),indexed);
  }
  assert.equal(preview("--record").code,1);
  assert.deepEqual(inventory(),indexed);

  function verifyLateEdit(argument, relativePath) {
    const driftPath=mkdirSync(join(root,`Git edit ${argument}`),{recursive:true});
    const marker=join(driftPath,"retained-capture-count");
    const editedFile=join(fixture,relativePath);
    const original=readFileSync(editedFile,"utf8");
    const before=inventory().filter(([path])=>path!==relativePath);
    const shell=value=>"'"+value.replaceAll("'", `'"'"'`)+"'";
    writeFileSync(join(driftPath,"git"),`#!/bin/sh
for argument do
  if [ "$argument" = ${shell(argument)} ]; then
    ${shell(git)} "$@" || exit $?
    count=0
    if [ -f ${shell(marker)} ]; then read -r count < ${shell(marker)}; fi
    count=$((count + 1))
    printf '%s\\n' "$count" > ${shell(marker)}
    if [ "$count" -eq 3 ]; then printf '\\n' >> ${shell(editedFile)}; fi
    exit 0
  fi
done
exec ${shell(git)} "$@"
`,{mode:0o700});
    const late=run([native,"verify","diff","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:driftPath});
    assert.equal(late.code,1,late.err);
    assert.equal(late.out,"");
    assert.match(late.err,/verified index inputs changed during evaluation/);
    assert.equal(readFileSync(marker,"utf8"),"3\n");
    assert.equal(readFileSync(editedFile,"utf8"),original+"\n");
    assert.deepEqual(inventory().filter(([path])=>path!==relativePath),before);
    return original;
  }

  const originalConfig=verifyLateEdit("--porcelain=v2",".semctx/config.json");
  writeFileSync(join(fixture,".semctx/config.json"),originalConfig);
  verifyLateEdit("--git-common-dir","src/cart.ts");

  const dirty=inventory();
  const dirtyReport=reference("verify","diff","--json");
  assert.equal(dirtyReport.code,0,dirtyReport.err);
  assert.match(JSON.parse(dirtyReport.out).unknowns.join(" "),/STALE/);
  const refused=preview();
  assert.equal(refused.code,1);
  assert.equal(refused.out,"");
  assert.match(refused.err,/LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED/);
  assert.deepEqual(inventory(),dirty);
  console.log("verify diff: exact Bun fresh report and missing-index refusal, late drift, dirty and recording refused without effects");
} finally {
  rmSync(root,{recursive:true,force:true});
}
