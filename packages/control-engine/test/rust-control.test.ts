import { describe, expect, test } from "bun:test";
import type { RepositoryGraph } from "@semantic-context/core";
import type {
  ArchitectureSnapshot,
  EpistemicStatus,
  EvidenceRefV1,
  ExecutionState,
  MigrationStep,
  ProofAttestation,
  ProofObligation,
  ProofReferenceKind,
  RefinementRelationV1,
  Sha256Hash,
} from "@semantic-context/control-model";
import { CoordinateGraphReportV2Schema } from "@semantic-context/control-model";
import type { SemanticModel } from "@semantic-context/semantic-model";
import {
  authorizeDeletion,
  authorizeStep,
  authorizeTransition,
  buildCoordinateGraph,
  compareArchitectures,
  compileMigrationPlan,
  explainWhy,
  impact,
  lift,
  lower,
  proof,
  refinementCoverage,
  snapshotArchitecture,
} from "../src";

const SEAL_A = `sha256:${"1".repeat(64)}` as Sha256Hash;
const SEAL_B = `sha256:${"1".repeat(64)}` as Sha256Hash;
const SEALED = { sourceSeal: SEAL_A, indexSeal: SEAL_B } as const;
const EVALUATED_AT = "2026-10-17T12:00:00.000Z";
const RUST_FN = "sym:function:domain/src/reservation.rs:confirm";
const RUST_IMPL = "sym:symbol:domain/src/capacity.rs:impl Capacity";
const RUST_TEST = "test:domain/tests/confirmation.rs";

function evidence(locator: string): EvidenceRefV1 {
  return {
    schemaVersion: 1,
    kind: "semantic_node",
    locator,
    digest: { algorithm: "sha256", value: "a".repeat(64) },
  };
}

function relation(
  id: string,
  kind: RefinementRelationV1["kind"],
  source: RefinementRelationV1["source"],
  target: RefinementRelationV1["target"],
): RefinementRelationV1 {
  return {
    schemaVersion: 1,
    id,
    kind,
    source,
    target,
    epistemicStatus: "human_declared",
    provenance: "author",
    evidenceRefs: [evidence(id)],
  };
}

