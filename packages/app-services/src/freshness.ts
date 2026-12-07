import { captureRustInputs, isRustAnalysisMetadataPath } from "./rust-inputs";
import { rustToolchainIdentity } from "@semantic-context/rust-analyzer";
import { spawnGitSync } from "./git-process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, readFileSync, readdirSync, readlinkSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, relative, resolve } from "node:path";
import {
  compareIds,
  SemctxError,
  type Claim,
  type EvidenceRecord,
  type EvidenceRef,
  type RepositoryGraph,
  type SemctxConfig,
} from "@semantic-context/core";
import {
  classifyControlFreshnessSeal,
  CONTROL_FRESHNESS_REASON_ORDER,
  serializeControlReport,
  sha256HashCanonicalJson,
  type ControlFreshnessSeal,
  type ControlFreshnessReason,
  type ControlFreshnessStatusReport,
  type Sha256Hash,
} from "@semantic-context/control-model/reconciliation";
import type {
  ChangeContract,
  RepositoryFacts,
  SemanticModel,
  SemanticNode,
} from "@semantic-context/semantic-model/reconciliation-read";
import type { DiscoveredFile } from "@semantic-context/ts-analyzer";
import { createDiscoveryPathExclusion, createQualifiedPathEligibility, createWorkspaceLinkResolver, inspectModuleConfiguration, isHardExcludedPath, pathMappingFreshnessInputs } from "@semantic-context/ts-analyzer";
import {
  canonicalSourceText,
  digestCanonical,
} from "@semantic-context/plane-a-internal";
import packageJson from "../package.json";
import { QUALIFIED_ANALYZER_IDENTITY } from "./analyzer-identity-generated";
import { analyzeWorkspaceSync } from "@semantic-context/workspace-analyzer-internal";
import { readCurrentConfigBytes } from "@semantic-context/repository-store";

export const CONTROL_INDEX_SNAPSHOT_META_KEY = "control_index_snapshot_v1";
export const PLANE_A_INDEX_SNAPSHOT_META_KEY = "plane_a_index_snapshot_v1";
export const CONTROL_FRESHNESS_TOOL_VERSION = `${packageJson.name}@${packageJson.version}`;

export interface GitStateCapture {
  headCommit: string | null;
  workingDiffHash: Sha256Hash | null;
}

export interface IndexedControlSnapshotV1 {
  schemaVersion: 1;
  capturedAt: string;
  repositoryRoot: string;
  headCommit: string | null;
  repositoryGraphHash: Sha256Hash;
  semanticModelHash: Sha256Hash;
  analysisInputHash: Sha256Hash;
  workingDiffHash: Sha256Hash | null;
  storeSchemaVersion: number;
  toolVersion: string;
}

export interface IndexedControlSnapshotV2 extends Omit<IndexedControlSnapshotV1, "schemaVersion"> {
  schemaVersion: 2;
  observedHunkIndexHash: Sha256Hash;
  attestationSetHash: Sha256Hash | null;
  /** Present for v2 selection configs; binds the private Plane-A snapshot into the control seal. */
  planeAIndexSnapshotHash?: Sha256Hash;
}

export type IndexedControlSnapshot = IndexedControlSnapshotV1 | IndexedControlSnapshotV2;

export interface ControlFreshnessSealInput {
  repositoryRoot: string;
  headAtCapture: string | null;
  repositoryFacts: RepositoryFacts;
  semanticModel: SemanticModel;
  analysisInputHash: Sha256Hash;
  workingDiffHash: Sha256Hash | null;
  indexedSnapshot: IndexedControlSnapshot | null;
  storeSchemaVersion: number | null;
  toolVersion?: string;
  planeAIndexSnapshotHash?: Sha256Hash | null;
}

function hash(domain: string, payload: string | Uint8Array): Sha256Hash {
  const digest = createHash("sha256")
    .update(`semctx:${domain}:v1\0`, "utf8")
    .update(payload)
    .digest("hex");
  return `sha256:${digest}`;
}

function normalizeEvidence(evidence: readonly EvidenceRef[]): EvidenceRef[] {
  return [...evidence]
    .map((item) => ({ ...item, filePath: item.filePath.replace(/\\/g, "/") }))
    .sort((a, b) => compareIds(serializeControlReport(a), serializeControlReport(b)));
}

