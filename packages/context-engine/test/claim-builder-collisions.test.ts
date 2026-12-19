import { describe, expect, it } from "bun:test";
import { createHash } from "node:crypto";
import type { RepositoryGraph, RepositoryNode } from "@semantic-context/core";
import { GraphIndex, buildClaims } from "@semantic-context/context-engine";

function exportedInterface(path: string): RepositoryNode {
  return {
    id: `sym:interface:${path}:Shared`,
    kind: "interface",
    name: "Shared",
    filePath: path,
    exported: true,
    evidence: [{ filePath: path, sourceKind: "code" }],
    tags: [],
    metadata: {},
  };
}

function digestClaim(kind: string, subjectNodeIds: readonly string[], statement: string): string {
  return `sha256:${createHash("sha256")
    .update(JSON.stringify(["claim-v1", kind, subjectNodeIds, statement]))
    .digest("hex")}`;
}

describe("buildClaims — deterministic FNV-1a collision disambiguation", () => {
  it("keeps short IDs for singletons and disambiguates colliding claims independent of order", () => {
    const a = exportedInterface("src/f1a0jv2k.ts");
    const b = exportedInterface("src/f1hp5s0z.ts");
    const c = exportedInterface("src/other.ts");
    const legacy = "claim:contract:exported-interface-shared-is-a-public-co-a4c95190";

    const build = (nodes: RepositoryNode[]) => {
      const graph: RepositoryGraph = { nodes, edges: [] };
      return buildClaims(new GraphIndex(graph));
    };

    expect(build([a]).map((claim) => claim.id)).toEqual([legacy]);
    expect(build([b]).map((claim) => claim.id)).toEqual([legacy]);

    const forward = build([a, b, c]);
    const reverse = build([c, b, a]);
    expect(forward).toEqual(reverse);
    expect(forward).toHaveLength(3);

    const ids = new Set(forward.map((claim) => claim.id));
    expect(ids.size).toBe(3);
    expect(ids.has(legacy)).toBe(false);

    const singleC = build([c])[0]!;
    expect(forward).toContainEqual(singleC);

    for (const node of [a, b]) {
      const claim = forward.find((item) => item.subjectNodeIds.includes(node.id));
      expect(claim).toBeDefined();
      const expectedDigest = digestClaim(claim!.kind, claim!.subjectNodeIds, claim!.statement);
      expect(claim!.id).toBe(`${legacy}:${expectedDigest}`);
    }
  });
});
