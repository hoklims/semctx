import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, writeFileSync } from "node:fs";
import { delimiter, dirname, join, resolve } from "node:path";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { digestCanonical } from "../packages/plane-a-internal/src/canonical";
import { z } from "../packages/core/node_modules/zod";

const chinookHead = "7f67772503d71ba90f19283c38e93923addb43fa";
const sql = "ChinookDatabase/DataSources/Chinook_Sqlite.sql";
const sqlBlob = "299610dc69f04a2b16b3a2e45bd2af82ed2872a2";
const tables = ["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"];
const timestamp = "2000-01-01T00:00:00.000Z";
const sealSchema = z.object({
  sealHash: z.string(), indexedAt: z.string(),
  planeAIndexSnapshotHash: z.string(), indexedPlaneAIndexSnapshotHash: z.string(),
}).passthrough();
const indexSchema = z.object({
  freshnessSeal: sealSchema,
  verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS") }) }),
});
const statusSchema = z.object({ verdict: z.literal("FRESH"), freshnessSeal: sealSchema });
const healthSchema = z.object({ capturedAt: z.string(), freshness: z.object({ verdict: z.literal("FRESH") }) });
const stateSchema = z.object({ version: z.literal(3), verdict: z.literal("PASS"), headCommit: z.literal(chinookHead), recordedAt: z.string() });
const planeSchema = z.object({ capturedAt: z.string() }).passthrough();
const controlSchema = z.object({ capturedAt: z.string(), planeAIndexSnapshotHash: z.string() });
const sha256 = (bytes: string | Buffer) => createHash("sha256").update(bytes).digest("hex");

