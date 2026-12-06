import { posix as path } from "node:path";
import ts from "typescript";
import type { Claim, EvidenceRecord, RepositoryGraph, RepositoryNode } from "../../../../../packages/core/src/index";
import { evidenceId, symbolId } from "../../../../../packages/core/src/ids";
import { serializeControlReport } from "../../../../../packages/control-model/src/canonical";
import { buildClaims } from "../../../../../packages/context-engine/src/claim-builder";
import { GraphIndex } from "../../../../../packages/context-engine/src/graph-index";

type Source = { relPath: string; content: string; role: string };
type Module = {
  direct: Map<string, "type" | "interface" | "value">;
  forwarded: Map<string, { target: string; typeOnly: boolean }>;
};

const isName = (name: string) => /^[A-Za-z_$][A-Za-z0-9_$]*$/u.test(name);
const equal = (left: unknown, right: unknown) =>
  serializeControlReport(left) === serializeControlReport(right);
const plainTs = (name: string) => name.endsWith(".ts") && !name.endsWith(".d.ts");
const otherCompilerSource = /\.(?:[cm]?ts|tsx|[cm]?js|jsx)$/u;

function exported(statement: ts.Statement): boolean {
  return ts.canHaveModifiers(statement) &&
    ts.getModifiers(statement)?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword) === true;
}

function resolveOrigin(modules: ReadonlyMap<string, Module>, start: string, name: string) {
  const seen = new Set<string>();
  let file = start;
  let mustBeType = false;
  while (!seen.has(file)) {
    seen.add(file);
    const module = modules.get(file);
    if (!module) return;
    const direct = module.direct.get(name);
    if (direct !== undefined) return mustBeType && direct === "value" ? undefined : direct;
    const forward = module.forwarded.get(name);
    if (!forward) return;
    file = forward.target;
    mustBeType ||= forward.typeOnly;
  }
}

export function verifyExportedContractPartition(
  retained: readonly Source[],
  discovered: readonly Source[],
  graph: RepositoryGraph,
  evidence: readonly EvidenceRecord[],
  claims: readonly Claim[],
): number | undefined {
  const sources = new Map(retained.map(file => [file.relPath, file]));
  if (sources.size !== retained.length) return;
  const seen = new Set<string>();
  const modules = new Map<string, Module>();
  const expected = new Map<string, RepositoryNode>();
  for (const file of discovered) {
    if (!plainTs(file.relPath)) {
      if (otherCompilerSource.test(file.relPath)) return;
      continue;
    }
    const original = sources.get(file.relPath);
    if (!original || original.role !== file.role || original.content !== file.content ||
      (file.role !== "source" && file.role !== "test") || seen.has(file.relPath)) return;
    seen.add(file.relPath);
    const parsed = ts.createSourceFile(file.relPath, file.content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
    const diagnostics = (parsed as ts.SourceFile & { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics;
    if (diagnostics === undefined || diagnostics.length !== 0) return;
    const direct: Module["direct"] = new Map();
    const forwarded: Module["forwarded"] = new Map();
    modules.set(file.relPath, { direct, forwarded });
    for (const statement of parsed.statements) {
      if (file.role === "test" && (exported(statement) || ts.isExportDeclaration(statement) || ts.isExportAssignment(statement))) return;
      if (ts.isExportDeclaration(statement)) {
        const { moduleSpecifier, exportClause } = statement;
        if (!moduleSpecifier || !ts.isStringLiteral(moduleSpecifier) ||
          !/^\.\.?\//u.test(moduleSpecifier.text) || !plainTs(moduleSpecifier.text) ||
          !exportClause || !ts.isNamedExports(exportClause) || statement.attributes) return;
        const target = path.normalize(path.join(path.dirname(file.relPath), moduleSpecifier.text));
        for (const member of exportClause.elements) {
          const name = member.name.text;
          if (!isName(name) || member.propertyName || forwarded.has(name) || direct.has(name)) return;
          forwarded.set(name, { target, typeOnly: statement.isTypeOnly || member.isTypeOnly });
        }
        continue;
      }
      if (ts.isModuleDeclaration(statement) || ts.isImportEqualsDeclaration(statement)) return;
      if (!exported(statement)) continue;
      if (ts.isTypeAliasDeclaration(statement) || ts.isInterfaceDeclaration(statement)) {
        const name = statement.name.text;
        if (!isName(name) || statement.modifiers?.length !== 1 || direct.has(name) || forwarded.has(name)) return;
        const kind = ts.isTypeAliasDeclaration(statement) ? "type" : "interface";
        const id = symbolId(kind, file.relPath, name);
        const line = (offset: number) => parsed.getLineAndCharacterOfPosition(offset).line + 1;
        const ref = { filePath: file.relPath, startLine: line(statement.getStart(parsed)), endLine: line(statement.getEnd()), sourceKind: "code" as const };
        direct.set(name, kind);
        expected.set(id, { id, kind, name, filePath: file.relPath, exported: true, evidence: [ref], tags: [], metadata: { exported: true } });
        continue;
      }
      const names = ts.isVariableStatement(statement) ? statement.declarationList.declarations.map(row => row.name)
        : ts.isFunctionDeclaration(statement) || ts.isClassDeclaration(statement) || ts.isEnumDeclaration(statement) ? [statement.name] : [];
      for (const name of names) {
        if (!name || !ts.isIdentifier(name) || direct.has(name.text) || forwarded.has(name.text)) return;
        direct.set(name.text, "value");
      }
    }
  }
  if (seen.size !== sources.size || !expected.size ||
    graph.nodes.some(node => node.kind === "contract")) return;
  for (const [file, module] of modules) {
    for (const name of module.forwarded.keys()) if (resolveOrigin(modules, file, name) === undefined) return;
  }
  const actual = graph.nodes.filter(node => (node.kind === "type" || node.kind === "interface") && node.exported === true);
  if (actual.length !== expected.size || new Set(actual.map(node => node.id)).size !== actual.length) return;
  const byEvidence = new Map(evidence.map(row => [row.id, row]));
  if (byEvidence.size !== evidence.length) return;
  for (const node of actual) {
    const source = expected.get(node.id);
    if (!source || !equal(node, source)) return;
    const ref = source.evidence[0]!;
    const id = evidenceId(ref.sourceKind, ref.filePath, ref.startLine, ref.endLine);
    if (!equal(byEvidence.get(id) ?? null, { id, ...ref })) return;
  }
  const expectedClaims = buildClaims(new GraphIndex({ nodes: [...expected.values()], edges: [] }));
  return equal(claims.filter(row => row.kind === "contract"), expectedClaims) ? expectedClaims.length : undefined;
}
