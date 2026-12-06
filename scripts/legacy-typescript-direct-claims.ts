import ts from "typescript";
import { compareIds, decisionId, documentId, edgeId, evidenceId, moduleId, slugify, symbolId } from "../packages/core/src/ids";
import type { Claim, EvidenceRecord, RepositoryGraph, RepositoryNode } from "../packages/core/src/index";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { buildClaims } from "../packages/context-engine/src/claim-builder";
import { GraphIndex } from "../packages/context-engine/src/graph-index";
import { extractDoc } from "../packages/ts-analyzer/src/docs";
import { parseMarkers } from "../packages/ts-analyzer/src/markers";
import type { DiscoveredFile } from "../packages/ts-analyzer/src/discovery";

interface TypeScriptText {
  relPath: string;
  content: string;
}

const normativeKinds = new Set(["contract", "invariant", "capability", "risk", "decision"]);
const flatTestPath = /^test\/[A-Za-z0-9-]+[.]ts$/u;
const equal = (left: unknown, right: unknown) => serializeControlReport(left) === serializeControlReport(right);

type DirectTypeClaimVerdict = "claimless" | "direct-types" | "refused";

type RetainedSource = TypeScriptText & { absPath: string };

export function verifyClosedClaimlessTypeScript(
  retained: readonly RetainedSource[],
  discovered: readonly DiscoveredFile[],
  graph: RepositoryGraph,
  claims: readonly Claim[],
): "claimless" | "refused" {
  if (retained.length === 0 || retained.length !== discovered.length || claims.length !== 0 ||
      graph.nodes.some(node => normativeKinds.has(node.kind) || node.kind === "test")) return "refused";
  const expected = new Map(retained.map(file => [file.relPath, file]));
  if (expected.size !== retained.length) return "refused";

  const seen = new Set<string>();
  for (const file of discovered) {
    const source = expected.get(file.relPath);
    if (source === undefined || seen.has(file.relPath) || file.language !== undefined ||
        source.absPath !== file.absPath || source.content !== file.content) return "refused";
    seen.add(file.relPath);
    if (file.relPath === "README.md") {
      const doc = extractDoc(file.relPath, source.content);
      if (file.role !== "document" || doc.type !== "doc" || doc.decision !== undefined ||
          doc.boundedContext !== undefined || doc.status !== undefined || doc.deprecated ||
          doc.capabilities.length || doc.invariants.length || doc.contradicts.length) return "refused";
      continue;
    }
    if (file.role !== "source" || !file.relPath.endsWith(".ts") || /[.](?:d|test|spec)[.]ts$/u.test(file.relPath) ||
        file.relPath.startsWith("migrations") ||
        file.relPath.split("/").some(part => ["test", "tests", "__tests__", "migration", "migrations"].includes(part))) return "refused";
    const parsed = ts.createSourceFile(file.relPath, source.content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
    const diagnostics = (parsed as ts.SourceFile & { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics;
    if (diagnostics === undefined || diagnostics.length > 0 || parsed.statements.some(statement => {
      if (ts.isExportDeclaration(statement) || ts.isExportAssignment(statement) || ts.isModuleDeclaration(statement)) return true;
      if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier) &&
          ["vitest", "bun:test", "node:test"].includes(statement.moduleSpecifier.text)) return true;
      return (ts.isTypeAliasDeclaration(statement) || ts.isInterfaceDeclaration(statement)) &&
        ts.getModifiers(statement)?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword);
    })) return "refused";
    const hasMarker = (node: ts.Node): boolean =>
      (ts.getLeadingCommentRanges(source.content, node.getFullStart()) ?? []).some(range => {
        const comment = source.content.slice(range.pos, range.end);
        return comment.startsWith("/**") && parseMarkers(comment).length > 0;
      }) || ts.forEachChild(node, child => hasMarker(child) ? true : undefined) === true;
    if (hasMarker(parsed)) return "refused";
  }

  if (seen.size === Number(seen.has("README.md"))) return "refused";
  const bound = new Set<string>();
  for (const node of graph.nodes) {
    if (node.kind !== "module" && node.kind !== "document") continue;
    const path = node.filePath;
    if (path === undefined || !seen.has(path) || bound.has(path) ||
        (path === "README.md" ? node.kind !== "document" || node.id !== documentId(path)
          : node.kind !== "module" || node.id !== moduleId(path))) return "refused";
    bound.add(path);
  }
  return bound.size === seen.size && buildClaims(new GraphIndex(graph)).length === 0 ? "claimless" : "refused";
}

