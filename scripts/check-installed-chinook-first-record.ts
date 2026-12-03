import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, symlinkSync, writeFileSync } from "node:fs";
import { delimiter, dirname, join, resolve } from "node:path";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { digestCanonical } from "../packages/plane-a-internal/src/canonical";
import { z } from "../packages/core/node_modules/zod";

const chinook = {
  head: "7f67772503d71ba90f19283c38e93923addb43fa",
  tree: "f7b6c17bb103d4096deaa4f4581fa8c18c7034ce",
  path: "ChinookDatabase/DataSources/Chinook_Sqlite.sql",
  blob: "299610dc69f04a2b16b3a2e45bd2af82ed2872a2",
  docs: false,
};
const editedChinookBlob = "e67638ade8f29be7c9af75a608903665317ad349";
const styleguide = {
  head: "8d6165bd9ae44050c99c5f093d51d8e4a29491a1",
  tree: undefined,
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
const recordVerdict = z.enum(["PASS", "WARN"]);
const indexSchema = z.object({
  freshnessSeal: sealSchema,
  verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: recordVerdict, changedFiles: z.array(z.string()) }) }),
});
const freshnessVerdict = z.enum(["FRESH", "DIRTY_KNOWN"]);
const statusSchema = z.object({ verdict: freshnessVerdict, freshnessSeal: sealSchema });
const healthSchema = z.object({ capturedAt: z.string(), freshness: z.object({ verdict: freshnessVerdict }) });
const stateSchema = z.object({ version: z.literal(3), verdict: recordVerdict, headCommit: z.string(), recordedAt: z.string() });
const planeSchema = z.object({ capturedAt: z.string() }).passthrough();
const controlSchema = z.object({ capturedAt: z.string(), planeAIndexSnapshotHash: z.string() });
const sha256 = (bytes: string | Buffer) => createHash("sha256").update(bytes).digest("hex");

export function checkInstalledChinookFirstRecord(source: string, executable: string, fixture: string, output: string, selectorLockSha256?: string) {
  checkInstalledFirstRecord(source, executable, fixture, output, chinook, selectorLockSha256);
}

export function checkOrdinaryChinookV2FirstRecord(source: string, executable: string, fixture: string, output: string) {
  checkInstalledFirstRecord(source, executable, fixture, output, chinook, undefined, true);
}

export function checkInstalledStyleguideFirstRecord(source: string, executable: string, fixture: string, output: string, selectorLockSha256?: string) {
  checkInstalledFirstRecord(source, executable, fixture, output, styleguide, selectorLockSha256);
}

