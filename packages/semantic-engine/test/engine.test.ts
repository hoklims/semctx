import { describe, it, expect } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { RepositoryGraph, VerifyReport, VerifyReportFinding, SemanticPolicyConfig } from "@semantic-context/core";
import type { SemanticModel, ChangeContract } from "@semantic-context/semantic-model";
import {
  resolveRepositoryLinks,
  findDanglingReferences,
  sliceSemanticModel,
  newChangeContract,
  applyChangePatch,
  sameChangeContractContent,
  verifyChangeContract,
  buildHandoffCapsule,
  computeGitignore,
  DEFAULT_SEMANTIC_POLICY,
  activeChangePath,
  formatSemanticFiles,
  loadActiveChange,
  semanticDir,
  type RepositoryFacts,
} from "../src/index";

const POLICY: SemanticPolicyConfig = DEFAULT_SEMANTIC_POLICY;

/** A small graph: sym:danger is constrained_by inv:x; both live in x.ts. */
function facts(): RepositoryFacts {
  const graph: RepositoryGraph = {
    nodes: [
      { id: "sym:function:x.ts:danger:5", kind: "function", name: "danger", filePath: "x.ts", exported: true, evidence: [{ filePath: "x.ts", startLine: 5, endLine: 10, sourceKind: "code" }], tags: [], metadata: {} },
      { id: "inv:x", kind: "invariant", name: "x", evidence: [], tags: [], metadata: {} },
      { id: "test:test/x.test.ts", kind: "test", name: "x.test.ts", filePath: "test/x.test.ts", evidence: [], tags: [], metadata: {} },
    ],
    edges: [{ id: "e1", kind: "constrained_by", from: "sym:function:x.ts:danger:5", to: "inv:x", evidence: [], metadata: {} }],
  };
  return { graph, claims: [], evidence: [] };
}

function report(verdict: VerifyReport["verdict"], findings: VerifyReportFinding[] = [], changedSymbols: VerifyReport["changedSymbols"] = []): VerifyReport {
  return {
    schemaVersion: 1,
    verdict,
    base: null,
    head: "HEAD",
    mergeBase: null,
    range: null,
    changedFiles: [],
    changedSymbols,
    impactedContracts: [],
    impactedInvariants: [],
    recommendedTests: [],
    contradictions: [],
    unknowns: [],
    findings,
    summary: { blockCount: findings.filter((f) => f.severity === "block").length, warnCount: findings.filter((f) => f.severity === "warn").length },
  };
}

function model(overrides: { invTags?: string[]; evidenceStatus?: "declared" | "tested"; withUnknown?: boolean; changeLinks?: string[] } = {}): SemanticModel {
  const nodes: SemanticModel["nodes"] = [
    { id: "goal.g", kind: "goal", statement: "G", status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [] },
    { id: "invariant.idem", kind: "invariant", statement: "idempotent", status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [{ kind: "invariant", ref: "inv:x" }], relations: [{ kind: "serves", to: "goal.g" }], tags: overrides.invTags ?? [] },
    { id: "proof.p", kind: "evidence", statement: "the test", status: overrides.evidenceStatus ?? "declared", provenance: "author", sourceRefs: [], repositoryLinks: [{ kind: "test", ref: "test:test/x.test.ts" }], relations: [], tags: [] },
  ];
  if (overrides.withUnknown === true) nodes.push({ id: "unknown.race", kind: "unknown", statement: "a race", status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [] });
  const change: ChangeContract = {
    id: "change.c",
    statement: "make it retry-safe",
    lifecycle: "active",
    provenance: "agent",
    sourceRefs: [],
    serves: ["goal.g"],
    preserves: ["invariant.idem"],
    requiresEvidence: ["proof.p"],
    openUnknowns: overrides.withUnknown === true ? ["unknown.race"] : [],
    repositoryLinks: (overrides.changeLinks ?? ["sym:function:x.ts:danger:5"]).map((ref) => ({ kind: ref.startsWith("sym:") ? "symbol" : "file", ref })),
    tags: [],
  };
  return { nodes, changes: [change] };
}

