import { existsSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { tmpdir } from "node:os";
import type { RustNavigationConfig } from "@semantic-context/core";
import { spawnSyncWithinBudget } from "../../../plugins/shared/hooks/process-budget.mjs";
import { RustExtractionSchema, type RustExtraction, type RustSource } from "./model";

function resolveWorkerInvocation(requestPath: string, budgetMs: number): { args: string[]; cwd?: string } {
  const isBunVirtual = import.meta.dir.includes("$bunfs") || import.meta.dir.includes("~BUN");
  if (!isBunVirtual) {
    const bundled = join(import.meta.dir, "semctx-rust-worker.js");
    if (existsSync(bundled)) {
      return { args: ["run", "--no-env-file", bundled, "--supervise", requestPath, String(budgetMs)] };
    }
    const sourceWorker = join(import.meta.dir, "worker.ts");
    if (existsSync(sourceWorker)) {
      return { args: ["run", "--no-env-file", sourceWorker, "--supervise", requestPath, String(budgetMs)] };
    }
  }
  const execDir = dirname(realpathSync(process.execPath));
  if (existsSync(join(execDir, "rust-parser", "tree-sitter-rust.wasm"))) {
    return { args: ["--semctx-rust-worker", "--supervise", requestPath, String(budgetMs)], cwd: execDir };
  }
  throw new Error("RUST_WORKER_MISSING");
}

const MAX_WORKER_BYTES = 32 * 1024 * 1024;
// Serialized tree-sitter-rust JSON AST expands source roughly 3.5x-4x; keeping each
// per-file extraction batch at <= 2 MiB of source keeps worker stdout safely under 32 MiB.
const DEFAULT_BATCH_SOURCE_BYTES = 2 * 1024 * 1024;
const OUTPUT_LIMIT_PATTERN = /bounded child output exceeded its byte limit|ENOBUFS|maxBuffer/i;

function runSingleWorkerBatch(
  files: readonly RustSource[],
  metadata: readonly RustSource[],
  navigation: RustNavigationConfig | undefined,
  budgetMs: number,
): RustExtraction {
  const input = JSON.stringify({ files, metadata, navigation });
  if (Buffer.byteLength(input) > MAX_WORKER_BYTES) throw new Error("RUST_INPUT_TOO_LARGE");
  const directory = mkdtempSync(join(tmpdir(), "semctx-rust-request-"));
  try {
    const requestPath = join(directory, "request.json");
    writeFileSync(requestPath, input);
    const invocation = resolveWorkerInvocation(requestPath, budgetMs);
    const result = spawnSyncWithinBudget(process.execPath, invocation.args, {
      ...(invocation.cwd !== undefined ? { cwd: invocation.cwd } : {}),
      encoding: "utf8", timeout: budgetMs + 15_000, maxBuffer: MAX_WORKER_BYTES,
    });
    if (result.error !== undefined || result.status !== 0) {
      throw new Error(`RUST_WORKER_FAILED: ${result.error?.message ?? String(result.stderr)}`);
    }
    return RustExtractionSchema.parse(JSON.parse(String(result.stdout)));
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}

function chunkFilesBySourceBytes(files: readonly RustSource[], maxBatchBytes: number): RustSource[][] {
  const chunks: RustSource[][] = [];
  let current: RustSource[] = [];
  let currentBytes = 0;
  for (const file of files) {
    const fileBytes = Buffer.byteLength(file.source, "utf8");
    if (current.length > 0 && currentBytes + fileBytes > maxBatchBytes) {
      chunks.push(current);
      current = [file];
      currentBytes = fileBytes;
    } else {
      current.push(file);
      currentBytes += fileBytes;
    }
  }
  if (current.length > 0) chunks.push(current);
  return chunks;
}

function mergeExtractions(parts: readonly RustExtraction[]): RustExtraction {
  const symbols: RustExtraction["symbols"] = [];
  const limitations: RustExtraction["limitations"] = [];
  const queries: RustExtraction["queries"] = [];
  for (const part of parts) {
    symbols.push(...part.symbols);
    limitations.push(...part.limitations);
    queries.push(...part.queries);
  }
  return { symbols, limitations, queries };
}

function remainingBudgetMs(deadlineMs: number): number {
  const remaining = Math.floor(deadlineMs - performance.now());
  if (remaining < 1) throw new Error("RUST_WORKER_FAILED: RUST_WORKER_TIMEOUT");
  return remaining;
}

function runAdaptiveBatch(files: readonly RustSource[], metadata: readonly RustSource[], deadlineMs: number): RustExtraction {
  const remaining = remainingBudgetMs(deadlineMs);
  try {
    return runSingleWorkerBatch(files, metadata, undefined, remaining);
  } catch (error) {
    if (files.length > 1 && error instanceof Error && OUTPUT_LIMIT_PATTERN.test(error.message)) {
      const mid = Math.floor(files.length / 2);
      return mergeExtractions([
        runAdaptiveBatch(files.slice(0, mid), metadata, deadlineMs),
        runAdaptiveBatch(files.slice(mid), metadata, deadlineMs),
      ]);
    }
    throw error;
  }
}

function validateBatchSources(files: readonly RustSource[]): void {
  const seen = new Set<string>();
  for (const file of files) {
    if (file.relPath.length === 0 || /^[A-Za-z]:/.test(file.relPath) || file.relPath.includes("\\")
      || file.relPath.split("/").some((part) => part === "" || part === "." || part === "..")) {
      throw new Error("RUST_WORKER_FAILED: RUST_SOURCE_PATH_INVALID");
    }
    if (seen.has(file.relPath)) throw new Error("RUST_WORKER_FAILED: RUST_DUPLICATE_SOURCE");
    seen.add(file.relPath);
  }
}

export function extractRustSync(
  files: readonly RustSource[],
  options: { budgetMs?: number; navigation?: RustNavigationConfig; metadata?: readonly RustSource[]; maxBatchBytes?: number } = {},
): RustExtraction {
  const budgetMs = options.budgetMs ?? options.navigation?.budgetMs ?? 60_000;
  if (!Number.isSafeInteger(budgetMs) || budgetMs < 1 || budgetMs > 600_000) throw new Error("RUST_BUDGET_INVALID");
  const maxBatchBytes = options.maxBatchBytes ?? DEFAULT_BATCH_SOURCE_BYTES;
  if (!Number.isSafeInteger(maxBatchBytes) || maxBatchBytes < 1) throw new Error("RUST_BATCH_BYTES_INVALID");
  const metadata = options.metadata ?? [];
  if (options.navigation !== undefined || files.length <= 1) {
    return runSingleWorkerBatch(files, metadata, options.navigation, budgetMs);
  }
  validateBatchSources(files);
  const deadlineMs = performance.now() + budgetMs;
  const sortedFiles = [...files].sort((a, b) => a.relPath < b.relPath ? -1 : a.relPath > b.relPath ? 1 : 0);
  const chunks = chunkFilesBySourceBytes(sortedFiles, maxBatchBytes);
  if (chunks.length <= 1) {
    return runAdaptiveBatch(sortedFiles, metadata, deadlineMs);
  }
  return mergeExtractions(chunks.map((chunk) => runAdaptiveBatch(chunk, metadata, deadlineMs)));
}
