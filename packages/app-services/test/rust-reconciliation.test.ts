import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createGlobSelectionConfig, type TaskFrame } from "@semantic-context/core";
import { initWorkspace, openStore } from "@semantic-context/repository-store";
import { newChangeContract, writeChangeFile, writeKindFile } from "@semantic-context/semantic-engine";
import { indexRepository } from "../src";
import { captureControlHandoffV2, resumeControlHandoffV2 } from "../src/control-handoff";
import { explainControlHandoffV2 } from "../src/control-continuation";
import { buildPlanningBundle, reconcileWorkingTreeDetailed } from "../src/reconciliation-index";

test("Rust post-image reconciliation binds a planned edit to reanalyzed source without granting execution", () => {
  const root = mkdtempSync(join(tmpdir(), "semctx-rust-reconcile-"));
  const git = (...args: string[]) => {
    const result = Bun.spawnSync(["git", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
    if (result.exitCode !== 0) throw new Error(new TextDecoder().decode(result.stderr));
  };
  try {
    mkdirSync(join(root, "src"));
    writeFileSync(join(root, "Cargo.toml"), '[package]\nname = "reconcile"\nversion = "0.1.0"\nedition = "2021"\n');
    const sourcePath = "src/lib.rs";
    const source = join(root, sourcePath);
    writeFileSync(source, "pub mod other;\npub fn value() -> u32 { 1 }\n");
    const other = join(root, "src/other.rs");
    writeFileSync(other, "pub fn separate() -> u32 { 3 }\n");
    writeFileSync(join(root, ".gitignore"), ".semctx/\ntarget/\n");
    git("init", "-q");
    initWorkspace(root, { ...createGlobSelectionConfig(root), include: ["**/*.rs"], languages: { rust: "on" } });
    const change = newChangeContract({ id: "change.rust-reconcile", statement: "Adjust Rust value", lifecycle: "draft" });
    writeChangeFile(root, change);
    writeKindFile(root, "goal", [{ id: "goal.rust-reconcile", kind: "goal", statement: "Keep Rust value explicit",
      status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [],
      appliesAtLevel: 2 }]);
    git("add", "-A");
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture");
    indexRepository(root, "2026-10-17T10:00:00.000Z");
    const frame: TaskFrame = { id: "task.rust-reconcile", rawTask: "Adjust Rust value", mode: "bugfix",
      capabilities: [], observedBehavior: [], expectedBehavior: [], boundedContexts: [], hardInvariants: [],
      softConstraints: [], acceptanceEvidence: [], nonGoals: [], riskSurfaces: [], hypotheses: [],
      createdAt: "2026-10-17T09:00:00.000Z" };
    const store = openStore(root);
    const node = store.loadGraph().nodes.find((item) => item.id === "sym:function:src/lib.rs:value");
    store.saveTaskFrame(frame);
    store.close();
    expect(node).toBeDefined();
    const coordinateId = `repo:${node!.id}` as const;
    const expectation = { schemaVersion: 1 as const, expectationId: "expectation.rust-value",
      kind: "behavior" as const, level: 2 as const, required: true,
      subjectId: "goal.rust-reconcile", statement: "Keep Rust value explicit", acceptanceEvidenceIds: [] };
    const bundle = buildPlanningBundle(root, { schemaVersion: 1, taskFrameId: frame.id, changeId: change.id,
      explicitDiscoveries: [{ coordinateId, repositoryPath: sourcePath, evidenceId: "discovery:rust-value",
        evidenceProvenance: "test", scope: { kind: "file", path: sourcePath } }],
      rollbackDescription: "Restore the committed value", semanticExpectations: [expectation],
      repositoryEditExpectations: [{ schemaVersion: 1, editId: "edit.rust-value", kind: "modify", required: true,
        path: sourcePath, coordinateIds: [coordinateId], expectedLiftedExpectationIds: [expectation.expectationId], acceptanceEvidenceIds: [] }] });
    expect(bundle.executionAuthority).toBe("none");
    writeFileSync(source, readFileSync(source, "utf8").replace("{ 1 }", "{ 2 }"));
    const snapshot = reconcileWorkingTreeDetailed(root, { schemaVersion: 1, planningBundle: bundle });
    expect(snapshot.report.matchedPlannedEdits).toContainEqual(expect.objectContaining({ editId: "edit.rust-value" }));
    expect(snapshot.report.scopeEscapes).toEqual([]);
    expect(snapshot.candidateGraph.nodes).toContainEqual(expect.objectContaining({ id: coordinateId,
      sourceKind: "function" }));
    expect(snapshot.sealedAnalysis.hunkBindings.some((binding) => binding.coordinateIds.includes(coordinateId))).toBe(true);
    expect(snapshot.sealedAnalysis.executionAuthority).toBe("none");
    const handoff = captureControlHandoffV2(root, { schemaVersion: 2, planningBundle: bundle,
      progress: { state: "not_started", currentCoordinateId: "semantic:goal.rust-reconcile" } });
    expect(handoff.status, JSON.stringify(handoff)).toBe("CAPTURED");
    expect(handoff.capsule?.executionAuthority).toBe("none");
    const hash = handoff.capsule?.capsuleHash;
    expect(hash).toBeDefined();
    if (hash === undefined) throw new Error("Rust handoff was not captured");
    expect(resumeControlHandoffV2(root, { schemaVersion: 2, capsuleHash: hash }).status).toBe("RESUMED");
    expect(explainControlHandoffV2(root, { schemaVersion: 1, capsuleHash: hash }).report?.executionAuthority).toBe("none");
    writeFileSync(other, readFileSync(other, "utf8").replace("{ 3 }", "{ 4 }"));
    const escaped = reconcileWorkingTreeDetailed(root, { schemaVersion: 1, planningBundle: bundle });
    expect(escaped.report.scopeEscapes.length).toBeGreaterThan(0);
    expect(escaped.report.terminalStatus).not.toBe("REALIZED");
    expect(explainControlHandoffV2(root, { schemaVersion: 1, capsuleHash: hash }).report?.dependencies)
      .toContainEqual(expect.objectContaining({ dependencyKind: "diff", status: "STALE" }));
  } finally { rmSync(root, { recursive: true, force: true }); }
}, 15_000);

test("Rust reconciliation tracks drift, open unknowns, cross-file closure, add/delete/rename without auto-validation", () => {
  const root = mkdtempSync(join(tmpdir(), "semctx-rust-reconcile-m19-"));
  const git = (...args: string[]) => {
    const result = Bun.spawnSync(["git", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
    if (result.exitCode !== 0) throw new Error(new TextDecoder().decode(result.stderr));
  };
  try {
    mkdirSync(join(root, "src"));
    writeFileSync(join(root, "Cargo.toml"), '[package]\nname = "reconcile_m19"\nversion = "0.1.0"\nedition = "2021"\n');
    writeFileSync(join(root, "src/lib.rs"), "pub mod alpha;\npub fn root() -> u32 { 1 }\n");
    writeFileSync(join(root, "src/alpha.rs"), '#[doc = "@invariant positive: alpha stays positive"]\npub fn alpha() -> u32 { 1 }\n');
    writeFileSync(join(root, ".gitignore"), ".semctx/\ntarget/\n");
    git("init", "-q");
    initWorkspace(root, { ...createGlobSelectionConfig(root), include: ["**/*.rs"], languages: { rust: "on" } });
    writeKindFile(root, "unknown", [{ id: "unknown.m19", kind: "unknown", statement: "Pending runtime observation",
      status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [] }]);
    writeKindFile(root, "goal", [{ id: "goal.m19", kind: "goal", statement: "Preserve alpha",
      status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [], appliesAtLevel: 2 }]);
    writeChangeFile(root, newChangeContract({ id: "change.m19", statement: "Refactor alpha", lifecycle: "draft", openUnknowns: ["unknown.m19"] }));
    git("add", "-A");
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture");
    indexRepository(root, "2026-10-17T10:00:00.000Z");

    const frame: TaskFrame = { id: "task.m19", rawTask: "Refactor alpha", mode: "bugfix",
      capabilities: [], observedBehavior: [], expectedBehavior: [], boundedContexts: [], hardInvariants: [],
      softConstraints: [], acceptanceEvidence: [], nonGoals: [], riskSurfaces: [], hypotheses: [],
      createdAt: "2026-10-17T09:00:00.000Z" };
    const store = openStore(root);
    store.saveTaskFrame(frame);
    store.close();
    const alphaCoord = "repo:sym:function:src/alpha.rs:alpha" as const;
    const expectation = { schemaVersion: 1 as const, expectationId: "exp.m19",
      kind: "behavior" as const, level: 2 as const, required: true,
      subjectId: "goal.m19", statement: "Preserve alpha", acceptanceEvidenceIds: [] };
    const bundle = buildPlanningBundle(root, { schemaVersion: 1, taskFrameId: frame.id, changeId: "change.m19",
      explicitDiscoveries: [{ coordinateId: alphaCoord, repositoryPath: "src/alpha.rs", evidenceId: "disc:m19",
        evidenceProvenance: "test", scope: { kind: "file", path: "src/alpha.rs" } }],
      rollbackDescription: "Revert refactor", semanticExpectations: [expectation],
      repositoryEditExpectations: [{ schemaVersion: 1, editId: "edit.m19", kind: "modify", required: true,
        path: "src/alpha.rs", coordinateIds: [alphaCoord], expectedLiftedExpectationIds: [expectation.expectationId], acceptanceEvidenceIds: [] }] });

    writeFileSync(join(root, "src/alpha.rs"), "pub fn alpha() -> u32 { 2 }\n");
    writeFileSync(join(root, "src/added.rs"), "pub fn extra() -> u32 { 5 }\n");
    const drifted = reconcileWorkingTreeDetailed(root, { schemaVersion: 1, planningBundle: bundle });
    expect(drifted.report.scopeEscapes.length).toBeGreaterThan(0);
    expect(drifted.report.terminalStatus).not.toBe("REALIZED");
    expect(drifted.sealedAnalysis.executionAuthority).toBe("none");

    rmSync(join(root, "src/added.rs"));
    git("mv", "src/alpha.rs", "src/beta.rs");
    writeFileSync(join(root, "src/lib.rs"), "pub mod beta;\npub fn root() -> u32 { 1 }\n");
    const renamed = reconcileWorkingTreeDetailed(root, { schemaVersion: 1, planningBundle: bundle });
    expect(renamed.report.terminalStatus).not.toBe("REALIZED");
    expect(renamed.sealedAnalysis.executionAuthority).toBe("none");
  } finally { rmSync(root, { recursive: true, force: true }); }
}, 15_000);