describe("link resolution & stale detection", () => {
  it("resolves valid links and flags a stale one", () => {
    const m = model({ changeLinks: ["sym:gone:0"] });
    const report2 = resolveRepositoryLinks(m, facts());
    expect(report2.staleLinks.map((s) => s.ownerId)).toContain("change.c");
    expect(report2.staleLinks[0]?.link.ref).toBe("sym:gone:0");
  });

  it("finds a dangling internal reference", () => {
    const m = model();
    m.changes[0]!.preserves.push("invariant.does-not-exist");
    const dangling = findDanglingReferences(m);
    expect(dangling.some((d) => d.ref === "invariant.does-not-exist" && d.field === "preserves")).toBe(true);
  });
});

describe("semantic slice — bounded & deterministic", () => {
  it("seeds from a change id and includes its intentions, invariants, evidence and unknowns", () => {
    const slice = sliceSemanticModel(model({ withUnknown: true }), { changeId: "change.c" });
    expect(slice.intentions.map((n) => n.id)).toEqual(["goal.g"]);
    expect(slice.invariants.map((n) => n.id)).toEqual(["invariant.idem"]);
    expect(slice.evidence.map((n) => n.id)).toEqual(["proof.p"]);
    expect(slice.openUnknowns.map((n) => n.id)).toEqual(["unknown.race"]);
    expect(slice.nextProofs).toEqual(["proof.p"]); // declared, not proven
  });

  it("respects maxNodes and reports truncation", () => {
    const slice = sliceSemanticModel(model(), { changeId: "change.c", maxNodes: 1 });
    expect(slice.truncated).toBe(true);
  });

  it("seeds from a repository symbol ref", () => {
    const slice = sliceSemanticModel(model(), { symbolRef: "inv:x" });
    expect(slice.invariants.map((n) => n.id)).toContain("invariant.idem");
  });
});

describe("change contract lifecycle", () => {
  it("creates and patches a change deterministically", () => {
    const c = newChangeContract({ id: "change.c", statement: "s", serves: ["goal.g"], links: ["sym:a:0", "sym:a:0"] });
    expect(c.lifecycle).toBe("draft");
    expect(c.repositoryLinks).toHaveLength(1); // deduped
    const patched = applyChangePatch(c, { lifecycle: "active", addPreserves: ["invariant.idem"], addUnknowns: ["unknown.race"], resolveUnknowns: ["unknown.race"] });
    expect(patched.lifecycle).toBe("active");
    expect(patched.preserves).toEqual(["invariant.idem"]);
    expect(patched.openUnknowns).toEqual([]); // added then resolved
  });
});

describe("composed change verification — the four verdicts", () => {
  it("PARTIAL: preserved invariant safe, but evidence pending and an open unknown", () => {
    const r = verifyChangeContract({ contract: model({ withUnknown: true }).changes[0]!, model: model({ withUnknown: true }), facts: facts(), verifyReport: report("PASS"), policy: POLICY });
    expect(r.verdict).toBe("PARTIAL");
    expect(r.pendingEvidence.map((e) => e.id)).toEqual(["proof.p"]);
    expect(r.openUnknowns.map((u) => u.id)).toEqual(["unknown.race"]);
  });

  it("VERIFIED: evidence proven, no open unknowns, underlying PASS", () => {
    const m = model({ evidenceStatus: "tested" });
    const r = verifyChangeContract({ contract: m.changes[0]!, model: m, facts: facts(), verifyReport: report("PASS"), policy: POLICY });
    expect(r.verdict).toBe("VERIFIED");
    expect(r.provedEvidence.map((e) => e.id)).toEqual(["proof.p"]);
  });

  it("BLOCKED: a critical preserved invariant is touched without a test (underlying BLOCK)", () => {
    const m = model({ invTags: ["critical"], evidenceStatus: "tested" });
    const finding: VerifyReportFinding = { rule: "invariant_touched_without_test", tier: "strict", severity: "block", message: "x", nodeIds: ["sym:function:x.ts:danger:5"], locations: [] };
    const r = verifyChangeContract({ contract: m.changes[0]!, model: m, facts: facts(), verifyReport: report("BLOCK", [finding]), policy: POLICY });
    expect(r.verdict).toBe("BLOCKED");
    expect(r.preserved.find((p) => p.id === "invariant.idem")?.state).toBe("unproven");
    expect(r.findings.some((f) => f.kind === "critical_invariant_unproven")).toBe(true);
  });

  it("STALE: a repository link on the change no longer resolves", () => {
    const m = model({ evidenceStatus: "tested", changeLinks: ["sym:gone:0"] });
    const r = verifyChangeContract({ contract: m.changes[0]!, model: m, facts: facts(), verifyReport: report("PASS"), policy: POLICY });
    expect(r.verdict).toBe("STALE");
    expect(r.stale.some((s) => s.kind === "stale_link")).toBe(true);
  });
});

