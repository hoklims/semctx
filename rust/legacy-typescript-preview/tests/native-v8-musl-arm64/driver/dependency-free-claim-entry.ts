import { proveDependencyFreeLegacyClaims } from "./dependency-free-claim-proof";

declare global {
  var fixtureInput: {
    files: Parameters<typeof proveDependencyFreeLegacyClaims>[0];
    bareObservationWitness: boolean;
    retainedDependencyInventory: { files: string[]; dirs: string[] };
  };
  var analysis: string;
  var legacyClaimsProof: string;
}

const inventory = globalThis.fixtureInput.retainedDependencyInventory;
globalThis.legacyClaimsProof = JSON.stringify(
  globalThis.fixtureInput.bareObservationWitness === true && inventory &&
  Array.isArray(inventory.files) && inventory.files.length === 0 &&
  Array.isArray(inventory.dirs) && inventory.dirs.length === 0
    ? proveDependencyFreeLegacyClaims(globalThis.fixtureInput.files, JSON.parse(globalThis.analysis)) ?? null
    : null,
);
