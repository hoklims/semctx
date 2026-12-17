import { existsSync, realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import { extractRust } from "./extract";
import { RustRequestSchema } from "./model";
import { resolveRustNavigation } from "./navigation";
import { runProcessWithinBudget } from "../../../plugins/shared/hooks/process-budget.mjs";

function isCompiledSelf(): boolean {
  if (import.meta.path.includes("$bunfs") || import.meta.path.includes("~BUN")) {
    return true;
  }
  try {
    const execDir = dirname(realpathSync(process.execPath));
    return existsSync(join(execDir, "rust-parser", "tree-sitter-rust.wasm")) && !existsSync(import.meta.path);
  } catch {
    return false;
  }
}

export async function runRustWorker(argv: readonly string[]): Promise<void> {
  try {
    const [mode, requestPath, rawBudget] = argv;
    if (requestPath === undefined) throw new Error("RUST_REQUEST_MISSING");
    if (mode === "--supervise") {
      const budgetMs = Number(rawBudget);
      if (!Number.isSafeInteger(budgetMs) || budgetMs < 1 || budgetMs > 600_000) throw new Error("RUST_BUDGET_INVALID");
      const compiled = isCompiledSelf();
      const command = compiled
        ? [process.execPath, "--semctx-rust-worker", "--analyze", requestPath]
        : [process.execPath, "run", "--no-env-file", import.meta.path, "--analyze", requestPath];
      const cwd = compiled ? dirname(realpathSync(process.execPath)) : import.meta.dir;
      const outcome = await runProcessWithinBudget(command, {
        cwd, budgetMs, maxBytes: 32 * 1024 * 1024,
      });
      if (outcome.kind === "timeout") throw new Error("RUST_WORKER_TIMEOUT");
      if (outcome.exitCode !== 0) throw new Error(outcome.stderr);
      await Bun.write(Bun.stdout, outcome.stdout);
    } else if (mode === "--analyze") {
      const request = RustRequestSchema.parse(JSON.parse(await Bun.file(requestPath).text()));
      const extraction = await extractRust(request.files);
      if (request.navigation !== undefined) {
        extraction.navigation = await resolveRustNavigation({ files: request.files, metadata: request.metadata, extraction, config: request.navigation });
      }
      await Bun.write(Bun.stdout, JSON.stringify(extraction));
    } else {
      throw new Error("RUST_WORKER_MODE_INVALID");
    }
  } catch (error) {
    await Bun.write(Bun.stderr, error instanceof Error ? error.message : "RUST_WORKER_FAILED");
    process.exitCode = 1;
  }
}

if (import.meta.main) {
  await runRustWorker(process.argv.slice(2));
}
