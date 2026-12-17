import type { VerdictLevel, VerifyReport } from "@semantic-context/core";
import type { FixtureCaseId } from "./fixture";
import type { FixtureIdentity, PackagedCliIdentity } from "./identity";

export type DemoBlockReason =
  | "CLI_ARTIFACT_MISSING"
  | "ARTIFACT_DRIFT"
  | "INVALID_OUTPUT_PATH"
  | "INDEX_CHILD_FAILED"
  | "OUTPUT_EXISTS_NOT_EMPTY"
  | "FIXTURE_GIT_INIT_FAILED"
  | "FIXTURE_GIT_IDENTITY_FAILED"
  | "SETUP_CHILD_FAILED"
  | "SETUP_OUTPUT_MALFORMED"
  | "SETUP_NOT_READY"
  | "VERIFY_CHILD_UNEXPECTED_EXIT"
  | "VERIFY_OUTPUT_MALFORMED"
  | "VERIFY_OUTPUT_INCOMPLETE"
  | "UNEXPECTED_ANALYSIS"
  | "FIXTURE_DRIFT";

export interface RecordedCommand {
  label: "version" | "setup" | "index" | "verify-diff";
  argv: readonly string[];
  code: number | null;
  signal: string | null;
  /** Monotonic elapsed time around the real child process. */
  durationMs: number;
  stdoutFile: string;
  /** SHA-256 of the stdout file bytes immediately after capture; not a later mutation monitor. */
  stdoutDigest: string;
  stderrFile: string;
  /** SHA-256 of the stderr file bytes immediately after capture; not a signature. */
  stderrDigest: string;
}

export interface CaseOutcome {
  id: FixtureCaseId;
  title: string;
  relPath: string;
  expectedFinding: "none" | "warn";
  /** Complete product findings attributed to this case, retained without rewriting. */
  observedFindings: VerifyReport["findings"];
  observedRules: string[];
  /** Whether the packaged CLI's real output matched this case's documented expectation. */
  matchedExpectation: boolean;
  explanation: string;
  nextCheck: string;
}

export interface DemoOutcome {
  status: "COMPLETED" | "BLOCKED";
  reason: DemoBlockReason | null;
  detail: string | null;
  createdAt: string;
  outDir: string;
  cli: PackagedCliIdentity;
  fixture: FixtureIdentity;
  fixtureHeadCommit: string | null;
  commands: RecordedCommand[];
  /** The raw product verdict. Never rewritten to match a documented expectation. */
  verdict: VerdictLevel | null;
  cases: CaseOutcome[];
  /** Valid product findings that could not be attributed to a frozen case. */
  unassignedFindings: VerifyReport["findings"];
  unknowns: string[];
  workingDiffDigest: string | null;
  packageVersion: string | null;
}

export interface RunFirstUseDemoOptions {
  cliPath: string;
  outDir: string;
  expectedArtifactDigest?: string;
  /** Caller-asserted CLI build/source label. Never treated as a verified build binding. */
  sourceProvenance?: string;
}
