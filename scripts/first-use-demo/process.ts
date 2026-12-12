import { processLimits } from "../../plugins/shared/hooks/process-budget.mjs";
/** Real child-process execution. No mocked runner: every command here actually spawns. */

export interface ChildOutcome {
  argv: readonly string[];
  cwd: string;
  code: number | null;
  signal: string | null;
  durationMs: number;
  stdout: string;
  stderr: string;
}

const DEFAULT_TIMEOUT_MS = 60_000;

function sanitizedEnvironment(): Record<string, string> {
  const sanitized: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value !== undefined && !/^GIT_/i.test(key) && key.toUpperCase() !== "SEMCTX_ROOT") {
      sanitized[key] = value;
    }
  }
  return {
    ...sanitized,
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: process.platform === "win32" ? "NUL" : "/dev/null",
  };
}

/** Spawn a real process and capture its exit code and raw output verbatim. */
export function runChild(
  argv: readonly string[],
  options: { cwd: string; env?: Record<string, string | undefined>; timeoutMs?: number },
): ChildOutcome {
  const startedAt = performance.now();
  const proc = Bun.spawnSync([...argv], {
    cwd: options.cwd,
    env: options.env,
    stdout: "pipe",
    stderr: "pipe",
    ...processLimits(options.timeoutMs ?? DEFAULT_TIMEOUT_MS),
  });
  const durationMs = Math.max(0, performance.now() - startedAt);
  return {
    argv,
    cwd: options.cwd,
    code: proc.exitCode ?? null,
    // Bun 1.4.3 reports a signal that has no name as its number; keep the recorded contract a string.
    signal: proc.signalCode === undefined || proc.signalCode === null ? null : String(proc.signalCode),
    durationMs,
    stdout: new TextDecoder().decode(proc.stdout),
    stderr: new TextDecoder().decode(proc.stderr),
  };
}

/** Run the packaged CLI via Node for JS wrappers or directly for native binaries. */
export function runPackagedCli(
  cliPath: string,
  args: readonly string[],
  cwd: string,
  timeoutMs?: number,
): ChildOutcome {
  const argv = /\.(?:m?js|cjs)$/i.test(cliPath) ? ["node", cliPath, ...args] : [cliPath, ...args];
  return runChild(argv, { cwd, env: sanitizedEnvironment(), timeoutMs });
}

export function runGit(args: readonly string[], cwd: string): ChildOutcome {
  return runChild(["git", "-c", "core.hooksPath=", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", ...args], {
    cwd,
    env: sanitizedEnvironment(),
  });
}
