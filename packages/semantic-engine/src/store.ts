/**
 * File store for the semantic layer. `.semctx/semantic/**.sem` is the Git-versioned source of
 * truth; this module reads and writes it deterministically via the DSL. SQLite is not used for
 * Plane B in v1.
 */

import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { compareIds, SemctxError } from "@semantic-context/core";
import { semctxDir, writeFileNoFollow } from "@semantic-context/repository-store";
import { parseSemanticSource, formatChange, formatModel } from "@semantic-context/semantic-dsl";
import type { Diagnostic } from "@semantic-context/semantic-dsl";
import { mergeModels, emptyModel } from "@semantic-context/semantic-model";
import type { SemanticModel, SemanticNode, ChangeContract, SemanticNodeKind } from "@semantic-context/semantic-model";
import {
  semanticDir,
  workingDir,
  changesDir,
  targetsDir,
  kindFilePath,
  changeFilePath,
  activeChangePath,
  handoffJsonPath,
  handoffMarkdownPath,
} from "./paths";
import { ensureSemanticGitignore } from "./gitignore";
import SCAFFOLD_FILES from "./scaffold-files.json";

export interface LoadResult {
  model: SemanticModel;
  diagnostics: Diagnostic[];
  /** Ids seen in more than one file — a duplicate-declaration smell. */
  duplicateIds: string[];
}

function assertSemanticEntryType(path: string, expected: "file" | "directory"): void {
  let stat;
  try {
    stat = lstatSync(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
    throw new SemctxError("CONFIG_INVALID", "semantic model entry could not be inspected", { path, cause: String(error) });
  }
  if (stat.isSymbolicLink()) {
    throw new SemctxError("CONFIG_INVALID", "semantic model symlinks are unsupported", { path });
  }
  const valid = expected === "file" ? stat.isFile() : stat.isDirectory();
  if (!valid) {
    throw new SemctxError("CONFIG_INVALID", `semantic model entry must be a ${expected}`, { path, expected });
  }
}

/**
 * No node of the semantic tree that this module opens may be a symlink or junction: the
 * directories from `.semctx` down, and the working pointer and handoff files. `existsSync`,
 * `readdirSync` and every read follow links, so a checkout that plants one of them as a link to
 * another location would otherwise have its authored intent read from, and rewritten, outside
 * the repository. Writes go through `writeFileNoFollow`, which refuses a linked destination and
 * never stages through a guessable temporary name.
 */
export function assertUnlinkedSemanticTree(root: string): void {
  for (const entry of [
    semctxDir(root),
    semanticDir(root),
    changesDir(root),
    targetsDir(root),
    workingDir(root),
  ]) {
    assertSemanticEntryType(entry, "directory");
  }
  for (const entry of [activeChangePath(root), handoffJsonPath(root), handoffMarkdownPath(root)]) {
    assertSemanticEntryType(entry, "file");
  }
}

export function listSemFiles(dir: string): string[] {
  assertSemanticEntryType(dir, "directory");
  if (!existsSync(dir)) return [];
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => compareIds(a.name, b.name))) {
    const full = join(dir, entry.name);
    if (entry.isSymbolicLink()) {
      throw new SemctxError("CONFIG_INVALID", "semantic model symlinks are unsupported", { file: full });
    }
    if (entry.isDirectory()) out.push(...listSemFiles(full));
    else if (entry.isFile() && entry.name.endsWith(".sem")) out.push(full);
    else if (!entry.isFile()) {
      throw new SemctxError("CONFIG_INVALID", "semantic model entries must be regular files or directories", { path: full });
    }
  }
  return out;
}

export function relFile(root: string, full: string): string {
  return full.slice(root.length + 1).replace(/\\/g, "/");
}

/** Load and merge every versioned `.sem` file under `.semctx/semantic/`. */
export function loadSemanticModel(root: string): LoadResult {
  assertUnlinkedSemanticTree(root);
  const files = listSemFiles(semanticDir(root));
  const diagnostics: Diagnostic[] = [];
  const seen = new Map<string, number>();
  const models: SemanticModel[] = [];
  for (const file of files) {
    const parsed = parseSemanticSource(readFileSync(file, "utf8"), relFile(root, file));
    diagnostics.push(...parsed.diagnostics);
    for (const id of [...parsed.model.nodes.map((n) => n.id), ...parsed.model.changes.map((c) => c.id)]) {
      seen.set(id, (seen.get(id) ?? 0) + 1);
    }
    models.push(parsed.model);
  }
  const duplicateIds = [...seen.entries()].filter(([, n]) => n > 1).map(([id]) => id).sort(compareIds);
  return { model: models.length > 0 ? mergeModels(...models) : emptyModel(), diagnostics, duplicateIds };
}

export type ActiveChangePointerState = "missing" | "valid" | "invalid";

export interface ActiveChangePointerResult {
  state: ActiveChangePointerState;
  change?: ChangeContract;
  diagnostics: Diagnostic[];
}

/** Inspect the local active-change pointer without collapsing malformed content into "missing". */
export function readActiveChangePointer(root: string): ActiveChangePointerResult {
  assertUnlinkedSemanticTree(root);
  const path = activeChangePath(root);
  if (!existsSync(path)) return { state: "missing", diagnostics: [] };
  const parsed = parseSemanticSource(readFileSync(path, "utf8"), "working/active-change.sem");
  const invalid = parsed.diagnostics.some((diagnostic) => diagnostic.severity === "error")
    || parsed.model.nodes.length > 0
    || parsed.model.changes.length !== 1;
  if (invalid) return { state: "invalid", diagnostics: parsed.diagnostics };
  return { state: "valid", change: parsed.model.changes[0], diagnostics: parsed.diagnostics };
}

