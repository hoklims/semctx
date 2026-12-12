import { afterEach, expect, it } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createDefaultConfig, createGlobSelectionConfig } from "@semantic-context/core";
import { discoverRepository } from "@semantic-context/ts-analyzer";

const roots: string[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true });
});

function request() {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-analysis-")));
  roots.push(root);
  writeFileSync(join(root, "entry.ts"), "export interface Payment { amount: number }\n");
  const config = createDefaultConfig(root);
  return { schemaVersion: 1, config, discovery: discoverRepository(config), workers: 1 };
}

async function extract(input: unknown) {
  const child = Bun.spawn([process.execPath, join(import.meta.dir, "../src/native-analysis.ts")], {
    stdin: new Blob([JSON.stringify(input)]), stdout: "pipe", stderr: "pipe",
  });
  const [code, stdout, stderr] = await Promise.all([
    child.exited, new Response(child.stdout).text(), new Response(child.stderr).text(),
  ]);
  return { code, stdout, stderr };
}

it("extracts graph data and explicit sidecar for Rust without publishing an index", async () => {
  const input = request();
  const result = await extract(input);
  expect(result.code).toBe(0);
  expect(result.stderr).toBe("");
  const data = JSON.parse(result.stdout);
  expect(data.schemaVersion).toBe(1);
  expect(data.analysis.graph.nodes).toContainEqual(expect.objectContaining({ name: "Payment", kind: "interface", exported: true }));
  expect(data.analysis.evidence.length).toBeGreaterThan(0);
  expect(data.sidecar.scope.repositoryIdentity).toBe(data.workspaceProjection.repositoryId);
  expect(data.discoveryLedger).toContainEqual(expect.objectContaining({ candidateIdentity: "typescript:entry.ts", analysisOutcome: "analyzed" }));
  expect(data).not.toHaveProperty("claims");
  expect(data.analysis).not.toHaveProperty("claims");
  expect(existsSync(join(input.config.repositoryRoot, ".semctx"))).toBe(false);
});

it("captures source inputs and their manifest without analyzing or publishing", async () => {
  const input = request();
  const result = await extract({ schemaVersion: 1, operation: "capture", config: input.config, workers: 1 });
  expect(result).toMatchObject({ code: 0 });
  const data = JSON.parse(result.stdout);
  expect(data.analysisInputs.domain).toBe("analysis-input-manifest");
  expect(data.request.discovery).toEqual(input.discovery);
  expect(data.analysisInputs.manifest.files).toContainEqual(expect.objectContaining({ path: "entry.ts", role: "source" }));
  expect(data).not.toHaveProperty("analysis");
  expect(data).not.toHaveProperty("claims");
  expect(data).not.toHaveProperty("freshnessSeal");
  expect(existsSync(join(input.config.repositoryRoot, ".semctx"))).toBe(false);
});

it("captures qualified compiler inputs beyond selected sources and retains raw configuration identity", async () => {
  const input = request();
  const root = input.config.repositoryRoot;
  const config = {
    ...createGlobSelectionConfig(root), include: ["**/*.ts"], exclude: [],
    selectionMode: "qualified-static-v1", analysisProfile: "public-monorepo-static-v1",
  };
  writeFileSync(join(root, "package.json"), '{"name":"fixture","type":"module"}\n');
  writeFileSync(join(root, "tsconfig.json"), '{"compilerOptions":{"strict":true}}\n');
  expect(Bun.spawnSync(["git", "init", "-q", root]).exitCode).toBe(0);
  const result = await extract({ schemaVersion: 1, operation: "capture", config, workers: 1 });
  expect(result).toMatchObject({ code: 0 });
  const data = JSON.parse(result.stdout);
  expect(data.analysisInputs.domain).toBe("qualified-analysis-input-v1");
  expect(data.analysisInputs.manifest.rawConfiguration).toEqual({ state: "absent" });
  expect(data.request.compilerInputs).toContainEqual([join(root, "package.json"), '{"name":"fixture","type":"module"}\n']);
  expect(data.request.compilerInputs).toContainEqual([join(root, "tsconfig.json"), '{"compilerOptions":{"strict":true}}\n']);
  const analyzed = await extract(data.request);
  expect(analyzed).toMatchObject({ code: 0 });
  expect(JSON.parse(analyzed.stdout).analysis.graph.nodes).toContainEqual(expect.objectContaining({ name: "Payment" }));
});

it("preserves the capture refusal when the live source changes", async () => {
  const input = request();
  const file = input.discovery.files[0]!;
  writeFileSync(file.absPath, "export interface Transient {}\n");
  const result = await extract({ ...input, compilerInputs: [[file.absPath, file.content]] });
  expect(result.code).toBe(1);
  expect(result.stdout).toBe("");
  expect(JSON.parse(result.stderr).error).toMatchObject({ code: "CAPTURE_CHANGED_DURING_ANALYSIS", coordinate: "sourceDigest" });
});

