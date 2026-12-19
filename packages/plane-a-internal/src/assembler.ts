import {
  compareIds,
  DIVERGENT_STATEMENT_TAG,
  edgeId,
  evidenceId,
  type EvidenceRecord,
  type EvidenceRef,
  type MetadataValue,
  type RepositoryEdge,
  type RepositoryGraph,
  type RepositoryNode,
} from "@semantic-context/core";
import type { EdgeFact, EdgeProvenance, FactBatchV1, NodeFact, PlaneAFact } from "./model";
import { canonicalJson, digestCanonical } from "./canonical";

export type PlaneAAssemblyErrorCode =
  | "FACT_ID_CONFLICT"
  | "INVALID_EVIDENCE_RANGE"
  | "FACT_OUT_OF_SCOPE"
  | "MISSING_ENDPOINT";

export class PlaneAAssemblyError extends Error {
  constructor(
    readonly code: PlaneAAssemblyErrorCode,
    readonly details: Readonly<Record<string, string | number>>,
  ) {
    super(`${code}: ${JSON.stringify(details)}`);
    this.name = "PlaneAAssemblyError";
  }
}

/**
 * An authored cross-reference naming a target this repository does not contain. The edge is kept
 * out of the graph — a dangling endpoint would break every downstream traversal — and reported
 * here so the gap stays visible instead of being silently dropped.
 */
export interface UnresolvedReference {
  readonly edgeId: string;
  readonly kind: RepositoryEdge["kind"];
  readonly from: string;
  readonly to: string;
  /** The absent endpoint. Always the target: an absent source stays a fatal assembly error. */
  readonly missing: string;
}

export interface AssembledPlaneA {
  graph: RepositoryGraph;
  evidence: EvidenceRecord[];
  unresolvedReferences: UnresolvedReference[];
}

export interface ImportEdgeOccurrence {
  readonly from: string;
  readonly to: string;
  readonly evidence: readonly EvidenceRef[];
  readonly specifier: string;
}

function compareFacts(left: PlaneAFact, right: PlaneAFact): number {
  if (left.ordinal !== right.ordinal) return left.ordinal - right.ordinal;
  if (left.factType !== right.factType) return left.factType < right.factType ? -1 : 1;
  const leftId = left.factType === "node" ? left.id : edgeId(left.kind, left.from, left.to);
  const rightId = right.factType === "node" ? right.id : edgeId(right.kind, right.from, right.to);
  const idOrder = compareIds(leftId, rightId);
  return idOrder !== 0
    ? idOrder
    : compareIds(canonicalJson(left), canonicalJson(right));
}

function validateEvidence(ref: EvidenceRef, selectedPaths: ReadonlySet<string>): void {
  if (
    (ref.startLine !== undefined && (!Number.isInteger(ref.startLine) || ref.startLine < 1))
    || (ref.endLine !== undefined && (!Number.isInteger(ref.endLine) || ref.endLine < 1))
    || (ref.endLine !== undefined && ref.startLine === undefined)
    || (
      ref.startLine !== undefined
      && ref.endLine !== undefined
      && ref.endLine < ref.startLine
    )
  ) {
    throw new PlaneAAssemblyError("INVALID_EVIDENCE_RANGE", {
      filePath: ref.filePath,
      startLine: ref.startLine ?? 0,
      endLine: ref.endLine ?? 0,
    });
  }
  if (!selectedPaths.has(ref.filePath)) {
    throw new PlaneAAssemblyError("FACT_OUT_OF_SCOPE", { filePath: ref.filePath });
  }
}

function validateNodeIdentity(existing: RepositoryNode, fact: NodeFact): void {
  const incompatible = existing.kind !== fact.kind
    || existing.name !== fact.name
    || (
      existing.filePath !== undefined
      && fact.filePath !== undefined
      && existing.filePath !== fact.filePath
    )
    || (
      existing.boundedContext !== undefined
      && fact.boundedContext !== undefined
      && existing.boundedContext !== fact.boundedContext
    );
  if (incompatible) {
    throw new PlaneAAssemblyError("FACT_ID_CONFLICT", {
      id: fact.id,
      existingKind: existing.kind,
      incomingKind: fact.kind,
    });
  }
  for (const [key, value] of Object.entries(fact.metadata)) {
    const existingValue = existing.metadata[key];
    if (
      existingValue !== undefined
      && key !== "statement"
      && canonicalJson(existingValue) !== canonicalJson(value)
    ) {
      throw new PlaneAAssemblyError("FACT_ID_CONFLICT", {
        id: fact.id,
        metadataKey: key,
      });
    }
  }
}

