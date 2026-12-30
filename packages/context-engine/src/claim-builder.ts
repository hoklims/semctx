import { createHash } from "node:crypto";
import { claimId, evidenceId, compareIds, DIVERGENT_STATEMENT_TAG } from "@semantic-context/core";
import type {
  Claim,
  ClaimKind,
  VerificationStatus,
  EvidenceRef,
  RepositoryNode,
} from "@semantic-context/core";
import { GraphIndex } from "./graph-index";
import { AUTHORITY_BY_STATUS, FRESHNESS_BY_STATUS, computeConfidence } from "./scoring";

function evIdOf(ref: EvidenceRef): string {
  return evidenceId(ref.sourceKind, ref.filePath, ref.startLine, ref.endLine);
}

function uniq(values: string[]): string[] {
  return [...new Set(values)];
}

function collectEvidence(index: GraphIndex, nodeIds: readonly string[]): EvidenceRef[] {
  const refs: EvidenceRef[] = [];
  for (const id of nodeIds) {
    const node = index.node(id);
    if (node !== undefined) refs.push(...node.evidence);
  }
  return refs;
}

function makeClaim(
  kind: ClaimKind,
  statement: string,
  subjectNodeIds: string[],
  evidenceRefs: EvidenceRef[],
  status: VerificationStatus,
  tags: string[],
): Claim {
  const authority = AUTHORITY_BY_STATUS[status];
  const freshness = FRESHNESS_BY_STATUS[status];
  const distinct = new Set(evidenceRefs.map((r) => r.sourceKind)).size;
  return {
    id: claimId(kind, statement, subjectNodeIds),
    kind,
    statement,
    subjectNodeIds: uniq(subjectNodeIds),
    evidenceIds: uniq(evidenceRefs.map(evIdOf)),
    authority,
    freshness,
    confidence: computeConfidence(authority, freshness, distinct),
    verificationStatus: status,
    tags,
  };
}

function isTested(index: GraphIndex, symbolId: string): boolean {
  return index.outEdges(symbolId, ["tested_by"]).length > 0;
}

/**
 * Derive verifiable claims from the repository graph. Verification status is computed
 * from evidence, never asserted: an exported type is statically_verified; an invariant
 * whose constrained symbol has a test is tested; a deprecated doc yields a deprecation
 * claim; a contradicts edge yields a contradicted assumption.
 */
export function buildClaims(index: GraphIndex): Claim[] {
  const claims: Claim[] = [];

  // Invariants: strongest domain claims.
  for (const inv of index.nodesOfKind("invariant")) {
    const constrained = index.inEdges(inv.id, ["constrained_by"]).map((e) => e.from);
    const subject = [inv.id, ...constrained];
    // A contested statement must never read as more authoritative than "we don't know which
    // author is right" — not even when the symbol it constrains happens to be tested: the test
    // proves *a* behaviour, not which of the two disagreeing statements it is a behaviour of.
    const status: VerificationStatus = inv.tags.includes(DIVERGENT_STATEMENT_TAG)
      ? "contradicted"
      : constrained.some((s) => isTested(index, s))
        ? "tested"
        : inv.tags.includes("from-doc")
          ? "documented"
          : "inferred";
    const statement =
      typeof inv.metadata["statement"] === "string" ? (inv.metadata["statement"] as string) : `Invariant: ${inv.name}`;
    const evidence = collectEvidence(index, subject);
    claims.push(makeClaim("invariant", statement, subject, evidence, status, ["invariant", ...inv.tags]));
  }

  // Capabilities: which symbols implement a business capability.
  for (const cap of index.nodesOfKind("capability")) {
    const implementers = index.inEdges(cap.id, ["implements_capability"]).map((e) => e.from);
    if (implementers.length === 0 && !cap.tags.includes("from-doc")) continue;
    const subject = [cap.id, ...implementers];
    const status: VerificationStatus = cap.tags.includes(DIVERGENT_STATEMENT_TAG)
      ? "contradicted"
      : implementers.some((s) => isTested(index, s))
        ? "tested"
        : cap.tags.includes("from-code")
          ? "documented"
          : "inferred";
    const evidence = collectEvidence(index, subject);
    claims.push(
      makeClaim("capability", `Capability "${cap.name}" is implemented by ${implementers.length} symbol(s).`, subject, evidence, status, [
        "capability",
      ]),
    );
  }

  // Contracts: explicit @contract markers + exported interfaces/types (compiler-enforced).
  for (const contract of index.nodesOfKind("contract")) {
    const declarers = index.inEdges(contract.id, ["declares"]).map((e) => e.from);
    const subject = [contract.id, ...declarers];
    const statement =
      typeof contract.metadata["statement"] === "string"
        ? (contract.metadata["statement"] as string)
        : `Contract: ${contract.name}`;
    const evidence = collectEvidence(index, subject);
    const status: VerificationStatus = contract.tags.includes(DIVERGENT_STATEMENT_TAG)
      ? "contradicted"
      : "statically_verified";
    claims.push(makeClaim("contract", statement, subject, evidence, status, ["contract"]));
  }
  for (const node of [...index.nodesOfKind("interface"), ...index.nodesOfKind("type")]) {
    if (node.exported !== true || node.metadata?.language === "rust") continue;
    claims.push(
      makeClaim(
        "contract",
        `Exported ${node.kind} "${node.name}" is a public, compiler-enforced contract.`,
        [node.id],
        node.evidence,
        "statically_verified",
        ["contract", "exported"],
      ),
    );
  }

  // Behaviours proven by tests.
  for (const test of index.nodesOfKind("test")) {
    const covered = index.outEdges(test.id, ["covers"]).map((e) => e.to);
    if (covered.length === 0) continue;
    const evidence = collectEvidence(index, [test.id, ...covered]);
    claims.push(
      makeClaim("behavior", `Behaviour covered by test ${test.name}.`, [test.id, ...covered], evidence, "tested", ["behavior"]),
    );
  }

  // Decisions from ADRs.
  for (const decision of index.nodesOfKind("decision")) {
    const statement =
      typeof decision.metadata["statement"] === "string" ? (decision.metadata["statement"] as string) : decision.name;
    claims.push(makeClaim("decision", statement, [decision.id], decision.evidence, "documented", ["decision"]));
  }

  // Risks (explicit @risk markers).
  for (const risk of index.nodesOfKind("risk")) {
    const related = index.inEdges(risk.id, ["related_to"]).map((e) => e.from);
    const statement = typeof risk.metadata["statement"] === "string" ? (risk.metadata["statement"] as string) : `Risk: ${risk.name}`;
    const subject = [risk.id, ...related];
    claims.push(makeClaim("risk", statement, subject, collectEvidence(index, subject), "inferred", ["risk"]));
  }

  claims.push(...buildDocumentationClaims(index));

  return disambiguateClaimIds(claims);
}