/** Fingerprint the persisted Plane A graph, independent of SQLite row or input array order. */
export function fingerprintRepositoryGraph(graph: RepositoryGraph): Sha256Hash {
  const normalized = {
    nodes: graph.nodes
      .map((node) => ({
        ...node,
        ...(node.filePath !== undefined ? { filePath: node.filePath.replace(/\\/g, "/") } : {}),
        evidence: normalizeEvidence(node.evidence),
        tags: [...node.tags].sort(compareIds),
      }))
      .sort((a, b) => compareIds(a.id, b.id)),
    edges: graph.edges
      .map((edge) => ({ ...edge, evidence: normalizeEvidence(edge.evidence) }))
      .sort((a, b) => compareIds(a.id, b.id)),
  };
  return hash("repository-graph", serializeControlReport(normalized));
}

function normalizeClaim(claim: Claim): Claim {
  return {
    ...claim,
    subjectNodeIds: [...claim.subjectNodeIds].sort(compareIds),
    evidenceIds: [...claim.evidenceIds].sort(compareIds),
    tags: [...claim.tags].sort(compareIds),
  };
}

function normalizeEvidenceRecord(evidence: EvidenceRecord): EvidenceRecord {
  return { ...evidence, filePath: evidence.filePath.replace(/\\/g, "/") };
}

/** Fingerprint every persisted Plane A fact consumed by link resolution and Plane C. */
export function fingerprintRepositoryFacts(facts: RepositoryFacts): Sha256Hash {
  const normalized = {
    graphHash: fingerprintRepositoryGraph(facts.graph),
    claims: facts.claims.map(normalizeClaim).sort(
      (a, b) => compareIds(a.id, b.id) || compareIds(serializeControlReport(a), serializeControlReport(b)),
    ),
    evidence: facts.evidence.map(normalizeEvidenceRecord).sort(
      (a, b) => compareIds(a.id, b.id) || compareIds(serializeControlReport(a), serializeControlReport(b)),
    ),
  };
  return hash("repository-facts", serializeControlReport(normalized));
}

function normalizeSemanticNode(node: SemanticNode): SemanticNode {
  return {
    ...node,
    sourceRefs: [...node.sourceRefs]
      .map((ref) => ({ ...ref, file: ref.file.replace(/\\/g, "/") }))
      .sort((a, b) => compareIds(a.file, b.file) || a.line - b.line),
    repositoryLinks: [...node.repositoryLinks].sort(
      (a, b) => compareIds(a.kind, b.kind) || compareIds(a.ref, b.ref),
    ),
    relations: [...node.relations].sort(
      (a, b) => compareIds(a.kind, b.kind) || compareIds(a.to, b.to),
    ),
    tags: [...node.tags].sort(compareIds),
  };
}

/** Canonical digest used by authored `semantic_node` evidence references. */
export function fingerprintSemanticNodeEvidence(node: SemanticNode): Sha256Hash {
  return sha256HashCanonicalJson(normalizeSemanticNode(node));
}

function normalizeChange(change: ChangeContract): ChangeContract {
  return {
    ...change,
    ...(change.targetBinding === undefined ? {} : { targetBinding: { ...change.targetBinding } }),
    sourceRefs: [...change.sourceRefs]
      .map((ref) => ({ ...ref, file: ref.file.replace(/\\/g, "/") }))
      .sort((a, b) => compareIds(a.file, b.file) || a.line - b.line),
    serves: [...change.serves].sort(compareIds),
    preserves: [...change.preserves].sort(compareIds),
    requiresEvidence: [...change.requiresEvidence].sort(compareIds),
    openUnknowns: [...change.openUnknowns].sort(compareIds),
    repositoryLinks: [...change.repositoryLinks].sort(
      (a, b) => compareIds(a.kind, b.kind) || compareIds(a.ref, b.ref),
    ),
    tags: [...change.tags].sort(compareIds),
  };
}

/** Fingerprint the full authored Plane B model, including source file/line provenance. */
export function fingerprintSemanticModel(model: SemanticModel): Sha256Hash {
  const normalized = {
    nodes: model.nodes.map(normalizeSemanticNode).sort((a, b) => compareIds(a.id, b.id)),
    changes: model.changes.map(normalizeChange).sort((a, b) => compareIds(a.id, b.id)),
    refinementRelations: [...(model.refinementRelations ?? [])]
      .map((relation) => ({
        ...relation,
        evidenceRefs: [...relation.evidenceRefs]
          .map((evidence) => ({ ...evidence, digest: { ...evidence.digest } }))
          .sort((left, right) =>
            compareIds(left.kind, right.kind)
            || compareIds(left.locator, right.locator)
            || compareIds(left.digest.value, right.digest.value)
          ),
      }))
      .sort((left, right) => compareIds(left.id, right.id)),
  };
  return hash("semantic-model", serializeControlReport(normalized));
}

