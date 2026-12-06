import ts from "typescript";
import { serializeControlReport } from "../../../../../packages/control-model/src/canonical";
import { verifyRetainedDirectTypeClaims } from "../../../../../scripts/legacy-typescript-direct-claims";
import { buildClaims } from "../../../../../packages/context-engine/src/claim-builder";
import { GraphIndex } from "../../../../../packages/context-engine/src/graph-index";
import { extractDoc } from "../../../../../packages/ts-analyzer/src/docs";
import { parseMarkers } from "../../../../../packages/ts-analyzer/src/markers";

type Inputs = Parameters<typeof verifyRetainedDirectTypeClaims>;
type Capture = {
  files: Inputs[0];
  fixtureReads: Record<string, string>;
  retainedDependencyInventory: { files: string[]; dirs: string[] };
};
type Dto = {
  claimVerdict: string;
  discovery: { files: (Inputs[1][number] & { absPath: string })[] };
  rows: { graph: Inputs[2]; evidence: Inputs[3]; claims: Inputs[4] };
};

export function proveClosedDirectTypes(capture: Capture, dto: Dto): "direct-types" | "refused" {
  if (dto.claimVerdict !== "direct-types" || capture.retainedDependencyInventory.files.length ||
      capture.retainedDependencyInventory.dirs.length) return "refused";
  for (const file of dto.discovery.files) {
    if (file.role === "source") continue;
    if (file.role !== "document" || file.relPath !== "README.md" ||
        file.content !== capture.fixtureReads[file.absPath]) return "refused";
    const doc = extractDoc(file.relPath, file.content);
    if (doc.type !== "doc" || doc.decision !== undefined || doc.boundedContext !== undefined ||
        doc.status !== undefined || doc.deprecated || doc.capabilities.length ||
        doc.invariants.length || doc.contradicts.length) return "refused";
  }
  for (const file of capture.files) {
    const source = ts.createSourceFile(file.relPath, file.content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
    const unsupported = (node: ts.Node): boolean => {
      if (ts.isExportDeclaration(node) || ts.isExportAssignment(node) || ts.isModuleDeclaration(node) ||
          ts.isInterfaceDeclaration(node) && node.modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword)) return true;
      return (ts.getLeadingCommentRanges(source.text, node.getFullStart()) ?? []).some(range => {
        const comment = source.text.slice(range.pos, range.end);
        return comment.startsWith("/**") && parseMarkers(comment).length > 0;
      }) || ts.forEachChild(node, child => unsupported(child) ? true : undefined) === true;
    };
    if (unsupported(source)) return "refused";
  }
  const { graph, evidence, claims } = dto.rows;
  return verifyRetainedDirectTypeClaims(capture.files, dto.discovery.files, graph, evidence, claims) === "direct-types"
    && serializeControlReport(buildClaims(new GraphIndex(graph))) === serializeControlReport(claims) ? "direct-types" : "refused";
}

const host = globalThis as unknown as { fixtureInput: Capture; analysis: string; legacyClosedDirectTypesProof: string };
let verdict: "direct-types" | "refused";
try {
  verdict = proveClosedDirectTypes(host.fixtureInput, JSON.parse(host.analysis));
} catch {
  verdict = "refused";
}
host.legacyClosedDirectTypesProof = JSON.stringify({ verdict });
