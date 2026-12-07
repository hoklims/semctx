import { writeFileSync } from "node:fs";
import { relative, resolve } from "node:path";
import ts from "typescript";
import { loadConfig } from "../../../../packages/repository-store/src/index";
import { discoverRepository } from "../../../../packages/ts-analyzer/src/index";
import { analyzePlaneARuntimeAsync } from "../../../../packages/app-services/src/plane-a-runtime";
import { buildClaims, GraphIndex } from "../../../../packages/context-engine/src/index";
import { createUnresolvedReferenceIndex } from "../../../../packages/app-services/src/unresolved-references";
import { createPlaneAIndexSnapshot } from "../../../../packages/app-services/src/index-health";
import {
  CONTROL_FRESHNESS_TOOL_VERSION,
  fingerprintAnalysisInputs,
  fingerprintRepositoryFacts,
} from "../../../../packages/app-services/src/freshness";

const root = process.cwd();
const trace = process.env.SEMCTX_TRACE_FILE;
if (!trace || ts.version !== "5.9.3") throw Error("expected pinned TypeScript and trace destination");
const calls = new Set<string>();
for (const operation of ["readFile", "fileExists", "directoryExists", "realpath"] as const) {
  const prior = ts.sys[operation]?.bind(ts.sys);
  if (!prior) throw Error(`expected TypeScript filesystem operation ${operation}`);
  (ts.sys[operation] as (...args: unknown[]) => unknown) = (...args) => {
    const path = typeof args[0] === "string" ? relative(root, resolve(args[0])) : "";
    const outcome: unknown = Reflect.apply(prior, undefined, args);
    if (path === "node_modules" || path.startsWith("node_modules/")) {
      const result = operation === "realpath" && typeof outcome === "string"
        ? relative(root, outcome)
        : outcome !== undefined && outcome !== false;
      calls.add(JSON.stringify([operation, path, result]));
    }
    return outcome;
  };
}

const config = loadConfig(root);
if (config.version !== 1) throw Error("expected pinned legacy configuration");
const discovery = discoverRepository(config);
const runtime = await analyzePlaneARuntimeAsync(config, discovery, 1);
const { graph, evidence, unresolvedReferences } = runtime.analysis;
const claims = buildClaims(new GraphIndex(graph));
const references = createUnresolvedReferenceIndex(unresolvedReferences);
const rows = { graph, evidence, claims };
const repositoryGraphHash = fingerprintRepositoryFacts(rows);
const snapshot = createPlaneAIndexSnapshot({
  capturedAt: "2026-12-03T14:51:28.238Z",
  repositoryGraphHash,
  unresolvedReferenceIndexHash: references.indexHash,
  sidecar: runtime.sidecar,
  workspace: runtime.workspaceProjection,
});
writeFileSync(trace, JSON.stringify({ version: ts.version, operations: [...calls].sort().map(call => JSON.parse(call)) }), { flag: "wx" });
console.log(JSON.stringify({
  snapshot, references, analysisInputHash: fingerprintAnalysisInputs(config, discovery.files),
  toolVersion: CONTROL_FRESHNESS_TOOL_VERSION, repositoryGraphHash, rows,
}));
