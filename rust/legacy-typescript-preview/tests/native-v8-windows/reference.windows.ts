import assert from "node:assert/strict";
import { readFileSync, readdirSync, realpathSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import type { Claim } from "../../../../packages/core/src/index";
import type { DiscoveredFile } from "../../../../packages/ts-analyzer/src/discovery";

assert.equal(Bun.version, "1.4.3");
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
const checkout=process.env.SEMCTX_REFERENCE_ROOT;
const [root,capturedAt,mode,...extra]=process.argv.slice(2);
assert(checkout && root && capturedAt && extra.length===0
  && (mode===undefined || mode==="--publication-direct-types"));
const publication=mode==="--publication-direct-types";
assert.equal(realpathSync.native(root),root);
const source = (path: string) => import(pathToFileURL(resolve(checkout,path)).href);
const {loadConfig}=await source("packages/repository-store/src/workspace.ts");
const {discoverRepository}=await source("packages/ts-analyzer/src/index.ts");
const {analyzePlaneARuntime}=await source("packages/app-services/src/plane-a-runtime.ts");
const {CONTROL_FRESHNESS_TOOL_VERSION,fingerprintAnalysisInputs,fingerprintRepositoryFacts}=await source("packages/app-services/src/freshness.ts");
const {createPlaneAIndexSnapshot}=await source("packages/app-services/src/index-health.ts");
const {createUnresolvedReferenceIndex}=await source("packages/app-services/src/unresolved-references.ts");
const {GraphIndex,buildClaims}=await source("packages/context-engine/src/index.ts");
const config=loadConfig(root);
const discovery=discoverRepository(config);
if (publication) {
  assert.deepEqual(readdirSync(root).sort(),[".git",".semctx","hello-world.ts"]);
  assert.deepEqual(readdirSync(resolve(root,".semctx")),["config.json"]);
  assert.deepEqual(discovery.files.map((file: DiscoveredFile)=>[file.relPath,file.role,file.content]),[[
    "hello-world.ts","source",
    "export type Scope =\n  | 1\n  | -1;\nexport type Generic<T> = { value: T };\n",
  ]]);
  assert.equal(discovery.files[0]?.content,readFileSync(resolve(root,"hello-world.ts"),"utf8"));
}
const indexed=analyzePlaneARuntime(config,discovery);
const claims=buildClaims(new GraphIndex(indexed.analysis.graph));
const repositoryGraphHash=fingerprintRepositoryFacts({...indexed.analysis,claims});
const references=createUnresolvedReferenceIndex(indexed.analysis.unresolvedReferences);
const snapshot=createPlaneAIndexSnapshot({
  capturedAt,repositoryGraphHash,unresolvedReferenceIndexHash:references.indexHash,
  sidecar:indexed.sidecar,workspace:indexed.workspaceProjection,
});
const {graph,evidence}=indexed.analysis;
const publicationRows=publication || process.platform === "linux" && process.env.SEMCTX_MUSL_TS_PUBLICATION_DTO === "1";
if (publication) {
  assert.deepEqual(references.references,[]);
  assert.deepEqual(snapshot.workspace.diagnostics,[]);
  assert.deepEqual(claims.map((claim: Claim)=>[claim.kind,claim.subjectNodeIds,claim.evidenceIds]).sort(),[
    ["contract",["sym:type:hello-world.ts:Generic"],["ev:code:hello-world.ts:4:4"]],
    ["contract",["sym:type:hello-world.ts:Scope"],["ev:code:hello-world.ts:1:3"]],
  ]);
}
console.log(JSON.stringify({snapshot,references,analysisInputHash:fingerprintAnalysisInputs(config,discovery.files),
  toolVersion:CONTROL_FRESHNESS_TOOL_VERSION,repositoryGraphHash,discovery,
  ...(publication ? {claimVerdict:"direct-types"} : {}),
  ...(publicationRows ? {rows:{graph,evidence,claims}} : {})}));