/** Retained raw inputs: consumers must analyze these bytes, not re-read a mutable filesystem. */
export function captureQualifiedAnalysisInputs(config: SemctxConfig): {
  digest: Sha256Hash; files: { path: string; bytes: Uint8Array }[]; workspaceRoots: readonly string[];
  configurationInput: { state: "present"; bytes: Uint8Array } | { state: "absent" };
} {
    const { manifest, ...capture } = captureQualifiedCompilerInputs(config);
    return { digest: hash("qualified-analysis-input-v1", serializeControlReport(manifest)), ...capture };
}

export function captureQualifiedCompilerInputs(config: SemctxConfig) {
    let configurationInput: { state: "present"; bytes: Uint8Array } | { state: "absent" };
    try { configurationInput = { state: "present", bytes: readCurrentConfigBytes(config.repositoryRoot) }; }
    catch (error) {
      if (!(error instanceof SemctxError) || error.code !== "CONFIG_NOT_FOUND") throw error;
      configurationInput = { state: "absent" };
    }
    const entries: { path: string; contentHash: string }[] = [];
    const files: { path: string; bytes: Uint8Array }[] = [];
    const eligible = createQualifiedPathEligibility(config);
    const qualifiedRoot = canonicalRepositoryRoot(config.repositoryRoot);
    const walk = (dir: string): void => {
      if (dir !== config.repositoryRoot && existsSync(resolve(dir, ".git"))) {
        throw new SemctxError("INVALID_TASK_INPUT", "qualified source scope contains a nested Git repository", { path: relative(config.repositoryRoot, dir) });
      }
      for (const entry of readdirSync(dir, { withFileTypes: true }).sort((left, right) => compareIds(left.name, right.name))) {
        const path = resolve(dir, entry.name);
        const relPath = relative(config.repositoryRoot, path).replaceAll("\\", "/");
        if (isHardExcludedPath(relPath)) continue;
        const stat = lstatSync(path);
        const rustMetadata = config.version === 2 && config.languages.rust === "on" && isRustAnalysisMetadataPath(relPath);
        if (!entry.isDirectory() && !eligible(relPath) && !rustMetadata) continue;
        if (stat.isSymbolicLink()) {
          throw new SemctxError("INVALID_TASK_INPUT", "qualified source scope cannot read a symbolic link", { path: relative(config.repositoryRoot, path) });
        }
        if (entry.isDirectory()) { walk(path); continue; }
        // Source bytes, raw manifests/configuration and lockfiles all influence qualification.
        if (!isQualifiedRepositoryInputPath(relPath)) continue;
        if (!stat.isFile()) throw new SemctxError("INVALID_TASK_INPUT", "qualified source scope requires a regular file", { path: relPath });
        if (!canonicalRepositoryRoot(path).startsWith(`${qualifiedRoot}/`)) throw new SemctxError("INVALID_TASK_INPUT", "qualified source lies outside the repository");
        const bytes = readFileSync(path);
        entries.push({ path: relPath, contentHash: hash("qualified-input-bytes", bytes) });
        files.push({ path: relPath, bytes });
      }
    };
    walk(config.repositoryRoot);
    // Seal only directory membership consumed by workspace projection, using these retained
    // manifest bytes. Unrelated empty output directories do not affect the qualified identity.
    const manifestContents = new Map(files.map(file => [resolve(config.repositoryRoot, file.path), Buffer.from(file.bytes).toString("utf8")]));
    const workspaceLayout = analyzeWorkspaceSync({ repositoryRoot: config.repositoryRoot, manifestContents, excludePath: createDiscoveryPathExclusion(config) });
    const workspaceRoots = [...new Set([...workspaceLayout.nodes, ...workspaceLayout.candidates].map(entry => entry.root))].sort(compareIds);
    const rawConfiguration = configurationInput.state === "present" ? { state: "present", contentHash: hash("qualified-input-bytes", configurationInput.bytes) } : configurationInput;
    const rustToolchain = rustToolchainBinding(config);
    const manifest = { config, rawConfiguration, analyzer: QUALIFIED_ANALYZER_IDENTITY,
      ...(rustToolchain === undefined ? {} : { rustToolchain }), files: entries.sort((a, b) => compareIds(a.path, b.path)), workspaceLayout };
    return { manifest, files, workspaceRoots, configurationInput };
}