export class DeterministicGraphAssembler {
  readonly nodes = new Map<string, RepositoryNode>();
  private readonly edgesByTuple = new Map<string, RepositoryEdge>();
  private readonly evidence = new Map<string, EvidenceRecord>();
  private readonly selectedPaths: ReadonlySet<string>;
  private readonly recordedFacts: PlaneAFact[] = [];
  /**
   * Every distinct non-empty `metadata.statement` value ever offered for a node id, across every
   * fact added — independent of which one, if any, survives the first-wins merge below. Two
   * producers agreeing on a node's structure but disagreeing on its statement is invisible once
   * merged into one `RepositoryNode`; this is where that disagreement is still observable.
   */
  private readonly statementSightings = new Map<string, Set<string>>();
  /** Provenance is assembler-owned, never read back from the assembled edge: nothing downstream can
   *  promote a derived edge to authored by writing a metadata key. */
  private readonly edgeProvenance = new Map<string, EdgeProvenance>();
  private nextOrdinal = 0;

  constructor(selectedPaths: readonly string[]) {
    this.selectedPaths = new Set(selectedPaths);
  }

  addFact(fact: PlaneAFact): void {
    this.recordedFacts.push(fact);
    if (fact.factType === "node") this.addNodeFact(fact);
    else this.addEdgeFact(fact);
    this.nextOrdinal = Math.max(this.nextOrdinal, fact.ordinal + 1);
  }

  node(input: {
    id: string;
    kind: NodeFact["kind"];
    name: string;
    filePath?: string;
    boundedContext?: string;
    exported?: boolean;
    evidence?: readonly EvidenceRef[];
    tags?: readonly string[];
    metadata?: Readonly<Record<string, MetadataValue>>;
  }): RepositoryNode {
    const fact: NodeFact = {
      factType: "node",
      ordinal: this.nextOrdinal++,
      ...input,
      evidence: input.evidence ?? [],
      tags: input.tags ?? [],
      metadata: input.metadata ?? {},
    };
    this.recordedFacts.push(fact);
    this.addNodeFact(fact);
    const node = this.nodes.get(input.id);
    if (node === undefined) throw new Error(`node ${input.id} was not assembled`);
    return node;
  }

  edge(
    kind: EdgeFact["kind"],
    from: string,
    to: string,
    evidence: readonly EvidenceRef[],
    metadata: Readonly<Record<string, MetadataValue>> = {},
    provenance: EdgeProvenance = "derived",
  ): void {
    const fact: EdgeFact = {
      factType: "edge",
      ordinal: this.nextOrdinal++,
      kind,
      from,
      to,
      evidence,
      metadata,
      ...(provenance === "derived" ? {} : { provenance }),
    };
    this.recordedFacts.push(fact);
    this.addEdgeFact(fact);
  }

  facts(): readonly PlaneAFact[] {
    return [...this.recordedFacts];
  }

  /** Every distinct statement offered per node id, regardless of which one the merge kept. */
  statementSightingsByNodeId(): ReadonlyMap<string, ReadonlySet<string>> {
    return this.statementSightings;
  }

  build(): AssembledPlaneA {
    const shortIdCounts = new Map<string, number>();
    for (const edge of this.edgesByTuple.values()) {
      const shortId = edgeId(edge.kind, edge.from, edge.to);
      shortIdCounts.set(shortId, (shortIdCounts.get(shortId) ?? 0) + 1);
    }

    const unresolvedReferences: UnresolvedReference[] = [];
    const resolvedEdges: RepositoryEdge[] = [];
    for (const [tupleKey, edge] of this.edgesByTuple.entries()) {
      const shortId = edgeId(edge.kind, edge.from, edge.to);
      const resolvedId = (shortIdCounts.get(shortId) ?? 0) > 1
        ? `${shortId}:${digestCanonical(["edge-v1", edge.kind, edge.from, edge.to])}`
        : shortId;
      const sourceMissing = !this.nodes.has(edge.from);
      const targetMissing = !this.nodes.has(edge.to);
      if (sourceMissing || targetMissing) {
        // Authored input may name any target, so an absent target is an unresolved link. An absent
        // source is not: it is the declaring artifact, which the analyzer registers itself, so its
        // absence proves the assembler contradicted itself and stays fatal whatever the edge's
        // provenance.
        if (sourceMissing || this.edgeProvenance.get(tupleKey) !== "authored") {
          throw new PlaneAAssemblyError("MISSING_ENDPOINT", {
            edgeId: resolvedId,
            missing: sourceMissing ? edge.from : edge.to,
          });
        }
        unresolvedReferences.push({
          edgeId: resolvedId,
          kind: edge.kind,
          from: edge.from,
          to: edge.to,
          missing: edge.to,
        });
        continue;
      }
      resolvedEdges.push({
        id: resolvedId,
        kind: edge.kind,
        from: edge.from,
        to: edge.to,
        evidence: [...edge.evidence],
        metadata: { ...edge.metadata },
      });
    }
    return {
      graph: {
        nodes: [...this.nodes.values()].sort((left, right) => compareIds(left.id, right.id)),
        edges: resolvedEdges.sort((left, right) => compareIds(left.id, right.id)),
      },
      evidence: [...this.evidence.values()].sort((left, right) => compareIds(left.id, right.id)),
      unresolvedReferences: unresolvedReferences.sort((left, right) =>
        compareIds(left.edgeId, right.edgeId)),
    };
  }

