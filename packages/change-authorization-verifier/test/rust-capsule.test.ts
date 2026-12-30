import { describe, expect, test } from "bun:test";
import * as controlModel from "@semantic-context/control-model";
import type { ChangeAuthorizationCapsuleV1 } from "@semantic-context/control-model";
import { evaluateChangeAuthorizationV1 } from "@semantic-context/control-engine";
import { ChangeAuthorizationVerificationReportV1Schema } from "../src/schemas";
import { verifyChangeAuthorizationCapsuleV1 } from "../src/verify";
import type { ChangeAuthorizationVerificationRequestV1 } from "../src/types";
import { baseEvaluationInput, hashA, hashB, hashC, passingAssertionInput } from "./fixtures";

const RUST_COORDINATE = "repo:sym:function:domain/src/reservation.rs:confirm" as const;
const RUST_PATH = "domain/src/reservation.rs";

function rustEvaluationInput(overrides: Partial<Parameters<typeof evaluateChangeAuthorizationV1>[0]> = {}) {
  const base = baseEvaluationInput();
  const baseBundle = base.basisRecord.request.planningBundle;
  const baseEnvelope = baseBundle.taskEnvelope;
  const baseChangeSet = baseBundle.semanticChangeSet;

  const taskEnvelopeInput: Omit<typeof baseEnvelope, "envelopeHash"> = {
    ...baseEnvelope,
    resolvedBindings: [{
      schemaVersion: 1,
      bindingId: "binding.rust-confirm",
      coordinateId: RUST_COORDINATE,
      repositoryPath: RUST_PATH,
      provenance: "explicit_discovery",
      evidenceId: "evidence.rust-discovery",
      planningCommit: baseEnvelope.planningCommit,
      graphSeal: hashA,
      scope: { kind: "file", path: RUST_PATH },
    }],
    declaredReconciliationScope: { kind: "file", bindingId: "binding.rust-confirm", path: RUST_PATH },
  };
  const taskEnvelope = { ...taskEnvelopeInput, envelopeHash: controlModel.computeTaskEnvelopeV1Hash(taskEnvelopeInput) };

  const changeSetInput: Omit<typeof baseChangeSet, "changeSetHash"> = {
    ...baseChangeSet,
    envelopeHash: taskEnvelope.envelopeHash,
    declaredReconciliationScope: taskEnvelope.declaredReconciliationScope,
    refinementSteps: baseChangeSet.refinementSteps.map((step) => ({
      ...step,
      repositoryEditIds: ["edit.rust-confirm"],
    })),
    repositoryEditExpectations: [{
      schemaVersion: 1,
      kind: "modify",
      editId: "edit.rust-confirm",
      required: true,
      path: RUST_PATH,
      coordinateIds: [RUST_COORDINATE],
      expectedLiftedExpectationIds: ["semantic.behavior"],
      acceptanceEvidenceIds: ["evidence.behavior"],
    }],
  };
  const semanticChangeSet = { ...changeSetInput, changeSetHash: controlModel.computeSemanticChangeSetV1Hash(changeSetInput) };

  const bundleInput: Omit<typeof baseBundle, "bundleHash"> = {
    ...baseBundle,
    taskEnvelope,
    semanticChangeSet,
  };
  const planningBundle = { ...bundleInput, bundleHash: controlModel.computePlanningBundleV1Hash(bundleInput) };

  const progressInput: Omit<typeof base.basisRecord.capsule.progress, "progressHash"> = {
    ...base.basisRecord.capsule.progress,
    currentCoordinateId: RUST_COORDINATE,
    matchedRepositoryEditIds: ["edit.rust-confirm"],
  };
  const progress = { ...progressInput, progressHash: controlModel.computeControlHandoffProgressV2Hash(progressInput) };

  const capsuleInput: Omit<typeof base.basisRecord.capsule, "capsuleHash"> = {
    ...base.basisRecord.capsule,
    planningBundleHash: planningBundle.bundleHash,
    envelopeHash: taskEnvelope.envelopeHash,
    changeSetHash: semanticChangeSet.changeSetHash,
    progress,
    seals: {
      ...base.basisRecord.capsule.seals,
      indexSeal: hashB,
      baselineFreshnessSeal: hashC,
    },
    touchedCoordinateIds: [RUST_COORDINATE],
  };
  const capsule = { ...capsuleInput, capsuleHash: controlModel.computeControlHandoffCapsuleV2Hash(capsuleInput) };

  const basisRecord = {
    ...base.basisRecord,
    request: {
      ...base.basisRecord.request,
      planningBundle,
      progress: {
        ...base.basisRecord.request.progress,
        currentCoordinateId: RUST_COORDINATE,
      },
    },
    capsule,
  };

  return baseEvaluationInput({
    basisRecord,
    assertions: [passingAssertionInput({ scope: { schemaVersion: 1, coordinateIds: [RUST_COORDINATE] } })],
    ...overrides,
  });
}

