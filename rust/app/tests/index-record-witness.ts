import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import {
  copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync,
  renameSync, rmSync, statSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { recoverIndexEvidenceAsync } from "../../../packages/app-services/src/index-recovery";

const binaryArgument = process.argv[2];
assert.ok(binaryArgument, "expected path to the native-only semctx binary");
const [mode, ...extra] = process.argv.slice(3);
assert(extra.length === 0 && (mode === undefined || mode === "--markdown-only" || mode === "--sql-first-only" || mode === "--windows-verify-output"));
const windowsVerifyOutput = mode === "--windows-verify-output";
if (windowsVerifyOutput) assert.equal(`${process.platform}/${process.arch}`, "win32/x64");
const markdownOnly = mode === "--markdown-only";
const sqlFirstOnly = mode === "--sql-first-only";
const binary = resolve(binaryArgument);
const gitPath = Bun.which("git");
assert.ok(gitPath, "Git is required for the fixtures");
const git: string = gitPath;
const originalCli = fileURLToPath(new URL("../../../apps/cli/src/index.ts", import.meta.url));
const migration = "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n";

function readIndex(path: string) {
  const db = new Database(path, { readonly: true });
  try {
    return {
      metadata: db.query("SELECT key,value FROM meta ORDER BY key").all(),
      nodes: db.query("SELECT * FROM nodes ORDER BY id").all(),
      edges: db.query("SELECT * FROM edges ORDER BY id").all(),
      evidence: db.query("SELECT * FROM evidence ORDER BY id").all(),
      claims: db.query("SELECT * FROM claims ORDER BY id").all(),
      taskFrames: db.query("SELECT * FROM task_frames ORDER BY id").all(),
      contextPacks: db.query("SELECT * FROM context_packs ORDER BY id").all(),
      journalMode: db.query("PRAGMA journal_mode").get(),
    };
  } finally {
    db.close();
  }
}

type FixtureEntry = [string, number, Buffer | string | FixtureEntry[]];

function fixtureFiles(directory: string): FixtureEntry[] {
  return readdirSync(directory).sort().map(name => {
    const path = join(directory, name);
    const metadata = lstatSync(path);
    const content = metadata.isDirectory() ? fixtureFiles(path)
      : metadata.isSymbolicLink() ? readlinkSync(path) : readFileSync(path);
    return [name, metadata.mode, content];
  });
}

function frequencies(entries: readonly { kind: string }[]) {
  const counts = new Map<string, number>();
  for (const { kind } of entries) counts.set(kind, (counts.get(kind) ?? 0) + 1);
  return Object.fromEntries(counts);
}

for (const initialized of markdownOnly ? [] : sqlFirstOnly || windowsVerifyOutput ? [false] : [false, true]) {
  const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-index-record-")));
  const root = join(temporary, "fixture repository");
  const schema = join(root, "migrations", "schema.sql");
  const database = join(root, ".semctx", "semctx.db");
  const state = join(root, ".semctx", "verification-state.json");
  const pristine = join(temporary, "pristine.db");
  const executableDirectory: string = process.platform === "win32" ? dirname(git) : join(temporary, "bin");
  try {
    mkdirSync(dirname(schema), { recursive: true });
    writeFileSync(schema, migration);
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    if (process.platform !== "win32") {
      mkdirSync(executableDirectory);
      symlinkSync(git, join(executableDirectory, "git"));
    }
    assert.ok(Bun.which("git", { PATH: executableDirectory }));
    assert.equal(Bun.which("bun", { PATH: executableDirectory }), null);

    function runGit(...args: string[]) {
      const result = Bun.spawnSync([git, "-c", "maintenance.auto=false", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
      assert.equal(result.exitCode, 0, result.stderr.toString());
    }
    const env = Object.fromEntries(Object.entries(process.env)
      .filter(([key]) => key.toUpperCase() !== "PATH"));
    function nativeRun(...flags: string[]) {
      return Bun.spawnSync([binary, "index", "--root", root, ...flags], {
        cwd: temporary, env: { ...env, PATH: executableDirectory },
        stdout: "pipe", stderr: "pipe", timeout: 30_000,
      });
    }
    const native = (...flags: string[]) => nativeRun("--record", ...flags);
    function assertUntouched() {
      assert.equal(existsSync(state), false);
      assert.equal(existsSync(database), initialized);
      if (initialized) assert.deepEqual(readFileSync(database), readFileSync(pristine));
    }

    runGit("init", "-q");
    runGit("config", "core.autocrlf", "false");
    runGit("add", ".gitignore", "migrations/schema.sql");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
    const init = Bun.spawnSync([process.execPath, originalCli, "init", "--json", "--root", root], {
      cwd: root, stdout: "pipe", stderr: "pipe",
    });
    assert.equal(init.exitCode, 0, init.stderr.toString());
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    runGit("add", ".gitignore");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "initialize");
    if (windowsVerifyOutput) {
      const reports = join(temporary, "reports");
      mkdirSync(reports);
      const destination = join(reports, "verification report.json");
      const isolated = Object.fromEntries(Object.entries(env)
        .filter(([name]) => !["PATH", "NO_COLOR", "GIT_OPTIONAL_LOCKS"].includes(name.toUpperCase())));
      const opts = { cwd: temporary, env: { ...isolated, PATH: executableDirectory, NO_COLOR: "1", GIT_OPTIONAL_LOCKS: "0" },
        stdout: "pipe", stderr: "pipe", timeout: 30_000 } as const;
      const reference = [process.execPath, originalCli];
      const index = Bun.spawnSync([...reference, "index", "--record", "--json", "--root", root], opts);
      assert.equal(index.exitCode, 0, index.stderr.toString());
      assert.equal(JSON.parse(readFileSync(state, "utf8")).version, 3);
      assert.equal(JSON.parse(index.stdout.toString()).verification.report.verdict, "PASS");
      const run = (command: string[], output?: string) =>
        Bun.spawnSync([...command, "verify", "diff", "--root", root, "--format", "json",
          ...(output ? ["--output", output] : [])], opts);
      const before = fixtureFiles(root);
      const expected = run(reference, destination);
      assert.equal(expected.exitCode, 0, expected.stderr.toString());
      assert.deepEqual(expected.stdout, readFileSync(destination));
      rmSync(destination);
      const native = run([binary], destination);
      assert.equal(native.exitCode, 0, native.stderr.toString());
      assert.deepEqual(native.stdout, expected.stdout);
      assert.deepEqual(native.stderr, expected.stderr);
      assert.deepEqual(readFileSync(destination), expected.stdout);
      assert.deepEqual(fixtureFiles(root), before);
      const refuse = (status: number, diagnostic?: RegExp) => {
        const repository = fixtureFiles(root);
        const external = fixtureFiles(reports);
        const result = run([binary], destination);
        assert.equal(result.exitCode, status, result.stderr.toString());
        assert.equal(result.stdout.toString(), "");
        if (diagnostic) assert.match(result.stderr.toString(), diagnostic);
        assert.deepEqual(fixtureFiles(root), repository);
        assert.deepEqual(fixtureFiles(reports), external);
      };
      refuse(1);
      rmSync(destination);
      const defaultOutput = run([binary]);
      assert.equal(defaultOutput.exitCode, 0, defaultOutput.stderr.toString());
      assert.deepEqual(defaultOutput.stdout, expected.stdout);
      assert.deepEqual(readdirSync(reports), []);
      const alias = join(reports, "REPORT~1.JSO");
      runGit("config", "--local", "--add", "include.path", alias);
      refuse(1, /shares a Git input parent/u);
      runGit("config", "--local", "--unset-all", "include.path");
      for (const suffix of ["-wal", "-shm", "-journal"]) {
        writeFileSync(database + suffix, "late sidecar");
        refuse(2, /outside native preview scope/u);
        rmSync(database + suffix);
      }
      console.log("Windows x64 SQL v1 external JSON report matches Bun with no extra repository effects");
      continue;
    }
    if (initialized) copyFileSync(database, pristine);
    else rmSync(database);

    writeFileSync(schema, migration + "-- staged\n");
    runGit("add", "--", "migrations/schema.sql");
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    runGit("restore", "--staged", "--", "migrations/schema.sql");
    writeFileSync(schema, migration);

    runGit("update-index", "--assume-unchanged", "migrations/schema.sql");
    writeFileSync(schema, migration + "-- hidden\n");
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    await assert.rejects(recoverIndexEvidenceAsync(root, "2026-01-01T00:00:00.000Z", 1), /tracked bytes hidden/);
    assertUntouched();
    writeFileSync(schema, migration);
    runGit("update-index", "--no-assume-unchanged", "migrations/schema.sql");

    writeFileSync(join(root, "untracked.sql"), migration);
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    await assert.rejects(recoverIndexEvidenceAsync(root, "2026-01-01T00:00:00.000Z", 1), /non-ignored untracked files/);
    assertUntouched();
    rmSync(join(root, "untracked.sql"));

    const contextPacks = join(root, ".semctx", "context-packs");
    rmSync(contextPacks, { recursive: true });
    writeFileSync(contextPacks, "unexpected file");
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    await assert.rejects(recoverIndexEvidenceAsync(root, "2026-01-01T00:00:00.000Z", 1), /workspace.*director/i);
    assertUntouched();
    assert.equal(readFileSync(contextPacks, "utf8"), "unexpected file");
    rmSync(contextPacks);
    mkdirSync(contextPacks);

    assertUntouched();
    const result = native("--json");
    assert.equal(result.exitCode, 0, result.stderr.toString());
    assert.equal(result.stderr.toString(), "");
    const payload = JSON.parse(result.stdout.toString());
    const capturedAt: unknown = payload.freshnessSeal.indexedAt;
    assert.equal(typeof capturedAt, "string");
    assert.ok(typeof capturedAt === "string" && Number.isFinite(Date.parse(capturedAt)));
    const nativeIndex = readIndex(database);
    const nativeState = readFileSync(state, "utf8");
    assert.equal(nativeIndex.metadata.length, 10);
    assert.equal(existsSync(database + "-shm"), false);
    assert.equal(existsSync(database + "-wal"), false);

    renameSync(state, join(temporary, "native-state.json"));
    renameSync(database, join(temporary, "native.db"));
    if (initialized) copyFileSync(pristine, database);
    const { index, verification } = await recoverIndexEvidenceAsync(root, capturedAt, 1);
    const { graph, evidence, unresolvedReferences } = index.analysis;
    assert.deepEqual(payload, {
      indexed: true,
      nodes: graph.nodes.length,
      edges: graph.edges.length,
      evidence: evidence.length,
      claims: index.claims.length,
      nodeKinds: frequencies(graph.nodes),
      claimKinds: frequencies(index.claims),
      unresolvedReferences,
      freshnessSeal: index.freshnessSeal,
      parallelism: index.parallelism,
      verification: { recorded: true, report: verification.report },
    });
    assert.deepEqual(readIndex(database), nativeIndex);
    assert.equal(readFileSync(state, "utf8"), nativeState);
    if (process.platform !== "win32" && !initialized) {
      const reportDirectory = join(temporary, "report destination");
      mkdirSync(reportDirectory);
      const before = fixtureFiles(root);
      const launchVerify = (command: string[], output: string, extra: string[]) =>
        Bun.spawnSync([...command, "verify", "diff", "--root", root, "--format", "json", "--output", output, ...extra], {
          cwd: reportDirectory, env: { ...env, PATH: executableDirectory, NO_COLOR: "1" },
          stdout: "pipe", stderr: "pipe", timeout: 30_000,
        });
      for (const [output, extra, expectedExit] of [
        [join(reportDirectory, "absolute report.json"), [], 0],
        ["relative report.json", [], 0],
        ["refused report.json", ["--record"], 1],
      ] as const) {
        const path = resolve(reportDirectory, output);
        const bun = launchVerify([process.execPath, originalCli], output, [...extra]);
        assert.equal(bun.exitCode, expectedExit, bun.stderr.toString());
        assert.deepEqual(fixtureFiles(root), before);
        const reference = expectedExit === 0 ? readFileSync(path) : undefined;
        if (reference) {
          assert.deepEqual(reference, bun.stdout);
          assert.equal(statSync(path).mode & 0o777, 0o644 & ~process.umask());
          rmSync(path);
        }
        assert.deepEqual(readdirSync(reportDirectory), []);
        const rust = launchVerify([binary], output, [...extra]);
        assert.equal(rust.exitCode, expectedExit, rust.stderr.toString());
        assert.deepEqual(rust.stdout, bun.stdout);
        assert.deepEqual(rust.stderr, bun.stderr);
        assert.deepEqual(fixtureFiles(root), before);
        if (reference) {
          assert.deepEqual(readFileSync(path), reference);
          assert.equal(statSync(path).mode & 0o777, 0o644 & ~process.umask());
          rmSync(path);
        }
        assert.deepEqual(readdirSync(reportDirectory), []);
      }

      const incumbent = join(reportDirectory, "existing report.json");
      const sibling = join(reportDirectory, "unrelated sibling.txt");
      const reportBefore = Buffer.from([0x00, 0x41, 0xff]);
      writeFileSync(sibling, reportBefore, { mode: 0o600 });
      const siblingBefore = fixtureFiles(reportDirectory);
      const oldMask = process.umask(0o027);
      try {
        const replace = (command: string[]) => {
          writeFileSync(incumbent, reportBefore, { flag: "wx", mode: 0o600 });
          const previous = statSync(incumbent, { bigint: true });
          const run = launchVerify(command, incumbent, []);
          assert.equal(run.exitCode, 0, run.stderr.toString());
          const current = statSync(incumbent, { bigint: true });
          assert.notEqual(current.ino, previous.ino);
          assert.equal(current.mode & 0o777n, 0o640n);
          assert.deepEqual(readFileSync(incumbent), run.stdout);
          assert.deepEqual(fixtureFiles(root), before);
          rmSync(incumbent);
          assert.deepEqual(fixtureFiles(reportDirectory), siblingBefore);
          return run;
        };
        const bun = replace([process.execPath, originalCli]);
        const rust = replace([binary]);
        assert.deepEqual(rust.stdout, bun.stdout);
        assert.deepEqual(rust.stderr, bun.stderr);
      } finally {
        process.umask(oldMask);
        rmSync(sibling);
      }

      const target = join(reportDirectory, "git-controlled.json");
      const alias = join(reportDirectory, "dangling-config");
      const guard = (destination: string, diagnostic = /verification report would change a Git input/u, exit = 1) => {
        const repository = fixtureFiles(root);
        const reports = fixtureFiles(reportDirectory);
        const attempt = launchVerify([binary], destination, []);
        assert.equal(attempt.exitCode, exit, `${destination} (${diagnostic.source}): ${attempt.stderr.toString()}`);
        assert.equal(attempt.stdout.toString(), "");
        assert.match(attempt.stderr.toString(), diagnostic);
        assert.deepEqual(fixtureFiles(root), repository);
        assert.deepEqual(fixtureFiles(reportDirectory), reports);
      };
      for (const [key, configured] of [
        ["include.path", "../../report destination/git-controlled.json"],
        ["includeIf.gitdir:/does-not-match/.path", target],
        ["core.attributesFile", target],
        ["core.excludesFile", target],
      ] as const) {
        runGit("config", "--local", "--add", key, configured);
        guard(target);
        runGit("config", "--local", "--unset-all", key);
      }
      symlinkSync(target, alias);
      runGit("config", "--local", "--add", "include.path", alias);
      guard(target);
      const unrelated = join(reportDirectory, "unrelated.json");
      const ordinary = launchVerify([binary], unrelated, []);
      assert.equal(ordinary.exitCode, 0, ordinary.stderr.toString());
      assert.deepEqual(readFileSync(unrelated), ordinary.stdout);
      rmSync(unrelated);
      runGit("config", "--local", "--unset-all", "include.path");
      rmSync(alias);

      const gitEntry = join(root, ".git");
      const alternate = join(reportDirectory, "alternate objects");
      mkdirSync(alternate);
      const alternates = join(gitEntry, "objects", "info", "alternates");
      writeFileSync(alternates, `${alternate}\n`);
      try {
        guard(target, /cannot establish verification report Git input boundary/u);
      } finally {
        rmSync(alternates);
        rmSync(alternate, { recursive: true });
      }
      const gitDirectory = join(reportDirectory, "git metadata");
      renameSync(gitEntry, gitDirectory);
      writeFileSync(gitEntry, `gitdir: ${gitDirectory}\n`);
      try {
        guard(join(gitDirectory, "outside report.json"), /outside native preview scope/u, 2);
      } finally {
        rmSync(gitEntry);
        renameSync(gitDirectory, gitEntry);
      }
    }
    if (process.platform !== "win32" && !sqlFirstOnly) {
      const previousIndex = join(temporary, "previous.db");
      copyFileSync(database, previousIndex);
      writeFileSync(schema, migration.replace("id integer", "id integer, balance integer"));
      const dirtyResult = native("--json");
      assert.equal(dirtyResult.exitCode, 0, dirtyResult.stderr.toString());
      const dirtyPayload = JSON.parse(dirtyResult.stdout.toString());
      assert.deepEqual(dirtyPayload.verification.report.changedFiles, ["migrations/schema.sql"]);
      assert.notEqual(dirtyPayload.freshnessSeal.workingDiffHash, payload.freshnessSeal.workingDiffHash);
      const dirtyState = readFileSync(state, "utf8");
      const dirtyIndex = readIndex(database);
      writeFileSync(state, nativeState);
      copyFileSync(previousIndex, database);
      const recovery = await recoverIndexEvidenceAsync(root, dirtyPayload.freshnessSeal.indexedAt, 1);
      assert.deepEqual(dirtyPayload.verification.report, recovery.verification.report);
      assert.deepEqual(dirtyPayload.freshnessSeal, recovery.index.freshnessSeal);
      assert.equal(readFileSync(state, "utf8"), dirtyState);
      assert.deepEqual(readIndex(database), dirtyIndex);
      writeFileSync(schema, migration);
    }
    if (initialized) {
      rmSync(state);
      copyFileSync(pristine, database);
      const text = native();
      assert.equal(text.exitCode, 0, text.stderr.toString());
      assert.equal(text.stderr.toString(), "");
      assert.match(text.stdout.toString(), /Recovery verification\s+verdict: PASS/);
      assert.match(text.stdout.toString(), /evidence recorded — no blocking violations/);
      assert.equal(JSON.parse(readFileSync(state, "utf8")).verdict, "PASS");

      const currentState = readFileSync(state);
      writeFileSync(schema, migration + "-- changed tracked source\n");
      const plain = nativeRun("--json");
      assert.equal(plain.exitCode, 0, plain.stderr.toString());
      assert.match(plain.stderr.toString(), /stale verification baseline was preserved/);
      const plainPayload = JSON.parse(plain.stdout.toString());
      assert.equal(plainPayload.indexed, true);
      assert.equal(plainPayload.verification, undefined);
      assert.deepEqual(readFileSync(state), currentState);
    }
    console.log(JSON.stringify({ initialized, verdict: verification.report.verdict, metadata: nativeIndex.metadata.length }));
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}

if (!sqlFirstOnly && (process.platform !== "win32" || markdownOnly)) {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-deprecated-mdx-record-")));
  const windows = process.platform === "win32";
  if (windows) assert.equal(process.arch, "x64");
  const bin = windows ? dirname(git) : join(root, ".git-only");
  const document = join(root, "old.mdx");
  const source = "---\nstatus: deprecated\n---\n# Old guide\n<Note />\n";
  const config = join(root, ".semctx", "config.json");
  const database = join(root, ".semctx", "semctx.db");
  const state = join(root, ".semctx", "verification-state.json");
  const isolatedGit = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
  isolatedGit.PATH = bin;
  isolatedGit.GIT_CONFIG_GLOBAL = join(root, ".git-only", "global-git-config");
  isolatedGit.GIT_CONFIG_NOSYSTEM = "1";
  const launch = (executable: string, args: string[], env: Record<string, string | undefined> = {}) =>
    Bun.spawnSync([executable, ...args], { cwd: root, env: { ...isolatedGit, NO_COLOR: "1", ...env },
      stdout: "pipe", stderr: "pipe", timeout: 30_000 });
  const runGit = (...args: string[]) => assert.equal(launch(git, ["-c", "maintenance.auto=false", ...args]).exitCode, 0);
  const native = (...args: string[]) => launch(binary, args, { PATH: bin });
  const recordArgs = ["index", "--record", "--json"];
  const reads = [["status", "--json"], ["index-health", "--json"], ["verify", "diff", "--json"]];
  function assertOutsideNativeScope(...args: string[]) {
    const before = fixtureFiles(root);
    const refused = native(...args);
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.equal(refused.stdout.toString(), "");
    assert.match(refused.stderr.toString(), /outside native preview scope/u);
    assert.deepEqual(fixtureFiles(root), before);
  }

  function assertUntrackedRecordRefusals() {
    for (const name of ["Untracked.md", "untracked.txt"]) {
      const file = join(root, name);
      writeFileSync(file, "Ordinary untracked input\n");
      const before = fixtureFiles(root);
      const bun = launch(process.execPath, [originalCli, ...recordArgs]);
      assert.deepEqual(fixtureFiles(root), before);
      const rust = native(...recordArgs);
      assert.equal(bun.exitCode, 1, bun.stderr.toString());
      assert.deepEqual(JSON.parse(bun.stdout.toString()), { untrackedPaths: [name] });
      assert.match(bun.stderr.toString(), /^ERROR \[INVALID_TASK_INPUT\] --record refuses non-ignored untracked files/u);
      assert.equal(rust.exitCode, bun.exitCode, rust.stderr.toString());
      assert.deepEqual(rust.stdout, bun.stdout);
      assert.deepEqual(rust.stderr, bun.stderr);
      assert.deepEqual(fixtureFiles(root), before);
      rmSync(file);
    }
  }
  try {
    assert.equal(Bun.version, "1.4.3");
    runGit("init", "-q");
    runGit("config", "core.autocrlf", "false");
    mkdirSync(join(root, ".git-only"));
    if (!windows) symlinkSync(git, join(bin, "git"));
    assert.ok(Bun.which("git", { PATH: bin }));
    assert.equal(Bun.which("bun", { PATH: bin }), null);
    writeFileSync(join(root, ".gitignore"), ".semctx/\n.git-only/\n");
    writeFileSync(document, source);
    runGit("add", "--force", ".gitignore", "old.mdx");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "docs");
    const init = launch(process.execPath, [originalCli, "init", "--json"]);
    assert.equal(init.exitCode, 0, init.stderr.toString());
    writeFileSync(join(root, ".gitignore"), ".semctx/\n.git-only/\n");
    runGit("add", "--force", ".gitignore");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "init");
    rmSync(database);
    writeFileSync(document, source + "\nTracked edit\n");
    assert.equal(native(...recordArgs).exitCode, 2);
    assert.equal(readFileSync(document, "utf8"), source + "\nTracked edit\n");
    assert.equal(existsSync(state), false);
    assert.equal(existsSync(database), false);
    writeFileSync(document, source);
    runGit("update-index", "--refresh");
    if (!windows) {
      assertUntrackedRecordRefusals();
      const link = join(root, "untracked-link.md");
      symlinkSync(join(root, "missing-link-target"), link);
      assertOutsideNativeScope(...recordArgs);
      rmSync(link);

      const ambiguous = join(root, "untracked\\literal.md");
      writeFileSync(ambiguous, "Literal backslash on an ordinary Unix file\n");
      const reference = launch(process.execPath, [originalCli, ...recordArgs]);
      assert.equal(reference.exitCode, 1, reference.stderr.toString());
      assert.equal(reference.stdout.toString(), "");
      assert.match(reference.stderr.toString(), /ENOENT:[^\n]+lstat[^\n]+untracked\/literal\.md/u);
      assertOutsideNativeScope(...recordArgs);
      rmSync(ambiguous);

      const textInput = join(root, "untracked-text.txt");
      writeFileSync(textInput, "Outside the JSON refusal preview\n");
      assertOutsideNativeScope("index", "--record");
      rmSync(textInput);
    }
    const recorded = native(...recordArgs);
    assert.equal(recorded.exitCode, 0, recorded.stderr.toString());
    const payload = JSON.parse(recorded.stdout.toString());
    assert.equal(payload.claimKinds.deprecation, 1);
    const nativeState = readFileSync(state);
    const nativeDb = readFileSync(database);
    const nativeIndex = readIndex(database);
    assert.equal(nativeIndex.metadata.length, 10);
    for (const suffix of ["-wal", "-shm", "-journal"]) assert.equal(existsSync(database + suffix), false);
    const nativeReads = reads.map(args => native(...args));
    assert.deepEqual(nativeReads.map(result => result.exitCode), [0, 2, 0]);
    assert.deepEqual(readFileSync(state), nativeState);
    assert.deepEqual(readFileSync(database), nativeDb);
    if (!windows) assertUntrackedRecordRefusals();
    else assertOutsideNativeScope(...recordArgs);
    const invalid = '{"version":3}';
    writeFileSync(state, invalid);
    assert.equal(native(...recordArgs).exitCode, 2);
    for (const args of reads) {
      const result = native(...args);
      assert.equal(result.exitCode, 2);
      assert.equal(result.stdout.toString(), "");
    }
    assert.equal(readFileSync(state, "utf8"), invalid);
    assert.deepEqual(readFileSync(database), nativeDb);
    rmSync(state);
    rmSync(database);
    if (!windows) {
      const originalConfig = readFileSync(config);
      const policy = JSON.parse(originalConfig.toString());
      const blockingRule = policy.blockingRules[0];
      blockingRule.severity = blockingRule.severity === "block" ? "warn" : "block";
      const changed = JSON.stringify(policy);
      const marker = join(bin, "late");
      const shim = join(bin, "git");
      rmSync(shim);
      writeFileSync(shim, [
        "#!/bin/sh",
        'if [ -f .semctx/semctx.db ] && [ ! -f "$SEMC_MARKER" ]; then',
        '  printf "%s" "$SEMC_POLICY" > .semctx/config.json',
        '  printf "%s" ran > "$SEMC_MARKER"',
        "fi",
        'exec "$SEMC_GIT" "$@"',
        "",
      ].join("\n"), { mode: 0o755 });
      const raced = launch(binary, recordArgs, { PATH: bin, SEMC_MARKER: marker, SEMC_POLICY: changed, SEMC_GIT: git });
      assert.equal(raced.exitCode, 1, raced.stderr.toString());
      assert.equal(readFileSync(marker, "utf8"), "ran");
      assert.equal(readFileSync(config, "utf8"), changed);
      assert.deepEqual(JSON.parse(raced.stdout.toString()), {
        indexRebuilt: true, evidenceRecorded: false, cause: "the rebuilt index inputs changed during recovery",
      });
      assert.equal(existsSync(database), true);
      assert.equal(existsSync(state), false);
      rmSync(shim);
      symlinkSync(git, shim);
      writeFileSync(config, originalConfig);
      rmSync(database);
    }
    const clock = fileURLToPath(new URL("../../rust-extract/sealed-reader/tests/clock.mjs", import.meta.url));
    const reference = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
      SEMCTX_FIXTURE_CAPTURED_AT: payload.freshnessSeal.indexedAt,
    });
    assert.equal(reference.exitCode, 0, reference.stderr.toString());
    assert.deepEqual(JSON.parse(reference.stdout.toString()), payload);
    assert.deepEqual(readIndex(database), nativeIndex);
    assert.deepEqual(readFileSync(state), nativeState);
    for (const [index, args] of reads.entries()) {
      const referenceRead = launch(process.execPath, [originalCli, ...args]);
      assert.equal(referenceRead.exitCode, nativeReads[index]?.exitCode);
      assert.deepEqual(referenceRead.stdout, nativeReads[index]?.stdout);
      assert.deepEqual(referenceRead.stderr, nativeReads[index]?.stderr);
    }
    console.log("Deprecated MDX record and read match Bun");

    if (!windows) {
      const task = launch(process.execPath, [originalCli, "task", "create", "--text", "Review the old guide", "--json"]);
      assert.equal(task.exitCode, 0, task.stderr.toString());
      const { id } = JSON.parse(task.stdout.toString());
      const pack = launch(process.execPath, [originalCli, "context", "prepare", id, "--json"]);
      assert.equal(pack.exitCode, 0, pack.stderr.toString());
      const before = fixtureFiles(root);
      const incumbentDb = readFileSync(database);
      const incumbentState = readFileSync(state);
      const incumbentRows = readIndex(database);
      assert.equal(incumbentRows.taskFrames.length, 1);
      assert.equal(incumbentRows.contextPacks.length, 1);

      const repeated = native(...recordArgs);
      assert.equal(repeated.exitCode, 0, repeated.stderr.toString());
      const repeatedPayload = JSON.parse(repeated.stdout.toString());
      assert.equal(repeatedPayload.verification.report.verdict, "PASS");
      const repeatedIndex = readIndex(database);
      const repeatedState = readFileSync(state);
      assert.notDeepEqual(repeatedState, incumbentState);
      assert.deepEqual(repeatedIndex.taskFrames, incumbentRows.taskFrames);
      assert.deepEqual(repeatedIndex.contextPacks, incumbentRows.contextPacks);
      const repeatedReads = reads.map(args => native(...args));
      assert.deepEqual(repeatedReads.map(result => result.exitCode), [0, 2, 0]);
      writeFileSync(database, incumbentDb);
      writeFileSync(state, incumbentState);
      assert.deepEqual(fixtureFiles(root), before);

      const repeatedReference = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
        SEMCTX_FIXTURE_CAPTURED_AT: repeatedPayload.freshnessSeal.indexedAt,
      });
      assert.equal(repeatedReference.exitCode, 0, repeatedReference.stderr.toString());
      assert.deepEqual(JSON.parse(repeatedReference.stdout.toString()), repeatedPayload);
      assert.deepEqual(readIndex(database), repeatedIndex);
      assert.deepEqual(readFileSync(state), repeatedState);
      for (const [index, args] of reads.entries()) {
        const referenceRead = launch(process.execPath, [originalCli, ...args]);
        assert.equal(referenceRead.exitCode, repeatedReads[index]?.exitCode);
        assert.deepEqual(referenceRead.stdout, repeatedReads[index]?.stdout);
        assert.deepEqual(referenceRead.stderr, repeatedReads[index]?.stderr);
      }

      const alterCounter = "UPDATE meta SET value='999' WHERE key='node_count'";
      const tampered = new Database(database);
      try { tampered.run(alterCounter); } finally { tampered.close(); }
      assertOutsideNativeScope(...recordArgs);
      writeFileSync(database, incumbentDb);
      const incumbent = JSON.parse(incumbentState.toString());
      writeFileSync(state, JSON.stringify({ ...incumbent, recordedAt: "2000-01-01T00:00:00.000Z" }));
      assertOutsideNativeScope(...recordArgs);
      writeFileSync(state, incumbentState);
      assert.deepEqual(fixtureFiles(root), before);

      const shim = join(bin, "git");
      const marker = join(bin, "repeat-race");
      const gitWithRace = (phase: "precommit" | "staged", command: string) => {
        rmSync(shim);
        const trigger = phase === "precommit"
          ? 'test -f .semctx/semctx.db-journal'
          : 'for file in .semctx/.verification-state-*; do test -f "$file" && staged=yes; done; test "${staged:-}" = yes';
        writeFileSync(shim, [
          "#!/bin/sh",
          'if [ ! -f "$SEMC_MARKER" ] && (' + trigger + '); then',
          command, '  printf "%s" ran > "$SEMC_MARKER"',
          "fi",
          'exec "$SEMC_GIT" "$@"',
          "",
        ].join("\n"), { mode: 0o755 });
        const result = launch(binary, recordArgs, { SEMC_MARKER: marker, SEMC_GIT: git, SEMC_BUN: process.execPath });
        assert.equal(readFileSync(marker, "utf8"), "ran");
        assert.deepEqual(readFileSync(state), incumbentState);
        rmSync(marker);
        rmSync(shim);
        symlinkSync(git, shim);
        assert(!readdirSync(join(root, ".semctx")).some(name => name.startsWith(".verification-state-")));
        return result;
      };
      const rollback = gitWithRace("precommit", 'printf "\nLate tracked change\n" >> old.mdx');
      assert.equal(rollback.exitCode, 2, rollback.stderr.toString());
      assert.deepEqual(readFileSync(database), incumbentDb);
      writeFileSync(document, source);
      runGit("update-index", "--refresh");

      const currentHead = launch(git, ["rev-parse", "HEAD"]);
      assert.equal(currentHead.exitCode, 0, currentHead.stderr.toString());
      const head = currentHead.stdout.toString().trim();
      const sameTree = launch(git, ["rev-parse", "HEAD^{tree}"]);
      assert.equal(sameTree.exitCode, 0, sameTree.stderr.toString());
      const next = launch(git, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit-tree", sameTree.stdout.toString().trim(), "-p", head, "-m", "Unchanged tracked tree"]);
      assert.equal(next.exitCode, 0, next.stderr.toString());
      const nextHead = next.stdout.toString().trim();
      assert.match(nextHead, /^[0-9a-f]{40,64}$/u);
      const changedHead = gitWithRace("staged", '"$SEMC_GIT" update-ref HEAD ' + nextHead);
      assert.equal(changedHead.exitCode, 1, changedHead.stderr.toString());
      assert.deepEqual(JSON.parse(changedHead.stdout.toString()), {
        indexRebuilt: true, evidenceRecorded: false, cause: "Markdown inputs changed before replacement",
      });
      assert.equal(launch(git, ["rev-parse", "HEAD"]).stdout.toString().trim(), nextHead);
      runGit("update-ref", "HEAD", head);
      writeFileSync(database, incumbentDb);

      const activeWal = gitWithRace("precommit", 'printf "%s" "late WAL marker" > .semctx/semctx.db-wal');
      assert.equal(activeWal.exitCode, 2, activeWal.stderr.toString());
      assert.deepEqual(readFileSync(database), incumbentDb);
      assert.equal(readFileSync(database + "-wal", "utf8"), "late WAL marker");
      rmSync(database + "-wal");

      const activeShm = gitWithRace("staged", 'printf "%s" "late shared-memory marker" > .semctx/semctx.db-shm');
      assert.equal(activeShm.exitCode, 1, activeShm.stderr.toString());
      assert.deepEqual(JSON.parse(activeShm.stdout.toString()), {
        indexRebuilt: true, evidenceRecorded: false, cause: "Markdown database sidecar semctx.db-shm is present",
      });
      assert.equal(readFileSync(database + "-shm", "utf8"), "late shared-memory marker");
      rmSync(database + "-shm");
      assert.deepEqual(readIndex(database).taskFrames, incumbentRows.taskFrames);
      assert.deepEqual(readIndex(database).contextPacks, incumbentRows.contextPacks);
      writeFileSync(database, incumbentDb);

      const mutateSqlite = 'import { Database } from "bun:sqlite"; const db = new Database(".semctx/semctx.db"); db.run(process.argv[1]); db.close();';
      const raced = gitWithRace("staged", '"$SEMC_BUN" -e ' + JSON.stringify(mutateSqlite) + " " + JSON.stringify(alterCounter));
      assert.equal(raced.exitCode, 1, raced.stderr.toString());
      assert.deepEqual(JSON.parse(raced.stdout.toString()), {
        indexRebuilt: true, evidenceRecorded: false,
        cause: "the analyzed Markdown index metadata changed before verification state publication",
      });
      assert(readIndex(database).metadata.some(item => {
        assert(item && typeof item === "object");
        return "key" in item && item.key === "node_count" && "value" in item && item.value === "999";
      }));
      console.log("Deprecated MDX repeat preserves task and context rows, rejects incumbent tampering, and fences late Git, source, SQLite sidecars and index drift");
    }

    rmSync(state);
    rmSync(database);
    rmSync(document);
    const annotated = "decision.md";
    const annotatedSource = "---\ntype: adr\ndecision: Keep the ledger authorized\n---\n# Decision\n";
    writeFileSync(join(root, annotated), annotatedSource);
    writeFileSync(join(root, "cash-decision.md"),
      "---\ntype: adr\n---\n# Keep cash receipts immutable\n");
    runGit("add", "--all");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "commit", "-qm", "Replace the deprecated guide with an authored decision");
    if (windows) {
      const refused = native(...recordArgs);
      assert.equal(refused.exitCode, 2, refused.stderr.toString());
      assert.equal(refused.stdout.toString(), "");
      assert.equal(existsSync(state), false);
      assert.equal(existsSync(database), false);
    } else {
      const shim = join(bin, "git");
      const marker = join(bin, "mutated-two-decisions-stage");
      const mutate = [
        'import { Database } from "bun:sqlite";',
        'import { statSync, writeFileSync } from "node:fs";',
        'const [file, marker] = process.argv.slice(1);',
        'const before = statSync(file, { bigint: true });',
        'const db = new Database(file);',
        `const count = db.run("UPDATE claims SET statement = 'forged'").changes;`,
        'db.close();',
        'const after = statSync(file, { bigint: true });',
        'if (count !== 2 || before.dev !== after.dev || before.ino !== after.ino) process.exit(91);',
        'writeFileSync(marker, "same inode, two claims mutated");',
      ].join("\n");
      rmSync(shim);
      writeFileSync(shim, [
        "#!/bin/sh",
        'for staged in .semctx/.python-index-*/semctx.db; do',
        '  if [ -f "$staged" ] && [ ! -f "$SEMC_MARKER" ]; then',
        '    "$SEMC_BUN" --eval "$SEMC_MUTATE" "$staged" "$SEMC_MARKER" || exit 92',
        "  fi",
        "done",
        'exec "$SEMC_GIT" "$@"',
        "",
      ].join("\n"), { mode: 0o755 });
      const mutated = launch(binary, recordArgs, {
        SEMC_MARKER: marker, SEMC_BUN: process.execPath, SEMC_MUTATE: mutate, SEMC_GIT: git,
      });
      rmSync(shim);
      symlinkSync(git, shim);
      assert.equal(readFileSync(marker, "utf8"), "same inode, two claims mutated");
      rmSync(marker);
      assert.equal(mutated.exitCode, 2, mutated.stdout.toString() + mutated.stderr.toString());
      assert.equal(mutated.stdout.toString(), "");
      assert.equal(existsSync(database), false);
      assert.equal(existsSync(state), false);
      assert.equal(readdirSync(dirname(database)).some(name => name.startsWith(".python-index-")), false);
      const firstDecision = native(...recordArgs);
      assert.equal(firstDecision.exitCode, 0, firstDecision.stderr.toString());
      const firstPayload = JSON.parse(firstDecision.stdout.toString());
      assert.equal(firstPayload.claimKinds.decision, 2);
      assert.equal(firstPayload.verification.recorded, true);
      assert.equal(firstPayload.verification.report.verdict, "PASS");
      const firstIndex = readIndex(database);
      const firstState = readFileSync(state);
      rmSync(database);
      rmSync(state);
      const referenceFirst = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
        SEMCTX_FIXTURE_CAPTURED_AT: firstPayload.freshnessSeal.indexedAt,
      });
      assert.equal(referenceFirst.exitCode, 0, referenceFirst.stderr.toString());
      assert.deepEqual(JSON.parse(referenceFirst.stdout.toString()), firstPayload);
      assert.deepEqual(readIndex(database), firstIndex);
      assert.deepEqual(readFileSync(state), firstState);
      rmSync(database);
      rmSync(state);
    }
    assert.equal(readFileSync(join(root, annotated), "utf8"), annotatedSource);
    const indexed = native("index", "--json");
    assert.equal(indexed.exitCode, 0, indexed.stderr.toString());
    const annotatedPayload = JSON.parse(indexed.stdout.toString());
    assert.equal(annotatedPayload.claimKinds.decision, 2);
    const annotatedIndex = readIndex(database);
    const plainStatus = native("status", "--json");
    assert.equal(plainStatus.exitCode, 0, plainStatus.stderr.toString());
    const priorIndex = readFileSync(database);
    if (windows) {
      assert.equal(native(...recordArgs).exitCode, 2);
      assert.deepEqual(readFileSync(database), priorIndex);
      assert.equal(existsSync(state), false);
    } else {
      {
        using incumbent = new Database(database);
        incumbent.run("UPDATE claims SET statement = 'forged'");
      }
      const forged = readFileSync(database);
      const refusedPrior = native(...recordArgs);
      assert.equal(refusedPrior.exitCode, 2, refusedPrior.stderr.toString());
      assert.equal(refusedPrior.stdout.toString(), "");
      assert.match(refusedPrior.stderr.toString(),
        /^semctx: existing Markdown index refused: prior Markdown generation does not match the repository:/u);
      assert.deepEqual(readFileSync(database), forged);
      assert.equal(existsSync(state), false);
      writeFileSync(database, priorIndex);

      const task = launch(process.execPath, [originalCli, "task", "create", "--text", "Review both decisions", "--json"]);
      assert.equal(task.exitCode, 0, task.stderr.toString());
      const pack = launch(process.execPath, [originalCli, "context", "prepare", JSON.parse(task.stdout.toString()).id, "--json"]);
      assert.equal(pack.exitCode, 0, pack.stderr.toString());
      const ownedIndex = readFileSync(database);
      const ownedRows = readIndex(database);
      assert.equal(ownedRows.taskFrames.length, 1);
      assert.equal(ownedRows.contextPacks.length, 1);

      function substituteWhilePublishing(stage: string, target: string) {
        const original = readFileSync(config);
        const shim = join(bin, "git");
        const marker = join(bin, "markdown-incumbent-publication");
        const temporary = join(bin, "markdown-incumbent-replacement");
        rmSync(shim);
        writeFileSync(shim, [
          "#!/bin/sh",
          'for candidate in .semctx/$SEMC_STAGE; do',
          '  if [ -f "$candidate" ] && [ ! -f "$SEMC_MARKER" ]; then',
          '    /bin/cp "$SEMC_TARGET" "$SEMC_TEMPORARY" || exit 91',
          '    /bin/mv "$SEMC_TEMPORARY" "$SEMC_TARGET" || exit 92',
          '    printf "%s" "$candidate" > "$SEMC_MARKER"',
          "  fi",
          "done",
          'exec "$SEMC_GIT" "$@"',
          "",
        ].join("\n"), { mode: 0o755 });
        const result = launch(binary, recordArgs, {
          SEMC_MARKER: marker, SEMC_TEMPORARY: temporary, SEMC_STAGE: stage,
          SEMC_TARGET: target, SEMC_GIT: git,
        });
        rmSync(shim);
        symlinkSync(git, shim);
        assert(readFileSync(marker, "utf8").startsWith(".semctx/"));
        rmSync(marker);
        assert.deepEqual(readFileSync(config), original);
        assert.equal(existsSync(state), false);
        return result;
      }

      const refusedCommit = substituteWhilePublishing("semctx.db-journal", config);
      assert.equal(refusedCommit.exitCode, 2, refusedCommit.stdout.toString() + refusedCommit.stderr.toString());
      assert.equal(refusedCommit.stdout.toString(), "");
      assert.equal(refusedCommit.stderr.toString(),
        "semctx: existing Markdown index refused: retained Markdown inputs changed before publication\n");
      assert.equal(existsSync(database + "-journal"), false);
      assert.deepEqual(readFileSync(database), ownedIndex);
      const refusedEvidence = substituteWhilePublishing(".verification-state-*", database);
      assert.equal(refusedEvidence.exitCode, 1, refusedEvidence.stdout.toString() + refusedEvidence.stderr.toString());
      assert.deepEqual(JSON.parse(refusedEvidence.stdout.toString()), {
        indexRebuilt: true, evidenceRecorded: false, cause: "Markdown SQLite changed before verification state publication",
      });
      const partial = readIndex(database);
      assert.notDeepEqual(partial.metadata, ownedRows.metadata);
      assert.deepEqual(partial.taskFrames, ownedRows.taskFrames);
      assert.deepEqual(partial.contextPacks, ownedRows.contextPacks);
      writeFileSync(database, ownedIndex);

      const originalIdentity = statSync(database, { bigint: true });
      const firstEvidence = native(...recordArgs);
      assert.equal(firstEvidence.exitCode, 0, firstEvidence.stdout.toString() + firstEvidence.stderr.toString());
      const currentIdentity = statSync(database, { bigint: true });
      assert.equal(currentIdentity.ino, originalIdentity.ino);
      assert.equal(currentIdentity.dev, originalIdentity.dev);
      const firstPayload = JSON.parse(firstEvidence.stdout.toString());
      const recordedRows = readIndex(database);
      const recordedState = readFileSync(state);
      assert.equal(firstPayload.verification.report.verdict, "PASS");
      assert.deepEqual(recordedRows.taskFrames, ownedRows.taskFrames);
      assert.deepEqual(recordedRows.contextPacks, ownedRows.contextPacks);
      rmSync(state);
      writeFileSync(database, ownedIndex);
      const bunEvidence = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
        SEMCTX_FIXTURE_CAPTURED_AT: firstPayload.freshnessSeal.indexedAt,
      });
      assert.equal(bunEvidence.exitCode, 0, bunEvidence.stderr.toString());
      assert.deepEqual(JSON.parse(bunEvidence.stdout.toString()), firstPayload);
      assert.deepEqual(readIndex(database), recordedRows);
      assert.deepEqual(readFileSync(state), recordedState);
      rmSync(state);
    }
    rmSync(database);
    const referenceAnnotated = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
      SEMCTX_FIXTURE_CAPTURED_AT: annotatedPayload.freshnessSeal.indexedAt,
    });
    assert.equal(referenceAnnotated.exitCode, 0, referenceAnnotated.stderr.toString());
    const { verification, ...referencePlain } = JSON.parse(referenceAnnotated.stdout.toString());
    assert.deepEqual(annotatedPayload, referencePlain);
    assert.equal(verification.recorded, true);
    assert.equal(verification.report.verdict, "PASS");
    assert.deepEqual(readIndex(database), annotatedIndex);
    assert.equal(JSON.parse(readFileSync(state, "utf8")).version, 3);
    rmSync(state);
    const referenceStatus = launch(process.execPath, [originalCli, "status", "--json"]);
    assert.equal(referenceStatus.exitCode, plainStatus.exitCode, referenceStatus.stderr.toString());
    assert.deepEqual(referenceStatus.stdout, plainStatus.stdout);
    assert.deepEqual(referenceStatus.stderr, plainStatus.stderr);
    console.log("Annotated Markdown indexing and Unix first evidence over an authenticated existing generation match Bun.");

    if (!windows) {
      const historical = readFileSync(database);
      writeFileSync(join(root, annotated), annotatedSource + "\nNew committed source revision.\n");
      runGit("add", "--force", annotated);
      runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit", "-qm", "Advance the authored decision checkout");
      const refusedHistorical = native(...recordArgs);
      assert.equal(refusedHistorical.exitCode, 2, refusedHistorical.stderr.toString());
      assert.equal(refusedHistorical.stdout.toString(), "");
      assert.match(refusedHistorical.stderr.toString(),
        /^semctx: existing Markdown index refused: prior Markdown generation does not match the repository:/u);
      assert.deepEqual(readFileSync(database), historical);
      assert.equal(existsSync(state), false);
      rmSync(database);
      const duplicate = "cash_decision.md";
      renameSync(join(root, annotated), join(root, duplicate));
      runGit("add", "--all", "--force", annotated, duplicate);
      runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit", "-qm", "Duplicate authored decision identity");
      const duplicateNative = native(...recordArgs);
      const duplicateReference = launch(process.execPath, [originalCli, ...recordArgs]);
      assert.equal(duplicateNative.exitCode, 1, duplicateNative.stderr.toString());
      assert.equal(duplicateReference.exitCode, 1, duplicateReference.stderr.toString());
      assert.equal(duplicateNative.stdout.toString(), "");
      assert.deepEqual(duplicateNative.stdout, duplicateReference.stdout);
      assert.match(duplicateNative.stderr.toString(), /FACT_ID_CONFLICT.*dec:cash-decision-md/u);
      assert.deepEqual(duplicateNative.stderr, duplicateReference.stderr);
      assert.equal(existsSync(database), false);
      assert.equal(existsSync(state), false);
      rmSync(join(root, duplicate));
      rmSync(join(root, "cash-decision.md"));
      const contradiction = join(root, "source.md");
      const target = join(root, "target.md");
      const contradictionSource = "---\ncontradicts: [target.md]\n---\n# Source position\n";
      writeFileSync(contradiction, contradictionSource);
      writeFileSync(target, "# Target position\n");
      const policy = JSON.parse(readFileSync(config, "utf8"));
      const strictRule = policy.blockingRules.find((rule: { when: string }) => rule.when === "contradiction_unresolved");
      assert(strictRule);
      strictRule.severity = "block";
      strictRule.tier = "strict";
      writeFileSync(config, JSON.stringify(policy));
      runGit("add", "--all");
      runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit", "-qm", "Track a single resolved Markdown contradiction");

      writeFileSync(contradiction, contradictionSource.replace("---\n", "---  \n"));
      assertOutsideNativeScope(...recordArgs);
      writeFileSync(contradiction, contradictionSource);
      runGit("update-index", "--refresh");

      const clean = fixtureFiles(root);
      const contradictionRecord = native(...recordArgs);
      assert.equal(contradictionRecord.exitCode, 0, contradictionRecord.stderr.toString());
      const contradictionPayload = JSON.parse(contradictionRecord.stdout.toString());
      assert.equal(contradictionPayload.claimKinds.assumption, 1);
      assert.equal(contradictionPayload.verification.report.verdict, "PASS");
      assert.deepEqual(contradictionPayload.verification.report.changedFiles, []);
      const contradictionIndex = readIndex(database);
      assert.equal(contradictionIndex.metadata.length, 10);
      assert.equal(contradictionIndex.edges.length, 3);
      assert.equal(contradictionIndex.claims.length, 1);
      const contradictionState = readFileSync(state);
      const nativeContradictionReads = reads.map(args => native(...args));
      assert.deepEqual(nativeContradictionReads.map(result => result.exitCode), [0, 2, 0]);
      const contradictionDb = readFileSync(database);
      rmSync(database);
      rmSync(state);
      assert.deepEqual(fixtureFiles(root), clean);

      const oracleRecord = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
        SEMCTX_FIXTURE_CAPTURED_AT: contradictionPayload.freshnessSeal.indexedAt,
      });
      assert.equal(oracleRecord.exitCode, 0, oracleRecord.stderr.toString());
      assert.deepEqual(JSON.parse(oracleRecord.stdout.toString()), contradictionPayload);
      assert.deepEqual(readIndex(database), contradictionIndex);
      assert.deepEqual(readFileSync(state), contradictionState);
      for (const [index, args] of reads.entries()) {
        const oracleRead = launch(process.execPath, [originalCli, ...args]);
        assert.equal(oracleRead.exitCode, nativeContradictionReads[index]?.exitCode);
        assert.deepEqual(oracleRead.stdout, nativeContradictionReads[index]?.stdout);
        assert.deepEqual(oracleRead.stderr, nativeContradictionReads[index]?.stderr);
      }

      writeFileSync(database, contradictionDb);
      const task = launch(process.execPath, [originalCli, "task", "create", "--text", "Compare the opposing positions", "--json"]);
      assert.equal(task.exitCode, 0, task.stderr.toString());
      const { id } = JSON.parse(task.stdout.toString());
      const pack = launch(process.execPath, [originalCli, "context", "prepare", id, "--json"]);
      assert.equal(pack.exitCode, 0, pack.stderr.toString());
      const incumbent = readFileSync(database);
      const incumbentRows = readIndex(database);
      assert.equal(incumbentRows.taskFrames.length, 1);
      assert.equal(incumbentRows.contextPacks.length, 1);

      const beforeRepeat = fixtureFiles(root);
      const repeated = native(...recordArgs);
      assert.equal(repeated.exitCode, 0, repeated.stderr.toString());
      const repeatPayload = JSON.parse(repeated.stdout.toString());
      const repeatState = readFileSync(state);
      const repeatIndex = readIndex(database);
      assert.equal(repeatPayload.verification.report.verdict, "PASS");
      assert.deepEqual(repeatIndex.taskFrames, incumbentRows.taskFrames);
      assert.deepEqual(repeatIndex.contextPacks, incumbentRows.contextPacks);
      assert.notDeepEqual(repeatState, contradictionState);

      const repeatReads = reads.map(args => native(...args));
      assert.deepEqual(repeatReads.map(result => result.exitCode), [0, 2, 0]);
      writeFileSync(database, incumbent);
      writeFileSync(state, contradictionState);
      assert.deepEqual(fixtureFiles(root), beforeRepeat);
      const oracleRepeat = launch(process.execPath, ["--preload", clock, originalCli, ...recordArgs], {
        SEMCTX_FIXTURE_CAPTURED_AT: repeatPayload.freshnessSeal.indexedAt,
      });
      assert.equal(oracleRepeat.exitCode, 0, oracleRepeat.stderr.toString());
      assert.deepEqual(JSON.parse(oracleRepeat.stdout.toString()), repeatPayload);
      assert.deepEqual(readIndex(database), repeatIndex);
      assert.deepEqual(readFileSync(state), repeatState);

      for (const [index, args] of reads.entries()) {
        const oracleRead = launch(process.execPath, [originalCli, ...args]);
        assert.equal(oracleRead.exitCode, repeatReads[index]?.exitCode);
        assert.deepEqual(oracleRead.stdout, repeatReads[index]?.stdout);
        assert.deepEqual(oracleRead.stderr, repeatReads[index]?.stderr);
      }

      const repeatedDatabase = readFileSync(database);
      const tampered = new Database(database);
      try { tampered.run("UPDATE meta SET value='999' WHERE key='node_count'"); } finally { tampered.close(); }
      assertOutsideNativeScope(...recordArgs);
      writeFileSync(database, repeatedDatabase);
      const recordedBaseline = JSON.parse(repeatState.toString());
      writeFileSync(state, JSON.stringify({ ...recordedBaseline, recordedAt: "2000-01-01T00:00:00.000Z" }));
      assertOutsideNativeScope(...recordArgs);
      writeFileSync(state, repeatState);

      writeFileSync(contradiction, contradictionSource.replace("---\n", "---  \n"));
      assertOutsideNativeScope(...recordArgs);
      const dirtyProof = launch(process.execPath, [originalCli, "verify", "diff", "--record", "--json"]);
      assert.equal(dirtyProof.exitCode, 3, dirtyProof.stderr.toString());
      const dirtyReport = JSON.parse(dirtyProof.stdout.toString());
      assert.equal(dirtyReport.verdict, "BLOCK");
      assert.equal(dirtyReport.contradictions.length, 1);
      assert.equal(JSON.parse(readFileSync(state, "utf8")).verdict, "BLOCK");
      rmSync(database);
      rmSync(state);

      writeFileSync(contradiction, contradictionSource.replace("target.md]", "target.md#unknown]"));
      runGit("add", "--", "source.md");
      runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit", "-qm", "Leave the authored target unresolved");
      assertOutsideNativeScope(...recordArgs);
      writeFileSync(contradiction, contradictionSource);
      runGit("add", "--", "source.md");
      runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit", "-qm", "Restore the resolved target");

      const shim = join(bin, "git");
      const marker = join(bin, "contradiction-race");
      const stagedRace = (mutation: string) => {
        rmSync(shim);
        writeFileSync(shim, [
          "#!/bin/sh",
          'if [ ! -f "$SEMC_MARKER" ]; then',
          '  for file in .semctx/.verification-state-*; do',
          '    if [ -f "$file" ]; then',
          mutation,
          '      printf "%s" ran > "$SEMC_MARKER"',
          '    fi',
          '  done',
          'fi',
          'exec "$SEMC_GIT" "$@"',
          "",
        ].join("\n"), { mode: 0o755 });
        const raced = launch(binary, recordArgs, { SEMC_MARKER: marker, SEMC_GIT: git, SEMC_BUN: process.execPath });
        assert.equal(readFileSync(marker, "utf8"), "ran");
        assert.equal(raced.exitCode, 1, raced.stderr.toString());
        assert.equal(existsSync(state), false);
        assert.equal(existsSync(database), true);
        assert(!readdirSync(join(root, ".semctx")).some(name => name.startsWith(".verification-state-")));
        rmSync(marker);
        return JSON.parse(raced.stdout.toString());
      };
      const sidecar = stagedRace('printf "%s" "late SHM" > .semctx/semctx.db-shm');
      assert.deepEqual(sidecar, {
        indexRebuilt: true, evidenceRecorded: false, cause: "Markdown database sidecar semctx.db-shm is present",
      });
      assert.equal(readFileSync(database + "-shm", "utf8"), "late SHM");
      rmSync(database + "-shm");
      rmSync(database);

      const alterMeta = 'import { Database } from "bun:sqlite"; const db = new Database(".semctx/semctx.db"); db.run(process.argv[1]); db.close();';
      const metadata = stagedRace('"$SEMC_BUN" -e ' + JSON.stringify(alterMeta) + " " +
        JSON.stringify("UPDATE meta SET value='999' WHERE key='node_count'"));
      assert.deepEqual(metadata, {
        indexRebuilt: true, evidenceRecorded: false,
        cause: "the analyzed Markdown index metadata changed before verification state publication",
      });
      console.log("Resolved Markdown contradiction matches Bun first and repeat records; dirty, unresolved, staged-sidecar and staged-metadata cases remain fenced");
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