function claimDisambiguationDigest(claim: Claim): string {
  const canonical = JSON.stringify([
    "claim-v1",
    claim.kind,
    claim.subjectNodeIds,
    claim.statement,
  ]);
  return `sha256:${createHash("sha256").update(canonical).digest("hex")}`;
}

/**
 * SQLite stores one row per claim ID. Keep the historical short FNV-1a ID for singletons and
 * deterministically bind every colliding claim to its canonical identity tuple, independent of
 * traversal order.
 */
function disambiguateClaimIds(claims: Claim[]): Claim[] {
  claims.sort((a, b) => compareIds(a.id, b.id));
  let renamed = false;
  let start = 0;
  while (start < claims.length) {
    const id = claims[start]!.id;
    let end = start + 1;
    while (end < claims.length && claims[end]!.id === id) end++;
    if (end - start >= 2) {
      const seenDigests = new Set<string>();
      for (let i = start; i < end; i++) {
        const claim = claims[i]!;
        const digest = claimDisambiguationDigest(claim);
        if (seenDigests.has(digest)) {
          throw new Error(`duplicate claim ${id}`);
        }
        seenDigests.add(digest);
        claims[i] = { ...claim, id: `${id}:${digest}` };
      }
      renamed = true;
    }
    start = end;
  }
  if (renamed) {
    claims.sort((a, b) => compareIds(a.id, b.id));
  }
  return claims;
}

/** Deprecated / contradicting documents become non-normative claims, never authoritative. */
function buildDocumentationClaims(index: GraphIndex): Claim[] {
  const claims: Claim[] = [];
  for (const doc of index.nodesOfKind("document")) {
    const deprecated = doc.metadata["deprecated"] === true || doc.tags.includes("deprecated");
    const contradicts = index.outEdges(doc.id, ["contradicts"]);
    if (deprecated) {
      claims.push(
        makeClaim(
          "deprecation",
          `Deprecated documentation "${doc.name}" — its assertions are no longer authoritative.`,
          [doc.id],
          doc.evidence,
          "deprecated",
          ["deprecation", "documentation"],
        ),
      );
    }
    for (const edge of contradicts) {
      const target = index.node(edge.to);
      const targetName = target?.name ?? edge.to;
      claims.push(
        makeClaim(
          "assumption",
          `Documentation "${doc.name}" contradicts "${targetName}".`,
          [doc.id, edge.to],
          [...doc.evidence, ...edge.evidence],
          "contradicted",
          ["contradiction", "documentation"],
        ),
      );
    }
  }
  return claims;
}

/** Nodes referenced as claim subjects, for pack node selection. */
export function subjectNodes(index: GraphIndex, claim: Claim): RepositoryNode[] {
  const nodes: RepositoryNode[] = [];
  for (const id of claim.subjectNodeIds) {
    const node = index.node(id);
    if (node !== undefined) nodes.push(node);
  }
  return nodes;
}
