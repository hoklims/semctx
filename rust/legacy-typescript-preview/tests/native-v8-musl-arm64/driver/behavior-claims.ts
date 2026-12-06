import { posix as path } from "node:path";
import ts from "typescript";
import type { Claim, EvidenceRecord, EvidenceRef, RepositoryEdge, RepositoryGraph, RepositoryNode } from "../../../../../packages/core/src/index";
import { compareIds, edgeId, evidenceId, symbolId, testId } from "../../../../../packages/core/src/ids";
import { serializeControlReport } from "../../../../../packages/control-model/src/canonical";
import { buildClaims } from "../../../../../packages/context-engine/src/claim-builder";
import { GraphIndex } from "../../../../../packages/context-engine/src/graph-index";

type Source = { relPath: string; content: string; role: string };
const equal = (left: unknown, right: unknown) =>
  serializeControlReport(left) === serializeControlReport(right);
const byId = (left: { id: string }, right: { id: string }) => compareIds(left.id, right.id);
const ordinaryPath = /^[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*\.ts$/u;
const identifier = /^[A-Za-z_$][A-Za-z0-9_$]*$/u;

export function verifyLegacyNamedBehaviorPartition(
  retained: readonly Source[],
  discovered: readonly Source[],
  graph: RepositoryGraph,
  evidence: readonly EvidenceRecord[],
  claims: readonly Claim[],
  externalSpecifiers: ReadonlySet<string>,
): { claims: number; pairs: number } | undefined {
  const sources = new Map<string, { file: Source; parsed: ts.SourceFile }>();
  for (const file of retained) {
    if (!ordinaryPath.test(file.relPath) || file.relPath.endsWith(".d.ts") ||
      file.relPath.split("/").some(part => part === "." || part === "..") ||
      sources.has(file.relPath) || (file.role !== "source" && file.role !== "test")) return;
    const parsed = ts.createSourceFile(file.relPath, file.content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
    const diagnostics = (parsed as ts.SourceFile & { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics;
    if (diagnostics === undefined || diagnostics.length !== 0) return;
    sources.set(file.relPath, { file, parsed });
  }
  const seen = new Set<string>();
  for (const file of discovered) {
    if (!/\.(?:[cm]?ts|tsx|[cm]?js|jsx)$/u.test(file.relPath)) continue;
    const source = sources.get(file.relPath)?.file;
    if (!source || source.role !== file.role || source.content !== file.content || seen.has(file.relPath)) return;
    seen.add(file.relPath);
  }
  if (seen.size !== sources.size) return;
  const nodes = new Map<string, RepositoryNode>();
  const edges = new Map<string, RepositoryEdge>();
  const addEdge = (kind: "covers" | "tested_by", from: string, to: string, ref: EvidenceRef): boolean => {
    const id = edgeId(kind, from, to);
    if (edges.has(id)) return false;
    edges.set(id, { id, kind, from, to, evidence: [ref], metadata: {} });
    return true;
  };
  for (const { file, parsed } of sources.values()) {
    if (file.role !== "test") continue;
    const id = testId(file.relPath);
    nodes.set(id, { id, kind: "test", name: path.basename(file.relPath), filePath: file.relPath, evidence: [{ filePath: file.relPath, sourceKind: "test" }], tags: [], metadata: {} });
    for (const statement of parsed.statements) {
      if (ts.isImportEqualsDeclaration(statement)) return;
      if (!ts.isImportDeclaration(statement)) continue;
      if (!ts.isStringLiteral(statement.moduleSpecifier) || statement.attributes) return;
      const specifier = statement.moduleSpecifier.text;
      if (!/^\.\.?\//u.test(specifier)) {
        if (!externalSpecifiers.has(specifier)) return;
        continue;
      }
      if (!specifier.endsWith(".ts")) return;
      const targetPath = path.join(path.dirname(file.relPath), specifier);
      const target = sources.get(targetPath);
      if (!target || target.file.role !== "source") return;
      const clause = statement.importClause;
      if (!clause || clause.isTypeOnly) continue;
      if (clause.name || !clause.namedBindings || !ts.isNamedImports(clause.namedBindings)) return;
      for (const member of clause.namedBindings.elements) {
        if (member.isTypeOnly) continue;
        const name = member.name.text;
        if (!identifier.test(name) || member.propertyName) return;
        const candidates = target.parsed.statements.filter((decl): decl is ts.FunctionDeclaration | ts.ClassDeclaration =>
          (ts.isClassDeclaration(decl) || ts.isFunctionDeclaration(decl)) && decl.name?.text === name);
        if (candidates.length === 0 && target.parsed.statements.some(statement =>
          ts.isExportDeclaration(statement) && statement.moduleSpecifier && ts.isStringLiteral(statement.moduleSpecifier) &&
          /^\.\.?\//u.test(statement.moduleSpecifier.text) && statement.exportClause && ts.isNamedExports(statement.exportClause) &&
          statement.exportClause.elements.some(member => !member.propertyName && member.name.text === name))) continue;
        const [decl] = candidates;
        if (candidates.length !== 1 || !decl || decl.modifiers?.length !== 1 ||
          decl.modifiers[0]?.kind !== ts.SyntaxKind.ExportKeyword || (ts.isFunctionDeclaration(decl) && !decl.body)) return;
        const kind = ts.isFunctionDeclaration(decl) ? "function" : "class";
        const symbol = symbolId(kind, targetPath, name);
        const line = (source: ts.SourceFile, offset: number) => source.getLineAndCharacterOfPosition(offset).line + 1;
        const declaration: EvidenceRef = { filePath: targetPath, startLine: line(target.parsed, decl.getStart(target.parsed)), endLine: line(target.parsed, decl.getEnd()), sourceKind: "code" };
        nodes.set(symbol, { id: symbol, kind, name, filePath: targetPath, exported: true, evidence: [declaration], tags: [], metadata: { exported: true } });
        const imported: EvidenceRef = { filePath: file.relPath, startLine: line(parsed, statement.getStart(parsed)), sourceKind: "test" };
        if (!addEdge("covers", id, symbol, imported) || !addEdge("tested_by", symbol, id, imported)) return;
      }
    }
  }
  const expectedEdges = [...edges.values()].sort(byId);
  const observedEdges = graph.edges.filter(edge => edge.kind === "covers" || edge.kind === "tested_by").sort(byId);
  if (!equal(observedEdges, expectedEdges)) return;
  const actualNodes = graph.nodes.filter(node => node.kind === "test" || nodes.has(node.id)).sort(byId);
  if (!equal(actualNodes, [...nodes.values()].sort(byId))) return;
  const byEvidence = new Map(evidence.map(row => [row.id, row]));
  if (byEvidence.size !== evidence.length) return;
  for (const { evidence: refs } of [...nodes.values(), ...expectedEdges]) {
    for (const ref of refs) {
      const id = evidenceId(ref.sourceKind, ref.filePath, ref.startLine, ref.endLine);
      if (!equal(byEvidence.get(id) ?? null, { id, ...ref })) return;
    }
  }
  const expectedClaims = buildClaims(new GraphIndex({ nodes: [...nodes.values()], edges: expectedEdges })).sort(byId);
  return equal(claims.filter(claim => claim.kind === "behavior"), expectedClaims)
    ? { claims: expectedClaims.length, pairs: expectedEdges.length / 2 } : undefined;
}
