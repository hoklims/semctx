import { discoverRepository } from "../../../packages/ts-analyzer/src/discovery";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const checkout = resolve(process.argv[2] ?? join(import.meta.dir, "../../.."));
const suffix = process.platform === "win32" ? ".exe" : "";
const sql = resolve(process.argv[3] ?? join(checkout, "rust/sql-index/target/debug/semctx-sql-index" + suffix));
const publish = resolve(process.argv[4] ?? join(checkout, "rust/index-publication/target/debug/semctx-index-publication" + suffix));
const source = (path: string) => pathToFileURL(join(checkout, path)).href;
const { loadConfig } = await import(source("packages/repository-store/src/index.ts"));
const { legacyTypeScriptAnalysisCompiler } = await import(source("packages/ts-analyzer/src/analysis-compiler.ts"));
const { CONTROL_FRESHNESS_TOOL_VERSION, captureTrackedWorkingDiff, controlRepositoryIdentity } = await import(source("packages/app-services/src/freshness.ts"));
const { digestCanonical } = await import(source("packages/plane-a-internal/src/index.ts"));
const cli = join(checkout, "apps/cli/src/index.ts");

const scenarios = {
  "ordinary-sql": { "migrations/001.sql": "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n" },
  "unicode-crlf-sql": {
    "migrations/001.sql": "CREATE TABLE account (id integer);\n-- @constraint account-unique: Café and unicode 🐙.\n",
    "migrations/002.sql": "CREATE TABLE ledger (id integer);\r\n-- @constraint account-unique: across SQL files\r\n",
  },
  "empty-sql": { "migrations/001.sql": "" },
  "dirty-tracked-sql": { "migrations/001.sql": "CREATE TABLE account (id integer);\n" },
} as const;