function checkInstalledFirstRecord(source: string, executable: string, fixture: string, output: string,
  pinned: typeof chinook | typeof styleguide, selectorLockSha256?: string, sqlV2 = false) {
  assert.equal(Bun.version, "1.4.3");
  const native = realpathSync(executable);
  const workingRoot = realpathSync(fixture);
  const out = resolve(output);
  mkdirSync(out);
  const git = Bun.which("git");
  assert(git);
  const windows = process.platform === "win32";
  if (windows) assert.equal(process.arch, "x64");
  const path = sqlV2 ? join(out, "git-only") : windows ? dirname(git) : [dirname(git), "/usr/bin", "/bin"].join(delimiter);
  if (sqlV2) {
    assert(!windows);
    mkdirSync(path);
    symlinkSync(git, join(path, "git"));
  }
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
    const result = run([git!, "-c", "maintenance.auto=false", ...args], cwd);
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
  if (pinned.tree) assert.equal(gitAt(workingRoot, "rev-parse", "HEAD^{tree}"), pinned.tree);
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
  if (sqlV2) {
    const defaults = z.object({}).passthrough().parse(JSON.parse(readFileSync(join(source, "packages/core/src/config-defaults-v1.json"), "utf8")));
    writeFileSync(config, JSON.stringify({
      ...defaults, version: 2, selectionMode: "globs-v1", include: ["**/*.sql"], docsDirs: [],
      languages: { typescript: "off", python: "off", markdown: "off", sql: "on" },
    }));
  } else {
    copyFileSync(join(source, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), config);
  }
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
  const fixtureBefore = pinned.docs || sqlV2 ? fixtureBytes(workingRoot) : undefined;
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
    const fixtureAtCapture = sqlV2 && reindex ? fixtureBytes(workingRoot) : fixtureBefore;
    const commands = [
      { args: ["index", "--record", "--json"], code: 0 },
      ...(sqlV2 && reindex ? [] : [
        { args: ["status", "--json"], code: 0 },
        { args: ["index-health", "--json"], code: 2 },
        ...(pinned.docs || sqlV2 ? [{ args: ["verify", "diff", "--json"], code: 0 }] : []),
      ]),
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
      if (fixtureAtCapture) assert.deepEqual(fixtureBytes(workingRoot), fixtureAtCapture);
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
    assert(index);
    const { freshnessSeal, verification } = indexSchema.parse(JSON.parse(index));
    assert.deepEqual(verification.report.changedFiles, reindex ? [pinned.path] : []);
    assert.equal(verification.report.verdict, sqlV2 && reindex ? "WARN" : "PASS");
    if (status !== undefined && health !== undefined) {
      const observedStatus = statusSchema.parse(JSON.parse(status));
      assert.deepEqual(observedStatus.freshnessSeal, freshnessSeal);
      const rawHealth: unknown = JSON.parse(health);
      const observedHealth = healthSchema.parse(rawHealth);
      if (sqlV2) {
        assert.equal(z.object({ verdict: z.literal("PASS") }).parse(JSON.parse(results[3]!)).verdict, "PASS");
        const ledger = z.object({ sidecar: z.object({ discoveryLedger: z.array(z.object({
          candidateIdentity: z.string(), selectionDecision: z.string(), analysisOutcome: z.string(),
        })) }) }).parse(plane).sidecar.discoveryLedger;
        assert.equal(ledger.length, 75);
        for (const [language, decision, outcome, count] of [
          ["sql", "selected", "analyzed", 11],
          ["markdown", "excluded", "not_applicable", 2],
          ["unknown", "excluded", "not_applicable", 62],
        ] as const) {
          assert.equal(ledger.filter(entry => entry.candidateIdentity.startsWith(language + ":") &&
            entry.selectionDecision === decision && entry.analysisOutcome === outcome).length, count);
        }
        const { coverage } = z.object({ binding: z.object({ status: z.literal("valid") }), coverage: z.unknown() }).parse(rawHealth);
        assert.deepEqual(coverage, {
          status: "partial", candidates: 75, selected: 11, excluded: 64, analyzed: 11, disabled: 0, unsupported: 0, failed: 0,
        });
      }
      assert.equal(observedHealth.capturedAt, indexedAt);
      const verdict = reindex ? "DIRTY_KNOWN" : "FRESH";
      assert.equal(observedStatus.verdict, verdict);
      assert.equal(observedHealth.freshness.verdict, verdict);
    } else {
      assert(sqlV2 && reindex);
    }
    const { sealHash, ...payload } = freshnessSeal;
    assert.equal(payload.indexedAt, indexedAt);
    assert.equal(payload.planeAIndexSnapshotHash, observedPlaneHash);
    assert.equal(payload.indexedPlaneAIndexSnapshotHash, observedPlaneHash);
    assert.equal(sealHash, "sha256:" + sha256("semctx:control-freshness-seal:v1\0" + serializeControlReport(payload)));
    const rawState = readFileSync(join(directory, state), "utf8");
    const prior = stateSchema.parse(JSON.parse(rawState));
    assert.equal(prior.verdict, sqlV2 && reindex ? "WARN" : "PASS");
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
  let staleVerify;
  let dirtyRecord;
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
      if (sqlV2) {
        const batchPaths = gitAt(workingRoot, "ls-files", "--", "*.bat").split("\n");
        assert.equal(batchPaths.length, 6);
        for (const path of batchPaths) {
          assert(readFileSync(join(workingRoot, path)).includes(Buffer.from("\r\n")));
          assert.notEqual(gitAt(workingRoot, "hash-object", "--no-filters", "--", path),
            gitAt(workingRoot, "rev-parse", "HEAD:" + path));
        }
        const incumbent = join(out, "native");
        for (const item of [database, state]) copyFileSync(join(incumbent, item + ".final"), join(workspace, item));
        const retained = [database, state].map(item => readFileSync(join(workspace, item)));
        const dirtyFixture = fixtureBytes(workingRoot);
        const verifyStale = (mode: string, prefix: string[]) => {
          const result = run([...prefix, "verify", "diff", "--json"], workingRoot);
          assert.equal(result.exitCode, 3, result.stderr.toString());
          assert.equal(result.stderr.length, 0);
          const report = z.object({ verdict: z.literal("BLOCK"), changedFiles: z.array(z.string()) })
            .parse(JSON.parse(result.stdout.toString()));
          assert.deepEqual(report.changedFiles, [pinned.path]);
          assert.deepEqual(readdirSync(workspace).sort(), ["config.json", database, state].sort());
          assert.deepEqual([database, state].map(item => readFileSync(join(workspace, item))), retained);
          assert.deepEqual(untouched(true), before);
          assert.deepEqual(fixtureBytes(workingRoot), dirtyFixture);
          writeFileSync(join(out, mode + "-stale-verify.json"), result.stdout);
          return result.stdout;
        };
        try {
          const reported = verifyStale("native", [native]);
          assert.deepEqual(reported, verifyStale("reference", [process.execPath, cli]));
          staleVerify = { verdict: "BLOCK", exit: 3, reportSha256: sha256(reported), unchangedCrlfPaths: batchPaths.length };
        } finally {
          for (const item of [database, state]) renameSync(join(workspace, item), join(out, "stale-" + item));
        }
        const replace = (mode: string, prefix: string[]) => {
          for (const item of [database, state]) copyFileSync(join(incumbent, item + ".final"), join(workspace, item));
          const store = new Database(join(workspace, database));
          try {
            store.run("INSERT INTO task_frames VALUES ('keep-task','Inspect migration','{}', '2026-01-01T00:00:00Z')");
            store.run("INSERT INTO context_packs VALUES ('keep-pack','keep-task','{}', '2026-01-01T00:00:00Z')");
          } finally {
            store.close();
          }
          return inspect(capture(mode + "-dirty-record", prefix, true));
        };
        const written = replace("native", [native]);
        assert.deepEqual(written, replace("reference", [process.execPath, cli]));
        assert.equal(written.rows["task_frames"]?.length, 1);
        assert.equal(written.rows["context_packs"]?.length, 1);
        assert.notEqual(written.state, actual.state);
        dirtyRecord = {
          sqlBlob: editedChinookBlob, changedFiles: [pinned.path], verdict: "WARN",
          normalizedEvidenceSha256: sha256(JSON.stringify(written)),
        };
      } else {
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
      }
    } finally {
      writeFileSync(sql, original);
    }
    assert.deepEqual(untouched(), before);
  }
  const caseInsensitiveManifests: string[] = [];
  if (sqlV2) {
    const reject = (label: string, inputs: Record<string, string | Buffer>) => {
      const rejected = join(out, label);
      mkdirSync(rejected);
      gitAt(rejected, "init", "--template=");
      mkdirSync(join(rejected, ".git", "hooks"));
      mkdirSync(join(rejected, ".git", "info"), { recursive: true });
      writeFileSync(join(rejected, ".git", "info", "exclude"), "/.semctx/\n");
      const rejectedWorkspace = join(rejected, ".semctx");
      mkdirSync(rejectedWorkspace);
      const rejectedConfig = join(rejectedWorkspace, "config.json");
      copyFileSync(config, rejectedConfig);
      for (const [file, content] of Object.entries(inputs)) {
        const path = join(rejected, file);
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, content);
      }
      gitAt(rejected, "add", "--", ...Object.keys(inputs));
      gitAt(rejected, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", label);
      assert.equal(gitAt(rejected, "status", "--porcelain"), "");
      const before = [rejectedConfig, ...Object.keys(inputs).map(file => join(rejected, file))]
        .map(file => [file, readFileSync(file)] as const);
      const refusal = run([native, "index", "--record", "--json"], rejected);
      assert.equal(refusal.exitCode, 2, refusal.stderr.toString());
      assert.equal(refusal.stdout.length, 0);
      assert.match(refusal.stderr.toString(), /outside native preview scope/u);
      assert.deepEqual(readdirSync(rejectedWorkspace), ["config.json"]);
      for (const [file, bytes] of before) assert.deepEqual(readFileSync(file), bytes);
      assert.equal(gitAt(rejected, "status", "--porcelain"), "");
      return { rejected, rejectedWorkspace };
    };
    const migration = "CREATE TABLE account (id integer primary key);\n";
    reject("unsupported-selected-sql", { "schema.sql": Buffer.alloc(1024 * 1024 + 1, 0x41) });
    reject("hidden-selected-sql", { "schema.sql": migration, ".hidden/other.sql": migration });
    for (const dir of ["Apps", "PACKAGES"]) {
      reject("unsupported-layout-" + dir, { "schema.sql": migration, [dir + "/example/README.md"]: "# Fixture\n" });
    }
    for (const [manifest, contents] of [
      ["Package.JSON", '{"name":"aliased-javascript-workspace"}'],
      ["PyProject.TOML", '[project]\nname = "aliased-python-workspace"\n'],
    ] as const) {
      const { rejected, rejectedWorkspace } = reject("aliased-" + manifest, {
        "schema.sql": migration, [manifest]: contents,
      });
      const alias = join(rejected, manifest.toLowerCase());
      if (process.platform !== "darwin" || !existsSync(alias)) continue;
      assert.equal(readFileSync(alias, "utf8"), contents);
      const reference = run([process.execPath, cli, "index", "--record", "--json"], rejected);
      assert.equal(reference.exitCode, 0, reference.stderr.toString());
      assert.equal(reference.stderr.length, 0);
      const connection = new Database(join(rejectedWorkspace, database), { readonly: true });
      try {
        const row = connection.query<{ value: string }, []>(
          "SELECT value FROM meta WHERE key = 'plane_a_index_snapshot_v1'",
        ).get();
        assert(row);
        const binding = z.object({ workspace: z.object({ nodes: z.array(z.unknown()) }) }).parse(JSON.parse(row.value));
        assert(binding.workspace.nodes.length > 0);
        caseInsensitiveManifests.push(manifest);
      } finally {
        connection.close();
      }
    }
  }
  const receipt = {
    sourceHead,
    reindex,
    staleVerify,
    dirtyRecord,
    ...(sqlV2 ? { configurationVersion: 2, chinookTree: pinned.tree, verifyDiffExit: 0, candidates: 75, selected: 11, excluded: 64, caseInsensitiveManifests } : {}),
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

if (import.meta.main) {
  const [source, executable, fixture, output, ...extra] = process.argv.slice(2);
  assert(source && executable && fixture && output && extra.length === 0);
  checkOrdinaryChinookV2FirstRecord(source, executable, fixture, output);
}
