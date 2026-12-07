import { dirname, isAbsolute, join, relative } from "node:path";
import { createHash } from "node:crypto";
import { verifyRetainedDirectTypeClaims } from "../../../../../scripts/legacy-typescript-direct-claims";
import ts from "typescript";
import type { DiscoveredFile } from "../../../../../packages/ts-analyzer/src/discovery";
import { resolveTypeScriptModule } from "../../../../../packages/ts-analyzer/src/ts-symbols";
import { testId } from "../../../../../packages/core/src/ids";

function relativeWithin(root: string, candidate: string): string | undefined {
  if (!isAbsolute(candidate)) return undefined;
  const path = relative(root, candidate).replaceAll("\\", "/");
  if (path === "" || isAbsolute(path) || path === ".." || path.startsWith("../")) return undefined;
  return path;
}

export function proveZeroCoverage(
  root: string, retained: ReadonlyMap<string, string>, discovered: readonly DiscoveredFile[],
  graph: {nodes: {kind: string; id: string}[]; edges: {kind: string}[]},
  claims: readonly {kind: string}[], repositoryInventory: readonly string[],
  configurations = new Map<string, string>(),
): string {
  const system = ts.sys;
  const inventory = new Set(repositoryInventory);
  if (inventory.size !== repositoryInventory.length) return "inventory";
  if (!isAbsolute(root)) return "inventory";
  const relativeInventory = [...inventory].map(path => relativeWithin(root, path));
  if (relativeInventory.some(path => path === undefined) ||
      new Set(relativeInventory).size !== relativeInventory.length) return "inventory";
  const script=/\.(?:[cm]?ts|tsx|[cm]?js|jsx)$/u;
  const scripts = relativeInventory.filter((path): path is string => path !== undefined && script.test(path));
  if (scripts.length !== retained.size || scripts.some(path => !retained.has(path))) return "inventory";
  const sources = [...retained.entries()].sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0);
  const discoveredSources = new Map<string, DiscoveredFile>();
  for (const file of discovered) {
    if (!/\.(?:[cm]?ts|tsx|[cm]?js|jsx)$/u.test(file.relPath)) continue;
    if (discoveredSources.has(file.relPath)) return "inventory";
    discoveredSources.set(file.relPath,file);
  }
  if (sources.length !== discoveredSources.size) return "inventory";
  const testPaths = new Set<string>();
  const tests = new Map<string, ts.SourceFile>();
  for (const [path, content] of sources) {
    if (!path.endsWith(".ts") || path.endsWith(".d.ts") || path.split("/").some(part => ["migrations", "migration"].includes(part))) return "unsupported-source";
    const file = discoveredSources.get(path);
    const test = /\.(?:test|spec)\.ts$/u.test(path) ||
      path.split("/").some(part => ["test","tests","__tests__"].includes(part)) ||
      /from\s+["'](?:vitest|bun:test|node:test)["']/u.test(content);
    if (!file || relativeWithin(root, file.absPath) !== path || file.content !== content || file.role !== (test ? "test" : "source")) return "inventory";
    if (!test) continue;
    const parsed = ts.createSourceFile(path,content,ts.ScriptTarget.ES2022,true,ts.ScriptKind.TS);
    const diagnostics = (parsed as ts.SourceFile & {parseDiagnostics?: readonly ts.Diagnostic[]}).parseDiagnostics;
    if (!diagnostics || diagnostics.length || parsed.statements.some(statement => ts.isImportEqualsDeclaration(statement) ||
        ts.isExportDeclaration(statement) || ts.isExportAssignment(statement) ||
        (ts.canHaveModifiers(statement) && ts.getModifiers(statement)?.some(modifier => modifier.kind===ts.SyntaxKind.ExportKeyword)))) return "unsupported-test";
    testPaths.add(path);
    tests.set(path, parsed);
  }

  const dirs = new Set<string>();
  for (const [path] of sources) {
    const absolute = join(root, path);
    const directory = dirname(absolute);
    if (dirs.has(directory)) continue;
    dirs.add(directory);
    const configPath = ts.findConfigFile(directory, p => system.fileExists(p));
    if (configPath === undefined) continue;
    const relativeConfig = relativeWithin(root, configPath);
    if (relativeConfig === undefined) return "configuration";
    if (configurations.has(relativeConfig)) continue;
    const content = system.readFile(configPath);
    if (content === undefined) return "configuration";
    const raw = ts.parseConfigFileTextToJson(configPath, content);
    if (raw.error) return "configuration";
    const config = ts.parseJsonConfigFileContent(raw.config, {...system, readDirectory: () => []},
      dirname(configPath), {}, configPath);
    if (config.errors.some(error => error.code !== 18003) ||
        config.options.paths !== undefined || config.options.baseUrl !== undefined) return "configuration";
    configurations.set(relativeConfig, createHash("sha256").update(content).digest("hex"));
  }
  for (const [path, parsed] of tests) {
    const absolute = join(root, path);
    for (const statement of parsed.statements) {
      if (!ts.isImportDeclaration(statement)) continue;
      if (!ts.isStringLiteral(statement.moduleSpecifier) || statement.attributes) return "unsupported-import";
      const clause=statement.importClause;
      if (!clause || clause.isTypeOnly || (!clause.name && clause.namedBindings && ts.isNamedImports(clause.namedBindings) &&
        clause.namedBindings.elements.every(member=>member.isTypeOnly))) continue;
      const name=statement.moduleSpecifier.text;
      const target=resolveTypeScriptModule(name,absolute,undefined,false);
      if (target === undefined) continue;
      const relativeTarget = relativeWithin(root, target);
      if (relativeTarget === undefined) return "unsupported-target";
      if (relativeTarget.startsWith("node_modules/")) continue;
      const body=retained.get(relativeTarget);
      if (body===undefined) return "unsupported-target";
      const targetFile=ts.createSourceFile(target,body,ts.ScriptTarget.ES2022,true,ts.ScriptKind.TS);
      const diagnostics=(targetFile as ts.SourceFile & {parseDiagnostics?: readonly ts.Diagnostic[]}).parseDiagnostics;
      if (!diagnostics || diagnostics.length || targetFile.statements.some(declaration=>!ts.isExportDeclaration(declaration))) return "retained-import-can-cover";
    }
  }
  const expected = [...testPaths].map(testId).sort();
  const actual = graph.nodes.filter(node=>node.kind==="test").map(node=>node.id).sort();
  if (JSON.stringify(expected)!==JSON.stringify(actual) ||
    graph.edges.some(edge=>edge.kind==="covers" || edge.kind==="tested_by") ||
    claims.some(claim=>claim.kind==="behavior")) return "observed-partition";
  return "zero-coverage";
}