describe("handoff capsule", () => {
  it("captures the active change, pending proofs and next validations", () => {
    const m = model({ withUnknown: true });
    const capsule = buildHandoffCapsule({ root: "/repo", now: "2026-07-05T00:00:00.000Z", model: m, activeChange: m.changes[0] });
    expect(capsule.activeChangeId).toBe("change.c");
    expect(capsule.touchedInvariants).toEqual(["invariant.idem"]);
    expect(capsule.pendingProofs).toEqual(["proof.p"]);
    expect(capsule.openUnknowns).toEqual(["unknown.race"]);
    expect(capsule.nextValidations.length).toBeGreaterThan(0);
  });
});

describe("semantic artifact refusal", () => {
  it("does not rewrite a partially parsed .sem file", () => {
    const root = mkdtempSync(join(tmpdir(), "semctx-format-refusal-"));
    const file = join(semanticDir(root), "goals.sem");
    const validFile = join(semanticDir(root), "assumptions.sem");
    mkdirSync(semanticDir(root), { recursive: true });
    const validSource = [
      "# formatting would remove this comment",
      "assumption assumption.kept",
      "  statement: preserved with the invalid sibling",
      "  status: declared",
      "",
    ].join("\n");
    const source = [
      "goal goal.kept",
      "  statement: preserved source",
      "  status: declared",
      "  malformed field",
      "",
    ].join("\n");
    writeFileSync(validFile, validSource, "utf8");
    writeFileSync(file, source, "utf8");
    try {
      let caught: unknown;
      try {
        formatSemanticFiles(root, true);
      } catch (error) {
        caught = error;
      }
      expect((caught as { code?: string } | undefined)?.code).toBe("CONFIG_INVALID");
      expect(readFileSync(validFile, "utf8")).toBe(validSource);
      expect(readFileSync(file, "utf8")).toBe(source);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("raises a named error for a corrupt active-change pointer", () => {
    const root = mkdtempSync(join(tmpdir(), "semctx-active-refusal-"));
    mkdirSync(join(root, ".semctx", "working"), { recursive: true });
    writeFileSync(activeChangePath(root), "not a semantic block\n", "utf8");
    try {
      let caught: unknown;
      try {
        loadActiveChange(root);
      } catch (error) {
        caught = error;
      }
      expect((caught as { code?: string } | undefined)?.code).toBe("CONFIG_INVALID");
      expect((caught as { details?: { state?: string } } | undefined)?.details?.state).toBe("invalid");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("gitignore policy", () => {
  it("preserves a long space run before a non-space without quadratic matching", () => {
    const original = `other/${" ".repeat(150_000)}x\n`;
    const started = performance.now();
    const result = computeGitignore(original);
    expect(result.content.startsWith(original)).toBe(true);
    expect(performance.now() - started).toBeLessThan(2000);
  });

  it("migrates a blanket .semctx/ to track semantic/ and config.json", () => {
    const { content } = computeGitignore("node_modules\n.semctx/\n");
    expect(content).toContain(".semctx/*");
    expect(content).toContain("!.semctx/semantic/");
    expect(content).toContain("!.semctx/config.json");
    expect(content).not.toMatch(/^\.semctx\/$/m);
  });

  it("is idempotent", () => {
    const once = computeGitignore("node_modules\n.semctx/\n").content;
    const twice = computeGitignore(once).content;
    expect(twice).toBe(once);
    expect(computeGitignore(once).changed).toBe(false);
  });

  it("adds config tracking to an existing project-only semantic policy", () => {
    const projectOnlyWithoutConfig = [
      "node_modules/",
      ".semctx/*",
      "!.semctx/semantic/",
      ".semctx/semantic/*",
      "!.semctx/semantic/project/",
      "!.semctx/semantic/project/**",
      "",
    ].join("\n");

    const result = computeGitignore(projectOnlyWithoutConfig);

    expect(result.changed).toBe(true);
    expect(result.content).toContain("!.semctx/config.json");
    expect(result.content).toContain("!.semctx/semantic/project/**");
  });

  // Every other case here feeds a synthetic policy. This one feeds the repository's own
  // `.gitignore`: semctx generates this policy for its users, so it must hold for semctx itself,
  // and a later edit that drops a line must fail here rather than be discovered by hand.
  it("holds for this repository's own .gitignore", () => {
    const repoRoot = join(import.meta.dir, "..", "..", "..");
    const existing = readFileSync(join(repoRoot, ".gitignore"), "utf8");

    expect(computeGitignore(existing).changed).toBe(false);
  });

  it("preserves an explicit project-only policy that already tracks config", () => {
    const projectOnly = [
      "node_modules/",
      ".semctx/*",
      "!.semctx/semantic/",
      ".semctx/semantic/*",
      "!.semctx/semantic/project/",
      "!.semctx/semantic/project/**",
      "!.semctx/config.json",
      "",
    ].join("\n");

    const result = computeGitignore(projectOnly);

    expect(result.changed).toBe(false);
    expect(result.content).toBe(projectOnly);
  });

  it("preserves a long internal LF run", () => {
    const internalLfRun = "\n".repeat(20_000);
    const result = computeGitignore(`node_modules/${internalLfRun}.semctx/\n`);

    expect(result.content).toBe(
      `node_modules/${internalLfRun}.semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n`,
    );
  });

  it("canonicalizes a long trailing LF run to one LF", () => {
    const policy = [
      "node_modules/",
      ".semctx/*",
      "!.semctx/semantic/",
      ".semctx/semantic/*",
      "!.semctx/semantic/project/",
      "!.semctx/semantic/project/**",
      "!.semctx/config.json",
    ].join("\n");

    const result = computeGitignore(`${policy}${"\n".repeat(20_000)}`);
    const crlfResult = computeGitignore(`${policy}\r${"\n".repeat(20_000)}`);

    expect(result.content).toBe(`${policy}\n`);
    expect(result.changed).toBe(true);
    expect(crlfResult.content).toBe(`${policy}\r\n`);
  });
});

describe("change target binding lifecycle helpers", () => {
  const first = {
    schemaVersion: 1 as const,
    targetId: "checkout-v2",
    revision: 1,
    artifactHash: `sha256:${"c".repeat(64)}` as const,
  };
  const second = {
    ...first,
    revision: 2,
    artifactHash: `sha256:${"d".repeat(64)}` as const,
  };

  it("authors, preserves, replaces, and removes an explicit binding", () => {
    const created = newChangeContract({
      id: "change.checkout",
      statement: "Adopt target",
      targetBinding: first,
    });
    expect(created.targetBinding).toEqual(first);
    expect(created.targetBinding).not.toBe(first);

    const preserved = applyChangePatch(created, { lifecycle: "active" });
    expect(preserved.targetBinding).toEqual(first);
    expect(preserved.targetBinding).not.toBe(created.targetBinding);

    expect(applyChangePatch(created, { targetBinding: second }).targetBinding).toEqual(second);
    expect(applyChangePatch(created, { targetBinding: null }).targetBinding).toBeUndefined();
    expect(sameChangeContractContent(created, { ...created, targetBinding: second })).toBe(false);
    expect(sameChangeContractContent(created, { ...created })).toBe(true);
  });
});