  private recordEvidence(ref: EvidenceRef): void {
    validateEvidence(ref, this.selectedPaths);
    const id = evidenceId(ref.sourceKind, ref.filePath, ref.startLine, ref.endLine);
    if (!this.evidence.has(id)) this.evidence.set(id, { id, ...ref });
  }

  private addNodeFact(fact: NodeFact): void {
    if (fact.filePath !== undefined && !this.selectedPaths.has(fact.filePath)) {
      throw new PlaneAAssemblyError("FACT_OUT_OF_SCOPE", {
        factId: fact.id,
        filePath: fact.filePath,
      });
    }
    const incomingStatement = fact.metadata["statement"];
    if (typeof incomingStatement === "string" && incomingStatement.length > 0) {
      const seen = this.statementSightings.get(fact.id) ?? new Set<string>();
      seen.add(incomingStatement);
      this.statementSightings.set(fact.id, seen);
    }
    for (const ref of fact.evidence) this.recordEvidence(ref);
    const existing = this.nodes.get(fact.id);
    if (existing !== undefined) {
      validateNodeIdentity(existing, fact);
      existing.evidence.push(...fact.evidence);
      for (const tag of fact.tags) if (!existing.tags.includes(tag)) existing.tags.push(tag);
      // A node already known divergent must never regain a "statement": a later producer offering
      // one — even a single, internally-consistent one — cannot un-contest an id another producer
      // already disagreed about.
      const alreadyDivergent = existing.tags.includes(DIVERGENT_STATEMENT_TAG);
      if (alreadyDivergent) delete existing.metadata["statement"];
      for (const [key, value] of Object.entries(fact.metadata)) {
        if (key === "statement" && alreadyDivergent) continue;
        if (!(key in existing.metadata)) existing.metadata[key] = value;
      }
      if (fact.filePath !== undefined && existing.filePath === undefined) {
        existing.filePath = fact.filePath;
      }
      if (fact.boundedContext !== undefined && existing.boundedContext === undefined) {
        existing.boundedContext = fact.boundedContext;
      }
      if (fact.exported === true) existing.exported = true;
      return;
    }
    const metadata = { ...fact.metadata };
    if (fact.tags.includes(DIVERGENT_STATEMENT_TAG)) delete metadata["statement"];
    this.nodes.set(fact.id, {
      id: fact.id,
      kind: fact.kind,
      name: fact.name,
      ...(fact.filePath !== undefined ? { filePath: fact.filePath } : {}),
      ...(fact.boundedContext !== undefined ? { boundedContext: fact.boundedContext } : {}),
      ...(fact.exported !== undefined ? { exported: fact.exported } : {}),
      evidence: [...fact.evidence],
      tags: [...fact.tags],
      metadata,
    });
  }

  private addEdgeFact(fact: EdgeFact): void {
    for (const ref of fact.evidence) this.recordEvidence(ref);
    const id = edgeId(fact.kind, fact.from, fact.to);
    const tupleKey = canonicalJson([fact.kind, fact.from, fact.to]);
    const incoming: EdgeProvenance = fact.provenance ?? "derived";
    const recorded = this.edgeProvenance.get(tupleKey);
    // Two producers disagreeing on provenance means at least one of them derived the edge, so the
    // stricter reading wins and a missing endpoint stays fatal.
    this.edgeProvenance.set(
      tupleKey,
      recorded === undefined || recorded === incoming ? incoming : "derived",
    );
    const existing = this.edgesByTuple.get(tupleKey);
    if (existing !== undefined) {
      for (const [key, value] of Object.entries(fact.metadata)) {
        const existingValue = existing.metadata[key];
        if (
          existingValue !== undefined
          && canonicalJson(existingValue) !== canonicalJson(value)
        ) {
          throw new PlaneAAssemblyError("FACT_ID_CONFLICT", {
            id,
            metadataKey: key,
          });
        }
        if (existingValue === undefined) existing.metadata[key] = value;
      }
      existing.evidence.push(...fact.evidence);
      return;
    }
    this.edgesByTuple.set(tupleKey, {
      id,
      kind: fact.kind,
      from: fact.from,
      to: fact.to,
      evidence: [...fact.evidence],
      metadata: { ...fact.metadata },
    });
  }
}