function requestFor(
  capsule: ChangeAuthorizationCapsuleV1,
  overrides: Partial<ChangeAuthorizationVerificationRequestV1> = {},
): ChangeAuthorizationVerificationRequestV1 {
  return {
    schemaVersion: 1,
    capsule,
    expectedAuthorityDescriptorDigest: capsule.authorityDescriptor.descriptorDigest,
    verifiedAt: capsule.evaluatedAt,
    ...overrides,
  };
}

function assertShadowNoAuthority(report: ReturnType<typeof verifyChangeAuthorizationCapsuleV1>) {
  expect(ChangeAuthorizationVerificationReportV1Schema.safeParse(report).success).toBe(true);
  expect(report.executionAuthority).toBe("none");
  expect(report.enforcementMode).toBe("shadow");
  expect(report.blockingEnabled).toBe(false);
  expect(report.authorizationEffect).toBe("advisory_verification");
}

describe("Rust-coordinate authorization capsule verification (M18)", () => {
  test("passes a valid Rust-bound capsule offline while preserving executionAuthority none", () => {
    const capsule = evaluateChangeAuthorizationV1(rustEvaluationInput());
    expect(capsule.verdict).toBe("ALLOW");
    expect(capsule.executionAuthority).toBe("none");
    const report = verifyChangeAuthorizationCapsuleV1(requestFor(capsule));
    assertShadowNoAuthority(report);
    expect(report.result).toBe("PASSED");
    expect(report.integrity.result).toBe("VALID");
    expect(report.authority.result).toBe("MATCHED");
    expect(report.semantic.currentVerdict).toBe("ALLOW");
  });

  test("refuses implicit PASS when offline verifier has no external authority digest pin", () => {
    const capsule = evaluateChangeAuthorizationV1(rustEvaluationInput());
    const report = verifyChangeAuthorizationCapsuleV1(requestFor(capsule, { expectedAuthorityDescriptorDigest: null }));
    assertShadowNoAuthority(report);
    expect(report.result).toBe("REQUIRE_EVIDENCE");
    expect(report.authority.result).toBe("UNKNOWN");
    expect(report.reasonCodes).toContain("EXPECTED_AUTHORITY_DIGEST_ABSENT");
  });

  test("fails a stale/mismatched authority digest for a Rust-bound capsule", () => {
    const capsule = evaluateChangeAuthorizationV1(rustEvaluationInput());
    const report = verifyChangeAuthorizationCapsuleV1(requestFor(capsule, {
      expectedAuthorityDescriptorDigest: `sha256:${"e".repeat(64)}` as const,
    }));
    assertShadowNoAuthority(report);
    expect(report.result).toBe("FAILED");
    expect(report.integrity.result).toBe("VALID");
    expect(report.authority.result).toBe("MISMATCHED");
    expect(report.reasonCodes).toContain("EXPECTED_AUTHORITY_DIGEST_MISMATCH");
  });

  test("fails a tampered Rust-coordinate capsule hash", () => {
    const capsule = evaluateChangeAuthorizationV1(rustEvaluationInput());
    const tampered = { ...capsule, capsuleHash: `sha256:${"f".repeat(64)}` as const };
    const report = verifyChangeAuthorizationCapsuleV1(requestFor(tampered as ChangeAuthorizationCapsuleV1, {
      expectedAuthorityDescriptorDigest: capsule.authorityDescriptor.descriptorDigest,
    }));
    assertShadowNoAuthority(report);
    expect(report.result).toBe("FAILED");
    expect(report.integrity.result).toBe("INVALID");
    expect(report.integrity.reasons).toEqual(["CAPSULE_SCHEMA_INVALID"]);
    expect(report.capsuleHash).toBeNull();
  });

  test("degrades an expired Rust-bound capsule from ALLOW to REQUIRE_EVIDENCE without altering historical integrity", () => {
    const capsule = evaluateChangeAuthorizationV1(rustEvaluationInput({
      assertions: [passingAssertionInput({ scope: { schemaVersion: 1, coordinateIds: [RUST_COORDINATE] }, expiresAt: "2026-08-15T00:00:00.000Z" })],
    }));
    expect(capsule.verdict).toBe("ALLOW");
    const expired = verifyChangeAuthorizationCapsuleV1(requestFor(capsule, { verifiedAt: "2026-09-01T00:00:00.000Z" }));
    assertShadowNoAuthority(expired);
    expect(expired.result).toBe("REQUIRE_EVIDENCE");
    expect(expired.integrity.result).toBe("VALID");
    expect(expired.semantic.recordedVerdict).toBe("ALLOW");
  });
});
