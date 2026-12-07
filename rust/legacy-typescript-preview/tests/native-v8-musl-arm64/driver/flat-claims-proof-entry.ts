import ts from "typescript";
import { serializeControlReport } from "../../../../../packages/control-model/src/canonical";
import { buildClaims } from "../../../../../packages/context-engine/src/claim-builder";
import { GraphIndex } from "../../../../../packages/context-engine/src/graph-index";
import { extractDoc } from "../../../../../packages/ts-analyzer/src/docs";
import { parseMarkers } from "../../../../../packages/ts-analyzer/src/markers";
import type { DiscoveredFile } from "../../../../../packages/ts-analyzer/src/discovery";
import {
  verifyClosedClaimlessTypeScript,
  verifyRetainedDirectTypeClaims,
} from "../../../../../scripts/legacy-typescript-direct-claims";

type Clause = Parameters<typeof verifyRetainedDirectTypeClaims>;
type Source = Parameters<typeof verifyClosedClaimlessTypeScript>[0][number];
type Capture = {
  root: string;
  bareObservationWitness: boolean;
  repositoryInventory: string[];
  retainedDependencyInventory: { files: string[]; dirs: string[] };
  files: Source[];
  fixtureReads: Record<string, string>;
};
type Dto = {
  claimVerdict: string;
  discovery: { files: DiscoveredFile[] };
  rows: { graph: Clause[2]; evidence: Clause[3]; claims: Clause[4] };
  references: { references: unknown[] };
  snapshot: { workspace: { diagnostics: unknown[] } };
};
type Verdict = "claimless" | "direct-types" | "refused";
const excludedSegments = new Set(["test", "tests", "__tests__", "migration", "migrations"]);
const directSource = (file: Source): boolean => {
  const tree = ts.createSourceFile(file.relPath, file.content, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TS);
  const unsupported = (node: ts.Node): boolean => {
    if (ts.isExportDeclaration(node) || ts.isExportAssignment(node) || ts.isModuleDeclaration(node) ||
        (ts.isInterfaceDeclaration(node) && node.modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword))) return true;
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) &&
        ["vitest", "bun:test", "node:test"].includes(node.moduleSpecifier.text)) return true;
    return (ts.getLeadingCommentRanges(tree.text, node.getFullStart()) ?? []).some(range => {
      const comment = tree.text.slice(range.pos, range.end);
      return comment.startsWith("/**") && parseMarkers(comment).length > 0;
    }) || ts.forEachChild(node, child => unsupported(child) ? true : undefined) === true;
  };
  return !unsupported(tree);
};

export function proveFlatClaims(capture: Capture, dto: Dto): Verdict {
  if (
    !capture.root.startsWith("/") || capture.root.endsWith("/") || capture.bareObservationWitness !== true ||
    capture.retainedDependencyInventory.files.length === 0 || !capture.retainedDependencyInventory.dirs.includes("node_modules") ||
    dto.references.references.length !== 0 || dto.snapshot.workspace.diagnostics.length !== 0 ||
    (dto.claimVerdict !== "claimless" && dto.claimVerdict !== "direct-types") || capture.files.length === 0
  ) return "refused";
  const inventory = new Set(capture.repositoryInventory);
  if (inventory.size !== capture.repositoryInventory.length) return "refused";
  for (const file of capture.files) {
    if (file.absPath !== capture.root + "/" + file.relPath || !inventory.delete(file.absPath) ||
        file.relPath.includes("\\") || !file.relPath.endsWith(".ts") || /[.](?:d|test|spec)[.]ts$/u.test(file.relPath) ||
        file.relPath.split("/").some(part => part === "" || part === "." || part === ".." || excludedSegments.has(part))) return "refused";
  }
  if ([...inventory].some(path => !path.startsWith(capture.root + "/") || path.endsWith(".ts"))) return "refused";
  const retained = new Map(capture.files.map(file => [file.relPath, file]));
  const readme = capture.root + "/README.md";
  if (inventory.has(readme)) {
    const content = capture.fixtureReads[readme];
    if (typeof content !== "string") return "refused";
    const doc = extractDoc("README.md", content);
    if (doc.type !== "doc" || doc.decision !== undefined || doc.boundedContext !== undefined ||
        doc.status !== undefined || doc.deprecated || doc.capabilities.length || doc.invariants.length || doc.contradicts.length) return "refused";
    retained.set("README.md", { relPath: "README.md", absPath: readme, content });
  }
  const unseen = new Map(retained);
  for (const file of dto.discovery.files) {
    const known = unseen.get(file.relPath);
    if (known === undefined || known.absPath !== file.absPath || known.content !== file.content ||
        file.language !== undefined || file.role !== (file.relPath === "README.md" ? "document" : "source")) return "refused";
    unseen.delete(file.relPath);
  }
  if (unseen.size !== 0) return "refused";
  const { graph, evidence, claims } = dto.rows;
  if (dto.claimVerdict === "claimless") {
    return verifyClosedClaimlessTypeScript([...retained.values()], dto.discovery.files, graph, claims);
  }
  return capture.files.every(directSource) &&
    verifyRetainedDirectTypeClaims(capture.files, dto.discovery.files, graph, evidence, claims) === "direct-types" &&
    serializeControlReport(buildClaims(new GraphIndex(graph))) === serializeControlReport(claims)
    ? "direct-types" : "refused";
}

const host = globalThis as unknown as { fixtureInput: Capture; analysis: string; flatDependencyClaimsProof: string };
let verdict: Verdict;
try {
  verdict = proveFlatClaims(host.fixtureInput, JSON.parse(host.analysis));
} catch {
  verdict = "refused";
}
host.flatDependencyClaimsProof = JSON.stringify({ verdict });
