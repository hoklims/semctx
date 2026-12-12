import { EvidenceRecordSchema, ClaimSchema, TaskFrameSchema, ContextPackSchema, NodeKindSchema, EdgeKindSchema, EvidenceSourceKindSchema } from "@semantic-context/core";
import { constants, Database } from "bun:sqlite";
import { existsSync, lstatSync, realpathSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { SemctxError } from "@semantic-context/core";
import type {
  RepositoryGraph,
  RepositoryNode,
  RepositoryEdge,
  EvidenceRecord,
  Claim,
  TaskFrame,
  ContextPack,
} from "@semantic-context/core";
import { SCHEMA_SQL, SCHEMA_VERSION } from "./schema";

/** The database and every sidecar SQLite may create next to it, in WAL or rollback-journal mode. */
function databaseFiles(dbPath: string): string[] {
  return [dbPath, `${dbPath}-wal`, `${dbPath}-shm`, `${dbPath}-journal`];
}

/**
 * Nothing SQLite opens for this store may be a symlink or junction: the database itself or a
 * sidecar it creates on demand. SQLite follows links on open, so a planted one would send the
 * index or its journal outside the repository. `lstat` reports the entry itself, so a dangling
 * link is refused too; only an absent entry passes.
 */
export function assertUnlinkedDatabase(dbPath: string): void {
  for (const path of databaseFiles(dbPath)) {
    let stat;
    try {
      stat = lstatSync(path);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw error;
    }
    if (stat.isSymbolicLink()) {
      throw new SemctxError("CONFIG_INVALID", "linked repository store files are unsupported", { path });
    }
    if (!stat.isFile()) {
      throw new SemctxError("CONFIG_INVALID", "repository store files must be regular files", { path });
    }
  }
}

interface NodeRow {
  id: string;
  kind: string;
  name: string;
  file_path: string | null;
  bounded_context: string | null;
  exported: number | null;
  tags: string;
  evidence: string;
  metadata: string;
}

interface EdgeRow {
  id: string;
  kind: string;
  from_id: string;
  to_id: string;
  evidence: string;
  metadata: string;
}

interface EvidenceRow {
  id: string;
  file_path: string;
  start_line: number | null;
  end_line: number | null;
  source_kind: string;
  excerpt: string | null;
}

interface ClaimRow {
  id: string;
  kind: string;
  statement: string;
  subject_node_ids: string;
  evidence_ids: string;
  authority: number;
  freshness: number;
  confidence: number;
  verification_status: string;
  valid_from: string | null;
  valid_until: string | null;
  tags: string;
}

interface PayloadRow {
  id: string;
  payload: string;
}

interface WalCheckpointRow {
  busy: number;
  log: number;
  checkpointed: number;
}

const openStoreCounts = new Map<string, number>();
const WRITER_BUSY_TIMEOUT_MS = 1_000;

export interface RepositoryIndexSnapshot {
  graph: RepositoryGraph;
  evidence: EvidenceRecord[];
  claims: Claim[];
  metadata: Readonly<Record<string, string>>;
}

/** Storage port. The engine and CLI depend on this, never on SQLite directly. */
export interface RepositoryStore {
  saveGraph(graph: RepositoryGraph, evidence: EvidenceRecord[]): void;
  /** Replace graph, evidence, claims and index metadata in one SQLite transaction. */
  replaceIndex(snapshot: RepositoryIndexSnapshot): void;
  loadGraph(): RepositoryGraph;
  loadEvidence(): EvidenceRecord[];
  replaceClaims(claims: Claim[]): void;
  loadClaims(): Claim[];
  saveTaskFrame(taskFrame: TaskFrame): void;
  getTaskFrame(id: string): TaskFrame | undefined;
  listTaskFrames(): TaskFrame[];
  saveContextPack(pack: ContextPack): void;
  getContextPack(taskId: string): ContextPack | undefined;
  setMeta(key: string, value: string): void;
  getMeta(key: string): string | undefined;
  isIndexed(): boolean;
  close(): void;
}

/** Narrow read-only storage port for consumers that must never mutate repository state. */
export interface ReadonlyRepositoryStore {
  loadGraph(): RepositoryGraph;
  loadEvidence(): EvidenceRecord[];
  loadClaims(): Claim[];
  getTaskFrame(id: string): TaskFrame | undefined;
  getMeta(key: string): string | undefined;
  isIndexed(): boolean;
  close(): void;
}

/**
 * Existing-database reader. Opening this class never creates or migrates a store,
 * changes its journal mode, or writes metadata.
 */
export class SqliteRepositoryReader implements ReadonlyRepositoryStore {
  readonly #db: Database;

  private constructor(db: Database) {
    this.#db = db;
  }

  static openExisting(dbPath: string): SqliteRepositoryReader {
    assertUnlinkedDatabase(dbPath);
    if (!existsSync(dbPath)) {
      throw new SemctxError("STORE_ERROR", `repository store does not exist at ${dbPath}`, { dbPath });
    }
    if (existsSync(`${dbPath}-wal`) || existsSync(`${dbPath}-shm`)) {
      throw new SemctxError("STORE_ERROR", `repository store has active WAL sidecars at ${dbPath}`, {
        dbPath,
        reason: "close the writer and checkpoint the database before opening an immutable reader",
      });
    }

    // Bun's DatabaseOptions cannot combine `strict: true` with SQLITE_OPEN_URI.
    // The immutable URI is stricter for this port: SQLite cannot write, create
    // journals, or acquire locks, while the narrow methods bind every parameter.
    const immutableUri = `${pathToFileURL(dbPath).href}?immutable=1`;
    const flags = constants.SQLITE_OPEN_READONLY | constants.SQLITE_OPEN_URI;
    const db = new Database(immutableUri, flags);
    return new SqliteRepositoryReader(db);
  }

  loadGraph(): RepositoryGraph {
    return loadGraph(this.#db);
  }

  loadEvidence(): EvidenceRecord[] {
    return loadEvidence(this.#db);
  }

  loadClaims(): Claim[] {
    return loadClaims(this.#db);
  }

  getTaskFrame(id: string): TaskFrame | undefined {
    return getTaskFrame(this.#db, id);
  }

  getMeta(key: string): string | undefined {
    return getMeta(this.#db, key);
  }

  loadIndexMetadata(): { key: string; value: string }[] {
    const rows = this.#db.query("SELECT key, value FROM meta ORDER BY key").all() as { key: unknown; value: unknown }[];
    return rows.map(({ key, value }) => {
      if (typeof key !== "string" || typeof value !== "string") {
        throw new SemctxError("STORE_ERROR", "repository index metadata is not text");
      }
      return { key, value };
    });
  }

  isIndexed(): boolean {
    return isIndexed(this.#db);
  }

  close(): void {
    this.#db.close();
  }
}

export class SqliteRepositoryStore implements RepositoryStore {
  private readonly db: Database;
  private readonly databasePath: string;
  private isClosed = false;

  private constructor(db: Database, databasePath: string) {
    this.db = db;
    this.databasePath = databasePath;
  }

  static open(dbPath: string): SqliteRepositoryStore {
    assertUnlinkedDatabase(dbPath);
    const db = new Database(dbPath, { create: true });
    try {
      db.exec(`PRAGMA busy_timeout = ${WRITER_BUSY_TIMEOUT_MS};`);
      db.exec("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = OFF;");
      db.fileControl(constants.SQLITE_FCNTL_PERSIST_WAL, 0);
      db.exec(SCHEMA_SQL);
      const databasePath = realpathSync(dbPath);
      const store = new SqliteRepositoryStore(db, databasePath);
      store.setMeta("schema_version", String(SCHEMA_VERSION));
      openStoreCounts.set(databasePath, (openStoreCounts.get(databasePath) ?? 0) + 1);
      return store;
    } catch (cause) {
      db.close();
      throw cause;
    }
  }

  saveGraph(graph: RepositoryGraph, evidence: EvidenceRecord[]): void {
    const tx = this.db.transaction(() => {
      replaceGraphRows(this.db, graph, evidence);
      setMetaValue(this.db, "node_count", String(graph.nodes.length));
      setMetaValue(this.db, "edge_count", String(graph.edges.length));
    });
    tx();
  }

  replaceIndex(snapshot: RepositoryIndexSnapshot): void {
    const tx = this.db.transaction(() => {
      replaceGraphRows(this.db, snapshot.graph, snapshot.evidence);
      replaceClaimRows(this.db, snapshot.claims);
      setMetaValue(this.db, "node_count", String(snapshot.graph.nodes.length));
      setMetaValue(this.db, "edge_count", String(snapshot.graph.edges.length));
      for (const [key, value] of Object.entries(snapshot.metadata)) setMetaValue(this.db, key, value);
    });
    tx();
  }

  loadGraph(): RepositoryGraph {
    return loadGraph(this.db);
  }

  loadEvidence(): EvidenceRecord[] {
    return loadEvidence(this.db);
  }

  replaceClaims(claims: Claim[]): void {
    const tx = this.db.transaction(() => {
      replaceClaimRows(this.db, claims);
    });
    tx();
  }

  loadClaims(): Claim[] {
    return loadClaims(this.db);
  }

  saveTaskFrame(taskFrame: TaskFrame): void {
    this.db
      .query(`INSERT OR REPLACE INTO task_frames (id, raw_task, payload, created_at) VALUES (?, ?, ?, ?)`)
      .run(taskFrame.id, taskFrame.rawTask, JSON.stringify(taskFrame), taskFrame.createdAt);
  }

  getTaskFrame(id: string): TaskFrame | undefined {
    return getTaskFrame(this.db, id);
  }

  listTaskFrames(): TaskFrame[] {
    const rows = this.db.query(`SELECT id, payload FROM task_frames ORDER BY created_at DESC`).all() as PayloadRow[];
    return rows.map((row) => loadRow("task_frames", row.id, TaskFrameSchema, () => JSON.parse(row.payload) as unknown));
  }

  saveContextPack(pack: ContextPack): void {
    this.db
      .query(`INSERT OR REPLACE INTO context_packs (id, task_id, payload, generated_at) VALUES (?, ?, ?, ?)`)
      .run(pack.taskFrame.id, pack.taskFrame.id, JSON.stringify(pack), pack.generatedAt);
  }

  getContextPack(taskId: string): ContextPack | undefined {
    const row = this.db.query(`SELECT id, payload FROM context_packs WHERE task_id = ?`).get(taskId) as PayloadRow | null;
    return row === null ? undefined : loadRow("context_packs", row.id, ContextPackSchema, () => JSON.parse(row.payload) as unknown);
  }

  setMeta(key: string, value: string): void {
    setMetaValue(this.db, key, value);
  }

  getMeta(key: string): string | undefined {
    return getMeta(this.db, key);
  }

  isIndexed(): boolean {
    return isIndexed(this.db);
  }

  close(): void {
    if (this.isClosed) return;
    if (openStoreCount(this.databasePath) > 1) {
      this.closeDatabase();
      return;
    }
    let cleanupFailure: Error | undefined;
    try {
      this.db.fileControl(constants.SQLITE_FCNTL_PERSIST_WAL, 0);
      const checkpoint = this.db.query("PRAGMA wal_checkpoint(TRUNCATE);").get() as unknown;
      if (!isWalCheckpointRow(checkpoint)) {
        throw new SemctxError("STORE_ERROR", "repository store checkpoint returned an invalid result", { checkpoint });
      }
      if (checkpoint.busy !== 0) {
        throw new SemctxError("STORE_ERROR", "repository store checkpoint is busy", { checkpoint });
      }
      let journalMode: unknown;
      try {
        journalMode = this.db.query("PRAGMA journal_mode = DELETE;").get() as unknown;
      } catch (cause) {
        throw new SemctxError("STORE_ERROR", "repository store cannot leave WAL mode", { cause: String(cause) });
      }
      if (!isDeleteJournalModeRow(journalMode)) {
        throw new SemctxError("STORE_ERROR", "repository store cannot leave WAL mode", { journalMode });
      }
    } catch (cause) {
      cleanupFailure = cause instanceof Error
        ? cause
        : new SemctxError("STORE_ERROR", "repository store cleanup failed", { cause: String(cause) });
    }
    this.closeDatabase();
    if (cleanupFailure !== undefined) throw cleanupFailure;
  }

  private closeDatabase(): void {
    this.db.close();
    unregisterOpenStore(this.databasePath);
    this.isClosed = true;
  }
}

function openStoreCount(databasePath: string): number {
  const count = openStoreCounts.get(databasePath);
  if (count === undefined) {
    throw new SemctxError("STORE_ERROR", "repository store registry is inconsistent", { databasePath });
  }
  return count;
}

function unregisterOpenStore(databasePath: string): void {
  const count = openStoreCount(databasePath);
  if (count === 1) {
    openStoreCounts.delete(databasePath);
    return;
  }
  openStoreCounts.set(databasePath, count - 1);
}

function isWalCheckpointRow(value: unknown): value is WalCheckpointRow {
  if (typeof value !== "object" || value === null) return false;
  const row = value as Record<string, unknown>;
  return (row.busy === 0 || row.busy === 1)
    && Number.isInteger(row.log)
    && Number(row.log) >= 0
    && Number.isInteger(row.checkpointed)
    && Number(row.checkpointed) >= 0;
}

function isDeleteJournalModeRow(value: unknown): value is { journal_mode: "delete" } {
  if (typeof value !== "object" || value === null) return false;
  return (value as Record<string, unknown>).journal_mode === "delete";
}

function replaceGraphRows(db: Database, graph: RepositoryGraph, evidence: EvidenceRecord[]): void {
  db.exec("DELETE FROM nodes; DELETE FROM edges; DELETE FROM evidence;");
  const insNode = db.query(
    `INSERT OR REPLACE INTO nodes (id, kind, name, file_path, bounded_context, exported, tags, evidence, metadata)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  );
  for (const node of graph.nodes) {
    insNode.run(
      node.id,
      node.kind,
      node.name,
      node.filePath ?? null,
      node.boundedContext ?? null,
      node.exported === undefined ? null : node.exported ? 1 : 0,
      JSON.stringify(node.tags),
      JSON.stringify(node.evidence),
      JSON.stringify(node.metadata),
    );
  }
  const insEdge = db.query(
    `INSERT OR REPLACE INTO edges (id, kind, from_id, to_id, evidence, metadata) VALUES (?, ?, ?, ?, ?, ?)`,
  );
  for (const edge of graph.edges) {
    insEdge.run(edge.id, edge.kind, edge.from, edge.to, JSON.stringify(edge.evidence), JSON.stringify(edge.metadata));
  }
  const insEvidence = db.query(
    `INSERT OR REPLACE INTO evidence (id, file_path, start_line, end_line, source_kind, excerpt) VALUES (?, ?, ?, ?, ?, ?)`,
  );
  for (const item of evidence) {
    insEvidence.run(item.id, item.filePath, item.startLine ?? null, item.endLine ?? null, item.sourceKind, item.excerpt ?? null);
  }
}

function replaceClaimRows(db: Database, claims: Claim[]): void {
  db.exec("DELETE FROM claims;");
  const insert = db.query(
    `INSERT OR REPLACE INTO claims
     (id, kind, statement, subject_node_ids, evidence_ids, authority, freshness, confidence, verification_status, valid_from, valid_until, tags)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  );
  for (const claim of claims) {
    insert.run(
      claim.id,
      claim.kind,
      claim.statement,
      JSON.stringify(claim.subjectNodeIds),
      JSON.stringify(claim.evidenceIds),
      claim.authority,
      claim.freshness,
      claim.confidence,
      claim.verificationStatus,
      claim.validFrom ?? null,
      claim.validUntil ?? null,
      JSON.stringify(claim.tags),
    );
  }
}

function setMetaValue(db: Database, key: string, value: string): void {
  db.query(`INSERT OR REPLACE INTO meta (key, value) VALUES (?, ?)`).run(key, value);
}

function loadGraph(db: Database): RepositoryGraph {
  const nodeRows = db.query(`SELECT * FROM nodes ORDER BY id`).all() as NodeRow[];
  const edgeRows = db.query(`SELECT * FROM edges ORDER BY id`).all() as EdgeRow[];
  return {
    nodes: nodeRows.map(rowToNode),
    edges: edgeRows.map(rowToEdge),
  };
}

function loadEvidence(db: Database): EvidenceRecord[] {
  const rows = db.query(`SELECT * FROM evidence ORDER BY id`).all() as EvidenceRow[];
  return rows.map(rowToEvidence);
}

function loadClaims(db: Database): Claim[] {
  const rows = db.query(`SELECT * FROM claims ORDER BY id`).all() as ClaimRow[];
  return rows.map(rowToClaim);
}

function getTaskFrame(db: Database, id: string): TaskFrame | undefined {
  const row = db.query(`SELECT id, payload FROM task_frames WHERE id = ?`).get(id) as PayloadRow | null;
  return row === null ? undefined : loadRow("task_frames", row.id, TaskFrameSchema, () => JSON.parse(row.payload) as unknown);
}

function getMeta(db: Database, key: string): string | undefined {
  const row = db.query(`SELECT value FROM meta WHERE key = ?`).get(key) as { value: string } | null;
  return row === null ? undefined : row.value;
}

function isIndexed(db: Database): boolean {
  const row = db.query(`SELECT COUNT(*) AS c FROM nodes`).get() as { c: number } | null;
  return row !== null && row.c > 0;
}

const nodeKinds = new Set<string>(NodeKindSchema.options);
const edgeKinds = new Set<string>(EdgeKindSchema.options);
const evidenceSourceKinds = new Set<string>(EvidenceSourceKindSchema.options);

// These decoders only receive freshly parsed JSON owned by this module. JSON arrays
// are dense and cannot carry replaced iterators or non-JSON object instances.
function decodeTags(text: string): string[] {
  if (typeof text !== "string") throw new Error("tags must be JSON text");
  if (text === "[]") return [];
  const value: unknown = JSON.parse(text);
  if (!Array.isArray(value)) throw new Error("tags must be an array");
  for (let index = 0; index < value.length; index++) {
    if (typeof value[index] !== "string") throw new Error("tags must contain strings");
  }
  return value as string[];
}

function decodeEvidence(text: string): RepositoryNode["evidence"] {
  if (typeof text !== "string") throw new Error("evidence must be JSON text");
  const value: unknown = JSON.parse(text);
  if (!Array.isArray(value)) throw new Error("evidence must be an array");
  for (let index = 0; index < value.length; index++) {
    const item: unknown = value[index];
    if (item === null || typeof item !== "object" || Array.isArray(item)) throw new Error("evidence must contain records");
    const ref = item as Record<string, unknown>;
    if (typeof ref["filePath"] !== "string" || typeof ref["sourceKind"] !== "string"
      || !evidenceSourceKinds.has(ref["sourceKind"])
      || (ref["startLine"] !== undefined && !(typeof ref["startLine"] === "number" && Number.isSafeInteger(ref["startLine"]) && ref["startLine"] > 0))
      || (ref["endLine"] !== undefined && !(typeof ref["endLine"] === "number" && Number.isSafeInteger(ref["endLine"]) && ref["endLine"] > 0))
      || (ref["excerpt"] !== undefined && typeof ref["excerpt"] !== "string")) {
      throw new Error("invalid evidence reference");
    }
  }
  return value as RepositoryNode["evidence"];
}

function decodeMetadata(text: string): RepositoryNode["metadata"] {
  if (typeof text !== "string") throw new Error("metadata must be JSON text");
  const value: unknown = text === "{}" ? {} : JSON.parse(text);
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new Error("metadata must be a record");
  const record = value as Record<string, unknown>;
  // Match the canonical schema's inherited enumerable property semantics.
  for (const key in record) {
    const item = record[key];
    if (typeof item !== "string" && typeof item !== "boolean"
      && !(typeof item === "number" && Number.isFinite(item))) throw new Error("invalid metadata value");
  }
  return record as RepositoryNode["metadata"];
}

function loadRow<T>(table: string, id: string, schema: { parse(value: unknown): T }, value: () => unknown): T {
  try {
    return schema.parse(value());
  } catch (cause) {
    throw new SemctxError("STORE_ERROR", "invalid persisted repository row", {
      table, id, cause: cause instanceof Error ? cause.message : String(cause),
    });
  }
}

function rowToNode(row: NodeRow): RepositoryNode {
  try {
    if (typeof row.id !== "string" || row.id.length === 0
      || typeof row.kind !== "string" || !nodeKinds.has(row.kind) || typeof row.name !== "string"
      || (row.file_path !== null && typeof row.file_path !== "string")
      || (row.bounded_context !== null && typeof row.bounded_context !== "string")
      || (row.exported !== null && row.exported !== 0 && row.exported !== 1)) throw new Error("invalid node scalar");
    return {
      id: row.id,
      kind: row.kind as RepositoryNode["kind"],
      name: row.name,
      ...(row.file_path !== null ? { filePath: row.file_path } : {}),
      ...(row.bounded_context !== null ? { boundedContext: row.bounded_context } : {}),
      ...(row.exported !== null ? { exported: row.exported === 1 } : {}),
      evidence: decodeEvidence(row.evidence),
      tags: decodeTags(row.tags),
      metadata: decodeMetadata(row.metadata),
    };
  } catch (cause) {
    throw new SemctxError("STORE_ERROR", "invalid persisted repository row", {
      table: "nodes", id: row.id, cause: cause instanceof Error ? cause.message : String(cause),
    });
  }
}

function rowToEdge(row: EdgeRow): RepositoryEdge {
  try {
    if (typeof row.id !== "string" || row.id.length === 0
      || typeof row.kind !== "string" || !edgeKinds.has(row.kind)
      || typeof row.from_id !== "string" || row.from_id.length === 0
      || typeof row.to_id !== "string" || row.to_id.length === 0) throw new Error("invalid edge scalar");
    return {
      id: row.id,
      kind: row.kind as RepositoryEdge["kind"],
      from: row.from_id,
      to: row.to_id,
      evidence: decodeEvidence(row.evidence),
      metadata: decodeMetadata(row.metadata),
    };
  } catch (cause) {
    throw new SemctxError("STORE_ERROR", "invalid persisted repository row", {
      table: "edges", id: row.id, cause: cause instanceof Error ? cause.message : String(cause),
    });
  }
}

function rowToEvidence(row: EvidenceRow): EvidenceRecord {
  return loadRow("evidence", row.id, EvidenceRecordSchema, () => ({
    id: row.id,
    filePath: row.file_path,
    ...(row.start_line !== null ? { startLine: row.start_line } : {}),
    ...(row.end_line !== null ? { endLine: row.end_line } : {}),
    sourceKind: row.source_kind,
    ...(row.excerpt !== null ? { excerpt: row.excerpt } : {}),
  }));
}

function rowToClaim(row: ClaimRow): Claim {
  return loadRow("claims", row.id, ClaimSchema, () => ({
    id: row.id,
    kind: row.kind,
    statement: row.statement,
    subjectNodeIds: JSON.parse(row.subject_node_ids) as unknown,
    evidenceIds: JSON.parse(row.evidence_ids) as unknown,
    authority: row.authority,
    freshness: row.freshness,
    confidence: row.confidence,
    verificationStatus: row.verification_status,
    ...(row.valid_from !== null ? { validFrom: row.valid_from } : {}),
    ...(row.valid_until !== null ? { validUntil: row.valid_until } : {}),
    tags: JSON.parse(row.tags) as unknown,
  }));
}
