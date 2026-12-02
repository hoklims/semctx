import { discoverRepository } from "../../../packages/ts-analyzer/src/discovery";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const checkout = process.argv[2]!;
const native = process.argv[3]!;
const storeModule = pathToFileURL(join(checkout, "packages/repository-store/src/index.ts")).href;
const { loadConfig, SqliteRepositoryReader } = await import(storeModule);
const { captureTrackedWorkingDiff, controlRepositoryIdentity } = await import(pathToFileURL(join(checkout, "packages/app-services/src/freshness.ts")).href);
const { legacyTypeScriptAnalysisCompiler } = await import(pathToFileURL(join(checkout, "packages/ts-analyzer/src/analysis-compiler.ts")).href);
const { canonicalJson } = await import(pathToFileURL(join(checkout, "packages/plane-a-internal/src/index.ts")).href);

const scenarios = [
  ["tracked-migration", {
    "migrations/001.sql": "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
  }],
  ["merge-evidence-first-statement", {
    "migrations/001.sql": "CREATE TABLE account (id integer);\n-- @constraint account-unique: Café and unicode 🐙.\n-- @constraint account-unique: local repeated marker\n",
    "migrations/002.sql": "CREATE TABLE IF NOT EXISTS \x60ledger\x60 (id integer);\r\n-- @constraint account-unique: across files\r\n-- @constraint ledger-integrity\n",
  }],
  ["empty-migration", { "migrations/001.sql": "" }],
  ["sql-markdown-mdx", {
    "migrations/001.sql": "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
    "README.md": "# Accounts 🐙\n\nDocuments the account fixture.\n",
    "docs/guide.mdx": "---\nstatus: draft\n---\n# Draft guide\n<Banner />\n",
  }],
  ["sql-empty-and-unclosed-docs", {
    "migrations/001.sql": "",
    "docs/empty.md": "",
    "docs/unclosed.md": "---\ncapabilities: [intentionally not frontmatter]\n# Unclosed frontmatter\n",
  }],
  ["no-migration", { "note.txt": "outside supported discovery" }],
  ["excluded-dialects", {
    "migrations/001.sql": "",
    "ignored.js": "const example = 1;\n",
    "ignored.py": "pass\n",
    "ignored.rs": "fn example() {}\n",
  }],
] as const;