/**
 * Repository import edges are relations between modules, not individual import statements.
 * Aggregate occurrence-level evidence before the strict assembler sees the relation so parallel
 * declarations cannot disagree on singular metadata.
 */
export function addAggregatedImportEdges(
  assembler: DeterministicGraphAssembler,
  occurrences: readonly ImportEdgeOccurrence[],
): void {
  const grouped = new Map<string, {
    readonly from: string;
    readonly to: string;
    readonly evidence: Map<string, EvidenceRef>;
    readonly specifiers: Set<string>;
  }>();
  for (const occurrence of occurrences) {
    const key = canonicalJson([occurrence.from, occurrence.to]);
    const existing = grouped.get(key);
    const group = existing ?? {
      from: occurrence.from,
      to: occurrence.to,
      evidence: new Map<string, EvidenceRef>(),
      specifiers: new Set<string>(),
    };
    for (const ref of occurrence.evidence) {
      group.evidence.set(canonicalJson(ref), ref);
    }
    group.specifiers.add(occurrence.specifier);
    if (existing === undefined) grouped.set(key, group);
  }

  for (const [, group] of [...grouped].sort(([left], [right]) =>
    compareIds(left, right))) {
    const specifiers = [...group.specifiers].sort(compareIds);
    assembler.edge(
      "imports",
      group.from,
      group.to,
      [...group.evidence].sort(([left], [right]) => compareIds(left, right))
        .map(([, ref]) => ref),
      specifiers.length === 1
        ? { specifier: specifiers[0] ?? "" }
        : { specifiers: canonicalJson(specifiers) },
    );
  }
}

function batchSortKey(batch: FactBatchV1): string {
  return [
    batch.scope.repositoryIdentity,
    batch.scope.selectedPathSetDigest,
    batch.producer.identity,
    batch.producer.version,
    batch.batchId,
    canonicalJson(batch),
  ].join("\u0000");
}

export function assembleFactBatches(batches: readonly FactBatchV1[]): AssembledPlaneA {
  const orderedBatches = [...batches].sort((left, right) =>
    compareIds(batchSortKey(left), batchSortKey(right)));
  const selectedPaths = new Set<string>();
  for (const batch of orderedBatches) {
    for (const path of batch.scope.selectedPaths) selectedPaths.add(path);
  }
  const assembler = new DeterministicGraphAssembler([...selectedPaths]);
  for (const batch of orderedBatches) {
    const facts = [...batch.facts].sort(compareFacts);
    const scopeValidator = new DeterministicGraphAssembler(batch.scope.selectedPaths);
    for (const fact of facts) scopeValidator.addFact(fact);
    for (const fact of facts) assembler.addFact(fact);
  }
  const assembled = assembler.build();
  degradeComposedStatementConflicts(
    assembled.graph.nodes,
    assembler.statementSightingsByNodeId(),
  );
  return assembled;
}

/**
 * Degrade every node whose composed sightings disagree — the cross-producer counterpart of
 * `degradeDivergentMarkerNodes` (`@semantic-context/ts-analyzer`), which only ever sees one
 * producer's declarations. Two producers offering the same node id a different statement is
 * invisible once merged (`DeterministicGraphAssembler` keeps the first, silently), so this reads
 * `statementSightingsByNodeId()` instead of re-deriving the composed set from declarations neither
 * producer exposes to the other.
 */
export function degradeComposedStatementConflicts(
  nodes: Iterable<{ id: string; tags: string[]; metadata: Record<string, MetadataValue> }>,
  sightings: ReadonlyMap<string, ReadonlySet<string>>,
): void {
  for (const node of nodes) {
    const seen = sightings.get(node.id);
    if (seen === undefined || seen.size < 2) continue;
    delete node.metadata["statement"];
    if (!node.tags.includes(DIVERGENT_STATEMENT_TAG)) {
      node.tags.push(DIVERGENT_STATEMENT_TAG);
      node.tags.sort(compareIds);
    }
  }
}

export type { MetadataValue };
