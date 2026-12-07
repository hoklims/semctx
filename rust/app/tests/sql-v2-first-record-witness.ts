import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { recoverIndexEvidenceAsync } from "../../../packages/app-services/src/index-recovery";
import defaultConfig from "../../../packages/core/src/config-defaults-v1.json";

const [binary, mode, ...extra] = process.argv.slice(2);
const windows = process.platform === "win32";
const windowsRepeat = mode === "--windows-ordinary-repeat-proof";
const windowsOrdinary = mode === "--windows-ordinary-first-proof" || windowsRepeat;
assert(binary && extra.length === 0 && (mode === undefined || mode === "--read-preview" || mode === "--ordinary-preview" || mode === "--windows-first-proof" || windowsOrdinary),
  "expected path to the native-only semctx binary and optional SQL v2 preview");
assert.equal(windows, mode === "--windows-first-proof" || windowsOrdinary);
if (windows) assert.equal(process.arch, "x64");
assert.equal(Bun.version, "1.4.3");
const git = Bun.which("git");
assert(git, "Git is required for the fixture");

const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-sql-v2-first-record-")));
const root = join(temporary, "sql fixture");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const gitOnly = windows ? dirname(git) : join(temporary, "bin");

function readIndex(path: string) {
  const db = new Database(path, { readonly: true });
  try {
    assert.deepEqual(db.query("PRAGMA integrity_check").get(), { integrity_check: "ok" });
    return {
      schema: db.query("SELECT * FROM sqlite_schema ORDER BY type, name").all(),
      metadata: db.query<{ key: string; value: string }, []>("SELECT key,value FROM meta ORDER BY key").all(),
      nodes: db.query("SELECT * FROM nodes ORDER BY id").all(),
      edges: db.query("SELECT * FROM edges ORDER BY id").all(),
      evidence: db.query("SELECT * FROM evidence ORDER BY id").all(),
      claims: db.query("SELECT * FROM claims ORDER BY id").all(),
      taskFrames: db.query("SELECT * FROM task_frames ORDER BY id").all(),
      contextPacks: db.query("SELECT * FROM context_packs ORDER BY id").all(),
    };
  } finally {
    db.close();
  }
}