function rustToolchainBinding(config: SemctxConfig): string | undefined {
  if (config.version !== 2 || config.languages.rust !== "on" || config.rust === undefined) return undefined;
  try { return rustToolchainIdentity(config.rust); }
  catch (error) { return error instanceof Error && /^RUST_[A-Z_]+$/.test(error.message)
    ? error.message : "RUST_TOOLCHAIN_UNAVAILABLE"; }
}

/** Repository-owned inputs sealed by the named profile; shared with Git post-image checks. */
export function isQualifiedRepositoryInputPath(path: string): boolean {
  if (isHardExcludedPath(path)) return false;
  const name = path.slice(path.lastIndexOf("/") + 1);
  return /\.(?:[cm]?[jt]sx?|py|rs|sql|mdx?|json|ya?ml)$/.test(name)
    || /^(?:Cargo\.toml|Cargo\.lock|rust-toolchain(?:\.toml)?|pyproject\.toml|\.gitignore|\.gitattributes|bun\.lockb?|package-lock\.json|yarn\.lock|pnpm-lock\.yaml)$/.test(name)
    || /(?:^|\/)\.cargo\/config(?:\.toml)?$/.test(path);
}

/** Fingerprint the exact discovered Plane A contents plus the parsed analyzer configuration. */
export function fingerprintAnalysisInputs(config: SemctxConfig, files: readonly DiscoveredFile[]): Sha256Hash {
  const { domain, manifest } = captureAnalysisInputManifest(config, files);
  return hash(domain, serializeControlReport(manifest));
}

export function captureAnalysisInputManifest(config: SemctxConfig, files: readonly DiscoveredFile[]) {
  if (config.version === 2 && config.analysisProfile === "public-monorepo-static-v1") {
    return { domain: "qualified-analysis-input-v1", manifest: captureQualifiedCompilerInputs(config).manifest };
  }
  const workspaceLinks = createWorkspaceLinkResolver();
  const configurationDiagnostics: { path: string; reasons: string[] }[] = [];
  // Ordinary v2 TS and JS use live inherited configuration. Reuse the same confined
  // resolver reads, including failed link attempts, so removing a dependency invalidates it.
  // Legacy TS does not inspect live configuration; qualified snapshots seal
  // their own retained bytes above and never consume this live-input seam.
  if (config.version === 2) for (const file of files) {
    if (/\.[cm]?[jt]sx?$/.test(file.absPath)) {
      const reasons = inspectModuleConfiguration(file.absPath, config.repositoryRoot, undefined, undefined, workspaceLinks);
      // Rejection can precede every confined read (for example a parent tsconfig).
      // Bind its state without reading or hashing the rejected external input.
      if (reasons.length > 0) configurationDiagnostics.push({
        path: file.relPath.replaceAll("\\", "/"), reasons: [...new Set(reasons)].sort(compareIds),
      });
    }
  }
  // Version 1 extraction maps imports through the `paths`/`baseUrl` of the nearest tsconfig, so the
  // files that mapping reads are inputs too, and only while a selected file is governed by one.
  for (const [path, content] of pathMappingFreshnessInputs(config, files)) workspaceLinks.inputs.set(path, content);
  const configurationInputs = [...workspaceLinks.inputs].flatMap(([path, content]) => {
    const relPath = relative(config.repositoryRoot, path).replaceAll("\\", "/");
    if (isAbsolute(relPath) || relPath === ".." || relPath.startsWith("../")) return [];
    return [{ path: relPath, contentHash: content === undefined ? null : hash("analysis-input-content", canonicalSourceText(content)) }];
  }).sort((a, b) => compareIds(a.path, b.path));
  const rustInputs = config.version === 2 && config.languages.rust === "on" ? captureRustInputs(config) : undefined;
  const rustToolchain = rustToolchainBinding(config);
  const manifest = {
    config,
    ...(rustInputs === undefined ? {} : { rustInputs }),
    ...(rustToolchain === undefined ? {} : { rustToolchain }),
    ...(configurationInputs.length === 0 ? {} : { configurationInputs }),
    ...(configurationDiagnostics.length === 0 ? {} : {
      configurationDiagnostics: configurationDiagnostics.sort((a, b) => compareIds(a.path, b.path)),
    }),
    files: files
      .map((file) => ({
        path: file.relPath.replace(/\\/g, "/"),
        role: file.role,
        contentHash: hash("analysis-input-content", file.relPath.endsWith(".rs") ? file.content : canonicalSourceText(file.content)),
      }))
      .sort((a, b) => compareIds(a.path, b.path)),
  };
  return { domain: "analysis-input-manifest", manifest };
}

