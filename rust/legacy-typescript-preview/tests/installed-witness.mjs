import assert from "node:assert/strict";
import { resolveSync, spawnSync, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";

const repository = resolve(import.meta.dir, "../../..");
const [requestedReference = repository, ...extra] = process.argv.slice(2);
assert.equal(extra.length, 0, "usage: bun rust/legacy-typescript-preview/tests/installed-witness.mjs [reference-checkout]");
const reference = realpathSync(requestedReference);
const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-legacy-typescript-witness-")));

try {
  const built = join(root, "preview");
  const archives = join(root, "archives");
  const installed = join(root, "installed");
  mkdirSync(archives);
  mkdirSync(installed);
  run([process.execPath, join(repository, "scripts/build-legacy-typescript-preview.ts"), reference, built], repository);
  const npm = which("npm");
  assert(npm, "npm is required for the installed witness");
  run([npm, "pack", "--offline", "--ignore-scripts", "--pack-destination", archives, built], root);
  const archive = join(archives, "semctx-private-legacy-typescript-observer-0.0.0.tgz");
  run([npm, "install", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", "--prefix", installed, archive], root);
  const native = join(installed, "node_modules/.bin/semctx-legacy-ts-observe");
  compareInstalled(native);
} finally {
  rmSync(root, { recursive: true, force: true });
}

function run(cmd, cwd, env = process.env) {
  const result = spawnSync(cmd, {cwd, env});
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return {out:result.stdout.toString(),err:result.stderr.toString()};
}

function compareInstalled(native) {
  const git = which("git");
  const gitPath = join(root, "Git only");
  mkdirSync(gitPath);
  symlinkSync(git, join(gitPath, "git"));
  assert.equal(which("bun", {PATH: gitPath}), null);
  assert.equal(which("node", {PATH: gitPath}), null);
  const systemSource = readFileSync(join(reference, "rust/legacy-typescript-preview/assets/system-witness.js"), "utf8");
  const compiler = resolveSync("typescript", join(reference, "packages/ts-analyzer/src"));
  const systemReference = join(root,"bun-system.mjs");
  writeFileSync(systemReference, systemSource.replace('from "typescript";', "from " + JSON.stringify(compiler) + ";\nglobalThis.fixtureInput={config:{repositoryRoot:process.cwd()}};")
    + "\nconsole.log(globalThis.analysis);\n");

  const captureReference = join(root, "bun-captured-evaluation.mjs");
  writeFileSync(captureReference, `
import { loadConfig } from ${JSON.stringify(join(reference, "packages/repository-store/src/workspace.ts"))};
import { discoverRepository } from ${JSON.stringify(join(reference, "packages/ts-analyzer/src/index.ts"))};
import { analyzePlaneARuntime } from ${JSON.stringify(join(reference, "packages/app-services/src/plane-a-runtime.ts"))};
import { evaluateCapturedPlaneA } from ${JSON.stringify(join(reference, "packages/app-services/src/index-health.ts"))};
const config = loadConfig(process.cwd());
const { sidecar, workspaceProjection } = analyzePlaneARuntime(config, discoverRepository(config));
console.log(JSON.stringify(evaluateCapturedPlaneA(sidecar, workspaceProjection, config.version, sidecar.producerConfigurationDigest)));
`);

  function fixture(name, {nested=false,rootDocuments=false,editorConfig=false}={}) {
    const folder = join(root,name);
    mkdirSync(join(folder,".semctx"),{recursive:true});
    mkdirSync(join(folder,"src"));
    mkdirSync(join(folder,"spec"));
    mkdirSync(join(folder,"test","features"),{recursive:true});
    copyFileSync(join(reference, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"),join(folder,".semctx","config.json"));
    const files = {
      ".gitignore":".semctx/\n",
      "package.json":'{"name":"@witness/cart","version":"1.0.0","type":"module"}\n',
      "tsconfig.json":JSON.stringify({
        compilerOptions:{moduleResolution:"bundler",baseUrl:".",paths:{"@domain/*":["src/*"]}},
        ...(nested?{files:["src/types.d.ts"],include:["src/**/*.ts","src/**/*.tsx"],exclude:["src/private/**"]}:{})
      })+"\n",
      "src/types.d.ts":"export interface Total { cents: number }\n",
      "src/math.ts":'import type { Total } from "@domain/types";\nexport function makeTotal(cents: number): Total { return { cents }; }\n',
      "src/cart.ts":'import type { Total } from "@domain/types";\nimport { makeTotal } from "@domain/math";\nexport function cartTotal(): Total { return makeTotal(42); }\n',
      "src/cart.test.ts":"export function cartCheck(): boolean { return true; }\n",
      "spec/detail.spec.ts":"export function detailCheck(): boolean { return true; }\n",
      "test/features/integration.ts":"export function integrationCheck(): boolean { return true; }\n",
    };
    if (nested) {
      mkdirSync(join(folder,"src/features/deep"),{recursive:true});
      mkdirSync(join(folder,"src/private"));
      Object.assign(files,{
        "src/features/branch.ts":"export const branch = 'nested';\n",
        "src/features/card.tsx":"export const card = 'tsx';\n",
        "src/features/deep/leaf.ts":"export const leaf = 'deep';\n",
        "src/features/extra.json":'{"expected":"filtered"}\n',
        "src/private/hidden.ts":"export const hidden = 'excluded';\n",
      });
    }
    if (rootDocuments) {
      files["AGENTS.md"]="# Repository guidance\n";
      files["readme.md"]="# Cart utility\n";
    }
    if (editorConfig) files[".editorconfig"]="root = true\n[*]\nindent_style = space\n";
    for (const [file, text] of Object.entries(files)) writeFileSync(join(folder,file),text);
    run([git,"init","-q"],folder);
    run([git,"add","-f","--",...Object.keys(files)],folder);
    run([git,"-c","maintenance.auto=false","-c","user.name=Fixture","-c","user.email=fixture@example.test","commit","-qm","fixture"],folder);
    assert.equal(run([git,"status","--porcelain"],folder).out,"");
    return folder;
  }
  function inventory(folder) {
    return readdirSync(folder,{recursive:true}).sort().map(name=>{
      const path=join(folder,name);
      const stat=lstatSync(path,{bigint:true});
      return [name,stat.mtimeNs.toString(),stat.isFile()?createHash("sha256").update(readFileSync(path)).digest("hex"):null];
    });
  }
  function refusesCapture(folder,timestamp,reason) {
    const before=inventory(folder);
    const refused=spawnSync([native,folder,timestamp],{cwd:root,env:{PATH:gitPath}});
    assert.equal(refused.exitCode,1);
    assert.equal(refused.stdout.toString(),"");
    assert.match(refused.stderr.toString(),reason);
    assert.deepEqual(inventory(folder),before);
  }
  function compare(name,options={}) {
    const {nested=false,rootDocuments=false,editorConfig=false}=options;
    const folder=fixture(name,options);
    const onDiskBeforeCapture = inventory(folder);
    assert.deepEqual(readdirSync(join(folder, ".semctx")), ["config.json"]);
    const expectedEvaluation = run([process.execPath, captureReference], folder, {PATH: "/usr/bin:/bin"});
    const observedEvaluation = run([native, "--captured-evaluation", folder], root, {PATH: gitPath});
    assert.equal(observedEvaluation.out, expectedEvaluation.out);
    const evaluation = JSON.parse(observedEvaluation.out);
    assert(evaluation.decisions.length > 0);
    assert(evaluation.decisions.every(decision => decision.gates.currentFreshness === "failed"));
    assert.deepEqual(inventory(folder), onDiskBeforeCapture);
    assert.deepEqual(readdirSync(join(folder, ".semctx")), ["config.json"]);
    console.log(name + ": " + evaluation.decisions.length + " exact unsealed capture decisions with no index or baseline");

    run([process.execPath,join(reference,"apps/cli/src/index.ts"),"index","--json"],folder,{PATH:"/usr/bin:/bin"});
    const db=new Database(join(folder,".semctx","semctx.db"),{readonly:true});
    let rows;
    try { rows=Object.fromEntries(db.query("select key, value from meta").all().map(row=>[row.key,row.value])); } finally { db.close(); }
    const timestamp=JSON.parse(rows.plane_a_index_snapshot_v1).capturedAt;
    const before=inventory(folder);
    const observed=run([native,folder,timestamp], root, {PATH:gitPath});
    const result=JSON.parse(observed.out);
    assert.equal(JSON.stringify(result.snapshot),rows.plane_a_index_snapshot_v1);
    assert.equal(JSON.stringify(result.references),rows.plane_a_unresolved_reference_index_v1);
    const control=JSON.parse(rows.control_index_snapshot_v1);
    for(const key of ["analysisInputHash","toolVersion","repositoryGraphHash"]) assert.equal(result[key],control[key]);
    const calls=result.snapshot.sidecar.factBatches.flatMap(batch=>batch.facts).filter(fact=>fact.kind==="calls");
    assert(calls.some(fact=>fact.from==="sym:function:src/cart.ts:cartTotal" && fact.to==="sym:function:src/math.ts:makeTotal"));
    const paths=result.discovery.files.filter(file=>file.role==="test").map(file=>file.relPath).sort();
    assert.deepEqual(paths,["spec/detail.spec.ts","src/cart.test.ts","test/features/integration.ts"]);
    const documents=result.discovery.files.filter(file=>file.role==="document").map(file=>file.relPath).sort();
    assert.deepEqual(documents,rootDocuments?["AGENTS.md","readme.md"]:[]);
    assert.deepEqual(result.discovery.candidates.find(file=>file.relPath===".editorconfig"),editorConfig?{
      relPath:".editorconfig",
      language:"unknown",
      selectionDecision:"excluded",
      analysisOutcome:"not_applicable",
      reason:"LEGACY_UNSUPPORTED_EXTENSION",
    }:undefined);
    assert.deepEqual(inventory(folder),before);
    if (nested) {
      const systemExpected=run([process.execPath,systemReference],folder,{PATH:"/usr/bin:/bin"});
      const systemActual=run([native,"--system-witness",folder,timestamp],root,{PATH:gitPath});
      assert.equal(systemActual.out,systemExpected.out);
      const system=JSON.parse(systemActual.out);
      assert.equal(system.caseSensitive,process.platform==="linux");
      assert(system.config.fileNames.some(path=>path.endsWith("src/features/card.tsx")));
      assert(!system.config.fileNames.some(path=>path.endsWith("src/private/hidden.ts")));
      assert(!system.config.fileNames.some(path=>path.endsWith("src/features/extra.json")));
      assert.equal(system.config.errors.length,0);
      assert.match(systemActual.err,/"typescript.System.readDirectory":6/);
      assert.match(systemActual.err,/"typescript.System.getDirectories":2/);
      assert(result.discovery.files.some(file=>file.relPath==="src/private/hidden.ts"));
      assert.deepEqual(inventory(folder),before);
      console.log("System: "+Buffer.byteLength(systemActual.out)+" exact bytes; caseSensitive="+system.caseSensitive);
    }
    console.log(name+": "+Buffer.byteLength(rows.plane_a_index_snapshot_v1)+" exact stored SQLite snapshot bytes; "+before.length+" unchanged entries");
    if (rootDocuments) {
      const guidance = join(folder,"AGENTS.md");
      rmSync(guidance);
      symlinkSync("readme.md",guidance);
      refusesCapture(folder,timestamp,/nonordinary material refused: AGENTS\.md/u);
    }
    if (editorConfig) {
      const file=join(folder,".editorconfig");
      writeFileSync(file,"root = false\n");
      refusesCapture(folder,timestamp,/worktree bytes differ from Git blob: \.editorconfig/u);
      rmSync(file);
      symlinkSync("package.json",file);
      refusesCapture(folder,timestamp,/nonordinary material refused: \.editorconfig/u);
    }
  }
  compare("ordinary");
  compare("nested",{nested:true});
  compare("root documents",{rootDocuments:true});
  compare("editor configuration",{editorConfig:true});
  const untracked=fixture("untracked editor configuration");
  writeFileSync(join(untracked,".editorconfig"),"root = true\n");
  refusesCapture(untracked,"2026-10-11T00:00:00.000Z",/nontracked material refused: \.editorconfig/u);
}
