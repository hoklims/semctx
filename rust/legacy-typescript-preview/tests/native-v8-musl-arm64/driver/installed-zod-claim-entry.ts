import { proveDependencyFreeLegacyClaims } from "./dependency-free-claim-proof";

type Source = Parameters<typeof proveDependencyFreeLegacyClaims>[0];
type Publication = Parameters<typeof proveDependencyFreeLegacyClaims>[1];
type Capture = {
  files: Source;
  bareObservationWitness: boolean;
  retainedDependencyInventory: { files: string[]; dirs: string[] };
};

const host = globalThis as unknown as {
  fixtureInput: Capture;
  analysis: string;
  legacyInstalledZodClaimsProof: string;
};

export function proveInstalledZodClaims(capture: Capture, publication: Publication) {
  const inventory = capture.retainedDependencyInventory;
  if (capture.bareObservationWitness !== true ||
      !Array.isArray(inventory.files) || inventory.files.length !== 840 ||
      !Array.isArray(inventory.dirs) || inventory.dirs.length !== 31 ||
      !inventory.dirs.includes("node_modules/zod") ||
      !inventory.files.includes("node_modules/zod/v3/ZodError.d.cts")) return;
  return proveDependencyFreeLegacyClaims(capture.files, publication);
}

host.legacyInstalledZodClaimsProof = JSON.stringify(
  proveInstalledZodClaims(host.fixtureInput, JSON.parse(host.analysis)) ?? null,
);