export function canonicalRepositoryRoot(root: string): string {
  return realpathSync.native(resolve(root)).replace(/\\/g, "/");
}

function git(root: string, args: string[]): { code: number; stdout: Uint8Array; stderr: string } {
  const process = spawnGitSync(["git", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
  return {
    code: process.exitCode ?? 1,
    stdout: process.stdout,
    stderr: new TextDecoder().decode(process.stderr).trim(),
  };
}

/** Stable Plane-A identity across linked worktrees of the same Git repository. */
export function controlRepositoryIdentity(root: string): string {
  const repositoryRoot = canonicalRepositoryRoot(root);
  const commonDir = git(repositoryRoot, ["rev-parse", "--path-format=absolute", "--git-common-dir"]);
  if (commonDir.code !== 0) return `repo:${basename(repositoryRoot)}`;
  const path = new TextDecoder().decode(commonDir.stdout).trim();
  const repositoryName = basename(dirname(realpathSync.native(path)));
  return `repo:${repositoryName || basename(repositoryRoot)}`;
}

/** Exact tracked index/worktree delta against HEAD. Untracked files are intentionally excluded. */
export function captureTrackedWorkingDiff(root: string): Uint8Array {
  const repositoryRoot = canonicalRepositoryRoot(root);
  const head = git(repositoryRoot, ["rev-parse", "--verify", "HEAD"]);
  if (head.code !== 0) {
    if (findGitWorktreeRoot(repositoryRoot) === null && /not a git repository/i.test(head.stderr)) {
      return new Uint8Array();
    }
    // An unborn repository has a valid symbolic branch whose ref does not exist yet.
    // A failed observation or corrupt HEAD is never a clean tracked delta.
    const symbolic = git(repositoryRoot, ["symbolic-ref", "--quiet", "HEAD"]);
    if (symbolic.code === 0) {
      const branch = new TextDecoder().decode(symbolic.stdout).trim();
      const ref = git(repositoryRoot, ["show-ref", "--verify", "--quiet", branch]);
      if (ref.code === 1 && ref.stderr.length === 0) return new Uint8Array();
    }
    throw new SemctxError("GIT_ERROR", "cannot observe repository HEAD", { stderr: head.stderr });
  }
  const result = git(repositoryRoot, [
    "--no-optional-locks",
    "diff",
    "--binary",
    "--full-index",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "HEAD",
    "--",
    ".",
  ]);
  if (result.code === 0) return new Uint8Array(result.stdout);
  if (findGitWorktreeRoot(repositoryRoot) === null && /not a git repository/i.test(result.stderr)) {
    return new Uint8Array();
  }
  throw new SemctxError("GIT_ERROR", "cannot capture tracked working diff", {
    stderr: result.stderr,
  });
}

function findGitWorktreeRoot(root: string): string | null {
  let current = realpathSync.native(resolve(root));
  while (true) {
    if (existsSync(resolve(current, ".git"))) return current;
    const parent = dirname(current);
    if (parent === current) return null;
    current = parent;
  }
}

interface ResolvedStatusPath {
  absolute: string;
  repositoryRelative: string;
}

function withinRoot(root: string, absolute: string): ResolvedStatusPath | null {
  const repositoryRelative = relative(root, absolute).replace(/\\/g, "/");
  if (repositoryRelative === ".." || repositoryRelative.startsWith("../")) return null;
  return { absolute, repositoryRelative };
}

function resolveStatusPath(root: string, gitRoot: string, path: string): ResolvedStatusPath {
  const gitRelative = withinRoot(root, resolve(gitRoot, path));
  if (gitRelative !== null) return gitRelative;
  const cwdRelative = withinRoot(root, resolve(root, path));
  if (cwdRelative !== null) return cwdRelative;
  throw new SemctxError("GIT_ERROR", "working path escapes the repository root", { path });
}

export function isSemctxRuntimeArtifact(path: string): boolean {
  return path === ".semctx/semctx.db"
    || path === ".semctx/semctx.db-shm"
    || path === ".semctx/semctx.db-wal"
    || path === ".semctx/semctx.db-journal";
}

function workingFileState(path: ResolvedStatusPath, untracked: boolean): Record<string, string> {
  const { absolute, repositoryRelative } = path;
  if (!existsSync(absolute)) return { path: repositoryRelative, kind: "missing" };
  const stat = lstatSync(absolute);
  if (stat.isSymbolicLink()) {
    if (untracked) {
      throw new SemctxError("GIT_ERROR", "untracked symlinks are unsupported by the freshness seal", { path });
    }
    return { path: repositoryRelative, kind: "symlink", target: readlinkSync(absolute) };
  }
  if (!stat.isFile()) {
    throw new SemctxError("GIT_ERROR", "non-file working entries are unsupported by the freshness seal", { path });
  }
  return {
    path: repositoryRelative,
    kind: "file",
    mode: (stat.mode & 0o111) === 0 ? "100644" : "100755",
    contentHash: hash("working-file-content", readFileSync(absolute)),
  };
}

interface ParsedStatusEntry {
  record: string;
  path: string;
  originalPath?: string;
  worktreeChanged: boolean;
  untracked: boolean;
}

function parseStatusEntry(parts: string[], index: number): { entry: ParsedStatusEntry; consumed: number } {
  const record = parts[index]!;
  if (record.startsWith("? ")) {
    return { entry: { record, path: record.slice(2), worktreeChanged: true, untracked: true }, consumed: 1 };
  }
  const ordinary = /^1 ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) (.*)$/.exec(record);
  const renamed = /^2 ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) (.*)$/.exec(record);
  const unmerged = /^u ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) ([^ ]+) (.*)$/.exec(record);
  const match = ordinary ?? renamed ?? unmerged;
  if (match === null) throw new SemctxError("GIT_ERROR", "unsupported Git porcelain status record", { record });
  const xy = match[1]!;
  const submodule = match[2]!;
  if (submodule.startsWith("S")) {
    throw new SemctxError("GIT_ERROR", "Git submodules are unsupported by the control freshness seal", { record });
  }
  const path = match.at(-1)!;
  const consumed = renamed === null ? 1 : 2;
  const originalPath = renamed === null ? undefined : parts[index + 1];
  if (renamed !== null && originalPath === undefined) {
    throw new SemctxError("GIT_ERROR", "rename record is missing its original path", { record });
  }
  return {
    entry: {
      record,
      path,
      ...(originalPath === undefined ? {} : { originalPath }),
      worktreeChanged: xy[1] !== ".",
      untracked: false,
    },
    consumed,
  };
}

