import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { existsSync, linkSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve, win32 } from "node:path";
import { z } from "../../../../packages/core/node_modules/zod";
import { createGlobSelectionConfig } from "../../../../packages/core/src/index";
import { initWorkspace } from "../../../../packages/repository-store/src/index";

const [candidate, mode, ...extra] = process.argv.slice(2);
const ordinaryRecord = mode === "--ordinary-record-app";
const rustOnly = extra[0] === "--rust-only";
const repeatRecord = rustOnly && extra[1] === "--repeat";
assert(candidate && (ordinaryRecord || mode === undefined || mode === "--first-index" || mode === "--status-app" || mode === "--record-app")
  && (extra.length === 0 || (ordinaryRecord && rustOnly && (extra.length === 1 || (extra.length === 2 && repeatRecord)))),
  "Pass the private observer/app .exe [--first-index | --status-app | --record-app | --ordinary-record-app [--rust-only [--repeat]]]");
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(Bun.version, "1.4.3");
const binary = realpathSync.native(candidate);
const appStatus = mode === "--status-app";
const appRecord = mode === "--record-app" || ordinaryRecord;
assert.equal(basename(binary), appStatus || appRecord ? "semctx.exe" : "semctx-rust-markdown-observe.exe");
const git = Bun.which("git");
assert(git);
const gitPath = dirname(git);
assert.equal(Bun.which("bun", { PATH: gitPath }), null);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-rust-mdx-windows-")));
const root = join(scratch, "source-parent", "fixture");
const cli = resolve(import.meta.dir, "../../../../apps/cli/src/index.ts");
const clock = resolve(import.meta.dir, "clock.mjs");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
env.PATH = gitPath;
env.NO_COLOR = "1";
env.GIT_CONFIG_GLOBAL = join(scratch, "gitconfig");
env.GIT_CONFIG_NOSYSTEM = "1";
env.GIT_AUTHOR_DATE = "2026-01-03T04:05:06Z";
env.GIT_COMMITTER_DATE = "2026-01-03T04:05:06Z";

function run(command: string, args: string[], exit: number, environment = env) {
  const result = Bun.spawnSync([command, ...args], { cwd: root, env: environment, timeout: 45_000, stdout: "pipe", stderr: "pipe" });
  const output = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  assert.equal(result.exitCode, exit, output.stderr + output.stdout);
  return output;
}

function tree(directory: string): Array<[string, string, string]> {
  return readdirSync(directory).sort().flatMap(name => {
    const path = join(directory, name);
    const stat = lstatSync(path, { bigint: true });
    const mtime = stat.mtimeNs.toString();
    if (stat.isDirectory()) return [[path, mtime, "directory"], ...tree(path)];
    assert(stat.isFile());
    return [[path, mtime, createHash("sha256").update(readFileSync(path)).digest("hex")]];
  });
}