it("accepts retained compiler inputs without changing their source bytes", async () => {
  const input = request();
  const file = input.discovery.files[0]!;
  const result = await extract({ ...input, compilerInputs: [[file.absPath, file.content]] });
  expect(result.code).toBe(0);
  expect(JSON.parse(result.stdout).analysis.graph.nodes).toContainEqual(expect.objectContaining({ name: "Payment" }));
});

it("refuses a qualified request without retained compiler inputs", async () => {
  const input = request();
  const config = {
    ...createGlobSelectionConfig(input.config.repositoryRoot),
    selectionMode: "qualified-static-v1", analysisProfile: "public-monorepo-static-v1",
  };
  const result = await extract({ ...input, config });
  expect(result.code).toBe(1);
  expect(result.stdout).toBe("");
  expect(JSON.parse(result.stderr).error.message).toContain("SOURCE_SNAPSHOT_REQUIRED");
  expect(existsSync(join(config.repositoryRoot, ".semctx"))).toBe(false);
});

it("refuses source bytes inconsistent with the retained compiler inputs", async () => {
  const input = request();
  const result = await extract({ ...input, compilerInputs: [[input.discovery.files[0]!.absPath, "export interface Other {}"]] });
  expect(result.code).toBe(1);
  expect(result.stdout).toBe("");
  expect(JSON.parse(result.stderr).error.message).toContain("SOURCE_SNAPSHOT_MISMATCH");
});

it.each([
  ["schema", (input: ReturnType<typeof request>) => ({ ...input, schemaVersion: 2 })],
  ["source path", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, files: [{ ...input.discovery.files[0]!, relPath: "../outside.ts" }] } })],
  ["duplicate source", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, files: [...input.discovery.files, ...input.discovery.files] } })],
  ["duplicate retained input", (input: ReturnType<typeof request>) => ({ ...input, compilerInputs: [[input.discovery.files[0]!.absPath, "first"], [input.discovery.files[0]!.absPath, "second"]] })],
  ["external retained input", (input: ReturnType<typeof request>) => ({ ...input, compilerInputs: [[join(input.config.repositoryRoot, "../outside.ts"), "source"]] })],
  ["missing candidate", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, candidates: [] } })],
  ["duplicate candidate", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, candidates: [...input.discovery.candidates, ...input.discovery.candidates] } })],
  ["excluded source", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, candidates: [{ ...input.discovery.candidates[0]!, selectionDecision: "excluded" }] } })],
  ["unavailable selected source", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, files: [] } })],
  ["source language", (input: ReturnType<typeof request>) => ({ ...input, discovery: { ...input.discovery, candidates: [{ ...input.discovery.candidates[0]!, language: "python" }] } })],
])("refuses invalid %s without emitting analysis", async (_name, invalid) => {
  const input = request();
  const result = await extract(invalid(input));
  expect(result.code).toBe(1);
  expect(result.stdout).toBe("");
  expect(JSON.parse(result.stderr).error.code).toBe("INVALID_TASK_INPUT");
  expect(existsSync(join(input.config.repositoryRoot, ".semctx"))).toBe(false);
});

it("keeps excluded and failed discovery candidates without requiring their source bytes", async () => {
  const input = request();
  input.discovery.candidates.push(
    { relPath: "excluded.ts", language: "typescript", selectionDecision: "excluded", analysisOutcome: "not_applicable", reason: "EXCLUDE_MATCH" },
    { relPath: "unreadable.ts", language: "typescript", selectionDecision: "selected", analysisOutcome: "failed", reason: "READ_FAILED" },
  );
  const result = await extract(input);
  expect(result).toMatchObject({ code: 0 });
  expect(JSON.parse(result.stdout).discoveryLedger).toContainEqual(expect.objectContaining({ candidateIdentity: "typescript:unreadable.ts", analysisOutcome: "failed" }));
});

it("extracts Rust sources through the packaged Rust analyzer", async () => {
  const input = request();
  const root = input.config.repositoryRoot;
  writeFileSync(join(root, "Cargo.toml"), '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2021"\n');
  mkdirSync(join(root, "src"), { recursive: true });
  writeFileSync(join(root, "src", "lib.rs"), "pub fn value() {}\n");
  const config = { ...createGlobSelectionConfig(root), include: ["**/*.rs"], exclude: [], languages: { rust: "on" as const } };
  const result = await extract({ ...input, config, discovery: discoverRepository(config) });
  expect(result.code).toBe(0);
  expect(result.stderr).toBe("");
  const parsed = JSON.parse(result.stdout) as { analysis: { graph: { nodes: { name: string; filePath?: string }[] } } };
  expect(parsed.analysis.graph.nodes).toContainEqual(expect.objectContaining({ name: "value", filePath: "src/lib.rs" }));
});
