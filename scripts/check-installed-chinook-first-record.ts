import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, writeFileSync } from "node:fs";
import { delimiter, dirname, join, resolve } from "node:path";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { digestCanonical } from "../packages/plane-a-internal/src/canonical";
import { z } from "../packages/core/node_modules/zod";

const chinook = {
  head: "7f67772503d71ba90f19283c38e93923addb43fa",
  path: "ChinookDatabase/DataSources/Chinook_Sqlite.sql",
  blob: "299610dc69f04a2b16b3a2e45bd2af82ed2872a2",
  docs: false,
};
const editedChinookBlob = "e67638ade8f29be7c9af75a608903665317ad349";
const styleguide = {
  head: "8d6165bd9ae44050c99c5f093d51d8e4a29491a1",
  path: "README.md",
  blob: "c39b63b42d0f77f0f2754b87bcbfd7bf77a51e66",
  docs: true,
};
const tables = ["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"];
const timestamp = "2000-01-01T00:00:00.000Z";
const sealSchema = z.object({
  sealHash: z.string(), indexedAt: z.string(),
  planeAIndexSnapshotHash: z.string(), indexedPlaneAIndexSnapshotHash: z.string(),
}).passthrough();
const indexSchema = z.object({
  freshnessSeal: sealSchema,
  verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS"), changedFiles: z.array(z.string()) }) }),
});
const freshnessVerdict = z.enum(["FRESH", "DIRTY_KNOWN"]);
const statusSchema = z.object({ verdict: freshnessVerdict, freshnessSeal: sealSchema });
const healthSchema = z.object({ capturedAt: z.string(), freshness: z.object({ verdict: freshnessVerdict }) });
const stateSchema = z.object({ version: z.literal(3), verdict: z.literal("PASS"), headCommit: z.string(), recordedAt: z.string() });
const planeSchema = z.object({ capturedAt: z.string() }).passthrough();
const controlSchema = z.object({ capturedAt: z.string(), planeAIndexSnapshotHash: z.string() });
const sha256 = (bytes: string | Buffer) => createHash("sha256").update(bytes).digest("hex");

export function checkInstalledChinookFirstRecord(source: string, executable: string, fixture: string, output: string, selectorLockSha256?: string) {
  checkInstalledFirstRecord(source, executable, fixture, output, chinook, selectorLockSha256);
}

export function checkInstalledStyleguideFirstRecord(source: string, executable: string, fixture: string, output: string, selectorLockSha256?: string) {
  checkInstalledFirstRecord(source, executable, fixture, output, styleguide, selectorLockSha256);
}