for (const [scenario, files] of scenarios) {
  const temp = realpathSync(mkdtempSync(join(tmpdir(), "sql-index-compose-")));
  const root = join(temp, "fixture");
  try {
    mkdirSync(join(root, "migrations"), { recursive: true });
    for (const [path, content] of Object.entries(files)) {
      const destination = join(root, path);
      mkdirSync(dirname(destination), { recursive: true });
      writeFileSync(destination, content);
    }
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    const gitConfig = join(temp, "empty-git-config");
    writeFileSync(gitConfig, "");
    function run(args: string[], stdin?: string) {
      const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1" };
      const result = Bun.spawnSync(args, { cwd: root, env, stdin: stdin === undefined ? "ignore" : Buffer.from(stdin), stdout: "pipe", stderr: "pipe" });
      return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
    }
    function successful(args: string[], stdin?: string) {
      const result = run(args, stdin);
      assert.equal(result.code, 0, result.stderr);
      return result.stdout;
    }
    function cli(command: string, ...args: string[]) {
      return run([process.execPath, join(checkout, "apps/cli/src/index.ts"), command, "--root", root, "--json", ...args]);
    }
    function loadRows(database: string) {
      const reader = SqliteRepositoryReader.openExisting(database);
      try {
        return { graph: reader.loadGraph(), evidence: reader.loadEvidence(), claims: reader.loadClaims() };
      } finally {
        reader.close();
      }
    }
    successful(["git", "init", "-q"]);
    successful(["git", "add", "."]);
    successful(["git", "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);
    assert.equal(cli("init").code, 0);
    successful(["git", "add", "-f", ".gitignore", ".semctx/config.json"]);
    successful(["git", "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "--allow-empty", "-qm", "initialize"]);
    const indexed = cli("index", "--record");
    assert.equal(indexed.code, 0, indexed.stderr);
    const publication = JSON.parse(indexed.stdout);
    assert.ok(publication.indexed);
    const config = loadConfig(root);
    const discovery = discoverRepository(config);
    assert.equal(config.version, 1);

    const database = join(root, ".semctx/semctx.db");
    const rows = loadRows(database);
    const sql = new Database(database, { readonly: true });
    const metadata = Object.fromEntries(sql.query<{ key: string; value: string }, []>("SELECT key,value FROM meta").all().map(row => [row.key,row.value]));
    sql.close();

    const facts = successful([native, "facts", root]);
    const nativeRows = JSON.parse(successful([native, "snapshot", config.repositoryRoot], facts));
    assert.deepEqual(nativeRows, rows);
    const { plane_a_index_snapshot_v1: planeAJson, control_index_snapshot_v1: controlJson } = metadata;
    assert.ok(planeAJson && controlJson);
    const planeA = JSON.parse(planeAJson);
    const control = JSON.parse(controlJson);
    const acquired = JSON.parse(successful([native, "acquire", root]));
    assert.deepEqual(acquired, {
      config,
      producer: legacyTypeScriptAnalysisCompiler.producerIdentity("typescript"),
      dialectVersion: legacyTypeScriptAnalysisCompiler.dialectVersion,
      files: discovery.files.map(({relPath, role, language, content}) => ({relPath, role, language: language ?? null, content})),
      candidates: discovery.candidates,
      gitStatus: Array.from(Buffer.from(successful(["git", "--no-optional-locks", "status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignore-submodules=none", "--", "."]))),
      trackedPatch: Array.from(captureTrackedWorkingDiff(root)),
      repositoryIdentity: controlRepositoryIdentity(root),
    });
    const capture = {...JSON.parse(facts), ...acquired};
    const sidecar = successful([native, "sidecar"], JSON.stringify(capture));
    assert.equal(sidecar, canonicalJson({sidecar: planeA.sidecar, sidecarDigest: planeA.sidecarDigest}) + "\n");
    const metadataCapture = {
      ...capture,
      rows: nativeRows,
      workspace: {schemaVersion: 1, repositoryId: "repo:fixture", nodes: [], edges: [], candidates: [], diagnostics: []},
      capturedAt: publication.freshnessSeal.indexedAt,
      headCommit: successful(["git", "rev-parse", "HEAD"]).trim(),
    };
    const nativeMeta = JSON.parse(successful([native, "metadata"], JSON.stringify(metadataCapture)));
    const derivedKeys = [
      "indexed_at", "indexed_commit", "indexed_repository_graph_hash",
      "plane_a_index_snapshot_v1", "plane_a_unresolved_reference_index_v1",
    ];
    assert.deepEqual(nativeMeta, {
      planeAIndexSnapshotHash: control.planeAIndexSnapshotHash,
      repositoryGraphHash: control.repositoryGraphHash,
      analysisInputHash: control.analysisInputHash,
      metadata: Object.fromEntries(derivedKeys.map(key => [key, metadata[key]])),
    });
    const expected = ["status", "index-health"].map(command => cli(command));
    assert.ok(expected.every(result => JSON.parse(result.stdout).kind));

    assert.ok(["-shm", "-wal"].every(suffix => !existsSync(database + suffix)));
    const inputMetadata = join(temp, "reference-metadata.json");
    writeFileSync(inputMetadata, JSON.stringify({
      ...nativeMeta.metadata,
      control_index_snapshot_v1: metadata.control_index_snapshot_v1,
      control_observed_hunks_v1: metadata.control_observed_hunks_v1,
    }));
    if (scenario === "tracked-migration") {
      const configFile = join(root, ".semctx/config.json");
      const originalConfig = readFileSync(configFile);
      writeFileSync(configFile, JSON.stringify({...config, exclude: []}));
      const customExclusions = run([native, "acquire", root]);
      assert.notEqual(customExclusions.code, 0);
      assert.equal(customExclusions.stdout, "");
      writeFileSync(configFile, originalConfig);

      const untrackedSource = join(root, "untracked.sql");
      writeFileSync(untrackedSource, "CREATE TABLE untracked;");
      const dirty = run([native, "acquire", root]);
      assert.notEqual(dirty.code, 0);
      assert.equal(dirty.stdout, "");
      rmSync(untrackedSource);

      const malformed = JSON.parse(facts);
      malformed.facts[0].ordinal = 0;
      const refusedDatabase = join(temp, "refused.sqlite");
      const refused = run([native, "snapshot", config.repositoryRoot, refusedDatabase, inputMetadata], JSON.stringify(malformed));
      assert.notEqual(refused.code, 0);
      assert.equal(refused.stdout, "");
      assert.equal(existsSync(refusedDatabase), false);

      const invalid = [
        { ...capture, config: { ...config, version: 2 } },
        { ...capture, candidates: [] },
        { ...capture, candidates: [...capture.candidates, capture.candidates[0]] },
        { ...capture, facts: [{ ...capture.facts[0], evidence: [{filePath: "other.sql", startLine: 1, sourceKind: "code"}]}, ...capture.facts.slice(1)] },
      ];
      for (const input of invalid) {
        const refusedSidecar = run([native, "sidecar"], JSON.stringify(input));
        assert.notEqual(refusedSidecar.code, 0);
        assert.equal(refusedSidecar.stdout, "");
      }
    }

    if (scenario === "sql-markdown-mdx") {
      const guide = join(root, "docs/guide.mdx");
      const originalGuide = readFileSync(guide);
      const outsideScope = [
        "---\nstatus: deprecated\n---\n# Deprecated\n",
        "---\ncontradicts: [missing.md]\n---\n# Contradiction\n",
        "---\ncapabilities: [accounting]\n---\n# Capability\n",
      ];
      for (const content of outsideScope) {
        writeFileSync(guide, content);
        const refusedFacts = run([native, "facts", root]);
        assert.notEqual(refusedFacts.code, 0);
        assert.equal(refusedFacts.stdout, "");
      }
      writeFileSync(guide, originalGuide);

      const mismatchedScope = {
        ...capture,
        candidates: capture.candidates.map((candidate: { relPath: string }) =>
          candidate.relPath === "docs/guide.mdx" ? {...candidate, language: "sql"} : candidate),
      };
      const refusedSidecar = run([native, "sidecar"], JSON.stringify(mismatchedScope));
      assert.notEqual(refusedSidecar.code, 0);
      assert.equal(refusedSidecar.stdout, "");

      const forged = JSON.parse(facts);
      const document = forged.facts.find((fact: { kind: string }) => fact.kind === "document");
      document.evidence[0].sourceKind = "code";
      const refusedDatabase = join(temp, "refused-document.sqlite");
      const refusedSnapshot = run(
        [native, "snapshot", config.repositoryRoot, refusedDatabase, inputMetadata],
        JSON.stringify(forged),
      );
      assert.notEqual(refusedSnapshot.code, 0);
      assert.equal(refusedSnapshot.stdout, "");
      assert.equal(existsSync(refusedDatabase), false);
    }

    renameSync(database, database + ".bun-reference");
    const persistedNativeRows = JSON.parse(successful([native, "snapshot", config.repositoryRoot, database, inputMetadata], facts));
    assert.deepEqual(persistedNativeRows, nativeRows);
    assert.deepEqual(loadRows(database), rows);
    assert.deepEqual(["status", "index-health"].map(command => cli(command)), expected);
    if (scenario === "tracked-migration") {
      renameSync(database, database + ".native-parity");
      const changed = JSON.parse(facts);
      changed.facts[0].metadata.tables = "different_table";
      successful([native, "snapshot", config.repositoryRoot, database, inputMetadata], JSON.stringify(changed));
      const rejected = cli("status");
      const report = JSON.parse(rejected.stdout);
      assert.notEqual(rejected.code, 0);
      assert.equal(report.canRunHighRiskControl, false);
      assert.ok(report.reasons.includes("REPOSITORY_GRAPH_MISMATCH"), JSON.stringify(report));
    }
    console.log(JSON.stringify({ scenario, nodes: nativeRows.graph.nodes.length, edges: nativeRows.graph.edges.length, evidence: nativeRows.evidence.length, claims: nativeRows.claims.length, cliExit: expected.map(result => result.code) }));
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
}
