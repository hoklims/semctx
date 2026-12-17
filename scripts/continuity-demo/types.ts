import type { PackagedCliIdentity } from "../first-use-demo/identity";

export type ContinuityBlockReason =
  | "CLI_ARTIFACT_MISSING"
  | "ARTIFACT_DRIFT"
  | "INVALID_OUTPUT_PATH"
  | "OUTPUT_EXISTS_NOT_EMPTY"
  | "FIXTURE_GIT_FAILED"
  | "FIXTURE_LINK_REFUSED"
  | "INIT_CHILD_FAILED"
  | "SEMANTIC_INIT_CHILD_FAILED"
  | "CHANGE_OPEN_CHILD_FAILED"
  | "INDEX_CHILD_FAILED"
  | "DISCOVERY_CHILD_FAILED"
  | "DISCOVERY_EMPTY"
  | "TASK_CREATE_CHILD_FAILED"
  | "FRAME_TASK_CHILD_FAILED"
  | "PLAN_CHANGE_CHILD_FAILED"
  | "RECONCILE_UNRECOGNIZABLE"
  | "RECONCILE_IDENTITY_MISMATCH"
  | "RECONCILE_VERDICT_UNEXPECTED"
  | "CAPTURE_CHILD_FAILED"
  | "CAPSULE_HASH_INVALID"
  | "CAPSULE_FILE_MISSING"
  | "EXPLAIN_CHILD_FAILED"
  | "EXPLAIN_DEPENDENCY_UNEXPECTED"
  | "RESUME_NOT_REFUSED"
  | "SOURCE_RESTORE_FAILED"
  | "RUN_FAILED"
  | "CAPSULE_BYTES_CHANGED";

export interface RecordedCommand {
  label: string;
  argv: readonly string[];
  cwd: string;
  code: number | null;
  signal: string | null;
  durationMs: number;
  stdoutFile: string;
  stdoutDigest: string;
  stderrFile: string;
  stderrDigest: string;
}

export interface FixtureFileRecord {
  relPath: string;
  sha256: string;
}

export interface ContinuityDemoOutcome {
  status: "COMPLETED" | "BLOCKED";
  reason: ContinuityBlockReason | null;
  detail: string | null;
  createdAt: string;
  outDir: string;
  cli: PackagedCliIdentity;
  fixtureHeadCommit: string | null;
  fixtureFiles: readonly FixtureFileRecord[];
  commands: RecordedCommand[];
  goalId: string;
  changeId: string | null;
  taskFrameId: string | null;
  discoveredCoordinateId: string | null;
  discoveredRepositoryPath: string | null;
  discoveryEvidenceId: string | null;
  /** The raw initial reconciliation, taken before any edit exists. Never relabeled as success. */
  initialReconciliation: { terminalStatus: string; primaryReason: string | null } | null;
  capsuleHash: string | null;
  /** Carried from the validated Control Continuation report; never fabricated. */
  gateAdmission: "NOT_EVALUATED" | null;
  /** Carried from the validated PlanningBundle; never fabricated. */
  executionAuthority: "none" | null;
  /** This demo never runs a human pilot; the claim is a fixed fact, not a measurement. */
  independentUserPilot: "NOT_MEASURED";
  explainBeforeMutation: { status: string; diffStatus: string | null; diffClosedReason: string | null } | null;
  explainAfterMutation: { status: string; diffStatus: string | null; diffClosedReason: string | null } | null;
  resumeAfterMutation: { status: string; reasonCodes: string[] } | null;
  sourceBytesRestored: boolean | null;
  sourceRestoreError: string | null;
  capsuleBytesUnchangedAcrossMutation: boolean | null;
}

export interface RunContinuityDemoOptions {
  cliPath: string;
  outDir: string;
}
