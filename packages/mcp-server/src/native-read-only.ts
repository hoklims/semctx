import { execFileSyncWithinBudget } from "../../../plugins/shared/hooks/process-budget.mjs";
import { nativeMcpWorkerForBundle, nativeReadOnlyRequested } from "./native-mcp-bundle";

type ReadOperation = "control_status" | "index_health" | "semantic_check";

export function nativeReadOnly(
  operation: ReadOperation,
  root: string,
  request: object = {},
  optedIn = nativeReadOnlyRequested(process.argv),
): object | undefined {
  const entry = process.argv[1];
  if (entry === undefined) return undefined;
  const worker = nativeMcpWorkerForBundle(entry, optedIn);
  if (worker === undefined) return undefined;
  try {
    const stdout = execFileSyncWithinBudget(worker,
      ["--semctx-mcp-read-only", operation, root, JSON.stringify(request)], {
        cwd: import.meta.dir,
        encoding: "utf8",
        timeout: 500,
        maxBuffer: 2 * 1024 * 1024,
      });
    const parsed: unknown = JSON.parse(stdout);
    return parsed !== null && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}
