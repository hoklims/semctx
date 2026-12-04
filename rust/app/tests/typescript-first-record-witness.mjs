import assert from "node:assert/strict";
import { spawnSync, version, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { serializeControlReport } from "../../../packages/control-model/src/canonical";
import { digestCanonical } from "../../../packages/plane-a-internal/src/canonical";

const [binary, options, ...extra] = process.argv.slice(2);
assert(extra.length === 0 && (options === undefined || options === "--minified-config"));
const minified = options === "--minified-config";
assert.equal(version, "1.4.3");
const reference = [process.execPath, resolve(import.meta.dir, "../../../apps/cli/src/index.ts")];
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-ts-first-record-")));
const root = join(scratch, "fixture");
const gitOnly = join(scratch, "git-only");
const workspace = join(root, ".semctx");
const configuration = join(workspace, "config.json");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const git = which("git");
const gitCommand = join(gitOnly, "git");
const baseEnvironment = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|SEMCTX_|PATH$|NODE_PATH$)/iu.test(name))),
  PATH: gitOnly, NO_COLOR: "1", GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: join(scratch, "gitconfig"), GIT_OPTIONAL_LOCKS: "0",
};

function run(command, environment = baseEnvironment) {
  const result = spawnSync(command, { cwd: root, env: environment, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 45_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function gitSucceeds(...args) {
  const result = run([git, ...args]);
  assert.equal(result.code, 0, result.err);
  return result.out;
}

function readProjection() {
  const db = new Database(database, { readonly: true });
  try {
    assert.deepEqual(db.query("PRAGMA integrity_check").get(), { integrity_check: "ok" });
    assert.deepEqual(db.query("PRAGMA journal_mode").get(), { journal_mode: "delete" });
    return {
      schema: db.query("SELECT * FROM sqlite_schema ORDER BY type, name").all(),
      meta: Object.fromEntries(db.query("SELECT key,value FROM meta ORDER BY key").all().map(row => [row.key, row.value])),
      rows: Object.fromEntries(["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"].map(table => [
        table, db.query("SELECT * FROM " + table + " ORDER BY id").all(),
      ])),
    };
  } finally { db.close(); }
}

function inspect(command) {
  const start = Date.now();
  const result = run(command);
  assert.equal(result.code, 0, result.err);
  assert.equal(result.err, "");
  const end = Date.now();
  const report = JSON.parse(result.out);
  assert.equal(report.verification.recorded, true);
  assert.equal(report.verification.report.verdict, "PASS");
  assert.deepEqual(report.verification.report.changedFiles, []);
  const projection = readProjection();
  assert.equal(Object.keys(projection.meta).length, 10);
  const indexedAt = projection.meta.indexed_at;
  assert(start <= Date.parse(indexedAt) && Date.parse(indexedAt) <= end);
  const plane = JSON.parse(projection.meta.plane_a_index_snapshot_v1);
  const control = JSON.parse(projection.meta.control_index_snapshot_v1);
  const planeHash = digestCanonical(plane);
  const { sealHash, ...seal } = report.freshnessSeal;
  assert.equal(plane.capturedAt, indexedAt);
  assert.equal(control.capturedAt, indexedAt);
  assert.equal(seal.indexedAt, indexedAt);
  assert.equal(control.planeAIndexSnapshotHash, planeHash);
  assert.equal(seal.planeAIndexSnapshotHash, planeHash);
  assert.equal(seal.indexedPlaneAIndexSnapshotHash, planeHash);
  assert.equal(sealHash, "sha256:" + createHash("sha256").update("semctx:control-freshness-seal:v1\0").update(serializeControlReport(seal)).digest("hex"));
  const stateText = readFileSync(state, "utf8");
  const baseline = JSON.parse(stateText);
  assert.equal(baseline.version, 3);
  assert.equal(baseline.verdict, "PASS");
  assert.equal(baseline.headCommit, gitSucceeds("rev-parse", "HEAD").trim());
  assert.equal(baseline.recordedAt, indexedAt);
  const normalize = raw => raw.replaceAll(indexedAt, "<indexedAt>")
    .replaceAll(planeHash, "<validated plane hash>").replaceAll(sealHash, "<validated seal hash>");
  return {
    out: normalize(result.out), state: normalize(stateText), schema: projection.schema, rows: projection.rows,
    meta: Object.fromEntries(Object.entries(projection.meta).map(([key, value]) => [key, normalize(value)])),
  };
}

try {
  assert(git);
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(root, "src"));
  mkdirSync(gitOnly);
  symlinkSync(git, gitCommand);
  assert.equal(which("bun", { PATH: gitOnly }), null);
  assert.equal(which("node", { PATH: gitOnly }), null);
  writeFileSync(baseEnvironment.GIT_CONFIG_GLOBAL, "");
  copyFileSync(resolve(import.meta.dir, "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), configuration);
  const source = {
    ".gitignore": ".semctx/\n",
    "package.json": '{"name":"@witness/account","version":"1.0.0","type":"module"}\n',
    "tsconfig.json": '{"compilerOptions":{"moduleResolution":"bundler","baseUrl":".","paths":{"@domain/*":["src/*"]}}}\n',
    "src/types.d.ts": "export interface Total { cents: number }\n",
    "src/math.ts": 'import type { Total } from "@domain/types";\nexport function makeTotal(cents: number): Total { return { cents }; }\n',
    "src/cart.ts": 'import type { Total } from "@domain/types";\nimport { makeTotal } from "@domain/math";\nexport function cartTotal(): Total { return makeTotal(42); }\n',
    "src/cart.test.ts": "export function cartCheck(): boolean { return true; }\n",
  };
  for (const [file, text] of Object.entries(source)) writeFileSync(join(root, file), text);
  gitSucceeds("init", "-q");
  gitSucceeds("config", "core.autocrlf", "false");
  gitSucceeds("add", "-f", "--", ...Object.keys(source));
  gitSucceeds("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "sources");
  const gitIndex = join(root, ".git", "index");
  const initialIndex = readFileSync(gitIndex);
  const canonicalConfig = readFileSync(configuration);
  if (minified) writeFileSync(configuration, JSON.stringify(JSON.parse(canonicalConfig.toString())));
  const initialConfig = readFileSync(configuration);
  function expectCleanFixture() {
    assert.equal(gitSucceeds("--no-optional-locks", "status", "--porcelain=v1", "--untracked-files=all"), "");
    assert.deepEqual(readFileSync(gitIndex), initialIndex);
    assert.deepEqual(readFileSync(configuration), initialConfig);
  }

  const args = ["index", "--record", "--json"];
  const expected = inspect([...reference, ...args]);
  expectCleanFixture();
  const previous = join(scratch, "reference-state.json");
  renameSync(state, previous);
  rmSync(database);
  if (binary) {
    const native = resolve(binary);
    const preview = ["--legacy-typescript-index-preview", "--legacy-typescript-record-preview"];
    const command = [native, ...args, ...preview];
    assert.deepEqual(inspect(command), expected);
    expectCleanFixture();
    const before = [readFileSync(database), readFileSync(state)];
    const reader = ["status", "--json"];
    assert.deepEqual(run([native, ...reader, preview[0]]), run([...reference, ...reader]));
    if (minified) {
      writeFileSync(configuration, canonicalConfig);
      const referenceStatus = run([...reference, ...reader]);
      assert.equal(JSON.parse(referenceStatus.out).verdict, "FRESH");
      assert.deepEqual(run([native, ...reader, preview[0]]), referenceStatus);
      writeFileSync(configuration, initialConfig);
    }
    assert.equal(run(command).code, 1);
    assert.deepEqual([readFileSync(database), readFileSync(state)], before);
    rmSync(state);
    rmSync(database);
    writeFileSync(configuration, "{");
    const malformed = run([...reference, ...args]);
    assert.equal(malformed.code, 1);
    assert.deepEqual(run(command), malformed);
    assert.equal(existsSync(state), false);
    assert.equal(existsSync(database), false);
    if (minified) {
      const config = JSON.parse(initialConfig.toString());
      for (const outside of [
        { ...config, version: 2 },
        { ...config, exclude: ["node_modules"] },
        { ...config, unexpected: true },
      ]) {
        writeFileSync(configuration, JSON.stringify(outside));
        const refused = run(command);
        assert.equal(refused.code, 1, refused.err);
        assert.match(refused.err, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/);
        assert.deepEqual(readdirSync(workspace), ["config.json"]);
      }
    }
    writeFileSync(configuration, initialConfig);

    rmSync(gitCommand);
    writeFileSync(gitCommand, `#!/bin/sh
for stage in "$WITNESS_WORKSPACE"/.verification-state-*; do
  if test -f "$stage" && test ! -f "$WITNESS_WORKSPACE/verification-state.json"; then
    if test -n "$WITNESS_CONFIG"; then
      /bin/cp "$WITNESS_CONFIG" "$WITNESS_WORKSPACE/config.json" || exit 1
    else
      /bin/cp "$WITNESS_BASELINE" "$WITNESS_WORKSPACE/verification-state.json" || exit 1
    fi
  fi
done
exec "$WITNESS_GIT" "$@"
`);
    chmodSync(gitCommand, 0o755);
    const lost = run(command, {
      ...baseEnvironment, WITNESS_WORKSPACE: workspace, WITNESS_BASELINE: previous, WITNESS_GIT: git,
    });
    assert.equal(lost.code, 1, lost.err);
    assert.match(lost.err, /index rebuilt but evidence was not recorded/);
    const rebuilt = JSON.parse(lost.out);
    assert.equal(rebuilt.indexRebuilt, true);
    assert.equal(rebuilt.evidenceRecorded, false);
    assert.deepEqual(readProjection().rows, expected.rows);
    assert.deepEqual(readFileSync(state), readFileSync(previous));
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
    expectCleanFixture();

    if (minified) {
      rmSync(database);
      rmSync(state);
      const reformatted = join(scratch, "reformatted.json");
      writeFileSync(reformatted, canonicalConfig);
      const sourceChanged = run(command, {
        ...baseEnvironment, WITNESS_WORKSPACE: workspace, WITNESS_CONFIG: reformatted, WITNESS_GIT: git,
      });
      assert.equal(sourceChanged.code, 1, sourceChanged.err);
      assert.match(sourceChanged.err, /the rebuilt index inputs changed during recovery verification/);
      assert.deepEqual(readProjection().rows, expected.rows);
      assert.deepEqual(readFileSync(configuration), canonicalConfig);
      assert.deepEqual(readFileSync(gitIndex), initialIndex);
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
    }
  }
  console.log(JSON.stringify({ result: "PASS", metadata: Object.keys(expected.meta).length, nodes: expected.rows.nodes.length, edges: expected.rows.edges.length, evidence: expected.rows.evidence.length }));
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