/**
 * Capture HEAD plus the complete local delta: tracked index/worktree changes and non-ignored
 * untracked file paths, modes and bytes. Non-Git repositories are represented explicitly by nulls;
 * failures inside a Git repository fail closed instead of hashing an empty diff.
 */
export function captureGitState(root: string): GitStateCapture {
  const captured = captureGitStateEntries(root);
  if (captured.entries === null) return { headCommit: null, workingDiffHash: null };
  return { headCommit: captured.headCommit, workingDiffHash: hashGitStateEntries(captured.entries) };
}

/** One local delta entry of the freshness seal, with the root-relative paths it describes. */
export interface GitStateEntry {
  record: string;
  workingFile: Record<string, string> | null;
  /** Root-relative current path, then the original path of a rename. Not part of the hash. */
  paths: string[];
}

/** The seal's working-diff hash over a set of entries, independent of their order. */
export function hashGitStateEntries(entries: readonly GitStateEntry[]): Sha256Hash {
  const sealed = entries
    .map(({ record, workingFile }) => ({ record, workingFile }))
    .sort((a, b) => compareIds(a.record, b.record));
  return hash("working-diff", serializeControlReport({ entries: sealed }));
}

/**
 * The entries `captureGitState` hashes. `entries` is null outside a Git repository. Exposed so a
 * reader holding only an indexed hash can test which local changes already existed at indexing.
 */