function checkInstalledFirstRecord(source: string, executable: string, fixture: string, output: string,
  pinned: typeof chinook, selectorLockSha256?: string) {
  assert.equal(Bun.version, "1.4.3");
  const native = realpathSync(executable);
  const workingRoot = realpathSync(fixture);
  const out = resolve(output);
  mkdirSync(out);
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
  assert(lstatSync(join(workingRoot, ".git")).isDirectory());
  assert.equal(gitAt(workingRoot, "rev-parse", "--abbrev-ref", "HEAD"), "HEAD");
  assert.equal(gitAt(workingRoot, "remote"), "");
  assert.equal(gitAt(workingRoot, "config", "--local", "--get", "core.autocrlf"), "false");
  assert.equal(gitAt(workingRoot, "config", "--local", "--get", "core.fsmonitor"), "false");
  function verifyCheckout(reindex = false) {
    assert.equal(gitAt(workingRoot, "--no-optional-locks", "status", "--porcelain=v1", "--untracked-files=all"),
      reindex ? ` M ${pinned.path}` : "");
    assert.equal(gitAt(workingRoot, "rev-parse", "--verify", "HEAD"), pinned.head);
    assert.equal(gitAt(workingRoot, "hash-object", "--no-filters", "--", pinned.path), reindex ? editedChinookBlob : pinned.blob);
  }
  verifyCheckout();
  if (pinned.docs) {
    const markdown = gitAt(workingRoot, "ls-tree", "-r", "--full-tree", "HEAD").split(/\r?\n/u)
      .filter(entry => /\.mdx?$/u.test(entry))
      .map(entry => {
        const match = /^100644 blob ([0-9a-f]{40})\t([A-Za-z0-9_./-]+)$/u.exec(entry);
        assert(match?.[1] && match[2], entry);
        return { oid: match[1], path: match[2] };
      });
    assert.equal(markdown.length, 32);
    const paths = markdown.map(({ path }) => path).join("\n") + "\n";
    const hashes = Bun.spawnSync([git, "hash-object", "--no-filters", "--stdin-paths"], {
      cwd: workingRoot, env, stdin: Buffer.from(paths), stdout: "pipe", stderr: "pipe", timeout: 120_000,
    });
    assert.equal(hashes.exitCode, 0, hashes.stderr.toString());
    assert.deepEqual(hashes.stdout.toString().trimEnd().split(/\r?\n/u), markdown.map(({ oid }) => oid));
  }
  const workspace = join(workingRoot, ".semctx");
  const config = join(workspace, "config.json");
  const exclude = join(workingRoot, ".git", "info", "exclude");
  writeFileSync(exclude, Buffer.concat([readFileSync(exclude), Buffer.from("\n/.semctx/\n")]));
  mkdirSync(workspace);
  copyFileSync(join(source, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), config);
  function untouched(reindex = false) {
    verifyCheckout(reindex);
    return [config, exclude, ...["index", "config", "HEAD"].map(name => join(workingRoot, ".git", name))].map(name => readFileSync(name));
  }
  function fixtureBytes(directory: string): unknown[] {
    return readdirSync(directory).sort().flatMap(name => {
      const path = join(directory, name);
      if (directory === workspace && (name === "semctx.db" || name === "verification-state.json")) return [];
      const stat = lstatSync(path);
      assert(!stat.isSymbolicLink());
      const content = stat.isDirectory() ? fixtureBytes(path) : sha256(readFileSync(path));
      return [[name, stat.mode, content]];
    });
  }
  const fixtureBefore = pinned.docs ? fixtureBytes(workingRoot) : undefined;
  const before = untouched();
  const cli = join(source, "apps/cli/src/index.ts");
  const database = "semctx.db";
  const state = "verification-state.json";
  function capture(mode: string, prefix: string[], reindex = false) {
    const directory = join(out, mode);
    mkdirSync(directory);
    const expectedFiles = ["config.json", database, state].sort();
    assert.deepEqual(readdirSync(workspace).sort(), reindex ? expectedFiles : ["config.json"]);
    assert.deepEqual(untouched(reindex), before);
    const start = Date.now();
    const commands = [
      { args: ["index", "--record", "--json"], code: 0 },
      { args: ["status", "--json"], code: 0 },
      { args: ["index-health", "--json"], code: 2 },
      ...(pinned.docs ? [{ args: ["verify", "diff", "--json"], code: 0 }] : []),
    ];
    const results = commands.map(({ args, code }, index) => {
      const result = run([...prefix, ...args], workingRoot);
      if (index === 0) writeFileSync(join(directory, "index-window.json"), JSON.stringify([start, Date.now()]));
      writeFileSync(join(directory, args[0] + ".json"), result.stdout);
      if (reindex) {
        writeFileSync(join(directory, args[0] + ".stderr"), result.stderr);
        writeFileSync(join(directory, args[0] + ".exit"), String(result.exitCode));
      }
      assert.equal(result.exitCode, code, `${mode} ${args[0]}: ${result.stderr.toString()}`);
      assert.equal(result.stderr.length, 0);
      assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
      for (const item of [database, state]) {
        const path = join(workspace, item);
        assert(lstatSync(path).isFile());
        if (index === 0) copyFileSync(path, join(directory, item));
        else assert.deepEqual(readFileSync(path), readFileSync(join(directory, item)));
      }
      assert.deepEqual(untouched(reindex), before);
      if (fixtureBefore) assert.deepEqual(fixtureBytes(workingRoot), fixtureBefore);
      return result.stdout.toString();
    });
    for (const item of [database, state]) renameSync(join(workspace, item), join(directory, item + ".final"));
    return { directory, results, reindex };
  }
  function inspect({ directory, results, reindex }: ReturnType<typeof capture>) {
    const db = new Database(join(directory, database), { readonly: true });
    const sql = (query: string) => db.query(query).all();
    assert.deepEqual(sql("PRAGMA integrity_check"), [{ integrity_check: "ok" }]);
    const schema = sql("SELECT * FROM sqlite_schema ORDER BY type, name");
    const rows = Object.fromEntries(tables.map(table => [table, sql("SELECT * FROM " + table + " ORDER BY id")]));
    const meta = Object.fromEntries(db.query<{key: string; value: string}, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({key, value}) => [key, value]));
    db.close();
    assert.equal(Object.keys(meta).length, 10);
    assert.equal(meta.indexed_commit, pinned.head);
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
    const { freshnessSeal, verification } = indexSchema.parse(JSON.parse(index));
    assert.deepEqual(verification.report.changedFiles, reindex ? [pinned.path] : []);
    const observedStatus = statusSchema.parse(JSON.parse(status));
    assert.deepEqual(observedStatus.freshnessSeal, freshnessSeal);
    const observedHealth = healthSchema.parse(JSON.parse(health));
    assert.equal(observedHealth.capturedAt, indexedAt);
    const verdict = reindex ? "DIRTY_KNOWN" : "FRESH";
    assert.equal(observedStatus.verdict, verdict);
    assert.equal(observedHealth.freshness.verdict, verdict);
    const { sealHash, ...payload } = freshnessSeal;
    assert.equal(payload.indexedAt, indexedAt);
    assert.equal(payload.planeAIndexSnapshotHash, observedPlaneHash);
    assert.equal(payload.indexedPlaneAIndexSnapshotHash, observedPlaneHash);
    assert.equal(sealHash, "sha256:" + sha256("semctx:control-freshness-seal:v1\0" + serializeControlReport(payload)));
    const rawState = readFileSync(join(directory, state), "utf8");
    const prior = stateSchema.parse(JSON.parse(rawState));
    assert.equal(prior.recordedAt, indexedAt);
    assert.equal(prior.headCommit, pinned.head);

    const normalize = (raw: string) => raw.replaceAll(indexedAt, timestamp)
      .replaceAll(observedPlaneHash, digestCanonical({ ...plane, capturedAt: timestamp }))
      .replaceAll(sealHash, "<validated seal hash>");
    return { results: results.map(normalize), state: normalize(rawState), schema, rows,
      meta: Object.fromEntries(Object.entries(meta).map(([key, value]) => [key, normalize(value)])) };
  }

  const actual = inspect(capture("native", [native]));
  assert.deepEqual(actual, inspect(capture("reference", [process.execPath, cli])));
  if (pinned.docs) {
    assert.equal(actual.rows["nodes"]?.length, 31);
    assert.equal(actual.rows["edges"]?.length, 30);
    assert.equal(actual.rows["evidence"]?.length, 30);
    assert.equal(actual.rows["claims"]?.length, 0);
  }
  let reindex;
  if (pinned === chinook) {
    const sql = join(workingRoot, pinned.path);
    const original = readFileSync(sql);
    const beforeDeclaration = "[Title] NVARCHAR(160)  NOT NULL";
    const text = original.toString("utf8");
    assert.equal(text.split(beforeDeclaration).length, 2);
    const changed = text.replace(beforeDeclaration, "[Title] NVARCHAR(161)  NOT NULL");
    writeFileSync(sql, changed);
    try {
      verifyCheckout(true);
      const incumbent = join(out, "reference");
      const replay = (mode: string, prefix: string[]) => {
        for (const item of [database, state]) copyFileSync(join(incumbent, item + ".final"), join(workspace, item));
        return inspect(capture(mode + "-reindex", prefix, true));
      };
      const recorded = replay("native", [native]);
      assert.deepEqual(recorded, replay("reference", [process.execPath, cli]));
      assert.notEqual(recorded.state, actual.state);
      reindex = {
        sqlBlob: editedChinookBlob, changedFiles: [pinned.path],
        normalizedEvidenceSha256: sha256(JSON.stringify(recorded)),
        metadataValues: Object.keys(recorded.meta).length, verdict: "PASS", status: "DIRTY_KNOWN", indexHealthExit: 2,
      };
    } finally {
      writeFileSync(sql, original);
    }
    assert.deepEqual(untouched(), before);
  }
  const receipt = {
    sourceHead,
    reindex,
    ...(pinned.docs
      ? { styleguideHead: pinned.head, readmeBlob: pinned.blob, verifyDiffExit: 0 }
      : { chinookHead: pinned.head, sqlBlob: pinned.blob }),
    selectorLockSha256, nativeSha256: sha256(readFileSync(native)),
    platform: process.platform, architecture: process.arch, bun: Bun.version,
    normalizedEvidenceSha256: sha256(JSON.stringify(actual)),
    rows: Object.fromEntries(Object.entries(actual.rows).map(([table, rows]) => [table, rows.length])),
    metadataValues: Object.keys(actual.meta).length, verdict: "PASS", status: "FRESH", indexHealthExit: 2,
  };
  writeFileSync(join(out, "receipt.json"), JSON.stringify(receipt, null, 2) + "\n");
  console.log(JSON.stringify(receipt));
}