/** The working active change contract, if one valid pointer is open. */
export function loadActiveChange(root: string): ChangeContract | undefined {
  const pointer = readActiveChangePointer(root);
  if (pointer.state === "invalid") {
    throw new SemctxError("CONFIG_INVALID", "active-change pointer is malformed", {
      path: activeChangePath(root),
      state: pointer.state,
      diagnostics: pointer.diagnostics,
    });
  }
  return pointer.change;
}

/** Compare pointer and versioned contract content while ignoring their different source locations. */
export function sameChangeContractContent(left: ChangeContract, right: ChangeContract): boolean {
  return formatChange(left) === formatChange(right);
}

/** The versioned model overlaid with the working active change (later wins). */
export function loadModelWithWorking(root: string): LoadResult {
  const base = loadSemanticModel(root);
  const active = loadActiveChange(root);
  if (active === undefined) return base;
  return { ...base, model: mergeModels(base.model, { nodes: [], changes: [active] }) };
}

/** Rewrite the per-kind file for `kind` with exactly `nodes` (canonical formatting). */
export function writeKindFile(root: string, kind: Exclude<SemanticNodeKind, "change">, nodes: SemanticNode[]): void {
  assertUnlinkedSemanticTree(root);
  writeFileNoFollow(root, kindFilePath(root, kind), formatModel({ nodes, changes: [] }));
}

/** Write a change contract to its versioned file `.semctx/semantic/changes/<id>.sem`. */
export function writeChangeFile(root: string, change: ChangeContract): void {
  assertUnlinkedSemanticTree(root);
  writeFileNoFollow(root, changeFilePath(root, change.id), formatModel({ nodes: [], changes: [change] }));
}

export function removeChangeFile(root: string, changeId: string): void {
  assertUnlinkedSemanticTree(root);
  const path = changeFilePath(root, changeId);
  if (existsSync(path)) rmSync(path);
}

/** Persist the working active change (local, git-ignored). */
export function writeActiveChange(root: string, change: ChangeContract): void {
  assertUnlinkedSemanticTree(root);
  writeFileNoFollow(root, activeChangePath(root), formatModel({ nodes: [], changes: [change] }));
}

export function clearActiveChange(root: string): void {
  assertUnlinkedSemanticTree(root);
  const path = activeChangePath(root);
  if (existsSync(path)) rmSync(path);
}

export interface FormatOutcome {
  file: string;
  changed: boolean;
  /** True when the file parsed to an empty model (comments/blank only) and was left untouched. */
  skipped: boolean;
}

/**
 * Canonicalise every versioned `.sem` file. Dry by default (reports what differs); pass `write` to
 * apply. Canonical form omits comments, so comment-only files (empty model) are skipped to avoid
 * blanking scaffold guidance; comments inside content files are dropped on write (canonical form).
 */
export function formatSemanticFiles(root: string, write: boolean): FormatOutcome[] {
  assertUnlinkedSemanticTree(root);
  const parsedFiles = listSemFiles(semanticDir(root)).map((file) => {
    const before = readFileSync(file, "utf8");
    return { file, before, parsed: parseSemanticSource(before, relFile(root, file)) };
  });
  const invalid = parsedFiles
    .flatMap(({ file, parsed }) => parsed.diagnostics
      .filter((diagnostic) => diagnostic.severity === "error")
      .map((diagnostic) => ({ file: relFile(root, file), diagnostic })));
  if (invalid.length > 0) {
    throw new SemctxError("CONFIG_INVALID", "semantic source contains errors and cannot be formatted", {
      invalid,
    });
  }
  const out: FormatOutcome[] = [];
  for (const { file, before, parsed } of parsedFiles) {
    if (parsed.model.nodes.length === 0 && parsed.model.changes.length === 0) {
      out.push({ file: relFile(root, file), changed: false, skipped: true });
      continue;
    }
    const after = formatModel(parsed.model);
    const changed = after !== before;
    if (changed && write) writeFileNoFollow(root, file, after);
    out.push({ file: relFile(root, file), changed, skipped: false });
  }
  return out;
}

export interface ScaffoldPlan {
  file: string;
  action: "create" | "skip-exists" | "overwrite";
}


/**
 * Create `.semctx/semantic/` with a clean, minimal example and `.semctx/working/`. Never overwrites
 * without `force`. Also refines `.gitignore` so `.semctx/semantic/` is tracked.
 */
export function initSemanticScaffold(root: string, opts: { force?: boolean; dryRun?: boolean } = {}): {
  plan: ScaffoldPlan[];
  gitignore: ReturnType<typeof ensureSemanticGitignore>;
} {
  const force = opts.force === true;
  const dryRun = opts.dryRun === true;
  assertUnlinkedSemanticTree(root);
  // Validate authored/custom semantic entries before creating config-adjacent scaffold files.
  listSemFiles(semanticDir(root));
  if (!dryRun) {
    mkdirSync(semanticDir(root), { recursive: true });
    mkdirSync(changesDir(root), { recursive: true });
    mkdirSync(workingDir(root), { recursive: true });
  }
  const plan: ScaffoldPlan[] = [];
  for (const [name, content] of Object.entries(SCAFFOLD_FILES)) {
    const abs = join(semanticDir(root), name);
    // A linked scaffold target is refused outright rather than reported as "skip-exists".
    assertSemanticEntryType(abs, "file");
    const exists = existsSync(abs);
    const action: ScaffoldPlan["action"] = !exists ? "create" : force ? "overwrite" : "skip-exists";
    if (!dryRun && action !== "skip-exists") writeFileNoFollow(root, abs, content);
    plan.push({ file: `.semctx/semantic/${name}`, action });
  }
  const gitignore = ensureSemanticGitignore(root, dryRun);
  return { plan, gitignore };
}