export function captureGitStateEntries(root: string): { headCommit: string | null; entries: GitStateEntry[] | null } {
  const repositoryRoot = canonicalRepositoryRoot(root);
  const gitRoot = findGitWorktreeRoot(repositoryRoot);
  const args = ["--no-optional-locks", "status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignore-submodules=none", "--", "."];
  const status = git(root, args);
  if (status.code !== 0) {
    if (gitRoot === null && /not a git repository/i.test(status.stderr)) {
      return { headCommit: null, entries: null };
    }
    throw new SemctxError("GIT_ERROR", "cannot capture control freshness: read Git status", {
      command: ["git", ...args],
      stderr: status.stderr,
    });
  }
  if (gitRoot === null) {
    throw new SemctxError("GIT_ERROR", "cannot locate the Git worktree root for freshness capture");
  }
  if (existsSync(resolve(root, ".gitmodules"))) {
    throw new SemctxError("GIT_ERROR", "Git submodules are unsupported by the control freshness seal");
  }

  const parts = new TextDecoder().decode(status.stdout).split("\0").filter((part) => part.length > 0);
  const headLine = parts.find((part) => part.startsWith("# branch.oid "));
  if (headLine === undefined) {
    throw new SemctxError("GIT_ERROR", "Git status did not report branch.oid");
  }
  const oid = headLine.slice("# branch.oid ".length);
  const headCommit = oid === "(initial)" ? null : oid;
  if (headCommit !== null && !/^[0-9a-f]+$/.test(headCommit)) {
    throw new SemctxError("GIT_ERROR", "Git status reported an invalid HEAD object id", { oid });
  }

  const entries: GitStateEntry[] = [];
  for (let index = 0; index < parts.length;) {
    const part = parts[index]!;
    if (part.startsWith("# ")) {
      index += 1;
      continue;
    }
    const parsed = parseStatusEntry(parts, index);
    const currentPath = resolveStatusPath(repositoryRoot, gitRoot, parsed.entry.path);
    const originalPath = parsed.entry.originalPath === undefined
      ? undefined
      : resolveStatusPath(repositoryRoot, gitRoot, parsed.entry.originalPath);
    if (
      isSemctxRuntimeArtifact(currentPath.repositoryRelative)
      && (originalPath === undefined || isSemctxRuntimeArtifact(originalPath.repositoryRelative))
    ) {
      index += parsed.consumed;
      continue;
    }
    const recordPrefix = parsed.entry.record.slice(0, -parsed.entry.path.length);
    entries.push({
      record: `${recordPrefix}${currentPath.repositoryRelative}${originalPath === undefined ? "" : `\0${originalPath.repositoryRelative}`}`,
      workingFile: parsed.entry.worktreeChanged
        ? workingFileState(currentPath, parsed.entry.untracked)
        : null,
      paths: [currentPath.repositoryRelative, ...(originalPath === undefined ? [] : [originalPath.repositoryRelative])],
    });
    index += parsed.consumed;
  }
  entries.sort((a, b) => compareIds(a.record, b.record));
  return { headCommit, entries };
}

function isSnapshotRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isIndexedControlSnapshot(value: unknown): value is IndexedControlSnapshot {
  if (!isSnapshotRecord(value)) return false;
  const parsed = value;
  const isHash = (candidate: unknown): candidate is Sha256Hash =>
    typeof candidate === "string" && /^sha256:[0-9a-f]{64}$/.test(candidate);
  return !(
    (parsed["schemaVersion"] !== 1 && parsed["schemaVersion"] !== 2)
    || typeof parsed["capturedAt"] !== "string"
    || !Number.isFinite(Date.parse(parsed["capturedAt"]))
    || typeof parsed["repositoryRoot"] !== "string"
    || parsed["repositoryRoot"].length === 0
    || (parsed["headCommit"] !== null && typeof parsed["headCommit"] !== "string")
    || !isHash(parsed["repositoryGraphHash"])
    || !isHash(parsed["semanticModelHash"])
    || !isHash(parsed["analysisInputHash"])
    || (parsed["workingDiffHash"] !== null && !isHash(parsed["workingDiffHash"]))
    || typeof parsed["storeSchemaVersion"] !== "number"
    || !Number.isSafeInteger(parsed["storeSchemaVersion"])
    || parsed["storeSchemaVersion"] < 0
    || typeof parsed["toolVersion"] !== "string"
    || parsed["toolVersion"].length === 0
    || (
      parsed["schemaVersion"] === 2
      && (
        !isHash(parsed["observedHunkIndexHash"])
        || (
          parsed["planeAIndexSnapshotHash"] !== undefined
          && !isHash(parsed["planeAIndexSnapshotHash"])
        )
        || (
          parsed["attestationSetHash"] !== null
          && !isHash(parsed["attestationSetHash"])
        )
      )
    )
  );
}

export function parseIndexedControlSnapshot(value: string | undefined): IndexedControlSnapshot | null {
  if (value === undefined) return null;
  try {
    const parsed: unknown = JSON.parse(value);
    if (!isIndexedControlSnapshot(parsed)) throw new Error("invalid control index snapshot");
    return parsed;
  } catch (error) {
    throw new SemctxError("STORE_ERROR", "invalid persisted control index snapshot", {
      table: "meta", id: CONTROL_INDEX_SNAPSHOT_META_KEY,
      cause: error instanceof Error ? error.message : String(error),
    });
  }
}

