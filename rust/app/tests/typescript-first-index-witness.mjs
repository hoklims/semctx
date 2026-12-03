import assert from "node:assert/strict";
import { spawnSync, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { verifyRetainedDirectTypeClaims } from "../../../scripts/legacy-typescript-direct-claims.ts";
import { loadConfig } from "../../../packages/repository-store/src/workspace.ts";
import { discoverRepository } from "../../../packages/ts-analyzer/src/index.ts";
import { analyzePlaneARuntime } from "../../../packages/app-services/src/plane-a-runtime.ts";
import { buildClaims, GraphIndex } from "../../../packages/context-engine/src/index.ts";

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

function replaceClock(text, from, to) {
  for (const key of ["indexedAt","planeAIndexSnapshotHash","sealHash"]) {
    assert.equal(typeof from[key],"string");
    assert.equal(typeof to[key],"string");
    text=text.replaceAll(from[key],to[key]);
  }
  return text;
}

function readDatabase(path) {
  const database = new Database(path,{readonly:true});
  try {
    const rows = Object.fromEntries(["nodes","edges","evidence","claims"].map(table=>[
      table,database.query(`SELECT * FROM ${table} ORDER BY id`).all(),
    ]));
    const metadata = Object.fromEntries(database.query("SELECT key,value FROM meta").all().map(row=>[row.key,row.value]));
    return {rows,metadata};
  } finally { database.close(); }
}

function fileEffects() {
  return inventory().filter(entry=>entry[2]!==null);
}

function preview(...flags) {
  return run([native,"index","--legacy-typescript-index-preview","--json","--root",fixture,...flags],root,{PATH:gitPath});
}

const dbPath=join(fixture,".semctx/semctx.db");

function compareFirstIndex(saved, expectedClaims = 0) {
  const prior=fileEffects();
  const timingStart=Date.now();
  const expected=run([...bunReference,"index","--json"],fixture,{PATH:"/usr/bin:/bin"});
  assert.equal(expected.code,0,expected.err);
  const oldSeal=JSON.parse(expected.out).freshnessSeal;
  assert(Date.parse(oldSeal.indexedAt)>=timingStart);
  renameSync(dbPath,saved);
  assert.deepEqual(fileEffects(),prior);
  const expectedRows=readDatabase(saved);

  const actual=preview();
  assert.equal(actual.code,expected.code,actual.err);
  assert.equal(actual.err,expected.err);
  const report=JSON.parse(actual.out);
  const actualSeal=report.freshnessSeal;
  assert(Date.parse(actualSeal.indexedAt)>=Date.parse(oldSeal.indexedAt));
  assert.equal(replaceClock(actual.out,actualSeal,oldSeal),expected.out);
  assert.deepEqual(report.unresolvedReferences,[]);
  assert.equal(report.claims,expectedClaims);
  assert.deepEqual(fileEffects().filter(entry=>entry[0]!==".semctx/semctx.db"),prior);

  const actualRows=readDatabase(dbPath);
  assert.deepEqual(actualRows.rows,expectedRows.rows);
  assert.equal(Object.keys(actualRows.metadata).length,10);
  assert.deepEqual(Object.keys(actualRows.metadata).sort(),Object.keys(expectedRows.metadata).sort());
  for(const [key,value] of Object.entries(actualRows.metadata)) {
    const normalized=replaceClock(value,actualSeal,oldSeal);
    if(key.endsWith("_v1")) assert.deepEqual(JSON.parse(normalized),JSON.parse(expectedRows.metadata[key]),key);
    else assert.equal(normalized,expectedRows.metadata[key],key);
  }
  assert.deepEqual(readdirSync(join(fixture,".semctx")).sort(),["config.json","semctx.db"]);
  const beforeStatus=inventory();
  const freshRef=run([...bunReference,"status","--json"],fixture,{PATH:"/usr/bin:/bin"});
  const freshNative=run([native,"status","--legacy-typescript-index-preview","--json","--root",fixture],root,{PATH:gitPath});
  assert.equal(freshRef.code,0,freshRef.err);
  assert.deepEqual(freshNative,freshRef);
  assert.deepEqual(JSON.parse(freshRef.out).freshnessSeal,actualSeal);
  assert.deepEqual(inventory(),beforeStatus);
  return report;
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
  const config=join(fixture,".semctx/config.json");
  const intactConfig=readFileSync(config);
  writeFileSync(config,"{");
  const malformed=inventory();
  const expectedMalformed=run([...bunReference,"index","--json"],fixture,{PATH:"/usr/bin:/bin"});
  assert.equal(expectedMalformed.code,1);
  assert.deepEqual(preview(),expectedMalformed);
  const relativeMalformed=run([...bunReference,"index","--json","--root","./fixture/."],root,{PATH:"/usr/bin:/bin"});
  const relativePreview=run([native,"index","--legacy-typescript-index-preview","--json","--root","./fixture/."],root,{PATH:gitPath});
  assert.deepEqual(relativePreview,relativeMalformed);
  assert.deepEqual(inventory(),malformed);
  writeFileSync(config,intactConfig);

  compareFirstIndex(join(root,"reference-index.db"));

  const before=inventory();
  for(const attempt of [preview(),preview("--record"),preview("--workers","2")]) {
    assert.equal(attempt.code,1);
    assert.equal(attempt.out,"");
    assert.match(attempt.err,/LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/);
  }
  assert.deepEqual(inventory(),before);
  renameSync(dbPath,join(root,"native-index.db"));
  writeFileSync(join(fixture,"src/cart.ts"),files["src/cart.ts"].replace(
    "export function cartTotal", "/** @invariant preserve-receipt: retain the receipt amount */\nexport function cartTotal",
  ));
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"add authored invariant"],fixture);
  const claimsBefore=inventory();
  const claimsAttempt=preview();
  assert.equal(claimsAttempt.code,1);
  assert.equal(claimsAttempt.out,"");
  assert.match(claimsAttempt.err,/unsupported legacy TypeScript first-index facts/);
  assert.deepEqual(inventory(),claimsBefore);
  const claimsReference=run([...bunReference,"index","--json"],fixture,{PATH:"/usr/bin:/bin"});
  assert.equal(claimsReference.code,0,claimsReference.err);
  assert(JSON.parse(claimsReference.out).claims>0);
  console.log("plain first index: exact Bun JSON (clock fields normalized), 8 nodes, 11 edges, 14 evidence, 10 metadata values; exact FRESH status; malformed config, re-index, recording, workers and authored-claim checks");

  renameSync(dbPath,join(root,"claims-index.db"));
  writeFileSync(join(fixture,"src/cart.ts"),files["src/cart.ts"]);
  writeFileSync(join(fixture,"AGENTS.md"),"# Repository guidance\n");
  writeFileSync(join(fixture,"readme.md"),"# Cart utility\n");
  succeeds([git,"add","-f","--","src/cart.ts","AGENTS.md","readme.md"],fixture);
  succeeds([...commit,"add ordinary root documents"],fixture);
  const documents=compareFirstIndex(join(root,"reference-root-documents.db"));
  assert.equal(documents.nodeKinds.document,2);
  console.log("root documents first index: 2 document nodes; exact Bun JSON, SQLite rows, 10 metadata values and FRESH status");

  renameSync(dbPath,join(root,"root-documents-index.db"));
  succeeds([git,"mv","--","readme.md","readme-tmp.md"],fixture);
  succeeds([git,"mv","--","readme-tmp.md","README.md"],fixture);
  writeFileSync(join(fixture,"LICENSE"),"Fixture license text.\n");
  succeeds([git,"add","-f","--","LICENSE"],fixture);
  succeeds([...commit,"add ordinary uppercase root documents"],fixture);
  const uppercase=compareFirstIndex(join(root,"reference-uppercase-root-documents.db"));
  assert.equal(uppercase.nodeKinds.document,2);
  assert(readDatabase(dbPath).rows.nodes.some(node=>node.id==="doc:README.md"));
  assert(!readDatabase(dbPath).rows.nodes.some(node=>node.id==="doc:LICENSE"));
  console.log("uppercase root paths: exact README.md document, inventory-only LICENSE, Bun SQLite parity and no unexpected effects");
  renameSync(dbPath,join(root,"uppercase-root-documents-index.db"));

  succeeds([git,"mv","--","LICENSE","license-tmp"],fixture);
  succeeds([git,"mv","--","license-tmp","license"],fixture);
  succeeds([...commit,"use lowercase license spelling"],fixture);
  const lowercase=compareFirstIndex(join(root,"reference-lowercase-license.db"));
  assert.equal(lowercase.freshnessSeal.analysisInputHash,uppercase.freshnessSeal.analysisInputHash);
  assert.equal(lowercase.freshnessSeal.repositoryGraphHash,uppercase.freshnessSeal.repositoryGraphHash);
  const licenseIndex=readDatabase(dbPath);
  const licensePlane=JSON.parse(licenseIndex.metadata.plane_a_index_snapshot_v1);
  const licenseEntry=licensePlane.sidecar.discoveryLedger.find(entry=>entry.candidateIdentity==="unknown:license");
  assert.deepEqual(licenseEntry.scope.selectedPaths,["license"]);
  assert.equal(licenseEntry.selectionDecision,"excluded");
  assert.deepEqual(licenseEntry.selectionReasons,["LEGACY_UNSUPPORTED_EXTENSION"]);
  assert(!licenseIndex.rows.nodes.some(node=>node.id==="doc:license"));
  assert(!licensePlane.sidecar.discoveryLedger.some(entry=>entry.candidateIdentity==="unknown:LICENSE"));
  renameSync(dbPath,join(root,"lowercase-license-index.db"));
  succeeds([git,"mv","--","license","license-tmp"],fixture);
  succeeds([git,"mv","--","license-tmp","LICENSE"],fixture);
  succeeds([...commit,"restore uppercase license spelling"],fixture);
  console.log("lowercase root license: exact excluded Bun ledger entry and unchanged graph, claims, and analyzed input hash");

  writeFileSync(join(fixture,".editorconfig"),"root = true\n[*]\nindent_style = space\n");
  succeeds([git,"add","-f","--",".editorconfig"],fixture);
  succeeds([...commit,"add ordinary editor configuration"],fixture);
  const editorConfig=compareFirstIndex(join(root,"reference-editor-config.db"));
  for (const key of ["nodes","edges","evidence","claims","nodeKinds"]) {
    assert.deepEqual(editorConfig[key],uppercase[key],key);
  }
  assert.notEqual(editorConfig.freshnessSeal.headAtCapture,uppercase.freshnessSeal.headAtCapture);
  for (const key of ["analysisInputHash","repositoryGraphHash"]) {
    assert.equal(editorConfig.freshnessSeal[key],uppercase.freshnessSeal[key],key);
  }
  console.log("editor configuration first index: unchanged analysis and graph; exact Bun JSON, SQLite rows, 10 metadata values and FRESH status");

  renameSync(dbPath,join(root,"editor-configuration-index.db"));
  mkdirSync(join(fixture,"media"));
  writeFileSync(join(fixture,"media/logo.jpg"),Uint8Array.of(0xff,0xd8,0xff,0xd9));
  succeeds([git,"add","-f","--","media/logo.jpg"],fixture);
  succeeds([...commit,"add ordinary binary asset"],fixture);
  const asset=compareFirstIndex(join(root,"reference-binary-asset.db"));
  assert.equal(asset.freshnessSeal.analysisInputHash,editorConfig.freshnessSeal.analysisInputHash);
  assert.equal(asset.freshnessSeal.repositoryGraphHash,editorConfig.freshnessSeal.repositoryGraphHash);
  console.log("ordinary JPEG inventory: unchanged analysis and graph; exact Bun JSON, SQLite rows, 10 metadata values and FRESH status");
  renameSync(dbPath,join(root,"binary-asset-index.db"));
  const assetPath=join(fixture,"media/logo.jpg");
  const assetBytes=readFileSync(assetPath);
  const changedAsset=Buffer.from(assetBytes);
  changedAsset[changedAsset.length-1]^=1;
  function refusesAuxiliary(reason) {
    const before=inventory();
    const refused=preview();
    assert.equal(refused.code,1);
    assert.equal(refused.out,"");
    assert.match(refused.err,reason);
    assert.deepEqual(inventory(),before);
    assert.deepEqual(readdirSync(join(fixture,".semctx")),["config.json"]);
  }
  writeFileSync(assetPath,changedAsset);
  refusesAuxiliary(/tracked content differs from the observed Git diff|CRLF bytes differ from the indexed Git blob/u);
  rmSync(assetPath);
  symlinkSync("../README.md",assetPath);
  refusesAuxiliary(/tracked file type or mode differs from the index/u);
  rmSync(assetPath);
  writeFileSync(assetPath,assetBytes);
  assert.deepEqual(run([git,"--no-optional-locks","status","--porcelain"],fixture),{code:0,out:"",err:""});

  const attributesPath=join(fixture,".gitattributes");
  const attributes=Buffer.from("* text=auto eol=lf\n");
  writeFileSync(attributesPath,attributes);
  succeeds([git,"add","-f","--",".gitattributes"],fixture);
  succeeds([...commit,"add explicit LF checkout policy"],fixture);
  const withAttributes=compareFirstIndex(join(root,"reference-git-attributes.db"));
  assert.equal(withAttributes.freshnessSeal.analysisInputHash,asset.freshnessSeal.analysisInputHash);
  assert.equal(withAttributes.freshnessSeal.repositoryGraphHash,asset.freshnessSeal.repositoryGraphHash);
  const plane=JSON.parse(readDatabase(dbPath).metadata.plane_a_index_snapshot_v1);
  assert(!plane.sidecar.discoveryLedger.some(entry=>entry.scope.selectedPaths.includes(".gitattributes")));
  renameSync(dbPath,join(root,"git-attributes-index.db"));
  writeFileSync(attributesPath,"*.ts text=auto eol=lf\n");
  refusesAuxiliary(/tracked content differs from the observed Git diff|CRLF bytes differ from the indexed Git blob/u);
  succeeds([git,"add","--",".gitattributes"],fixture);
  succeeds([...commit,"change LF checkout policy scope"],fixture);
  refusesAuxiliary(/unsupported root Git attributes policy/u);
  writeFileSync(attributesPath,attributes);
  succeeds([git,"add","--",".gitattributes"],fixture);
  succeeds([...commit,"restore explicit LF checkout policy"],fixture);
  console.log("ordinary root Git attributes: no discovery entry or graph change; exact Bun SQLite and byte drift or unknown checkout policy refused without writes");

  const workflows=join(fixture,".github/workflows");
  const workflowPath=join(workflows,"main.yml");
  const workflow=Buffer.from("name: Fixture\n");
  mkdirSync(workflows,{recursive:true});
  writeFileSync(workflowPath,workflow);
  succeeds([git,"add","-f","--",".github/workflows/main.yml"],fixture);
  succeeds([...commit,"add ordinary workflow fixture"],fixture);
  const withWorkflow=compareFirstIndex(join(root,"reference-git-workflow.db"));
  assert.equal(withWorkflow.freshnessSeal.analysisInputHash,withAttributes.freshnessSeal.analysisInputHash);
  assert.equal(withWorkflow.freshnessSeal.repositoryGraphHash,withAttributes.freshnessSeal.repositoryGraphHash);
  const workflowPlane=JSON.parse(readDatabase(dbPath).metadata.plane_a_index_snapshot_v1);
  assert(!workflowPlane.sidecar.discoveryLedger.some(entry=>entry.scope.selectedPaths.includes(".github/workflows/main.yml")));
  renameSync(dbPath,join(root,"git-workflow-index.db"));
  writeFileSync(workflowPath,"name: Changed fixture\n");
  refusesAuxiliary(/tracked content differs from the observed Git diff|CRLF bytes differ from the indexed Git blob/u);
  writeFileSync(workflowPath,workflow);
  const adjacent=join(fixture,".github/dependabot.yml");
  writeFileSync(adjacent,"version: 2\n");
  succeeds([git,"add","-f","--",".github/dependabot.yml"],fixture);
  succeeds([...commit,"add an adjacent GitHub policy"],fixture);
  refusesAuxiliary(/repository paths or modes outside bounded TypeScript scope/u);
  succeeds([git,"rm","-q","--",".github/dependabot.yml"],fixture);
  succeeds([...commit,"remove the adjacent GitHub policy"],fixture);
  console.log("ordinary root workflow inventory: no discovery entry or graph change, exact Bun SQLite, and adjacent path or byte drift refused without writes");

  const lockPath=join(fixture,"pnpm-lock.yaml");
  const lockBytes=Buffer.from("lockfileVersion: '9.0'\n");
  writeFileSync(lockPath,lockBytes);
  succeeds([git,"add","-f","--","pnpm-lock.yaml"],fixture);
  succeeds([...commit,"add ordinary pnpm lockfile"],fixture);
  const locked=compareFirstIndex(join(root,"reference-pnpm-lockfile.db"));
  assert.equal(locked.freshnessSeal.analysisInputHash,asset.freshnessSeal.analysisInputHash);
  assert.equal(locked.freshnessSeal.repositoryGraphHash,asset.freshnessSeal.repositoryGraphHash);
  renameSync(dbPath,join(root,"pnpm-lockfile-index.db"));

  const changedLock=Buffer.from(lockBytes);
  changedLock[changedLock.indexOf(0x39)]=0x38;
  writeFileSync(lockPath,changedLock);
  refusesAuxiliary(/tracked content differs from the observed Git diff|CRLF bytes differ from the indexed Git blob/u);
  rmSync(lockPath);
  mkdirSync(lockPath);
  refusesAuxiliary(/tracked file type or mode differs from the index/u);
  rmSync(lockPath,{recursive:true});
  writeFileSync(lockPath,lockBytes);
  assert.deepEqual(run([git,"--no-optional-locks","status","--porcelain"],fixture),{code:0,out:"",err:""});
  console.log("ordinary pnpm lockfile inventory: unchanged graph; exact Bun outputs and SQLite; byte drift and directory refused without writes");

  const npmIgnore=join(fixture,".npmignore");
  const npmIgnoreBytes=Buffer.from("node_modules/\n");
  writeFileSync(npmIgnore,npmIgnoreBytes);
  succeeds([git,"add","-f","--",".npmignore"],fixture);
  succeeds([...commit,"add ordinary npm packing exclusions"],fixture);
  const npmIgnored=compareFirstIndex(join(root,"reference-npmignore.db"));
  assert.equal(npmIgnored.freshnessSeal.analysisInputHash,locked.freshnessSeal.analysisInputHash);
  assert.equal(npmIgnored.freshnessSeal.repositoryGraphHash,locked.freshnessSeal.repositoryGraphHash);
  renameSync(dbPath,join(root,"npmignore-index.db"));

  writeFileSync(npmIgnore,"node_modules/\r\n");
  refusesAuxiliary(/CRLF bytes differ from (?:the configured Git checkout|the indexed Git blob)/u);
  writeFileSync(npmIgnore,"local_modules/\n");
  refusesAuxiliary(/tracked content differs from the observed Git diff/u);
  rmSync(npmIgnore);
  symlinkSync("README.md",npmIgnore);
  refusesAuxiliary(/tracked file type or mode differs from the index/u);
  rmSync(npmIgnore);
  mkdirSync(npmIgnore);
  refusesAuxiliary(/tracked file type or mode differs from the index/u);
  rmSync(npmIgnore,{recursive:true});
  writeFileSync(npmIgnore,npmIgnoreBytes);

  succeeds([git,"mv","--",".npmignore",".npmignore-tmp"],fixture);
  succeeds([git,"mv","--",".npmignore-tmp",".NPMIGNORE"],fixture);
  succeeds([...commit,"alter casing of npm packing exclusions"],fixture);
  refusesAuxiliary(/unsupported or case-ambiguous Git path: \.NPMIGNORE/u);
  succeeds([git,"mv","--",".NPMIGNORE",".npmignore-tmp"],fixture);
  succeeds([git,"mv","--",".npmignore-tmp",".npmignore"],fixture);
  succeeds([...commit,"restore exact npm packing exclusions name"],fixture);
  console.log("ordinary root .npmignore inventory: Bun SQLite parity; changed bytes, symlink, directory and case variant refused without writes");

  const npmConfig=join(fixture,".npmrc");
  writeFileSync(npmConfig,"package-lock=false\n");
  succeeds([git,"add","-f","--",".npmrc"],fixture);
  succeeds([...commit,"add observed npm config"],fixture);
  const npmConfigured=compareFirstIndex(join(root,"reference-npm-config.db"));
  assert.equal(npmConfigured.freshnessSeal.analysisInputHash,npmIgnored.freshnessSeal.analysisInputHash);
  assert.equal(npmConfigured.freshnessSeal.repositoryGraphHash,npmIgnored.freshnessSeal.repositoryGraphHash);
  const npmPlane=JSON.parse(readDatabase(dbPath).metadata.plane_a_index_snapshot_v1);
  const npmEntry=npmPlane.sidecar.discoveryLedger.find(entry=>entry.candidateIdentity==="unknown:.npmrc");
  assert.deepEqual(npmEntry.scope.selectedPaths,[".npmrc"]);
  assert.equal(npmEntry.selectionDecision,"excluded");
  assert.deepEqual(npmEntry.selectionReasons,["LEGACY_UNSUPPORTED_EXTENSION"]);
  renameSync(dbPath,join(root,"npm-config-index.db"));
  writeFileSync(npmConfig,"package-lock=true\n");
  refusesAuxiliary(/tracked content differs from the observed Git diff|CRLF bytes differ from the indexed Git blob/u);
  succeeds([git,"add","--",".npmrc"],fixture);
  succeeds([...commit,"change npm config"],fixture);
  refusesAuxiliary(/unsupported root npm configuration/u);
  succeeds([git,"rm","-q","--",".npmrc"],fixture);
  succeeds([...commit,"remove the unsupported npm config"],fixture);
  console.log("ordinary root npm config: exact excluded Bun ledger entry, unchanged graph, and other config bytes refused without writes");

  const packagePath=join(fixture,"package.json");
  const originalPackage=JSON.parse(files["package.json"]);
  const descriptivePackage={...originalPackage,description:"A cart utility.",license:"MIT",keywords:["cart","utility"]};
  function trackManifest(manifest,message) {
    writeFileSync(packagePath,JSON.stringify(manifest)+"\n");
    succeeds([git,"add","--","package.json"],fixture);
    succeeds([...commit,message],fixture);
  }
  trackManifest(descriptivePackage,"add descriptive package metadata");
  const described=compareFirstIndex(join(root,"reference-package-metadata.db"));
  for (const key of ["nodes","edges","evidence","claims","nodeKinds"]) {
    assert.deepEqual(described[key],editorConfig[key],key);
  }
  for (const key of ["analysisInputHash","repositoryGraphHash"]) {
    assert.equal(described.freshnessSeal[key],editorConfig.freshnessSeal[key],key);
  }
  renameSync(dbPath,join(root,"package-metadata-index.db"));
  for (const manifest of [
    {...descriptivePackage,keywords:["cart",1]},
    {...descriptivePackage,exports:{"./math":"./src/math.ts"}},
    {...descriptivePackage,dependencies:{"external-package":"1.0.0"}},
  ]) {
    trackManifest(manifest,"add unsupported package field");
    const manifestBefore=inventory();
    const refused=preview();
    assert.equal(refused.code,1);
    assert.equal(refused.out,"");
    assert.match(refused.err,/package manifest unsupported by bounded TS resolver/u);
    assert.deepEqual(inventory(),manifestBefore);
  }
  console.log("descriptive package metadata: unchanged analysis and graph; exact Bun JSON, SQLite rows, 10 metadata values and FRESH status; unsupported manifest inputs refused");

  writeFileSync(packagePath,JSON.stringify(descriptivePackage)+"\n");
  writeFileSync(join(fixture,"tsconfig.json"),'{"extends":"./tsconfig.base.json"}\n');
  succeeds([git,"add","--","package.json","tsconfig.json"],fixture);
  succeeds([...commit,"add a missing TypeScript base"],fixture);
  const missingBaseBefore=inventory();
  const missingBase=preview();
  assert.equal(missingBase.code,1);
  assert.equal(missingBase.out,"");
  assert.match(missingBase.err,/TypeScript base configuration is not retained/u);
  assert.deepEqual(inventory(),missingBaseBefore);
  writeFileSync(join(fixture,"tsconfig.base.json"),files["tsconfig.json"]);
  succeeds([git,"add","-f","--","tsconfig.base.json"],fixture);
  succeeds([...commit,"retain the TypeScript base"],fixture);
  const inherited=compareFirstIndex(join(root,"reference-inherited-options.db"));
  assert.equal(inherited.freshnessSeal.repositoryGraphHash,described.freshnessSeal.repositoryGraphHash);
  renameSync(dbPath,join(root,"inherited-options-index.db"));
  const validExtends="./tsconfig.base.json";
  const validBase=files["tsconfig.json"];
  const pathRefusal=/expected an explicit root-relative TypeScript base JSON file/u;
  for (const [extension,base,reason] of [
    [[validExtends],validBase,pathRefusal],
    [null,validBase,pathRefusal],
    ["tsconfig.base.json",validBase,pathRefusal],
    ["./tsconfig.base",validBase,pathRefusal],
    ["./package.json",validBase,pathRefusal],
    ["./tsconfig.json",validBase,pathRefusal],
    ["./tsconfig.*.json",validBase,pathRefusal],
    ["./settings/tsconfig.base.json",validBase,pathRefusal],
    ["./../outside.json",validBase,pathRefusal],
    ["/outside.json",validBase,pathRefusal],
    ["external-package/tsconfig.json",validBase,pathRefusal],
    [validExtends,"{",/EOF while parsing an object/u],
    [validExtends,"[]",/expected a TypeScript base configuration with compilerOptions alone/u],
    [validExtends,'{"extends":"./another.json","compilerOptions":{}}',/expected a TypeScript base configuration with compilerOptions alone/u],
    [validExtends,'{"compilerOptions":{"types":["node"]}}',/unobserved TypeScript compiler option/u],
  ]) {
    writeFileSync(join(fixture,"tsconfig.json"),JSON.stringify({extends:extension})+"\n");
    writeFileSync(join(fixture,"tsconfig.base.json"),base);
    succeeds([git,"add","--","tsconfig.json","tsconfig.base.json"],fixture);
    succeeds([...commit,"add unsupported TypeScript config inheritance"],fixture);
    const inheritedBefore=inventory();
    const refused=preview();
    assert.equal(refused.code,1);
    assert.equal(refused.out,"");
    assert.match(refused.err,reason);
    assert.deepEqual(inventory(),inheritedBefore);
  }
  console.log("root-relative TypeScript extends: exact Bun outputs and SQLite; invalid inherited configurations refused without writes");

  const buildManifest={
    name:"cart-utility",version:"1.0.0",description:"A cart utility.",license:"MIT",keywords:["cart"],
    main:"dist/index.js",types:"dist/index.d.ts",scripts:{build:"tsc"},devDependencies:{typescript:"^5.3.3"},
    author:"Fixture",repository:{type:"git",url:"https://example.invalid/cart-utility"},
  };
  const cartPath=join(fixture,"src/cart.ts");
  const directCart=files["src/cart.ts"].replace("@domain/types","./types").replace("@domain/math","./math");
  writeFileSync(cartPath,directCart);
  writeFileSync(join(fixture,"src/math.ts"),files["src/math.ts"].replace("@domain/types","./types"));
  succeeds([git,"rm","--","tsconfig.json","tsconfig.base.json"],fixture);
  succeeds([git,"add","--","src/cart.ts","src/math.ts"],fixture);
  trackManifest(buildManifest,"declare an inert build on direct relative sources");
  compareFirstIndex(join(root,"reference-build-manifest.db"));
  renameSync(dbPath,join(root,"build-manifest-index.db"));

  const closedBuildManifest={
    name:buildManifest.name,version:buildManifest.version,
    main:"published-output/nested/entry.js",module:"published-output/nested/entry.js",
    files:["published-output"],scripts:{build:"tsc",start:"tsc --watch"},
    dependencies:{},devDependencies:{typescript:"5.9.3"},
    bugs:{url:"https://example.invalid/cart/issues"},homepage:"https://example.invalid/cart",
  };
  trackManifest(closedBuildManifest,"declare another absent build output");
  compareFirstIndex(join(root,"reference-closed-build-manifest.db"));
  renameSync(dbPath,join(root,"closed-build-manifest-index.db"));

  const buildOptionsPath=join(fixture,"tsconfig.json");
  const buildOptions={
    rootDir:"src",outDir:"published-output",target:"es6",module:"es6",moduleResolution:"node",
    lib:["es6"],sourceMap:true,declaration:true,strict:true,strictNullChecks:true,noUnusedParameters:false,
  };
  function trackBuildOptions(options) {
    writeFileSync(buildOptionsPath,JSON.stringify({compilerOptions:options,include:["src/**/*"]})+"\n");
    succeeds([git,"add","-f","--","tsconfig.json"],fixture);
    succeeds([...commit,"vary historical build options"],fixture);
  }
  trackBuildOptions(buildOptions);
  compareFirstIndex(join(root,"reference-inert-build-options.db"));
  renameSync(dbPath,join(root,"inert-build-options-index.db"));

  writeFileSync(cartPath,directCart.replace('"./math"','"@witness/math"'));
  succeeds([git,"add","--","src/cart.ts"],fixture);
  const mappedBuildOptions={...buildOptions,baseUrl:".",paths:{"@witness/math":["src/math.ts"]}};
  trackBuildOptions({...mappedBuildOptions,suppressImplicitAnyIndexErrors:true});
  const withHistoricalFlag=compareFirstIndex(join(root,"reference-inert-flag-with-mapping.db"));
  assert(readDatabase(dbPath).rows.edges.some(edge=>edge.kind==="imports"&&
    edge.from_id==="mod:src/cart.ts"&&edge.to_id==="mod:src/math.ts"));
  renameSync(dbPath,join(root,"inert-flag-with-mapping-index.db"));

  trackBuildOptions(mappedBuildOptions);
  const withoutHistoricalFlag=compareFirstIndex(join(root,"reference-mapping-without-inert-flag.db"));
  assert.equal(withHistoricalFlag.freshnessSeal.repositoryGraphHash,withoutHistoricalFlag.freshnessSeal.repositoryGraphHash);
  assert.notEqual(withHistoricalFlag.freshnessSeal.analysisInputHash,withoutHistoricalFlag.freshnessSeal.analysisInputHash);
  renameSync(dbPath,join(root,"mapping-without-inert-flag-index.db"));
  writeFileSync(cartPath,directCart);
  succeeds([git,"add","--","src/cart.ts"],fixture);
  for (const change of [
    {lib:["nonexistent-lib"]},{moduleResolution:"nodenext"},{outDir:"unbound-output"},
    {allowJs:true},{types:["node"]},
    {suppressImplicitAnyIndexErrors:false},{suppressImplicitAnyIndexErrors:"true"},
  ]) {
    trackBuildOptions({...buildOptions,...change});
    refusesAuxiliary(/unobserved TypeScript compiler option|only Bundler module resolution is observed/u);
  }
  succeeds([git,"rm","--","tsconfig.json"],fixture);
  succeeds([...commit,"remove historical build options"],fixture);
  console.log("inert build options: exact Bun outputs and SQLite; active, invalid and unbound options refused without writes");
  const outputSubstitute=join(fixture,"published-output/nested/entry.d.ts");
  mkdirSync(join(fixture,"published-output/nested"),{recursive:true});
  writeFileSync(outputSubstitute,"export declare const amount: number;\n");
  succeeds([git,"add","-f","--","published-output/nested/entry.d.ts"],fixture);
  succeeds([...commit,"add a compiler-resolvable output substitute"],fixture);
  refusesAuxiliary(/package manifest unsupported by bounded TS resolver/u);
  succeeds([git,"rm","--","published-output/nested/entry.d.ts"],fixture);
  succeeds([...commit,"remove the compiler-resolvable output substitute"],fixture);
  writeFileSync(cartPath,'import "..";\n'+directCart);
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"observe compiler probing the closed manifest"],fixture);
  refusesAuxiliary(/compiler operation on inert build manifest: .*package\.json/u);
  writeFileSync(cartPath,directCart);
  succeeds([git,"add","--","src/cart.ts"],fixture);
  trackManifest(buildManifest,"restore the historical build profile");
  console.log("closed npm build manifest: exact Bun outputs and SQLite; output substitute and compiler package probe refused without writes");

  for (const change of [
    {main:"dist/alternate.js"},
    {types:"dist/alternate.d.ts"},
    {devDependencies:{typescript:"workspace:*"}},
    {devDependencies:{typescript:"file:../compiler"}},
    {scripts:{build:"node script.js"}},
    {exports:{".":"./src/cart.ts"}},
    {workspaces:["packages/*"]},
  ]) {
    trackManifest({...buildManifest,...change},"vary the inert build profile");
    refusesAuxiliary(/package manifest unsupported by bounded TS resolver/u);
  }
  trackManifest(buildManifest,"restore the inert build profile");
  writeFileSync(cartPath,'import "..";\n'+directCart);
  succeeds([git,"add","--","src/cart.ts"],fixture);
  succeeds([...commit,"require directory package resolution"],fixture);
  refusesAuxiliary(/compiler operation on inert build manifest: .*package\.json/u);
  console.log("inert build manifest: exact Bun outputs and SQLite; alternate manifests and a compiler package operation refused without writes");

  const historicalConfig={
    compilerOptions:{target:"es6",module:"commonjs",strict:true,esModuleInterop:true,skipLibCheck:true,
      forceConsistentCasingInFileNames:true,outDir:"./dist",declaration:true,declarationDir:"./dist"},
    include:["src/**/*.ts"],exclude:["node_modules","dist"],
  };
  const historicalPath=join(fixture,"tsconfig.json");
  function trackHistoricalConfig(config,message) {
    writeFileSync(historicalPath,JSON.stringify(config)+"\n");
    succeeds([git,"add","-f","--","tsconfig.json"],fixture);
    succeeds([...commit,message],fixture);
  }
  writeFileSync(cartPath,directCart);
  mkdirSync(join(fixture,"example"));
  writeFileSync(join(fixture,"example/demo.ts"),'import { cartTotal } from "../src/cart";\nexport function demo() { return cartTotal(); }\n');
  succeeds([git,"add","-f","--","src/cart.ts","example/demo.ts"],fixture);
  trackHistoricalConfig(historicalConfig,"add historical build-only compiler configuration");
  compareFirstIndex(join(root,"reference-historical-config.db"));
  assert(readDatabase(dbPath).rows.nodes.some(node=>node.id==="mod:example/demo.ts"));
  assert(!readdirSync(fixture).includes("dist"));
  renameSync(dbPath,join(root,"historical-config-index.db"));
  for (const [config,reason] of [
    [{...historicalConfig,compilerOptions:{...historicalConfig.compilerOptions,baseUrl:".",paths:{"@domain/*":["../src/*"]}}},/TypeScript path mappings must stay within the captured repository/u],
    [{...historicalConfig,compilerOptions:{...historicalConfig.compilerOptions,types:["node"]}},/unobserved TypeScript compiler option/u],
    [{...historicalConfig,compilerOptions:{...historicalConfig.compilerOptions,outDir:"../dist"}},/unobserved TypeScript compiler option/u],
    [{...historicalConfig,compilerOptions:{...historicalConfig.compilerOptions,module:"nodenext"}},/unobserved TypeScript compiler option/u],
    [{...historicalConfig,include:["../example/*.ts"]},/TypeScript config paths must stay within the captured repository/u],
    [{...historicalConfig,extends:"other/package.json"},/unobserved TypeScript compiler option/u],
  ]) {
    trackHistoricalConfig(config,"vary the historical compiler configuration");
    refusesAuxiliary(reason);
  }
  console.log("historical build tsconfig: exact Bun outputs and SQLite, source outside include indexed; unsupported options refused without writes");

  succeeds([git,"rm","--","src/cart.ts","src/cart.test.ts","src/math.ts","src/types.d.ts","example/demo.ts","tsconfig.json"],fixture);
  mkdirSync(join(fixture,"src"),{recursive:true});
  const typesPath=join(fixture,"src/claims.ts");
  const directTypes="// direct declarations\nexport type Scope =\n  | 1\n  | -1;\nexport type Generic<T> = { value: T };\n";
  writeFileSync(typesPath,directTypes);
  writeFileSync(join(fixture,"src/other.ts"),"export type Scope = string;\n");
  succeeds([git,"add","-f","--","src/claims.ts","src/other.ts"],fixture);
  succeeds([...commit,"index ordinary direct type contracts"],fixture);
  const directConfig=loadConfig(fixture);
  const directDiscovery=discoverRepository(directConfig);
  const {analysis:directAnalysis}=analyzePlaneARuntime(directConfig,directDiscovery);
  const directClaims=buildClaims(new GraphIndex(directAnalysis.graph));
  const retainedSources=["src/claims.ts","src/other.ts"].map(relPath=>({relPath,content:readFileSync(join(fixture,relPath),"utf8")}));
  const verdict=(graph,claims)=>verifyRetainedDirectTypeClaims(retainedSources,directDiscovery.files,graph,directAnalysis.evidence,claims);
  assert.equal(verdict(directAnalysis.graph,directClaims),"direct-types");
  assert.equal(verdict(directAnalysis.graph,directClaims.slice(1)),"refused");
  assert.equal(verdict(directAnalysis.graph,[]),"refused");
  const withoutSubjects={...directAnalysis.graph,nodes:directAnalysis.graph.nodes.filter(node=>!directClaims.some(claim=>claim.subjectNodeIds.includes(node.id)))};
  assert.equal(verdict(withoutSubjects,[]),"refused");
  const legacyDeclaration={relPath:"src/legacy.d.ts",role:"source",content:"export interface Legacy { value: number }\n"};
  assert.equal(verifyRetainedDirectTypeClaims([legacyDeclaration,...retainedSources],
    [legacyDeclaration,...directDiscovery.files],withoutSubjects,directAnalysis.evidence,[]),"refused");
  compareFirstIndex(join(root,"reference-direct-types.db"),3);
  const contracts=readDatabase(dbPath).rows.claims;
  assert(contracts.some(claim=>claim.subject_node_ids==='["sym:type:src/claims.ts:Scope"]'
    && claim.evidence_ids==='["ev:code:src/claims.ts:2:4"]'));
  assert(contracts.every(claim=>claim.verification_status==="statically_verified" && claim.tags==='["contract","exported"]'));
  const indexedTypes=inventory();
  const reindexTypes=preview();
  assert.equal(reindexTypes.code,1);
  assert.equal(reindexTypes.out,"");
  assert.match(reindexTypes.err,/LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
  assert.deepEqual(inventory(),indexedTypes);
  succeeds([...bunReference,"task","create","--text","Check the exported public API contract for Scope"],fixture);
  const pack=run([...bunReference,"context","prepare","--json"],fixture);
  assert.equal(pack.code,0,pack.err);
  assert.deepEqual(JSON.parse(pack.out).authoritativeClaims.map(claim=>claim.id).sort(),contracts.map(claim=>claim.id).sort());
  rmSync(join(fixture,".semctx/context-packs"),{recursive:true});
  renameSync(dbPath,join(root,"direct-types-index.db"));
  writeFileSync(typesPath,directTypes+"/** @contract preserve-amount: Keep exactly the supplied amount. */\nexport function amount(n: number) { return n; }\n");
  succeeds([git,"add","--","src/claims.ts"],fixture);
  succeeds([...commit,"add an authored contract alongside direct types"],fixture);
  refusesAuxiliary(/unsupported legacy TypeScript first-index facts/u);
  const mixedBefore=inventory();
  const mixedRecord=preview("--record","--legacy-typescript-record-preview");
  assert.equal(mixedRecord.code,1);
  assert.equal(mixedRecord.out,"");
  assert.match(mixedRecord.err,/unsupported legacy TypeScript first-index facts/u);
  assert.deepEqual(inventory(),mixedBefore);
  console.log("direct exported types: 3 exact Bun claims, SQLite spans, FRESH status and ContextPack; omission, authored first index/record and re-index refused");

} finally {
  rmSync(root,{recursive:true,force:true});
}
