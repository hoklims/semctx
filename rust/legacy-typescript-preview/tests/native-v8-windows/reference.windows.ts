import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

assert.equal(Bun.version, "1.4.3");
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
const checkout=process.env.SEMCTX_REFERENCE_ROOT;
const [root,capturedAt]=process.argv.slice(2);
assert(checkout && root && capturedAt);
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
const indexed=analyzePlaneARuntime(config,discovery);
const claims=buildClaims(new GraphIndex(indexed.analysis.graph));
const repositoryGraphHash=fingerprintRepositoryFacts({...indexed.analysis,claims});
const references=createUnresolvedReferenceIndex(indexed.analysis.unresolvedReferences);
const snapshot=createPlaneAIndexSnapshot({
  capturedAt,repositoryGraphHash,unresolvedReferenceIndexHash:references.indexHash,
  sidecar:indexed.sidecar,workspace:indexed.workspaceProjection,
});
console.log(JSON.stringify({snapshot,references,analysisInputHash:fingerprintAnalysisInputs(config,discovery.files),
  toolVersion:CONTROL_FRESHNESS_TOOL_VERSION,repositoryGraphHash,discovery}));