for (const [name, files] of Object.entries(scenarios)) {
  const temp = realpathSync(mkdtempSync(join(tmpdir(), "sql-freshness-publication-")));
  const root = join(temp, "fixture");
  function run(args: string[], input?: unknown) {
    return Bun.spawnSync(args, {cwd:root, stdin: input === undefined ? "ignore" : Buffer.from(JSON.stringify(input)), stdout:"pipe", stderr:"pipe"});
  }
  function success(args: string[], input?: unknown) {
    const result = run(args, input);
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  }
  function readMeta(path: string) {
    const db = new Database(path, {readonly:true});
    try {
      return Object.fromEntries((db.query("SELECT key,value FROM meta").all() as {key:string,value:string}[]).map(row => [row.key,row.value]));
    } finally { db.close(); }
  }
  function lifecycle() {
    return ["status", "index-health"].map(command => {
      const result = run([process.execPath, cli, command, "--root", root, "--json"]);
      return [result.exitCode, result.stdout.toString(), result.stderr.toString()] as const;
    });
  }
  try {
    mkdirSync(join(root, "migrations"), {recursive:true});
    for (const [path, content] of Object.entries(files)) writeFileSync(join(root, path), content);
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    success(["git", "init", "-q"]);
    success(["git", "config", "core.autocrlf", "false"]);
    success(["git", "add", "."]);
    success(["git", "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);
    success([process.execPath, cli, "init", "--root", root, "--json"]);
    success(["git", "add", "-f", ".gitignore", ".semctx/config.json"]);
    success(["git", "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "--allow-empty", "-qm", "initialize"]);
    if (name === "dirty-tracked-sql") {
      writeFileSync(join(root, "migrations/001.sql"), "CREATE TABLE account (id integer, balance integer);\n-- Café 🐙\n");
    }
    const database = join(root, ".semctx/semctx.db");
    const initialMetadata = existsSync(database) ? readMeta(database) : {};
    const noPriorAttestation = !Object.hasOwn(initialMetadata, "control_attestation_index_v1");
    assert.ok(!Object.hasOwn(initialMetadata, "control_index_snapshot_v1"));
    assert.ok(noPriorAttestation);
    const original = JSON.parse(success([process.execPath, cli, "index", "--record", "--root", root, "--json"]));
    const expected = lifecycle();
    const verificationStatePath = join(root, ".semctx/verification-state.json");
    const bunVerificationState = readFileSync(verificationStatePath);
    const indexedMetadata = readMeta(database);
    const planeAJson = indexedMetadata.plane_a_index_snapshot_v1;
    assert.ok(planeAJson);
    const expectedPlaneA = JSON.parse(planeAJson);
    const config = loadConfig(root);
    const discovery = discoverRepository(config);
    const producer = legacyTypeScriptAnalysisCompiler.producerIdentity("typescript");
    const native = JSON.parse(success([sql, "facts", root]));
    const rows = JSON.parse(success([sql, "snapshot", config.repositoryRoot], native));
    const headCommit = success(["git", "rev-parse", "HEAD"]).trim();
    const statusArguments = ["git", "--no-optional-locks", "status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignore-submodules=none", "--", "."];
    const gitStatus = Array.from(Buffer.from(success(statusArguments)));
    const sidecarInput = {
      config, producer, dialectVersion: legacyTypeScriptAnalysisCompiler.dialectVersion,
      paths: native.paths, facts: native.facts,
      files: discovery.files.map(({relPath,role,language,content}) => ({relPath,role,language:language??null,content})),
      candidates: discovery.candidates, rows,
      workspace: {schemaVersion:1,repositoryId:"repo:fixture",nodes:[],edges:[],candidates:[],diagnostics:[]},
      capturedAt: original.freshnessSeal.indexedAt,
      headCommit
    };
    const generated = JSON.parse(success([sql, "metadata"], sidecarInput));
    assert.equal(generated.metadata.plane_a_index_snapshot_v1, indexedMetadata.plane_a_index_snapshot_v1);
    assert.equal(generated.planeAIndexSnapshotHash, digestCanonical(expectedPlaneA));
    const input = {
      capturedAt: sidecarInput.capturedAt,
      gitStatus,
      repositoryIdentity: controlRepositoryIdentity(root),
      repositoryGraphHash: generated.repositoryGraphHash,
      analysisInputHash: generated.analysisInputHash,
      trackedPatch: Array.from(captureTrackedWorkingDiff(root)),
      planeAIndexSnapshotHash: generated.planeAIndexSnapshotHash,
      storeSchemaVersion: Number(indexedMetadata.schema_version),
      toolVersion: CONTROL_FRESHNESS_TOOL_VERSION,
      attestationAbsent: noPriorAttestation,
    };
    for (const invalid of [{...input, attestationAbsent:false}, {...input, trackedPatch:[10]}, {...input, gitStatus:gitStatus.slice(0,-1)}]) {
      const refused = run([publish, "publication", root], invalid);
      assert.notEqual(refused.exitCode, 0);
      assert.equal(refused.stdout.length, 0);
    }
    const firstMigration = join(root, "migrations/001.sql");
    const originalMigration = readFileSync(firstMigration);
    try {
      writeFileSync(firstMigration, Buffer.concat([originalMigration, Buffer.from("\n-- dirty witness\n")]));
      const dirtyStatus = Array.from(Buffer.from(success(statusArguments)));
      const refused = run([publish, "publication", root], {...input, gitStatus:dirtyStatus});
      assert.notEqual(refused.exitCode, 0);
      assert.equal(refused.stdout.length, 0);
    } finally { writeFileSync(firstMigration, originalMigration); }
    const candidate = JSON.parse(success([publish, "publication", root], input));
    assert.deepEqual(candidate.seal, original.freshnessSeal);
    for (const [key, content] of Object.entries(candidate.metadata)) {
      assert.equal(content, indexedMetadata[key], key);
    }
    const metadata = {...generated.metadata, ...candidate.metadata};
    const metadataPath = join(temp, "native-metadata.json");
    writeFileSync(metadataPath, JSON.stringify(metadata));
    renameSync(database, database + ".bun-reference");
    success([sql, "snapshot", config.repositoryRoot, database, metadataPath], native);
    const actualMeta = readMeta(database);
    for (const [key, value] of Object.entries(indexedMetadata)) {
      assert.equal(actualMeta[key], value, key);
    }
    assert.deepEqual(Object.keys(actualMeta).sort(), Object.keys(indexedMetadata).sort());
    assert.deepEqual(lifecycle(), expected);
    assert.deepEqual(readFileSync(verificationStatePath), bunVerificationState);
    console.log(JSON.stringify({name, metadata: Object.keys(actualMeta).length, sealHash: candidate.seal.sealHash, exitCodes: expected.map(row=>row[0])}));
  } finally { rmSync(temp, {recursive:true,force:true}); }
}
