import { verifyClosedClaimlessTypeScript } from "../../../../../scripts/legacy-typescript-direct-claims";

type ProofInputs = Parameters<typeof verifyClosedClaimlessTypeScript>;
type Capture = {
  root: string;
  bareObservationWitness: boolean;
  repositoryInventory: string[];
  retainedDependencyInventory: { files: string[]; dirs: string[] };
  files: ProofInputs[0];
  fixtureReads: Record<string, string>;
};
type Publication = {
  claimVerdict: string;
  discovery: { files: ProofInputs[1] };
  rows: { graph: ProofInputs[2]; claims: ProofInputs[3] };
  references: { references: unknown[] };
  snapshot: { workspace: { diagnostics: unknown[] } };
};

function emptyList(value: unknown): boolean {
  return Array.isArray(value) && value.length === 0;
}

export function proveClosedClaimlessOverlay(capture: Capture, publication: Publication): "claimless" | "refused" {
  if (
    !capture.root.startsWith("/") || capture.root.endsWith("/") || capture.bareObservationWitness !== true ||
    !emptyList(capture.retainedDependencyInventory.files) || !emptyList(capture.retainedDependencyInventory.dirs) ||
    !Array.isArray(capture.repositoryInventory) || !Array.isArray(capture.files) ||
    !Array.isArray(publication.discovery.files) || !Array.isArray(publication.rows.graph.nodes) ||
    !Array.isArray(publication.rows.graph.edges) || !emptyList(publication.rows.claims) ||
    !emptyList(publication.references.references) || !emptyList(publication.snapshot.workspace.diagnostics) ||
    publication.claimVerdict !== "claimless"
  ) return "refused";

  const inventory = new Set(capture.repositoryInventory);
  if (inventory.size !== capture.repositoryInventory.length) return "refused";
  const retained: ProofInputs[0][number][] = [...capture.files];
  for (const file of retained) {
    if (
      file.absPath !== capture.root + "/" + file.relPath ||
      file.relPath.split("/").some(part => part === "" || part === "." || part === "..") ||
      file.relPath.includes("\\") || typeof file.content !== "string" ||
      !file.absPath.endsWith(".ts") || !inventory.delete(file.absPath)
    ) return "refused";
  }
  if ([...inventory].some(path => !path.startsWith(capture.root + "/") || path.endsWith(".ts"))) return "refused";

  const readme = capture.root + "/README.md";
  if (inventory.has(readme)) {
    const content = capture.fixtureReads[readme];
    if (typeof content !== "string") return "refused";
    retained.push({ relPath: "README.md", absPath: readme, content });
  }
  return verifyClosedClaimlessTypeScript(retained, publication.discovery.files, publication.rows.graph, publication.rows.claims);
}

const host = globalThis as unknown as {
  fixtureInput: Capture;
  analysis: string;
  legacyClosedClaimlessProof: string;
};

let verdict: "claimless" | "refused";
try {
  verdict = proveClosedClaimlessOverlay(host.fixtureInput, JSON.parse(host.analysis));
} catch {
  verdict = "refused";
}
host.legacyClosedClaimlessProof = JSON.stringify({ verdict });