export function checkInstalledChinookFirstRecord(source: string, executable: string, fixture: string, output: string, selectorLockSha256?: string) {
  assert.equal(Bun.version, "1.4.3");
  const native = realpathSync(executable);
  const localFixture = realpathSync(fixture);
  const out = resolve(output);
  mkdirSync(out);
  const root = join(out, "chinook");
  const git = Bun.which("git");
  assert(git);
  const windows = process.platform === "win32";
  if (windows) assert.equal(process.arch, "x64");
  const path = windows ? dirname(git) : [dirname(git), "/usr/bin", "/bin"].join(delimiter);
  assert.equal(Bun.which("bun", { PATH: path }), null);
  assert.equal(Bun.which("node", { PATH: path }), null);
  const env = {
    ...Object.fromEntries(Object.entries(process.env)
      .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|SEMCTX_|PATH$|NODE_PATH$|BUN_INSTALL$)/iu.test(key))),
    PATH: path, NO_COLOR: "1", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: join(out, "empty-gitconfig"),
    GIT_OPTIONAL_LOCKS: "0", GIT_NO_LAZY_FETCH: "1", GIT_ALLOW_PROTOCOL: "file",
  };
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  function run(args: string[], cwd: string) {
    return Bun.spawnSync(args, { cwd, env, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 120_000 });
  }
  function gitAt(cwd: string, ...args: string[]) {
    const result = run([git!, ...args], cwd);
    assert.equal(result.exitCode, 0, `${args.join(" ")}: ${result.stderr.toString()}`);
    return result.stdout.toString().trimEnd();
  }
  const sourceHead = gitAt(source, "rev-parse", "--verify", "HEAD");
  assert.equal(gitAt(source, "--no-optional-locks", "status", "--porcelain=v1"), "");
  assert.equal(gitAt(localFixture, "rev-parse", "--is-bare-repository"), "true");
  assert.equal(gitAt(localFixture, "rev-parse", `${chinookHead}:${sql}`), sqlBlob);
  gitAt(out, "clone", "--quiet", "--no-checkout", "--no-hardlinks", localFixture, root);
  gitAt(root, "remote", "remove", "origin");
  gitAt(root, "config", "core.autocrlf", "false");
  gitAt(root, "config", "core.fsmonitor", "false");
  gitAt(root, "checkout", "--quiet", "--detach", chinookHead);
  assert.equal(gitAt(root, "config", "--local", "--get", "core.autocrlf"), "false");
  const workingRoot = realpathSync(root);
  const workspace = join(workingRoot, ".semctx");
  const config = join(workspace, "config.json");
  const exclude = join(workingRoot, ".git", "info", "exclude");
  writeFileSync(exclude, Buffer.concat([readFileSync(exclude), Buffer.from("\n/.semctx/\n")]));
  mkdirSync(workspace);
  copyFileSync(join(source, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), config);
  function untouched() {
    assert.equal(gitAt(workingRoot, "--no-optional-locks", "status", "--porcelain=v1", "--untracked-files=all"), "");
    assert.equal(gitAt(workingRoot, "rev-parse", "--verify", "HEAD"), chinookHead);
    assert.equal(gitAt(workingRoot, "hash-object", "--no-filters", "--", sql), sqlBlob);
    return [config, exclude, ...["index", "config", "HEAD"].map(name => join(workingRoot, ".git", name))].map(name => readFileSync(name));
  }
  const before = untouched();
  const cli = join(source, "apps/cli/src/index.ts");
  const database = "semctx.db";
  const state = "verification-state.json";
  function capture(mode: string, prefix: string[]) {
    const directory = join(out, mode);
    mkdirSync(directory);
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.deepEqual(untouched(), before);
    const start = Date.now();
    const results = [["index", "--record", "--json"], ["status", "--json"], ["index-health", "--json"]].map((args, index) => {
      const result = run([...prefix, ...args], workingRoot);
      if (index === 0) writeFileSync(join(directory, "index-window.json"), JSON.stringify([start, Date.now()]));
      assert.equal(result.exitCode, [0, 0, 2][index], `${mode} ${args[0]}: ${result.stderr.toString()}`);
      assert.equal(result.stderr.length, 0);
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json", database, state].sort());
      for (const item of [database, state]) {
        const path = join(workspace, item);
        assert(lstatSync(path).isFile());
        if (index === 0) copyFileSync(path, join(directory, item));
        else assert.deepEqual(readFileSync(path), readFileSync(join(directory, item)));
      }
      assert.deepEqual(untouched(), before);
      writeFileSync(join(directory, args[0] + ".json"), result.stdout);
      return result.stdout.toString();
    });
    for (const item of [database, state]) renameSync(join(workspace, item), join(directory, item + ".final"));
    return { directory, results };
  }
  function inspect({ directory, results }: ReturnType<typeof capture>) {
    const db = new Database(join(directory, database), { readonly: true });
    const sql = (query: string) => db.query(query).all();
    assert.deepEqual(sql("PRAGMA integrity_check"), [{ integrity_check: "ok" }]);
    const schema = sql("SELECT * FROM sqlite_schema ORDER BY type, name");
    const rows = Object.fromEntries(tables.map(table => [table, sql("SELECT * FROM " + table + " ORDER BY id")]));
    const meta = Object.fromEntries(db.query<{key: string; value: string}, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({key, value}) => [key, value]));
    db.close();
    assert.equal(Object.keys(meta).length, 10);
    assert.equal(meta.indexed_commit, chinookHead);
    const indexedAt = meta.indexed_at;
    assert(indexedAt && meta.plane_a_index_snapshot_v1 && meta.control_index_snapshot_v1);
    assert.match(indexedAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u);
    const [start, end] = z.tuple([z.number(), z.number()]).parse(JSON.parse(readFileSync(join(directory, "index-window.json"), "utf8")));
    assert(start <= Date.parse(indexedAt) && Date.parse(indexedAt) <= end);
    const plane = planeSchema.parse(JSON.parse(meta.plane_a_index_snapshot_v1));
    const control = controlSchema.parse(JSON.parse(meta.control_index_snapshot_v1));
    const observedPlaneHash = digestCanonical(plane);
    assert.equal(plane.capturedAt, indexedAt);
    assert.equal(control.capturedAt, indexedAt);
    assert.equal(control.planeAIndexSnapshotHash, observedPlaneHash);

    const [index, status, health] = results;
    assert(index && status && health);
    const { freshnessSeal } = indexSchema.parse(JSON.parse(index));
    assert.deepEqual(statusSchema.parse(JSON.parse(status)).freshnessSeal, freshnessSeal);
    assert.equal(healthSchema.parse(JSON.parse(health)).capturedAt, indexedAt);
    const { sealHash, ...payload } = freshnessSeal;
    assert.equal(payload.indexedAt, indexedAt);
    assert.equal(payload.planeAIndexSnapshotHash, observedPlaneHash);
    assert.equal(payload.indexedPlaneAIndexSnapshotHash, observedPlaneHash);
    assert.equal(sealHash, "sha256:" + sha256("semctx:control-freshness-seal:v1\0" + serializeControlReport(payload)));
    const rawState = readFileSync(join(directory, state), "utf8");
    assert.equal(stateSchema.parse(JSON.parse(rawState)).recordedAt, indexedAt);

    const normalize = (raw: string) => raw.replaceAll(indexedAt, timestamp)
      .replaceAll(observedPlaneHash, digestCanonical({ ...plane, capturedAt: timestamp }))
      .replaceAll(sealHash, "<validated seal hash>");
    return { results: results.map(normalize), state: normalize(rawState), schema, rows,
      meta: Object.fromEntries(Object.entries(meta).map(([key, value]) => [key, normalize(value)])) };
  }

  const actual = inspect(capture("native", [native]));
  assert.deepEqual(actual, inspect(capture("reference", [process.execPath, cli])));
  const receipt = {
    sourceHead, chinookHead, sqlBlob, selectorLockSha256, nativeSha256: sha256(readFileSync(native)),
    platform: process.platform, architecture: process.arch, bun: Bun.version,
    normalizedEvidenceSha256: sha256(JSON.stringify(actual)),
    rows: Object.fromEntries(Object.entries(actual.rows).map(([table, rows]) => [table, rows.length])),
    metadataValues: Object.keys(actual.meta).length, verdict: "PASS", status: "FRESH", indexHealthExit: 2,
  };
  writeFileSync(join(out, "receipt.json"), JSON.stringify(receipt, null, 2) + "\n");
  console.log(JSON.stringify(receipt));
}