function counts(rows: readonly { kind: string }[]) {
  const result = new Map<string, number>();
  for (const { kind } of rows) result.set(kind, (result.get(kind) ?? 0) + 1);
  return Object.fromEntries(result);
}
try {
  for (const name of Object.keys(process.env)) {
    if (/^(?:GIT$|GIT_|GCM_)/iu.test(name)) delete process.env[name];
  }
  const gitConfig = join(temporary, "gitconfig");
  writeFileSync(gitConfig, "");
  Object.assign(process.env, { GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });

  function runGit(...args: string[]) {
    const result = Bun.spawnSync([git!, "-c", "maintenance.auto=false", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  }

  mkdirSync(join(root, "migrations"), { recursive: true });
  mkdirSync(join(root, "docs"));
  mkdirSync(workspace);
  if (!windows) {
    mkdirSync(gitOnly);
    symlinkSync(git, join(gitOnly, "git"));
    assert.deepEqual(readdirSync(gitOnly), ["git"]);
  }
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  const migration = "migrations/schema.sql";
  writeFileSync(join(root, migration), "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n");
  writeFileSync(join(root, "docs", "guide.md"), "# Excluded guide\n");
  runGit("init", "--template=", "-q");
  runGit("config", "core.autocrlf", "false");
  mkdirSync(join(root, ".git", "hooks"));
  mkdirSync(join(root, ".git", "info"), { recursive: true });
  writeFileSync(join(root, ".git", "info", "exclude"), "/.semctx/\n");
  runGit("add", "--", migration, "docs/guide.md");
  runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  const configuration = join(workspace, "config.json");
  const policy = {
    ...defaultConfig, version: 2, selectionMode: "globs-v1", include: [migration], docsDirs: [],
    languages: { typescript: "off", python: "off", markdown: "off", sql: "on" },
  };
  const ordinary = mode === "--ordinary-preview";
  const recordEnvironment = Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !["PATH", "NO_COLOR"].includes(name.toUpperCase())));
  const options = { cwd: temporary, env: { ...recordEnvironment, PATH: gitOnly, NO_COLOR: "1" },
    stdout: "pipe", stderr: "pipe", timeout: 30_000 } as const;
  const record = (asJson = true) => Bun.spawnSync([
    resolve(binary), "index", "--record", ...(asJson ? ["--json"] : []), "--root", root,
    ...(ordinary || windowsOrdinary ? [] : ["--sql-v2-first-record-preview"]),
  ], options);
  const plainArgs = ["index", "--json", "--root", root];
  const plain = () => Bun.spawnSync([resolve(binary), ...plainArgs], options);
  const refusePlain = () => {
    const refused = plain();
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.equal(refused.stdout.toString(), "");
    assert.match(refused.stderr.toString(), /outside native preview scope/);
  };
  if (ordinary || windows) {
    const mixed = JSON.stringify({
      ...policy, include: [migration, "docs/guide.md"], docsDirs: ["docs"], languages: { ...policy.languages, markdown: "on" },
    });
    writeFileSync(configuration, mixed);
    const refused = record();
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.equal(refused.stdout.toString(), "");
    assert.match(refused.stderr.toString(), /outside native preview scope/);
    if (windowsOrdinary) refusePlain();
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.equal(readFileSync(configuration, "utf8"), mixed);
  }
  writeFileSync(configuration, JSON.stringify(policy));
  assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), "");
  assert(!existsSync(database) && !existsSync(state));
  if (windows) {
    for (const suffix of ["-wal", "-shm", "-journal"]) {
      const journal = database + suffix;
      writeFileSync(journal, "incumbent journal");
      const refused = record();
      assert.equal(refused.exitCode, 2, refused.stderr.toString());
      assert.equal(refused.stdout.toString(), "");
      if (windowsOrdinary) refusePlain();
      assert(!existsSync(database) && !existsSync(state));
      assert.equal(readFileSync(journal, "utf8"), "incumbent journal");
      rmSync(journal);
    }
  }

  if (windowsOrdinary) {
    const source = join(root, migration);
    const original = readFileSync(source);
    const edited = Buffer.concat([original, Buffer.from("-- tracked edit\n")]);
    const gitIndex = readFileSync(join(root, ".git", "index"));
    writeFileSync(source, edited);
    const refused = record();
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.equal(refused.stdout.toString(), "");
    assert.match(refused.stderr.toString(), /outside native preview scope/);
    refusePlain();
    assert.deepEqual(readdirSync(workspace), ["config.json"]);
    assert.deepEqual(readFileSync(source), edited);
    assert.deepEqual(readFileSync(join(root, ".git", "index")), gitIndex);
    const indexedEntries = runGit("ls-files", "--stage", "-z");
    writeFileSync(source, original);
    runGit("update-index", "--refresh");
    assert.equal(runGit("ls-files", "--stage", "-z"), indexedEntries);

    const inputs = [configuration, source, join(root, "docs", "guide.md"), join(root, ".git", "index")];
    const inputBytes = inputs.map(path => readFileSync(path));
    const nativePlain = plain();
    assert.equal(nativePlain.exitCode, 0, nativePlain.stderr.toString());
    assert.equal(nativePlain.stderr.toString(), "");
    const plainPayload = JSON.parse(nativePlain.stdout.toString());
    assert.equal(plainPayload.indexed, true);
    assert(!Object.hasOwn(plainPayload, "verification"));
    const plainTime = plainPayload.freshnessSeal.indexedAt;
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
    assert.deepEqual(inputs.map(path => readFileSync(path)), inputBytes);
    const plainIndex = readIndex(database);
    assert.equal(plainIndex.metadata.length, 10);
    const plainDatabase = readFileSync(database);
    refusePlain();
    assert.deepEqual(readFileSync(database), plainDatabase);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
    assert.deepEqual(inputs.map(path => readFileSync(path)), inputBytes);
    rmSync(database);

    const clock = fileURLToPath(new URL("../../rust-extract/sealed-reader/tests/clock.mjs", import.meta.url));
    const cli = fileURLToPath(new URL("../../../apps/cli/src/index.ts", import.meta.url));
    const expectedPlain = Bun.spawnSync([process.execPath, "--preload", clock, cli, ...plainArgs], {
      ...options, env: { ...options.env, SEMCTX_FIXTURE_CAPTURED_AT: plainTime },
    });
    assert.equal(expectedPlain.exitCode, 0, expectedPlain.stderr.toString());
    assert.deepEqual(expectedPlain.stderr, nativePlain.stderr);
    assert.deepEqual(JSON.parse(expectedPlain.stdout.toString()), plainPayload);
    assert.deepEqual(readIndex(database), plainIndex);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
    assert.deepEqual(inputs.map(path => readFileSync(path)), inputBytes);
    rmSync(database);
  }

  const start = Date.now();
  const native = record();
  const end = Date.now();
  assert.equal(native.exitCode, 0, native.stderr.toString());
  assert.equal(native.stderr.toString(), "");
  const payload = JSON.parse(native.stdout.toString());
  const capturedAt: string = payload.freshnessSeal.indexedAt;
  assert(start <= Date.parse(capturedAt) && Date.parse(capturedAt) <= end);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
  const nativeState = readFileSync(state, "utf8");
  assert.equal(JSON.parse(nativeState).version, 3);
  assert.equal(JSON.parse(nativeState).verdict, "PASS");
  const nativeIndex = readIndex(database);
  assert.equal(nativeIndex.metadata.length, 10);
  if (windows && !windowsRepeat) {
    const databaseBytes = readFileSync(database);
    const refused = record();
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.equal(refused.stdout.toString(), "");
    assert.match(refused.stderr.toString(), /outside native preview scope/);
    assert.deepEqual(readFileSync(database), databaseBytes);
    assert.equal(readFileSync(state, "utf8"), nativeState);
  }
  if (windows) {
    const status = (exe = resolve(binary), requestedRoot = root) =>
      Bun.spawnSync([exe, "status", "--json", "--root", requestedRoot], options);
    const tracked = [configuration, database, state, join(root, migration), join(root, "docs", "guide.md"), join(root, ".git", "index")];
    const snapshot = () => ({
      workspace: readdirSync(workspace).sort(),
      bytes: tracked.map(path => readFileSync(path)),
    });
    const assertUnchanged = (before: ReturnType<typeof snapshot>, scenario: string) => {
      const after = snapshot();
      assert.deepEqual(after.workspace, before.workspace, `${scenario}: workspace entries`);
      for (const [index, path] of tracked.entries()) {
        assert(after.bytes[index]!.equals(before.bytes[index]!), `${scenario}: changed ${relative(root, path)}`);
      }
    };
    const checkRefusal = (scenario: string, requestedRoot = root) => {
      const before = snapshot();
      const refused = status(resolve(binary), requestedRoot);
      assert.equal(refused.exitCode, 2, refused.stderr.toString());
      assert.equal(refused.stdout.toString(), "");
      assert.match(refused.stderr.toString(), /outside native preview scope/);
      assertUnchanged(before, scenario);
    };
    if (windowsOrdinary) {
      const initial = snapshot();
      const actual = status();
      assert.equal(actual.exitCode, 0, actual.stderr.toString());
      assertUnchanged(initial, "recorded status");
      assert.equal(JSON.parse(actual.stdout.toString()).verdict, "FRESH");
      const cli = fileURLToPath(new URL("../../../apps/cli/src/index.ts", import.meta.url));
      const reference = Bun.spawnSync([process.execPath, cli, "status", "--json", "--root", root], options);
      assert.equal(actual.exitCode, reference.exitCode, reference.stderr.toString());
      assert.deepEqual(actual.stdout, reference.stdout);
      assert.deepEqual(actual.stderr, reference.stderr);
      for (const suffix of ["-wal", "-shm", "-journal"]) {
        const sidecar = database + suffix;
        writeFileSync(sidecar, "incumbent journal");
        checkRefusal(`SQLite sidecar ${suffix}`);
        assert.equal(readFileSync(sidecar, "utf8"), "incumbent journal");
        rmSync(sidecar);
      }
      const baseline = readFileSync(state, "utf8");
      writeFileSync(state, baseline.replace('"PASS"', '"WARN"'));
      checkRefusal("forged verification state");
      writeFileSync(state, baseline);
      const excluded = join(root, "docs", "guide.md");
      const original = readFileSync(excluded);
      writeFileSync(excluded, Buffer.concat([original, Buffer.from("Excluded edit\n")]));
      const staleStat = new Date("2000-01-01T00:00:00.000Z");
      utimesSync(join(root, migration), staleStat, staleStat);
      checkRefusal("excluded edit with stale Git index stat");
      writeFileSync(excluded, original);
      const semantic = join(workspace, "semantic");
      mkdirSync(semantic);
      checkRefusal("semantic model entry");
      rmSync(semantic, { recursive: true });
      const alias = join(temporary, "status-parent-junction");
      symlinkSync(temporary, alias, "junction");
      try { checkRefusal("ancestor junction", join(alias, "sql fixture")); } finally { rmSync(alias); }
      console.log("Windows x64: exact ordinary SQL v2 post-record FRESH status and effect-free refusals of v3, excluded edits, semantic inputs and SQLite sidecars");
    } else {
      checkRefusal("feature disabled");
    }
  }
  renameSync(database, join(temporary, "native.db"));
  renameSync(state, join(temporary, "native-state.json"));

  const { index, verification } = await recoverIndexEvidenceAsync(root, capturedAt, 1);
  const { graph, evidence, unresolvedReferences } = index.analysis;
  assert.equal(verification.report.verdict, "PASS");
  assert.deepEqual(counts(graph.nodes), { migration: 1, invariant: 1, repository: 1 });
  assert.deepEqual(payload, {
    indexed: true, nodes: graph.nodes.length, edges: graph.edges.length, evidence: evidence.length,
    claims: index.claims.length, nodeKinds: counts(graph.nodes), claimKinds: counts(index.claims),
    unresolvedReferences, freshnessSeal: index.freshnessSeal, parallelism: index.parallelism,
    verification: { recorded: true, report: verification.report },
  });
  assert.deepEqual(readIndex(database), nativeIndex);
  assert.equal(readFileSync(state, "utf8"), nativeState);
  assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), "");
  if (windowsOrdinary) {
    const gitIndexPath = join(root, ".git", "index");
    const gitIndex = readFileSync(gitIndexPath);
    const configBytes = readFileSync(configuration);
    const reset = () => {
      rmSync(database);
      rmSync(state);
      assert.deepEqual(readdirSync(workspace), ["config.json"]);
      assert.deepEqual(readFileSync(configuration), configBytes);
    };
    reset();
    const text = record(false);
    assert.equal(text.exitCode, 0, text.stderr.toString());
    assert.equal(text.stderr.toString(), "");
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
    const textIndex = readIndex(database);
    const textState = readFileSync(state);
    const textStatePayload: unknown = JSON.parse(textState.toString());
    assert(typeof textStatePayload === "object" && textStatePayload !== null && "recordedAt" in textStatePayload);
    const textTime = textStatePayload.recordedAt;
    assert(typeof textTime === "string" && Number.isFinite(Date.parse(textTime)));
    assert.equal(textIndex.metadata.find((entry) => entry.key === "indexed_at")?.value, textTime);
    assert.deepEqual(readFileSync(gitIndexPath), gitIndex);
    reset();

    const clock = fileURLToPath(new URL("../../rust-extract/sealed-reader/tests/clock.mjs", import.meta.url));
    const cli = fileURLToPath(new URL("../../../apps/cli/src/index.ts", import.meta.url));
    const expected = Bun.spawnSync([process.execPath, "--preload", clock, cli, "index", "--record", "--root", root], {
      ...options, env: { ...options.env, SEMCTX_FIXTURE_CAPTURED_AT: textTime },
    });
    assert.equal(expected.exitCode, 0, expected.stderr.toString());
    assert.deepEqual(text.stdout, expected.stdout);
    assert.deepEqual(text.stderr, expected.stderr);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
    assert.deepEqual(readIndex(database), textIndex);
    assert.deepEqual(readFileSync(state), textState);
    assert.deepEqual(readFileSync(configuration), configBytes);
    assert.deepEqual(readFileSync(gitIndexPath), gitIndex);
  }
  if (mode === "--read-preview" || ordinary) {
    rmSync(database);
    rmSync(state);
    renameSync(join(temporary, "native.db"), database);
    renameSync(join(temporary, "native-state.json"), state);

    const originalCli = new URL("../../../apps/cli/src/index.ts", import.meta.url);
    const commands = [["status"], ["index-health"], ["verify", "diff"]] as const;
    const stableFiles = () => readdirSync(workspace).sort().map(name => [name, readFileSync(join(workspace, name))]);
    const readNative = (command: (typeof commands)[number], ...flags: string[]) =>
      Bun.spawnSync([resolve(binary), ...command, "--json", "--root", root, ...(ordinary ? [] : ["--sql-v2-first-record-preview"]), ...flags], {
        cwd: temporary, env: { ...process.env, PATH: gitOnly }, stdout: "pipe", stderr: "pipe", timeout: 30_000,
      });
    const first = stableFiles();
    for (const command of commands) {
      const expected = Bun.spawnSync([process.execPath, originalCli.pathname, ...command, "--json", "--root", root], {
        cwd: temporary, env: { ...process.env, PATH: gitOnly }, stdout: "pipe", stderr: "pipe", timeout: 30_000,
      });
      const readback = readNative(command);
      assert.equal(expected.exitCode, command[0] === "index-health" ? 2 : 0, expected.stderr.toString());
      assert.equal(readback.exitCode, expected.exitCode, readback.stderr.toString());
      assert.equal(readback.stderr.toString(), expected.stderr.toString());
      const report = JSON.parse(readback.stdout.toString());
      assert.deepEqual(report, JSON.parse(expected.stdout.toString()));
      if (command[0] === "status") assert.equal(report.verdict, "FRESH");
      else if (command[0] === "index-health") assert.equal(report.coverage.status, "partial");
      else {
        assert.equal(report.verdict, "PASS");
        assert.deepEqual(readback.stdout, expected.stdout);
      }
      assert.deepEqual(stableFiles(), first);
      if (ordinary) {
        const env = { ...process.env, PATH: gitOnly };
        const opts = { cwd: temporary, env, stdout: "pipe", stderr: "pipe", timeout: 30_000 } as const;
        const expectedText = Bun.spawnSync([process.execPath, originalCli.pathname, ...command, "--root", root], opts);
        const nativeText: typeof expectedText = Bun.spawnSync([resolve(binary), ...command, "--root", root], opts);
        assert.equal(nativeText.exitCode, expected.exitCode);
        assert.equal(expectedText.exitCode, expected.exitCode, expectedText.stderr.toString());
        assert.deepEqual(nativeText.stdout, expectedText.stdout);
        assert.deepEqual(nativeText.stderr, expectedText.stderr);
        assert.deepEqual(stableFiles(), first);
      }
    }

    for (const flags of [["--record"], ["--staged"], ["--base", "HEAD"]]) {
      const refused = readNative(["verify", "diff"], ...flags);
      assert.equal(refused.exitCode, 2, refused.stderr.toString());
      assert.equal(refused.stdout.toString(), "");
      assert.match(refused.stderr.toString(), /outside native preview scope/);
      assert.deepEqual(stableFiles(), first);
    }

    function assertReadRefused() {
      const before = stableFiles();
      const gitBefore = runGit("--no-optional-locks", "status", "--porcelain");
      for (const command of commands) {
        const refused = readNative(command);
        assert.equal(refused.exitCode, 2, refused.stderr.toString());
        assert.equal(refused.stdout.toString(), "");
        assert.match(refused.stderr.toString(), /outside native preview scope/);
        assert.deepEqual(stableFiles(), before);
        assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), gitBefore);
      }
    }
    if (ordinary) {
      const originalConfig = readFileSync(configuration);
      writeFileSync(configuration, JSON.stringify({
        ...policy, include: [migration, "docs/guide.md"], docsDirs: ["docs"], languages: { ...policy.languages, markdown: "on" },
      }));
      assertReadRefused();
      writeFileSync(configuration, originalConfig);
    }

    const originalState = readFileSync(state);
    writeFileSync(state, JSON.stringify({ ...JSON.parse(originalState.toString()), headCommit: "0".repeat(40) }));
    assertReadRefused();
    writeFileSync(state, originalState);

    const sql = join(root, migration);
    const originalSql = readFileSync(sql);
    writeFileSync(sql, originalSql.toString().replace("id integer", "id bigint"));
    const dirtyGit = runGit("--no-optional-locks", "status", "--porcelain");
    const dirtyOriginal = Bun.spawnSync([process.execPath, originalCli.pathname, "verify", "diff", "--json", "--root", root], {
      cwd: temporary, env: { ...process.env, PATH: gitOnly }, stdout: "pipe", stderr: "pipe", timeout: 30_000,
    });
    const dirtyNative = readNative(["verify", "diff"]);
    assert.equal(dirtyOriginal.exitCode, 3, dirtyOriginal.stderr.toString());
    assert.equal(dirtyNative.exitCode, 3, dirtyNative.stderr.toString());
    assert.deepEqual(dirtyNative.stdout, dirtyOriginal.stdout);
    assert.deepEqual(dirtyNative.stderr, dirtyOriginal.stderr);
    const dirtyReport = JSON.parse(dirtyNative.stdout.toString());
    assert.equal(dirtyReport.verdict, "BLOCK");
    assert.deepEqual(dirtyReport.changedFiles, [migration]);
    assert(dirtyReport.findings.some((finding: { rule: string }) => finding.rule === "analysis_scope_incomplete"));
    assert.deepEqual(stableFiles(), first);
    assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), dirtyGit);

    runGit("add", "--", migration);
    assertReadRefused();
    runGit("restore", "--staged", "--", migration);
    writeFileSync(sql, originalSql.toString() + "-- worktree change\n");
    assertReadRefused();
    writeFileSync(sql, originalSql);

    const checkpointed = readFileSync(database);
    const wal = database + "-wal";
    const shm = database + "-shm";
    const writer = new Database(database, { readwrite: true });
    try {
      assert.deepEqual(writer.query("PRAGMA journal_mode=WAL").get(), { journal_mode: "wal" });
      writer.exec("PRAGMA wal_autocheckpoint=0; INSERT INTO meta VALUES('sql_v2_writer_witness','held'); BEGIN IMMEDIATE");
      assert(readFileSync(wal).length > 32);
      assert(existsSync(shm));
      assertReadRefused();
    } finally {
      writer.exec("ROLLBACK");
      try {
        assert.equal(writer.query<{ busy: number }, []>("PRAGMA wal_checkpoint(TRUNCATE)").get()?.busy, 0);
      } finally {
        writer.close();
      }
    }
    for (const [file, name] of [[wal, "witness.wal"], [shm, "witness.shm"]] as const) {
      if (existsSync(file)) renameSync(file, join(temporary, name));
    }
    assert.deepEqual(readFileSync(database).subarray(18, 20), Buffer.from([2, 2]));
    assertReadRefused();
    writeFileSync(database, checkpointed);
    assert.deepEqual(stableFiles(), first);
    assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), "");
  }
  if (ordinary || windowsRepeat) {
    const seed = new Database(database, { readwrite: true });
    const insert = (table: string, values: readonly string[]) =>
      seed.query(`INSERT INTO ${table} VALUES (?, ?, ?, ?)`).run(...values);
    try {
      insert("task_frames", ["task-repeat", "Inspect migration", "{}", capturedAt]);
      insert("context_packs", ["pack-repeat", "task-repeat", "{}", capturedAt]);
    } finally {
      seed.close();
    }
    const beforeIndex = readIndex(database);
    const beforeDatabase = readFileSync(database);
    const beforeState = readFileSync(state);
    if (ordinary || windowsRepeat) {
      const refusal = () => {
        const expectedState = readFileSync(state);
        const expectedDatabase = readFileSync(database);
        const refused = record();
        assert.equal(refused.exitCode, 2, refused.stderr.toString());
        assert.equal(refused.stdout.toString(), "");
        assert.match(refused.stderr.toString(), /outside native preview scope/);
        assert.deepEqual(readFileSync(database), expectedDatabase);
        assert.deepEqual(readFileSync(state), expectedState);
        assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
      };
      writeFileSync(state, JSON.stringify({ ...JSON.parse(beforeState.toString()), headCommit: "0".repeat(40) }));
      refusal();
      writeFileSync(state, beforeState);
      const altered = new Database(database, { readwrite: true });
      try {
        altered.run("UPDATE meta SET value = '0' WHERE key = 'node_count'");
      } finally {
        altered.close();
      }
      refusal();
      writeFileSync(database, beforeDatabase);
    }
    const indexPath = join(root, ".git", "index");
    const untouched = [indexPath, configuration, join(root, migration), join(root, "docs", "guide.md")];
    const originalInputs = untouched.map(path => readFileSync(path));
    const databaseIdentity = statSync(database, { bigint: true }).ino;

    const repeated = record();
    assert.equal(repeated.exitCode, 0, repeated.stderr.toString());
    assert.equal(repeated.stderr.toString(), "");
    const repeatedPayload = JSON.parse(repeated.stdout.toString());
    const repeatedAt: string = repeatedPayload.freshnessSeal.indexedAt;
    assert(Date.parse(repeatedAt) > Date.parse(capturedAt));
    const repeatedIndex = readIndex(database);
    const repeatedState = readFileSync(state);
    assert.deepEqual(repeatedIndex.taskFrames, beforeIndex.taskFrames);
    assert.deepEqual(repeatedIndex.contextPacks, beforeIndex.contextPacks);
    if (windowsRepeat) {
      assert.equal(repeatedPayload.verification.report.verdict, "PASS");
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
      assert.equal(statSync(database, { bigint: true }).ino, databaseIdentity);
      assert.deepEqual(untouched.map(path => readFileSync(path)), originalInputs);
    }
    writeFileSync(database, beforeDatabase);
    writeFileSync(state, beforeState);
    if (windowsRepeat) {
      const clock = fileURLToPath(new URL("../../rust-extract/sealed-reader/tests/clock.mjs", import.meta.url));
      const cli = fileURLToPath(new URL("../../../apps/cli/src/index.ts", import.meta.url));
      const reference = Bun.spawnSync([process.execPath, "--preload", clock, cli, "index", "--record", "--json", "--root", root], {
        ...options, env: { ...options.env, SEMCTX_FIXTURE_CAPTURED_AT: repeatedAt },
      });
      assert.equal(reference.exitCode, 0, reference.stderr.toString());
      assert.deepEqual(repeated.stderr, reference.stderr);
      assert.deepEqual(repeated.stdout, reference.stdout);
      assert.equal(statSync(database, { bigint: true }).ino, databaseIdentity);
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
      assert.deepEqual(untouched.map(path => readFileSync(path)), originalInputs);
    } else {
      const reference = await recoverIndexEvidenceAsync(root, repeatedAt, 1);
      assert.deepEqual(repeatedPayload, { ...payload, freshnessSeal: reference.index.freshnessSeal, verification: { recorded: true, report: reference.verification.report } });
    }
    assert.deepEqual(repeatedIndex, readIndex(database));
    assert.deepEqual(repeatedState, readFileSync(state));
    assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), "");
  }
  console.log(JSON.stringify({ verdict: verification.report.verdict, metadata: nativeIndex.metadata.length }));
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
