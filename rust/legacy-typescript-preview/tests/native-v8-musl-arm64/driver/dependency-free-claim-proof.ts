import { verifyExportedContractPartition } from "./contract-claims";
import { verifyLegacyNamedBehaviorPartition } from "./behavior-claims";

type ContractInputs = Parameters<typeof verifyExportedContractPartition>;
type Observation = {
  discovery: { files: ContractInputs[1] };
  rows: { graph: ContractInputs[2]; evidence: ContractInputs[3]; claims: ContractInputs[4] };
};
type Source = { relPath: string; content: string };

export function proveDependencyFreeLegacyClaims(sources: readonly Source[], observation: Observation) {
  const retained = sources.map(file => ({
    ...file,
    role: /(?:\.(?:test|spec)\.ts$|^test\/.*\.ts$)/u.test(file.relPath) ? "test" : "source",
  }));
  const { graph, evidence, claims } = observation.rows;
  const discovered = observation.discovery.files;
  const contracts = verifyExportedContractPartition(retained, discovered, graph, evidence, claims);
  if (contracts === undefined) return;
  const allowedExternalSpecifiers = new Set(["vitest", "zod/v3", "zod/v4"]);
  const behavior = verifyLegacyNamedBehaviorPartition(retained, discovered, graph, evidence, claims, allowedExternalSpecifiers);
  if (!behavior || contracts + behavior.claims !== claims.length) return;
  return { contractClaims: contracts, behaviorClaims: behavior.claims, reciprocalPairs: behavior.pairs };
}
