import ts from "typescript";
import { evidenceId, symbolId } from "../packages/core/src/ids";
import type { Claim, EvidenceRecord, RepositoryGraph, RepositoryNode } from "../packages/core/src/index";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { buildClaims } from "../packages/context-engine/src/claim-builder";
import { GraphIndex } from "../packages/context-engine/src/graph-index";

interface TypeScriptText {
  relPath: string;
  content: string;
}

const normativeKinds = new Set(["contract", "invariant", "capability", "risk", "decision"]);
const equal = (left: unknown, right: unknown) => serializeControlReport(left) === serializeControlReport(right);

type DirectTypeClaimVerdict = "claimless" | "direct-types" | "refused";

export function verifyRetainedDirectTypeClaims(
  retained: readonly TypeScriptText[],
  discovered: readonly (TypeScriptText & { role: string })[],
  graph: RepositoryGraph,
  evidence: readonly EvidenceRecord[],
  claims: readonly Claim[],
): DirectTypeClaimVerdict {
  const claimless = (): DirectTypeClaimVerdict => claims.length === 0 && buildClaims(new GraphIndex(graph)).length === 0
    ? "claimless" : "refused";
  const retainedText = new Map(retained.map(file => [file.relPath, file.content]));
  let closed = retainedText.size === retained.length && !graph.nodes.some(node => normativeKinds.has(node.kind));
  let hasDirectType = false;
  const expectedSubjects = new Map<string, RepositoryNode>();
  const seen = new Set<string>();
  for (const file of discovered) {
    if (/\.(?:tsx|mts|cts|[cm]?jsx?)$/.test(file.relPath)) closed = false;
    if (!file.relPath.endsWith(".ts")) continue;
    const content = retainedText.get(file.relPath);
    if (file.role !== "source" || file.relPath.endsWith(".d.ts") || seen.has(file.relPath) || content === undefined) {
      closed = false;
      continue;
    }
    if (content !== file.content) closed = false;
    seen.add(file.relPath);
    const source = ts.createSourceFile(file.relPath, content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
    const diagnostics = (source as ts.SourceFile & { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics;
    if (diagnostics === undefined || diagnostics.length > 0) closed = false;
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
