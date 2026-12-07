import { SemctxConfigSchema, SemctxError } from "@semantic-context/core";
import { DISCOVERY_CANDIDATE_REASONS, sourceLanguage } from "@semantic-context/ts-analyzer";
import { isAbsolute, relative, resolve } from "node:path";
import { z } from "zod";
import { analyzePlaneARuntimeAsync } from "./plane-a-runtime";

const language = z.enum(["typescript", "javascript", "python", "rust", "markdown", "sql"]);
const requestSchema = z.object({
  schemaVersion: z.literal(1),
  config: SemctxConfigSchema,
  discovery: z.object({
    files: z.array(z.object({
      absPath: z.string(), relPath: z.string(), content: z.string(),
      role: z.enum(["source", "test", "document", "migration", "other"]),
      language: language.optional(),
    }).strict()),
    candidates: z.array(z.object({
      relPath: z.string(), language: z.union([language, z.literal("unknown")]),
      selectionDecision: z.enum(["selected", "excluded"]),
      analysisOutcome: z.enum(["not_applicable", "disabled", "unsupported", "failed"]).optional(),
      reason: z.enum(DISCOVERY_CANDIDATE_REASONS),
    }).strict()),
  }).strict(),
  workers: z.union([z.literal("auto"), z.number().int().min(1).max(8)]),
  compilerInputs: z.array(z.tuple([z.string(), z.string()])).optional(),
}).strict();

export async function extractNativeAnalysis(input: unknown) {
  const parsed = requestSchema.safeParse(input);
  if (!parsed.success) {
    throw new SemctxError("INVALID_TASK_INPUT", "invalid native analysis request", { issues: parsed.error.issues });
  }
  const { config, discovery, workers, compilerInputs } = parsed.data;
  const root = config.repositoryRoot;
  if (root === undefined || !isAbsolute(root)) {
    throw new SemctxError("INVALID_TASK_INPUT", "native analysis requires an absolute repository root");
  }
  const paths = new Set<string>();
  for (const file of discovery.files) {
    if (paths.has(file.relPath) || !canonicalRelativePath(file.relPath)
      || !isAbsolute(file.absPath) || resolve(root, file.relPath) !== resolve(file.absPath)) {
      throw new SemctxError("INVALID_TASK_INPUT", "invalid native analysis source path", { path: file.relPath });
    }
    paths.add(file.relPath);
  }
  if (discovery.candidates.some(candidate => !canonicalRelativePath(candidate.relPath))) {
    throw new SemctxError("INVALID_TASK_INPUT", "invalid native analysis candidate path");
  }
  const candidates = new Map(discovery.candidates.map(candidate => [candidate.relPath, candidate]));
  if (candidates.size !== discovery.candidates.length || discovery.files.some(file => {
    const candidate = candidates.get(file.relPath);
    return candidate === undefined || candidate.selectionDecision !== "selected"
      || candidate.analysisOutcome !== undefined || candidate.reason !== "SELECTED"
      || candidate.language !== (file.language ?? sourceLanguage(file.relPath));
  }) || discovery.candidates.some(candidate => candidate.selectionDecision === "selected"
    && candidate.analysisOutcome === undefined && !paths.has(candidate.relPath))) {
    throw new SemctxError("INVALID_TASK_INPUT", "native analysis source and candidate ledger disagree");
  }
  if (discovery.files.some(file => (file.language ?? sourceLanguage(file.relPath)) === "rust")) {
    throw new SemctxError("INVALID_TASK_INPUT", "Rust sources require the native Rust analyzer");
  }
  const retained = compilerInputs === undefined ? undefined : new Map(compilerInputs);
  if (retained !== undefined && (retained.size !== compilerInputs!.length
    || [...retained.keys()].some(path => !isAbsolute(path) || !canonicalRelativePath(relative(root, path).replaceAll("\\", "/"))))) {
    throw new SemctxError("INVALID_TASK_INPUT", "invalid retained compiler input paths");
  }
  const result = await analyzePlaneARuntimeAsync({ ...config, repositoryRoot: root }, discovery, workers, retained);
  return { schemaVersion: 1 as const, ...result };
}

function canonicalRelativePath(path: string): boolean {
  return path.length > 0 && !path.includes("\\") && !path.includes("\0") && !isAbsolute(path)
    && !/^[A-Za-z]:/u.test(path) && path.split("/").every(part => part !== "" && part !== "." && part !== "..");
}

if (import.meta.main) {
  try {
    const result = await extractNativeAnalysis(JSON.parse(await Bun.stdin.text()));
    process.stdout.write(`${JSON.stringify(result)}\n`);
  } catch (error) {
    const failure = error instanceof SemctxError ? error.toJSON()
      : error instanceof Error ? { ...error, name: error.name, message: error.message }
        : { name: "Error", message: String(error) };
    process.stderr.write(`${JSON.stringify({ schemaVersion: 1, error: failure })}\n`);
    process.exitCode = 1;
  }
}