export function verifyRetainedDirectTypeClaims(
  retained: readonly TypeScriptText[],
  discovered: readonly (TypeScriptText & { role: string })[],
  graph: RepositoryGraph,
  evidence: readonly EvidenceRecord[],
  claims: readonly Claim[],
  options?: { includeRetainedTests: boolean },
): DirectTypeClaimVerdict {
  const claimless = (): DirectTypeClaimVerdict => claims.length === 0 && buildClaims(new GraphIndex(graph)).length === 0
    ? "claimless" : "refused";
  const retainedText = new Map(retained.map(file => [file.relPath, file.content]));
  let closed = retainedText.size === retained.length && !graph.nodes.some(node => normativeKinds.has(node.kind));
  const includeRetainedTests = options?.includeRetainedTests === true;
  const testPaths = new Set(includeRetainedTests ? [...retainedText.keys()].filter(path => flatTestPath.test(path)) : []);
  let hasDirectType = false;
  const expectedSubjects = new Map<string, RepositoryNode>();
  const seen = new Set<string>();
  for (const file of discovered) {
    if (/\.(?:tsx|mts|cts|[cm]?jsx?)$/.test(file.relPath)) closed = false;
    if (!file.relPath.endsWith(".ts")) continue;
    const content = retainedText.get(file.relPath);
    const test = testPaths.has(file.relPath);
    if (file.role !== (test ? "test" : "source") || file.relPath.endsWith(".d.ts") ||
        seen.has(file.relPath) || content === undefined) {
      closed = false;
      continue;
    }
    if (content !== file.content) closed = false;
    seen.add(file.relPath);
    const source = ts.createSourceFile(file.relPath, content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
    const diagnostics = (source as ts.SourceFile & { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics;
    if (diagnostics === undefined || diagnostics.length > 0) closed = false;
    if (test) {
      if (source.statements.some(statement => ts.isExportDeclaration(statement) || ts.isExportAssignment(statement) ||
        (ts.canHaveModifiers(statement) && ts.getModifiers(statement)?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword)))) {
        closed = false;
      }
      continue;
    }
    const lineOf = (position: number) => source.getLineAndCharacterOfPosition(position).line + 1;
    for (const statement of source.statements) {
      if (!ts.isTypeAliasDeclaration(statement) || !statement.modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword)) continue;
      hasDirectType = true;
      const name = statement.name.text;
      if (statement.modifiers.length !== 1 || !/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(name)) return "refused";
      const id = symbolId("type", file.relPath, name);
      if (expectedSubjects.has(id)) return "refused";
      const ref = { filePath: file.relPath, startLine: lineOf(statement.getStart(source)), endLine: lineOf(statement.getEnd()), sourceKind: "code" as const };
      expectedSubjects.set(id, { id, kind: "type", name, filePath: file.relPath, exported: true, evidence: [ref], tags: [], metadata: { exported: true } });
    }
  }
  if (!hasDirectType) return claimless();
  if (!closed || seen.size !== retainedText.size) return "refused";
  if (includeRetainedTests && (
    (testPaths.size > 0 && graph.edges.some(edge => edge.kind === "covers")) ||
    graph.nodes.some(node => node.filePath !== undefined && flatTestPath.test(node.filePath) &&
      (!seen.has(node.filePath) || node.exported === true))
  )) return "refused";
  const actualTypes = graph.nodes.filter(node => (node.kind === "type" || node.kind === "interface") && node.exported === true);
  if (actualTypes.length !== expectedSubjects.size || new Set(actualTypes.map(node => node.id)).size !== actualTypes.length) return "refused";
  const byEvidence = new Map(evidence.map(row => [row.id, row]));
  if (byEvidence.size !== evidence.length) return "refused";
  for (const node of actualTypes) {
    const expected = expectedSubjects.get(node.id);
    if (expected === undefined || !equal(node, expected)) return "refused";
    const ref = expected.evidence[0]!;
    const id = evidenceId(ref.sourceKind, ref.filePath, ref.startLine, ref.endLine);
    if (!equal(byEvidence.get(id) ?? null, { id, ...ref })) return "refused";
  }
  return equal(buildClaims(new GraphIndex({ nodes: actualTypes, edges: [] })), claims) ? "direct-types" : "refused";
}


export function verifyRetainedDirectTypeAndRootAdrClaims(
  retained: readonly TypeScriptText[],
  fixtureReads: Readonly<Record<string, string>>,
  discovered: readonly DiscoveredFile[],
  graph: RepositoryGraph,
  evidence: readonly EvidenceRecord[],
  claims: readonly Claim[],
): "direct-types-and-root-adr" | "refused" {
  const documents = discovered.filter(file => file.role === "document");
  const [file] = documents;
  if (documents.length !== 1 || file?.relPath !== "README.md") return "refused";
  const content = fixtureReads[file.absPath];
  if (content !== file.content) return "refused";
  const doc = extractDoc(file.relPath, content);
  if (doc.type !== "adr" || doc.decision === undefined || doc.decision.trim() === "" ||
      doc.boundedContext !== undefined || doc.status !== undefined || doc.deprecated ||
      doc.capabilities.length || doc.invariants.length || doc.contradicts.length) return "refused";

  const repositories = graph.nodes.filter(node => node.kind === "repository");
  const [repository] = repositories;
  if (repositories.length !== 1 || repository === undefined) return "refused";
  const document = documentId(doc.relPath);
  const decision = decisionId(slugify(doc.relPath));
  const ref = { filePath: doc.relPath, startLine: 1, sourceKind: "document" as const };
  const expectedDecision: RepositoryNode = {
    id: decision, kind: "decision", name: doc.title, filePath: doc.relPath, evidence: [ref], tags: [],
    metadata: { statement: doc.decision },
  };
  const expectedDocument: RepositoryNode = {
    id: document, kind: "document", name: doc.title, filePath: doc.relPath, evidence: [ref], tags: [],
    metadata: { type: doc.type, deprecated: false },
  };
  const expectedEdges = [
    { id: edgeId("belongs_to", document, repository.id), kind: "belongs_to", from: document, to: repository.id, evidence: [ref], metadata: {} },
    { id: edgeId("decides", document, decision), kind: "decides", from: document, to: decision, evidence: [ref], metadata: {} },
  ];
  const byId = (left: { id: string }, right: { id: string }) => compareIds(left.id, right.id);
  const subjects = new Set([document, decision]);
  const actualNodes = graph.nodes.filter(node => subjects.has(node.id));
  const actualEdges = graph.edges.filter(edge => subjects.has(edge.from) || subjects.has(edge.to));
  const actualEvidence = evidence.filter(row => row.filePath === doc.relPath);
  if (!equal(actualNodes.sort(byId), [expectedDocument, expectedDecision].sort(byId)) ||
      !equal(actualEdges.sort(byId), expectedEdges.sort(byId)) ||
      !equal(actualEvidence, [{ id: evidenceId(ref.sourceKind, ref.filePath, ref.startLine), ...ref }])) return "refused";

  const decisionClaims = claims.filter(claim => claim.kind === "decision");
  if (!equal(decisionClaims, buildClaims(new GraphIndex({ nodes: [expectedDecision], edges: [] })))) return "refused";
  const remainingGraph = {
    nodes: graph.nodes.filter(node => node.id !== decision),
    edges: graph.edges.filter(edge => edge.from !== decision && edge.to !== decision),
  };
  return verifyRetainedDirectTypeClaims(
    retained, discovered, remainingGraph, evidence, claims.filter(claim => claim.kind !== "decision"),
  ) === "direct-types" ? "direct-types-and-root-adr" : "refused";
}