try {
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  mkdirSync(join(root, "src"), { recursive: true });
  if (!rustOnly) mkdirSync(join(root, "docs"));
  writeFileSync(join(root, ".gitignore"), ".semctx/\ntarget/\n");
  writeFileSync(join(root, "Cargo.toml"), '[package]\nname = "ledger"\nversion = "0.1.0"\nedition = "2024"\n');
  writeFileSync(join(root, "src", "lib.rs"), "// café 🐙\npub struct Ledger(pub u64);\npub fn amount() -> u64 { 1 }\n");
  if (!rustOnly) {
    writeFileSync(join(root, "docs", "use.mdx"), "# Use\n\n## Balance\n<Badge />\n");
    writeFileSync(join(root, "docs", "policy.md"), "# Policy\n");
  }
  const invokeGit = (...args: string[]) => run(git, ["-c", `core.hooksPath=${scratch}`, ...args], 0);
  invokeGit("init", "-q", "-b", "main");
  invokeGit("config", "core.autocrlf", "false");
  invokeGit("add", "-f", ".gitignore", "Cargo.toml", ...(rustOnly ? [] : ["docs"]), "src");
  invokeGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "commit", "-qm", "single crate");
  assert.equal(invokeGit("status", "--porcelain").stdout, "");
  initWorkspace(root, {
    ...createGlobSelectionConfig(root),
    include: rustOnly ? ["src/**/*.rs"] : ["src/**/*.rs", "docs/**/*.md", "docs/**/*.mdx"],
    exclude: ["**/target/**"],
    languages: rustOnly ? { rust: "on" } : { rust: "on", markdown: "on" },
  });

  const workspace = join(root, ".semctx");
  const db = join(workspace, "semctx.db");
  const state = join(workspace, "verification-state.json");
  function rows() {
    using database = new Database(db, { readonly: true });
    return [
      database.query("SELECT * FROM meta ORDER BY key").all(),
      database.query("SELECT * FROM nodes ORDER BY id").all(),
      database.query("SELECT * FROM edges ORDER BY id").all(),
      database.query("SELECT * FROM claims ORDER BY id").all(),
      database.query("SELECT * FROM evidence ORDER BY id").all(),
    ];
  }
  if (appRecord) {
    const index = ["index", "--json", ...(ordinaryRecord ? [] : ["--rust-index-preview"]), "--record"];
    const status = ["status", "--json", "--rust-index-preview"];
    const refuse = (args: string[], code: number, message: RegExp) => {
      const before = tree(root);
      const refused = run(binary, args, code);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, message);
      assert.deepEqual(tree(root), before);
    };
    for (const incumbent of [db, db + "-wal", db + "-shm", db + "-journal", state]) {
      writeFileSync(incumbent, "occupied");
      refuse(index, 1, repeatRecord && incumbent === db ? /Rust index preview/u : /requires an empty indexed workspace/u);
      rmSync(incumbent);
    }
    const alias = join(scratch, "parent-junction");
    symlinkSync(dirname(root), alias, "junction");
    if (ordinaryRecord) {
      refuse([...index, "--root", join(alias, basename(root))], 2, /outside native preview scope/u);
      const config = join(workspace, "config.json");
      const configAlias = join(scratch, "config-alias");
      linkSync(config, configAlias);
      refuse(index, 2, /outside native preview scope/u);
      rmSync(configAlias);
      const sourceAlias = join(scratch, "source-alias");
      linkSync(join(root, "src", "lib.rs"), sourceAlias);
      refuse(index, 1, /unsupported retained Rust source/u);
      rmSync(sourceAlias);
      mkdirSync(join(workspace, "working"));
      refuse(index, 1, /requires an empty indexed workspace/u);
      rmdirSync(join(workspace, "working"));
    } else {
      refuse([...index, "--root", join(alias, basename(root))], 1, /ordinary local path/u);
      refuse([...index, "--record"], 2, /expected index/u);
      refuse(index.filter(arg => arg !== "--record"), 2, /expected status/u);
    }
    const tracked = rustOnly ? join(root, "src", "lib.rs") : join(root, "docs", "use.mdx");
    const previous = readFileSync(tracked);
    writeFileSync(tracked, "# Changed\n");
    refuse(index, 1, /clean|changed|unsupported|tracked content differs/iu);
    writeFileSync(tracked, previous);
    invokeGit("update-index", "--refresh");
    const prior = tree(root);
    const recorded = run(binary, index, 0);
    assert.equal(recorded.stderr, "");
    const report: unknown = JSON.parse(recorded.stdout);
    const at = z.object({
      freshnessSeal: z.object({ indexedAt: z.string() }),
      verification: z.object({ recorded: z.literal(true), report: z.object({
        verdict: z.literal("PASS"), unknowns: z.tuple([z.literal("No changes detected in the diff.")]),
      }) }),
    }).parse(report).freshnessSeal.indexedAt;
    const nativeState = readFileSync(state);
    const nativeRows = rows();
    assert.equal(nativeRows[0]?.length, 10);
    assert.deepEqual(tree(root).filter(([path]) => ![db, state, workspace].includes(path)),
      prior.filter(([path]) => path !== workspace));
    const nativeStatus = run(binary, status, 0);
    if (!repeatRecord) refuse(index, 1, /requires an empty indexed workspace/u);
    rmSync(db);
    refuse(index, 1, /requires an empty indexed workspace/u);
    assert.deepEqual(readFileSync(state), nativeState);
    rmSync(state);
    const reference = run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0,
      { ...env, SEMCTX_FIXTURE_CAPTURED_AT: at });
    assert.deepEqual(JSON.parse(reference.stdout), report);
    assert.deepEqual(rows(), nativeRows);
    assert.deepEqual(readFileSync(state), nativeState);
    assert.deepEqual(run(process.execPath, [cli, "status", "--json"], 0), nativeStatus);
    if (repeatRecord) {
      const seedUserRows = () => {
        using database = new Database(db);
        database.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)",
          ["frame", "prior task", "{}", "2026-01-01T00:00:00.000Z"]);
        database.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)",
          ["pack", "frame", "{}", "2026-01-01T00:00:00.000Z"]);
      };
      seedUserRows();
      const userRows = () => {
        using database = new Database(db, { readonly: true });
        return [database.query("SELECT * FROM task_frames ORDER BY id").all(),
          database.query("SELECT * FROM context_packs ORDER BY id").all()];
      };
      const priorUserRows = userRows();
      const originalState = readFileSync(state, "utf8");
      const originalDatabaseIdentity = lstatSync(db, { bigint: true }).ino;
      const originalIndex = readFileSync(join(root, ".git", "index"));
      for (const changed of [
        originalState.replace('"PASS"', '"WARN"'),
        originalState.replace(at, "2000-01-01T00:00:00.000Z"),
      ]) {
        assert.notEqual(changed, originalState);
        writeFileSync(state, changed);
        refuse(index, 1, /verification baseline differs/u);
      }
      writeFileSync(state, originalState);
      for (const suffix of ["-wal", "-shm", "-journal"]) {
        writeFileSync(db + suffix, "occupied");
        refuse(index, 1, /Rust index preview/u);
        rmSync(db + suffix);
      }

      const repeated = run(binary, index, 0);
      assert.equal(lstatSync(db, { bigint: true }).ino, originalDatabaseIdentity);
      assert.deepEqual(readFileSync(join(root, ".git", "index")), originalIndex);
      assert.deepEqual(userRows(), priorUserRows);
      const repeatedState = readFileSync(state);
      const repeatedRows = rows();
      assert.deepEqual(repeatedRows.slice(1), nativeRows.slice(1));
      const {recordedAt} = z.object({recordedAt:z.string()}).parse(JSON.parse(repeatedState.toString()));
      const referenceRepeat = run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0,
        { ...env, SEMCTX_FIXTURE_CAPTURED_AT: recordedAt });
      assert.deepEqual(JSON.parse(referenceRepeat.stdout), JSON.parse(repeated.stdout));
      assert.equal(repeated.stderr, referenceRepeat.stderr);
      assert.deepEqual(readFileSync(state), repeatedState);
      assert.deepEqual(rows(), repeatedRows);
      assert.deepEqual(userRows(), priorUserRows);
      assert.deepEqual(readFileSync(join(root, ".git", "index")), originalIndex);
      const plainCheckpoint = () => {
        rmSync(db);
        rmSync(state, { force: true });
        run(process.execPath, ["--preload", clock, cli, "index", "--json"], 0,
          { ...env, SEMCTX_FIXTURE_CAPTURED_AT: at });
        assert(!existsSync(state));
        assert.deepEqual(rows(), nativeRows);
        seedUserRows();
      };
      plainCheckpoint();
      {
        using database = new Database(db);
        database.run("UPDATE meta SET value = 'altered' WHERE key = 'indexed_repository_graph_hash'");
        assert.deepEqual(database.query("SELECT changes() AS count").get(), { count: 1 });
      }
      const alteredBytes = readFileSync(db);
      const alteredRows = rows();
      const alteredUserRows = userRows();
      const alteredIdentity = lstatSync(db, { bigint: true }).ino;
      refuse(index, 1, /Rust index preview/u);
      assert(!existsSync(state));
      assert.deepEqual(readFileSync(db), alteredBytes);
      assert.deepEqual(rows(), alteredRows);
      assert.deepEqual(userRows(), alteredUserRows);
      assert.equal(lstatSync(db, { bigint: true }).ino, alteredIdentity);
      plainCheckpoint();
      const plainIdentity = lstatSync(db, { bigint: true }).ino;
      const plainIndex = readFileSync(join(root, ".git", "index"));
      const recovered = run(binary, index, 0);
      assert.equal(lstatSync(db, { bigint: true }).ino, plainIdentity);
      assert.deepEqual(readFileSync(join(root, ".git", "index")), plainIndex);
      assert.deepEqual(userRows(), priorUserRows);
      const recoveredState = readFileSync(state);
      const recoveredRows = rows();
      const recoveryTime = z.object({ recordedAt: z.string() }).parse(JSON.parse(recoveredState.toString())).recordedAt;
      plainCheckpoint();
      const referenceRecovery = run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0,
        { ...env, SEMCTX_FIXTURE_CAPTURED_AT: recoveryTime });
      assert.deepEqual(JSON.parse(referenceRecovery.stdout), JSON.parse(recovered.stdout));
      assert.equal(recovered.stderr, referenceRecovery.stderr);
      assert.deepEqual(readFileSync(state), recoveredState);
      assert.deepEqual(rows(), recoveredRows);
      assert.deepEqual(userRows(), priorUserRows);
      assert.deepEqual(readFileSync(join(root, ".git", "index")), plainIndex);
      rmSync(db);
      rmSync(state);
      run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0,
        { ...env, SEMCTX_FIXTURE_CAPTURED_AT: at });
    }
    if (ordinaryRecord) {
      const ordinaryStatus = ["status", "--json"];
      const beforeStatus = tree(root);
      assert.deepEqual(run(binary, ordinaryStatus, 0), nativeStatus);
      assert.deepEqual(run(binary, [...ordinaryStatus, "--root", root], 0), nativeStatus);
      assert.deepEqual(tree(root), beforeStatus);
      writeFileSync(state, "{");
      refuse(ordinaryStatus, 1, /Rust status preview/u);
      rmSync(state);
      mkdirSync(state);
      refuse(ordinaryStatus, 1, /verification state unavailable/u);
      rmSync(state, { recursive: true });
      writeFileSync(state, nativeState);
      for (const suffix of ["-wal", "-shm", "-journal"]) {
        writeFileSync(db + suffix, "occupied");
        refuse(ordinaryStatus, 1, /Rust status preview/u);
        rmSync(db + suffix);
      }
      writeFileSync(tracked, "# Changed\n");
      refuse(ordinaryStatus, 1, /Rust status preview/u);
      writeFileSync(tracked, previous);
      invokeGit("update-index", "--refresh");
      rmSync(db);
      rmSync(state);
      const nativeText = run(binary, ["index", "--record"], 0);
      const textState = readFileSync(state);
      const textRows = rows();
      const {recordedAt} = z.object({recordedAt:z.string()}).parse(JSON.parse(textState.toString()));
      rmSync(db);
      rmSync(state);
      assert.deepEqual(run(process.execPath, ["--preload", clock, cli, "index", "--record"], 0,
        { ...env, SEMCTX_FIXTURE_CAPTURED_AT: recordedAt }), nativeText);
      assert.deepEqual(rows(), textRows);
      assert.deepEqual(readFileSync(state), textState);
    }
    console.log(`Windows x64: exact first ${rustOnly ? "Rust" : "Rust/MDX"} ${ordinaryRecord ? "ordinary" : "explicit"} record, SQLite, v3 and same-generation status`);
  } else if (mode === "--first-index") {
    const index = ["--index-first", root];
    const checkRefusal = (args: string[], expected: RegExp) => {
      const before = tree(root);
      const refused = run(binary, args, 1);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, expected);
      assert.deepEqual(tree(root), before);
    };
    for (const incumbent of [db, db + "-wal", db + "-shm", db + "-journal", state]) {
      writeFileSync(incumbent, "occupied");
      checkRefusal(index, /requires an empty indexed workspace/);
      assert.equal(readFileSync(incumbent, "utf8"), "occupied");
      rmSync(incumbent);
    }
    checkRefusal(["--record", root], /expected <repository>/);
    checkRefusal([...index, "--record"], /expected <repository>/);
    const alias = join(scratch, "alias");
    symlinkSync(root, alias, "junction");
    checkRefusal(["--index-first", alias], /ordinary local path/);
    const sourcePath = join(root, "docs", "use.mdx");
    const priorSource = readFileSync(sourcePath);
    writeFileSync(sourcePath, "# Changed\n");
    checkRefusal(index, /clean|changed|tracked content differs|unsupported/i);
    writeFileSync(sourcePath, priorSource);
    invokeGit("update-index", "--refresh");
    const beforeWrite = tree(root);
    const observed = run(binary, ["--index-first", "."], 0);
    assert.equal(observed.stderr, "");
    const report: unknown = JSON.parse(observed.stdout);
    const capture = z.object({
      freshnessSeal: z.object({ indexedAt: z.string() }).passthrough(),
    }).parse(report).freshnessSeal;
    assert.equal(existsSync(state), false);
    assert.deepEqual(tree(root).filter(([path]) => path !== db && path !== workspace),
      beforeWrite.filter(([path]) => path !== workspace));
    assert.deepEqual(JSON.parse(run(binary, [root], 0).stdout), capture);
    const actualRows = rows();
    assert.equal(actualRows[0]?.length, 10);
    checkRefusal(index, /requires an empty indexed workspace/);
    rmSync(db);
    const reference = run(process.execPath, ["--preload", clock, cli, "index", "--json"], 0,
      { ...env, SEMCTX_FIXTURE_CAPTURED_AT: capture.indexedAt });
    assert.deepEqual(JSON.parse(reference.stdout), report);
    assert.deepEqual(rows(), actualRows);
    assert.equal(existsSync(state), false);
    const recovery = run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0,
      { ...env, SEMCTX_FIXTURE_CAPTURED_AT: capture.indexedAt });
    z.object({
      verification: z.object({ recorded: z.literal(true), report: z.object({ verdict: z.literal("PASS") }) }),
    }).parse(JSON.parse(recovery.stdout));
    const recordedBytes = readFileSync(state);
    z.object({ version: z.literal(3), verdict: z.literal("PASS"), recordedAt: z.literal(capture.indexedAt) })
      .parse(JSON.parse(recordedBytes.toString()));
    for (const suffix of ["-wal", "-shm", "-journal"]) assert.equal(existsSync(db + suffix), false);
    rmSync(db);
    checkRefusal(index, /requires an empty indexed workspace/);
    assert.equal(existsSync(db), false);
    assert.deepEqual(readFileSync(state), recordedBytes);
    console.log("Windows x64: exact private first Rust/MDX index and sealed read, genuine v3 preserved on refusal");
  } else {
    const indexedAt = "2026-03-04T05:06:07.000Z";
    const fixedClock = { ...env, SEMCTX_FIXTURE_CAPTURED_AT: indexedAt };
    const recordedState = z.object({
      version: z.literal(3), recordedAt: z.literal(indexedAt), verdict: z.literal("PASS"),
    });
    const statusArgs = appStatus ? ["status", "--rust-index-preview", "--json", "--root", root] : [root];
    const compareRead = () => {
      const expected = run(process.execPath, [cli, "status", "--json"], 0);
      const seal = z.object({
        verdict: z.literal("FRESH"),
        freshnessSeal: z.object({ repositoryRoot: z.string(), indexedAt: z.literal(indexedAt) }).passthrough(),
      }).parse(JSON.parse(expected.stdout)).freshnessSeal;
      assert(win32.isAbsolute(seal.repositoryRoot));
      assert.equal(realpathSync.native(seal.repositoryRoot), realpathSync.native(root));
      const before = tree(root);
      const observed = run(binary, statusArgs, 0);
      assert.equal(observed.stderr, expected.stderr);
      if (appStatus) {
        assert.equal(observed.stdout, expected.stdout);
        const implicit = run(binary, statusArgs.slice(0, -2), 0);
        assert.deepEqual(implicit, observed);
      } else {
        assert.deepEqual(JSON.parse(observed.stdout), seal);
      }
      assert.deepEqual(tree(root), before);
    };
    const checkRefusal = (args: string[], expected: RegExp, exit = 1) => {
      const before = tree(root);
      const refused = run(binary, args, exit);
      assert.equal(refused.stdout, "");
      assert.match(refused.stderr, expected);
      assert.deepEqual(tree(root), before);
    };
    run(process.execPath, ["--preload", clock, cli, "index", "--json"], 0, fixedClock);
    compareRead();
    if (appStatus) {
      const db = join(root, ".semctx", "semctx.db");
      const alias = join(scratch, "alias-status");
      symlinkSync(dirname(root), alias, "junction");
      checkRefusal([...statusArgs.slice(0, -1), join(alias, basename(root))], /ordinary local path/);
      checkRefusal(["index", "--rust-index-preview", "--json"], /expected status/, 2);
      checkRefusal([...statusArgs, "--record"], /expected status/, 2);
      checkRefusal(statusArgs.filter(arg => arg !== "--json"), /expected status/, 2);
      for (const suffix of ["-wal", "-shm", "-journal"]) {
        writeFileSync(db + suffix, "occupied");
        checkRefusal(statusArgs, /ActiveSidecars/);
        rmSync(db + suffix);
      }
      const originalDb = readFileSync(db);
      {
        using database = new Database(db);
        database.run("UPDATE nodes SET name = 'changed' WHERE kind = 'repository'");
      }
      checkRefusal(statusArgs, /persisted repository graph does not match/);
      writeFileSync(db, originalDb);
      compareRead();
    } else {
      checkRefusal(["--index-first", root], /expected <repository>/);
      checkRefusal(["--record", root], /expected <repository>/);
    }
    run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0, fixedClock);
    const bytes = readFileSync(state);
    recordedState.parse(JSON.parse(bytes.toString()));
    compareRead();
    writeFileSync(state, "{");
    checkRefusal(statusArgs, /invalid|expected|EOF/i);
    writeFileSync(state, bytes);
    run(process.execPath, ["--preload", clock, cli, "verify", "diff", "--record", "--json"], 0,
      { ...env, SEMCTX_FIXTURE_CAPTURED_AT: "2026-03-04T05:06:08.000Z" });
    checkRefusal(statusArgs, /differs from independently verified generation/);
    writeFileSync(state, bytes);
    const changed = join(root, "docs", "use.mdx");
    writeFileSync(changed, "# Changed\n");
    const dirty = tree(root);
    const refused = run(binary, statusArgs, 1);
    assert.equal(refused.stdout, "");
    assert.deepEqual(tree(root), dirty);
    console.log(`Windows x64: exact absent and v3 Rust/MDX ${appStatus ? "status" : "seals"}, refusals without effects`);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
