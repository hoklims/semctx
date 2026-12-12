import { processLimits } from "../../../plugins/shared/hooks/process-budget.mjs";
export const CLI_COMPATIBILITY_PROBE_TIMEOUT_MS = 2_000;

export type CliCompatibilityReason =
  | "CLI_NOT_FOUND"
  | "CLI_VERSION_COMPATIBLE"
  | "CLI_VERSION_MISMATCH"
  | "CLI_VERSION_MALFORMED"
  | "CLI_PROBE_TIMEOUT"
  | "CLI_PROBE_FAILED";

export interface CliCompatibilityReport {
  found: boolean;
  path: string | null;
  version: string | null;
  requiredVersion: string;
  compatible: boolean;
  reason: CliCompatibilityReason;
  upgradeCommand: string;
}

export interface CliCompatibilityProbeExecution {
  exitCode: number | null;
  stdout: string;
  timedOut: boolean;
}

export interface CliCompatibilityProbeDependencies {
  resolveExecutable(command: string): string | null;
  runVersionProbe(path: string, timeoutMs: number): CliCompatibilityProbeExecution;
}

const VERSION_PATTERN = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-(?:(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

export type CliCompatibilityObservation =
  | { kind: "not_found" | "lookup_failed" }
  | { kind: "probe_failed"; path: string }
  | { kind: "execution"; path: string; execution: CliCompatibilityProbeExecution };

export function observeCliCompatibility(
  dependencies: Partial<CliCompatibilityProbeDependencies> = {},
): CliCompatibilityObservation {
  const resolveExecutable = dependencies.resolveExecutable ?? defaultResolveExecutable;
  const runVersionProbe = dependencies.runVersionProbe ?? defaultRunVersionProbe;
  let path: string | null;
  try {
    path = resolveExecutable("semctx");
  } catch {
    return { kind: "lookup_failed" };
  }
  if (path === null) return { kind: "not_found" };
  try {
    return { kind: "execution", path, execution: runVersionProbe(path, CLI_COMPATIBILITY_PROBE_TIMEOUT_MS) };
  } catch {
    return { kind: "probe_failed", path };
  }
}

export function projectCliCompatibility(
  requiredVersion: string,
  observation: CliCompatibilityObservation,
): CliCompatibilityReport {
  const upgradeCommand = `npm install -g semctx@${requiredVersion}`;
  if (observation.kind !== "execution") {
    const path = observation.kind === "probe_failed" ? observation.path : null;
    const reason = observation.kind === "not_found" ? "CLI_NOT_FOUND" : "CLI_PROBE_FAILED";
    return report(path !== null, path, null, requiredVersion, false, reason, upgradeCommand);
  }
  const { path, execution } = observation;
  if (execution.timedOut) {
    return report(true, path, null, requiredVersion, false, "CLI_PROBE_TIMEOUT", upgradeCommand);
  }
  if (execution.exitCode !== 0) {
    return report(true, path, null, requiredVersion, false, "CLI_PROBE_FAILED", upgradeCommand);
  }

  const version = execution.stdout.trim();
  if (!VERSION_PATTERN.test(version)) {
    return report(true, path, null, requiredVersion, false, "CLI_VERSION_MALFORMED", upgradeCommand);
  }
  const compatible = version === requiredVersion;
  return report(
    true,
    path,
    version,
    requiredVersion,
    compatible,
    compatible ? "CLI_VERSION_COMPATIBLE" : "CLI_VERSION_MISMATCH",
    upgradeCommand,
  );
}

export function probeCliCompatibility(
  requiredVersion: string,
  dependencies: Partial<CliCompatibilityProbeDependencies> = {},
): CliCompatibilityReport {
  return projectCliCompatibility(requiredVersion, observeCliCompatibility(dependencies));
}

function defaultResolveExecutable(command: string): string | null {
  return Bun.which(command) ?? null;
}

function defaultRunVersionProbe(path: string, timeoutMs: number): CliCompatibilityProbeExecution {
  const process = Bun.spawnSync([path, "--version"], {
    stdout: "pipe",
    stderr: "pipe",
    ...processLimits(timeoutMs, 64 * 1024),
  });
  return {
    exitCode: process.exitCode,
    stdout: new TextDecoder().decode(process.stdout),
    timedOut: process.exitedDueToTimeout === true,
  };
}

function report(
  found: boolean,
  path: string | null,
  version: string | null,
  requiredVersion: string,
  compatible: boolean,
  reason: CliCompatibilityReason,
  upgradeCommand: string,
): CliCompatibilityReport {
  return {
    found,
    path,
    version,
    requiredVersion,
    compatible,
    reason,
    upgradeCommand,
  };
}