export function fingerprintPlaneAIndexSnapshot(
  value: string | undefined,
): Sha256Hash | null {
  if (value === undefined || value.length === 0) return null;
  try {
    return digestCanonical(JSON.parse(value)) as Sha256Hash;
  } catch {
    return null;
  }
}

/** Build a local, deterministic attestation. This does not assign a freshness verdict. */
export function buildControlFreshnessSeal(input: ControlFreshnessSealInput): ControlFreshnessSeal {
  const indexed = input.indexedSnapshot;
  const indexedPlaneAIndexSnapshotHash =
    indexed?.schemaVersion === 2
      ? indexed.planeAIndexSnapshotHash
      : undefined;
  const bindPlaneA =
    input.planeAIndexSnapshotHash !== undefined
    || indexedPlaneAIndexSnapshotHash !== undefined;
  const payload = {
    sealSchemaVersion: 1 as const,
    kind: "control_freshness_seal" as const,
    algorithm: "sha256-v1" as const,
    repositoryRoot: input.repositoryRoot,
    indexedRepositoryRoot: indexed?.repositoryRoot ?? null,
    headAtCapture: input.headAtCapture,
    indexedHeadCommit: indexed?.headCommit ?? null,
    repositoryGraphHash: fingerprintRepositoryFacts(input.repositoryFacts),
    indexedRepositoryGraphHash: indexed?.repositoryGraphHash ?? null,
    semanticModelHash: fingerprintSemanticModel(input.semanticModel),
    indexedSemanticModelHash: indexed?.semanticModelHash ?? null,
    analysisInputHash: input.analysisInputHash,
    indexedAnalysisInputHash: indexed?.analysisInputHash ?? null,
    workingDiffHash: input.workingDiffHash,
    indexedWorkingDiffHash: indexed?.workingDiffHash ?? null,
    indexedAt: indexed?.capturedAt ?? null,
    storeSchemaVersion: input.storeSchemaVersion,
    indexedStoreSchemaVersion: indexed?.storeSchemaVersion ?? null,
    toolVersion: input.toolVersion ?? CONTROL_FRESHNESS_TOOL_VERSION,
    indexedToolVersion: indexed?.toolVersion ?? null,
    ...(bindPlaneA
      ? {
          planeAIndexSnapshotHash: input.planeAIndexSnapshotHash ?? null,
          indexedPlaneAIndexSnapshotHash: indexedPlaneAIndexSnapshotHash ?? null,
        }
      : {}),
  };
  return { ...payload, sealHash: hash("control-freshness-seal", serializeControlReport(payload)) };
}

/** Assign a deterministic verdict to a previously captured seal without mutating repository state. */
export function evaluateControlFreshness(seal: ControlFreshnessSeal): ControlFreshnessStatusReport {
  const classification = classifyControlFreshnessSeal(seal);
  return status(seal, classification.verdict, classification.reasons);
}

/** Reasons an input is unusable before any seal can be built, so no seal accompanies the verdict. */
export type UnsealedInputReason = Extract<
  ControlFreshnessReason,
  | "REPOSITORY_NOT_INITIALIZED"
  | "REPOSITORY_NOT_INDEXED"
  | "INDEX_SNAPSHOT_INVALID"
  | "SEMANTIC_MODEL_INVALID"
  | "SEMANTIC_LIFECYCLE_INVALID"
>;

export function unsealedControlStatus(
  reason: UnsealedInputReason,
  ...rest: UnsealedInputReason[]
): ControlFreshnessStatusReport {
  const order = CONTROL_FRESHNESS_REASON_ORDER;
  const canonical = [...new Set([reason, ...rest])].sort((left, right) => order.indexOf(left) - order.indexOf(right));
  return status(null, "UNSEALED", canonical);
}

function status(
  freshnessSeal: ControlFreshnessSeal | null,
  verdict: ControlFreshnessStatusReport["verdict"],
  reasons: ControlFreshnessReason[],
): ControlFreshnessStatusReport {
  return {
    schemaVersion: 1,
    kind: "control_freshness_status",
    basis: "control_index_snapshot_v1",
    verdict,
    canRunHighRiskControl: verdict === "FRESH" || verdict === "DIRTY_KNOWN",
    reasons,
    freshnessSeal,
  };
}