function rustCoordinateGraph() {
  const repositoryGraph: RepositoryGraph = {
    nodes: [
      {
        id: RUST_FN,
        kind: "function",
        name: "confirm",
        filePath: "domain/src/reservation.rs",
        exported: true,
        evidence: [{ filePath: "domain/src/reservation.rs", startLine: 11, endLine: 17, sourceKind: "code" }],
        tags: [],
        metadata: { language: "rust", rustKind: "function_item", visibility: "pub" },
      },
      {
        id: RUST_IMPL,
        kind: "symbol",
        name: "impl Capacity",
        filePath: "domain/src/capacity.rs",
        exported: false,
        evidence: [{ filePath: "domain/src/capacity.rs", startLine: 6, endLine: 10, sourceKind: "code" }],
        tags: [],
        metadata: { language: "rust", rustKind: "impl_item" },
      },
      {
        id: RUST_TEST,
        kind: "test",
        name: "confirmation.rs",
        filePath: "domain/tests/confirmation.rs",
        evidence: [{ filePath: "domain/tests/confirmation.rs", startLine: 1, endLine: 8, sourceKind: "test" }],
        tags: [],
        metadata: { language: "rust" },
      },
    ],
    edges: [
      {
        id: "edge:tested",
        kind: "tested_by",
        from: RUST_FN,
        to: RUST_TEST,
        evidence: [{ filePath: "domain/tests/confirmation.rs", startLine: 6, endLine: 6, sourceKind: "test" }],
        metadata: {},
      },
    ],
  };
  const semanticModel: SemanticModel = {
    nodes: [
      {
        id: "goal.booking",
        kind: "goal",
        statement: "Never overbook a venue",
        status: "declared",
        provenance: "author",
        sourceRefs: [],
        appliesAtLevel: 5,
        repositoryLinks: [],
        relations: [],
        tags: [],
      },
      {
        id: "invariant.confirmed-bounded",
        kind: "invariant",
        statement: "Confirmed seats never exceed total capacity",
        status: "declared",
        provenance: "author",
        sourceRefs: [],
        appliesAtLevel: 4,
        repositoryLinks: [{ kind: "symbol", ref: RUST_FN }],
        relations: [{ kind: "preserves", to: "goal.booking" }],
        tags: [],
      },
      {
        id: "proof.confirmation-contract",
        kind: "evidence",
        statement: "Confirmation refuses a full venue",
        status: "declared",
        provenance: "author",
        sourceRefs: [],
        appliesAtLevel: 3,
        repositoryLinks: [{ kind: "symbol", ref: RUST_FN }],
        relations: [],
        tags: [],
      },
    ],
    changes: [],
    refinementRelations: [
      relation(
        "ref.goal-to-invariant",
        "decomposes_to",
        { plane: "B", kind: "semantic_node", nodeId: "goal.booking" },
        { plane: "B", kind: "semantic_node", nodeId: "invariant.confirmed-bounded" },
      ),
      relation(
        "ref.invariant-to-proof",
        "decomposes_to",
        { plane: "B", kind: "semantic_node", nodeId: "invariant.confirmed-bounded" },
        { plane: "B", kind: "semantic_node", nodeId: "proof.confirmation-contract" },
      ),
      relation(
        "ref.goal-proved-by",
        "proved_by",
        { plane: "B", kind: "semantic_node", nodeId: "goal.booking" },
        { plane: "B", kind: "semantic_node", nodeId: "proof.confirmation-contract" },
      ),
    ],
  };
  return buildCoordinateGraph({
    repositoryFacts: { graph: repositoryGraph, claims: [], evidence: [] },
    semanticModel,
    verifiedEvidenceDigests: [`sha256:${"a".repeat(64)}` as Sha256Hash],
    observedHunks: [{
      schemaVersion: 1,
      repositoryIdentity: "repo:booking",
      normalizedPath: "domain/src/reservation.rs",
      oldRange: { start: 11, lines: 3 },
      newRange: { start: 11, lines: 3 },
      oldBlobId: null,
      newBlobId: null,
      rawHunkBytes: new TextEncoder().encode("@@ -11,3 +11,3 @@\n-    if remaining_capacity(total, confirmed) > 0 {\n+    if remaining_capacity(total, confirmed) >= 0 {\n"),
      identity: SEAL_A,
    }],
  });
}

function attestation(
  obligation: ProofObligation,
  epistemicStatus: EpistemicStatus,
  options: { id?: string; commit?: string; observedAt?: string; expiresAt?: string; referenceKind?: ProofReferenceKind } = {},
): ProofAttestation {
  return {
    id: options.id ?? `proof:${obligation}:${epistemicStatus}:${options.referenceKind ?? "test"}`,
    obligation,
    subject: "change.rust-control",
    epistemicStatus,
    references: [{ kind: options.referenceKind ?? "test", uri: `proof://rust/${RUST_FN}`, nonLlm: epistemicStatus !== "llm_inferred" }],
    commit: options.commit ?? "commit-1",
    observedAt: options.observedAt ?? "2026-10-17T10:00:00.000Z",
    expiresAt: options.expiresAt ?? "2026-10-18T10:00:00.000Z",
  };
}

function fullDeletionAttestations(commit = "commit-1"): ProofAttestation[] {
  return [
    attestation("replacement_present", "statically_observed", { commit }),
    attestation("shadow_equivalent", "test_observed", { commit }),
    attestation("shadow_equivalent", "dynamically_observed", { commit }),
    attestation("cutover_approved", "human_declared", { commit, referenceKind: "human_approval" }),
    attestation("cutover_approved", "test_observed", { commit }),
    attestation("observation_window_passed", "dynamically_observed", { commit }),
    attestation("static_dependencies_zero", "statically_observed", { commit }),
    attestation("runtime_dependencies_zero", "dynamically_observed", { commit }),
    attestation("invariants_preserved", "test_observed", { commit }),
    attestation("data_migration_complete", "test_observed", { commit }),
    attestation("rollback_ready", "test_observed", { commit }),
    attestation("deletion_approved", "human_declared", { commit, referenceKind: "human_approval" }),
  ];
}