type Source = Parameters<typeof verifyRetainedDirectTypeClaims>[0][number];
type Analysis = {
  discovery: {files: DiscoveredFile[]};
  rows: {
    graph: Parameters<typeof verifyRetainedDirectTypeClaims>[2];
    evidence: Parameters<typeof verifyRetainedDirectTypeClaims>[3];
    claims: Parameters<typeof verifyRetainedDirectTypeClaims>[4];
  };
};
type Capture = {
  root: string;
  bareObservationWitness: boolean;
  repositoryInventory: string[];
  files: Source[];
};
export function proveFlatTests(capture: Capture, analysis: Analysis, configurations = new Map<string, string>()): boolean {
  const sources = new Map(capture.files.map(({relPath, content}) => [relPath, content]));
  const { graph, evidence, claims } = analysis.rows;
  return capture.bareObservationWitness === true && sources.size === capture.files.length &&
    proveZeroCoverage(capture.root, sources, analysis.discovery.files, graph, claims, capture.repositoryInventory, configurations) === "zero-coverage" &&
    verifyRetainedDirectTypeClaims(capture.files, analysis.discovery.files, graph, evidence, claims, {includeRetainedTests:true}) === "direct-types";
}
const host = globalThis as unknown as {fixtureInput?: Capture; analysis?: string; flatTestCoverageProof: string};
if (host.fixtureInput && typeof host.analysis === "string") {
  const configurations = new Map<string, string>();
  let verdict: "direct-types-with-zero-test-coverage" | "refused";
  try {
    verdict = proveFlatTests(host.fixtureInput, JSON.parse(host.analysis), configurations) ? "direct-types-with-zero-test-coverage" : "refused";
  } catch {
    verdict = "refused";
  }
  host.flatTestCoverageProof = JSON.stringify({verdict, configurations: Object.fromEntries(configurations)});
}