describe("Rust facts in control-engine (M16)", () => {
  test("projects Rust nodes, links and observed hunk into a valid v2 coordinate graph and traverses lift/lower/explainWhy/impact/proof", () => {
    const graph = rustCoordinateGraph();
    expect(CoordinateGraphReportV2Schema.safeParse(graph).success).toBe(true);
    expect(graph.nodes).toContainEqual(expect.objectContaining({ id: `repo:${RUST_FN}`, sourceKind: "function", appliesAtLevel: null }));
    expect(graph.nodes).toContainEqual(expect.objectContaining({ id: `repo:${RUST_IMPL}`, sourceKind: "symbol", appliesAtLevel: null }));
    expect(graph.nodes).toContainEqual(expect.objectContaining({ id: SEAL_A, plane: "observed", appliesAtLevel: 0 }));
    expect(graph.structuralEdges).toContainEqual(expect.objectContaining({
      from: `repo:${RUST_FN}`,
      to: "semantic:invariant.confirmed-bounded",
      sourceRelation: "repository_link:symbol",
    }));

    const lowered = lower(graph, "semantic:goal.booking", 3, SEALED);
    expect(lowered.terminalStatus).toBe("success");
    expect(lowered.paths.flatMap((path) => path.coordinates)).toContain("semantic:proof.confirmation-contract");

    const lifted = lift(graph, "semantic:proof.confirmation-contract", 5, SEALED);
    expect(lifted.terminalStatus).toBe("success");
    expect(lifted.paths.flatMap((path) => path.coordinates)).toContain("semantic:goal.booking");

    const coverage = refinementCoverage(graph, "semantic:goal.booking", 3, "lower", SEALED);
    expect(coverage.terminalStatus).toBe("success");
    expect(coverage.coveredLevels).toEqual([3, 4, 5]);
    expect(coverage.missingLevels).toEqual([]);

    const why = explainWhy(graph, "semantic:invariant.confirmed-bounded", SEALED);
    expect(why.known).toBe(true);
    expect(why.rationaleIds).toContain("semantic:invariant.confirmed-bounded");

    const impacted = impact(graph, [`repo:${RUST_FN}`], SEALED);
    expect(impacted.affected.map((item) => item.id)).toContain(`repo:${RUST_TEST}`);

    const proofs = proof(graph, "semantic:goal.booking");
    expect(proofs.map((item) => item.id)).toEqual(["ref.goal-proved-by"]);
  });

  test("snapshots Rust architecture delta and compiles migration plan separating obligations", () => {
    const graph = rustCoordinateGraph();
    const currentSnapshot = snapshotArchitecture(graph, { id: "rust-current", commit: "commit-1", capturedAt: EVALUATED_AT });
    const targetSnapshot: ArchitectureSnapshot = {
      ...currentSnapshot,
      id: "rust-target",
      commit: "commit-2",
      elements: [
        ...currentSnapshot.elements.filter((element) => element.id !== "semantic:invariant.confirmed-bounded"),
        {
          ...currentSnapshot.elements.find((element) => element.id === "semantic:invariant.confirmed-bounded")!,
          fingerprint: JSON.stringify({ changed: true }),
        },
        {
          id: "semantic:decision.rust-guard",
          level: 3,
          category: "decision",
          fingerprint: JSON.stringify({ label: "Rust confirmation guard" }),
        },
      ],
    };
    const delta = compareArchitectures(currentSnapshot, targetSnapshot).delta;
    expect(delta.changedInvariantIds).toEqual(["semantic:invariant.confirmed-bounded"]);
    expect(delta.added.map((item) => item.id)).toContain("semantic:decision.rust-guard");

    const blocked = compileMigrationPlan({
      change: {
        id: "change.rust-control",
        serves: ["goal.booking"],
        preserves: ["invariant.confirmed-bounded"],
        requiredEvidence: [{ id: "req.cargo-test", satisfied: false, status: "unsatisfied", attestationIds: [] }],
        openUnknowns: ["unknown.runtime-capacity"],
      },
      current: currentSnapshot,
      target: targetSnapshot,
    });
    expect(blocked.plan.status).toBe("BLOCKED");
    expect(blocked.plan.blockedDetails.map((item) => item.reason).sort()).toEqual([
      "open_unknowns",
      "required_evidence_unsatisfied",
    ]);

    const ready = compileMigrationPlan({
      change: {
        id: "change.rust-control",
        serves: ["goal.booking"],
        preserves: ["invariant.confirmed-bounded"],
        requiredEvidence: [{ id: "req.cargo-test", satisfied: true, status: "satisfied", attestationIds: [] }],
        openUnknowns: [],
      },
      current: currentSnapshot,
      target: targetSnapshot,
    });
    expect(ready.plan.status).toBe("READY");
    expect(ready.plan.outstandingObligations.length).toBeGreaterThan(0);
    expect(ready.plan.steps[0]?.proofObligations).toContain("baseline_captured");
  });

  test("separates obtained vs pending obligations and invalidates proofs after commit mutation", () => {
    const graph = rustCoordinateGraph();
    const current = snapshotArchitecture(graph, { id: "rust-current", commit: "commit-1", capturedAt: EVALUATED_AT });
    const target: ArchitectureSnapshot = { ...current, id: "rust-target", commit: "commit-2" };
    const plan = compileMigrationPlan({
      change: { id: "change.rust-control", serves: [], preserves: [], requiredEvidence: [], openUnknowns: [] },
      current,
      target,
    }).plan;

    const firstStep: MigrationStep = plan.steps[0]!;
    const state: ExecutionState = {
      schemaVersion: 1,
      planId: plan.id,
      planningCommit: plan.planningCommit,
      currentState: firstStep.fromState,
      recordedAt: EVALUATED_AT,
      completedSteps: [],
    };
    const allowed = authorizeStep({
      plan,
      step: firstStep,
      executionState: state,
      attestations: [attestation("baseline_captured", "statically_observed", { commit: "commit-1" })],
      evaluatedAt: EVALUATED_AT,
    });
    expect(allowed).toMatchObject({ decision: "ALLOW", reasons: [] });

    const invalidated = authorizeStep({
      plan,
      step: firstStep,
      executionState: state,
      attestations: [attestation("baseline_captured", "statically_observed", { commit: "mutated-commit-2" })],
      evaluatedAt: EVALUATED_AT,
    });
    expect(invalidated.decision).toBe("DENY");
    expect(invalidated.reasons).toContain("proof_commit_mismatch");

    const pendingTransition = authorizeTransition({
      fromState: "OBSERVED",
      toState: "MODELED",
      risk: "R1",
      subject: "change.rust-control",
      planningCommit: "commit-1",
      evaluatedAt: EVALUATED_AT,
      proofObligations: ["baseline_captured", "behavior_characterized"],
      attestations: [attestation("baseline_captured", "statically_observed", { commit: "commit-1" })],
      changesL4Invariant: false,
    });
    expect(pendingTransition.decision).toBe("DENY");
    expect(pendingTransition.proofEvaluations.find((item) => item.obligation === "baseline_captured")?.satisfied).toBe(true);
    expect(pendingTransition.proofEvaluations.find((item) => item.obligation === "behavior_characterized")?.satisfied).toBe(false);

    const deletionDenied = authorizeDeletion({
      subject: "change.rust-control",
      planningCommit: "commit-1",
      evaluatedAt: EVALUATED_AT,
      attestations: [attestation("deletion_approved", "human_declared", { referenceKind: "human_approval" })],
    });
    expect(deletionDenied.decision).toBe("DENY");
    expect(deletionDenied.proofEvaluations.some((item) => item.satisfied)).toBe(true);
    expect(deletionDenied.proofEvaluations.some((item) => !item.satisfied)).toBe(true);

    const deletionMutated = authorizeDeletion({
      subject: "change.rust-control",
      planningCommit: "commit-mutated",
      evaluatedAt: EVALUATED_AT,
      attestations: fullDeletionAttestations("commit-1"),
    });
    expect(deletionMutated.decision).toBe("DENY");
    expect(deletionMutated.reasons).toContain("proof_commit_mismatch");
  });
});
