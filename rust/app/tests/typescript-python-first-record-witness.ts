import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import defaults from "../../../packages/core/src/config-defaults-v1.json";
import { observeCpuTime } from "../../../scripts/benchmark-multicore-index/resource-usage.ts";

const [nativePath, upstreamPath, ...extra] = process.argv.slice(2);
assert(nativePath && upstreamPath && extra.length === 0);
assert.equal(Bun.version, "1.4.3");
const native = resolve(nativePath);
const upstream = resolve(upstreamPath);
const base = resolve(import.meta.dir, "../../..");
const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-python-record-")));
const repository = join(temporary, "sort-array-objects");
const workspace = join(repository, ".semctx");
const configuration = join(workspace, "config.json");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const args = ["index", "--record", "--json"];
const gitOnly = join(temporary, "bin");
const originGit = Bun.which("git");
assert(originGit);
const git = realpathSync.native(originGit);
const gitEntry = join(gitOnly, "git");
mkdirSync(gitOnly);
symlinkSync(git, gitEntry);
assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
assert.equal(Bun.which("node", { PATH: gitOnly }), null);
const stamp = "2024-06-02T10:00:00.000Z";
const env = { PATH: gitOnly, NO_COLOR: "1", LC_ALL: "C", GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1",
  GIT_OPTIONAL_LOCKS: "0", GIT_AUTHOR_DATE: stamp, GIT_COMMITTER_DATE: stamp, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" };

function run(
  argv: string[],
  cwd = repository,
  extra = {},
  phase?: "native-first-record" | "bun-first-status" | "native-first-status",
) {
  const started = phase && process.platform === "darwin" && process.arch === "x64" ? performance.now() : undefined;
  const result = Bun.spawnSync(argv, { cwd, env: { ...env, ...extra }, stdout: "pipe", stderr: "pipe", timeout: 60_000 });
  if (started !== undefined) {
    const wallMs = performance.now() - started;
    console.error(JSON.stringify({
      kind: "mixed-typescript-python-invocation-timing",
      phase,
      wallMs,
      cpuTime: observeCpuTime(result.resourceUsage),
      exitCode: result.exitCode,
    }));
  }
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function gitOutput(...args: string[]) {
  const result = run([git, "-c", "maintenance.auto=false", ...args]);
  assert.equal(result.code, 0, result.err);
  return result.out.trim();
}

function inventory(includeWorkspace = false) {
  return readdirSync(repository, { recursive: true }).map(String).sort()
    .filter(path => includeWorkspace || (path !== ".semctx" && !path.startsWith(".semctx/")))
    .map(path => {
      const file = join(repository, path);
      const stat = lstatSync(file, { bigint: true });
      return [path, stat.mode, stat.ino, stat.mtimeNs, stat.ctimeNs, stat.isFile() ? readFileSync(file).toString("base64") : null];
    });
}

function snapshot() {
  using db = new Database(database, { readonly: true });
  assert.equal(db.query<{ integrity_check: string }, []>("PRAGMA integrity_check").get()?.integrity_check, "ok");
  assert.equal(db.query<{ journal_mode: string }, []>("PRAGMA journal_mode").get()?.journal_mode, "delete");
  return Object.fromEntries(["sqlite_schema", "meta", "nodes", "edges", "evidence", "claims", "task_frames", "context_packs"]
    .map(table => [table, db.query("SELECT * FROM " + table + " ORDER BY 1, 2").all()]));
}

const shellQuote = (value: string) => "'" + value.replaceAll("'", "'\\''") + "'";

function withGitActor(command: string[], script: (marker: string) => string) {
  const marker = join(temporary, "actor-observed");
  rmSync(gitEntry);
  writeFileSync(gitEntry, `#!/bin/sh
${script(shellQuote(marker))}
exec ${shellQuote(git)} "$@"
`, { mode: 0o755 });
  const result = run([native, ...command]);
  rmSync(gitEntry);
  symlinkSync(git, gitEntry);
  assert.equal(readFileSync(marker, "utf8"), "mutated");
  rmSync(marker);
  return result;
}

function withStageActor(stage: string, operation: string) {
  return withGitActor(args, marker => `
for stage in ${stage}; do
  if test -f "$stage" && ! test -f ${marker}; then
    ${operation} || exit 78
    printf %s mutated > ${marker}
  fi
done`);
}

try {
  assert.equal(run([git, "clone", "-q", "--template=", "--no-local", "--no-tags",
    "--no-checkout", "--", upstream, repository], temporary).code, 0);
  gitOutput("checkout", "-q", "--detach", "03eb2100fc59b8f6e57c7e8f205a19a0634a3708");
  assert.equal(gitOutput("rev-parse", "HEAD^{tree}"), "0d6294653ea793f5d1e047f56ed0e62ded0e80a5");
  mkdirSync(join(repository, ".git/info"), { recursive: true });
  writeFileSync(join(repository, ".git/info/exclude"), ".semctx/\n");
  mkdirSync(workspace);
  mkdirSync(join(repository, "helpers"));
  const python = join(repository, "helpers/increment.py");
  writeFileSync(python, "def step(value: int) -> int:\n    return value + 1\n");
  gitOutput("add", "-f", "--", "helpers/increment.py");
  gitOutput("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "One nested Python source");
  writeFileSync(configuration, JSON.stringify({
    ...defaults, version: 2, selectionMode: "globs-v1", docsDirs: [], include: ["src/*.ts", "**/*.py"],
    languages: { typescript: "on", python: "on", markdown: "off", sql: "off" },
  }));

  let before = inventory();
  const nativeResult = run([native, ...args], repository, {}, "native-first-record");
  assert.equal(nativeResult.code, 0, nativeResult.err);
  const output = JSON.parse(nativeResult.out);
  assert.equal(output.verification.report.verdict, "PASS");
  const actual = snapshot();
  const actualState = readFileSync(state);
  assert.equal(actual.meta?.length, 10);
  assert.equal(actual.nodes?.length, 7);
  assert.equal(actual.edges?.length, 7);
  assert.equal(actual.evidence?.length, 10);
  assert.equal(actual.claims?.length, 1);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
  assert.deepEqual(inventory(), before);

  const statusArgs = ["status", "--json"];
  const statusBefore = inventory(true);
  const bunStatus = run(
    [process.execPath, join(base, "apps/cli/src/index.ts"), ...statusArgs],
    repository, {}, "bun-first-status",
  );
  assert.equal(bunStatus.code, 0, bunStatus.err);
  assert.equal(JSON.parse(bunStatus.out)?.verdict, "FRESH");
  assert.deepEqual(inventory(true), statusBefore);
  assert.deepEqual(run([native, ...statusArgs], repository, {}, "native-first-status"), bunStatus);
  assert.deepEqual(inventory(true), statusBefore);

  const healthArgs = ["index-health", "--json"];
  const bunHealth = run([process.execPath, join(base, "apps/cli/src/index.ts"), ...healthArgs]);
  assert.equal(bunHealth.code, 2, bunHealth.err);
  assert.equal(bunHealth.err, "");
  const health = JSON.parse(bunHealth.out);
  assert.equal(health.freshness.verdict, "FRESH");
  assert.equal(health.binding.status, "valid");
  assert.equal(health.coverage.status, "partial");
  const pythonDecisions = health.evaluations.decisions.filter(
    (decision: {scope: {language: string}}) => decision.scope.language === "python",
  );
  assert.deepEqual(
    pythonDecisions.map(({factKind, admissible, primaryReason}: {
      factKind: string; admissible: boolean; primaryReason: string;
    }) => [factKind, admissible, primaryReason]),
    ["belongs_to", "declares", "function", "module"].map(
      kind => [kind, false, "NEGATIVE_COMPLETENESS_MISSING"],
    ),
  );
  assert.deepEqual(inventory(true), statusBefore);
  assert.deepEqual(run([native, ...healthArgs]), bunHealth);
  assert.deepEqual(inventory(true), statusBefore);

  const statusTextArgs = ["status"];
  const healthTextArgs = ["index-health"];
  const healthSummaryArgs = ["index-health", "--json", "--summary"];
  const addedFormats = [statusTextArgs, healthTextArgs, healthSummaryArgs];
  for (const [args, code] of [[statusTextArgs, 0], [healthTextArgs, 2], [healthSummaryArgs, 2]] as const) {
    const expected = run([process.execPath, join(base, "apps/cli/src/index.ts"), ...args]);
    assert.equal(expected.code, code, expected.err);
    assert.equal(expected.err, "");
    assert.notEqual(expected.out, "");
    assert.deepEqual(inventory(true), statusBefore);
    assert.deepEqual(run([native, ...args]), expected);
    assert.deepEqual(inventory(true), statusBefore);
  }
  const invalidSummary = ["index-health", "--summary"];
  const bunInvalidSummary = run([process.execPath, join(base, "apps/cli/src/index.ts"), ...invalidSummary]);
  assert.deepEqual(bunInvalidSummary, {
    code: 1, out: "", err: "ERROR [INVALID_TASK_INPUT] index-health --summary and --section require --json\n",
  });
  assert.deepEqual(run([native, ...invalidSummary]), bunInvalidSummary);
  assert.deepEqual(inventory(true), statusBefore);

  utimesSync(python, 978307200, 978307200);
  const gitIndex = join(repository, ".git/index");
  const staleIndex = readFileSync(gitIndex);
  const disposableIndex = join(temporary, "disposable-git-index");
  copyFileSync(gitIndex, disposableIndex);
  const refreshed = run([git, "status", "--porcelain"], repository, {
    GIT_OPTIONAL_LOCKS: "1", GIT_INDEX_FILE: disposableIndex,
  });
  assert.deepEqual(refreshed, {code:0,out:"",err:""});
  assert.notDeepEqual(readFileSync(disposableIndex), staleIndex);
  const staleStatBefore = inventory(true);
  assert.deepEqual(run([native, ...statusArgs], repository, {GIT_OPTIONAL_LOCKS:"1"}), bunStatus);
  assert.deepEqual(run([native, ...healthArgs], repository, {GIT_OPTIONAL_LOCKS:"1"}), bunHealth);
  assert.deepEqual(inventory(true), staleStatBefore);
  assert.deepEqual(readFileSync(gitIndex), staleIndex);

  const statusRefusal = {code:2,out:"",err:"semctx: command or repository outside native preview scope\n"};
  rmSync(state);
  const missingCheckpoint = inventory(true);
  assert.deepEqual(run([native, ...statusArgs]), statusRefusal);
  assert.deepEqual(run([native, ...healthArgs]), statusRefusal);
  for (const args of addedFormats) assert.deepEqual(run([native, ...args]), statusRefusal);
  assert.deepEqual(inventory(true), missingCheckpoint);
  writeFileSync(state, actualState);

  const swap = join(temporary, "status-same-bytes");
  const firstDiff = join(temporary, "status-first-diff-observed");
  const readActor = (args: string[], operation: string) => {
    const result = withGitActor(args, marker => `
case " $* " in
  *" diff --binary --full-index "*)
    ${shellQuote(git)} "$@" || exit $?
    if test -f ${shellQuote(firstDiff)} && ! test -f ${marker}; then
      ${operation} || exit 78
      printf %s mutated > ${marker}
    fi
    printf %s observed > ${shellQuote(firstDiff)}
    exit 0
    ;;
esac`);
    rmSync(firstDiff);
    return result;
  };
  for (const target of [python, database, state]) {
    const bytes = readFileSync(target);
    const snapshot = inventory(true);
    assert.deepEqual(readActor(statusArgs, `/bin/cp ${shellQuote(target)} ${shellQuote(swap)} && /bin/mv ${shellQuote(swap)} ${shellQuote(target)}`), statusRefusal);
    assert.deepEqual(readFileSync(target), bytes);
    const parent = target.slice(0, target.lastIndexOf("/"));
    const unaffected = (rows: ReturnType<typeof inventory>) => rows.filter(([path]) => {
      const file = join(repository, String(path));
      return file !== target && file !== parent;
    });
    assert.deepEqual(unaffected(inventory(true)), unaffected(snapshot));
  }
  const wal = database + "-wal";
  for (const args of [statusArgs, healthArgs, ...addedFormats]) {
    const beforeJournal = inventory(true);
    assert.deepEqual(readActor(args, `printf %s actor > ${shellQuote(wal)}`), statusRefusal);
    assert.equal(readFileSync(wal, "utf8"), "actor");
    const withoutSidecar = (rows: ReturnType<typeof inventory>) =>
      rows.filter(([name]) => name !== ".semctx" && !String(name).endsWith("semctx.db-wal"));
    assert.deepEqual(withoutSidecar(inventory(true)), withoutSidecar(beforeJournal));
    rmSync(wal);
  }
  gitOutput("update-index", "--refresh");
  before = inventory();

  const repeatedDatabase = readFileSync(database);
  const repeated = run([native, ...args]);
  assert.notEqual(repeated.code, 0, repeated.out.slice(0, 240));
  assert.deepEqual(readFileSync(database), repeatedDatabase);
  assert.deepEqual(readFileSync(state), actualState);

  rmSync(database);
  rmSync(state);
  const reference = run([process.execPath, "--preload", join(base, "rust/rust-extract/sealed-reader/tests/clock.mjs"),
    join(base, "apps/cli/src/index.ts"), ...args], repository, { SEMCTX_FIXTURE_CAPTURED_AT: output.freshnessSeal.indexedAt });
  assert.deepEqual(nativeResult, reference);
  assert.deepEqual(snapshot(), actual);
  assert.deepEqual(readFileSync(state), actualState);
  rmSync(database);
  rmSync(state);

  const text = run([native, "index", "--record"]);
  assert.equal(text.code, 0, text.err);
  const textRows = snapshot();
  const textState = readFileSync(state);
  const textTime: unknown = JSON.parse(textState.toString())?.recordedAt;
  assert(typeof textTime === "string" && Number.isFinite(Date.parse(textTime)));
  rmSync(database);
  rmSync(state);
  const textReference = run([process.execPath, "--preload", join(base, "rust/rust-extract/sealed-reader/tests/clock.mjs"),
    join(base, "apps/cli/src/index.ts"), "index", "--record"], repository, { SEMCTX_FIXTURE_CAPTURED_AT: textTime });
  assert.deepEqual(text, textReference);
  assert.deepEqual(snapshot(), textRows);
  assert.deepEqual(readFileSync(state), textState);
  rmSync(database);
  rmSync(state);
  assert.deepEqual(inventory(), before);

  const actor = join(temporary, "alter-sqlite.ts");
  writeFileSync(actor, `import { Database } from "bun:sqlite";
const db = new Database(process.argv[2]);
const changes = db.run("UPDATE nodes SET name='forged' WHERE file_path='helpers/increment.py' AND kind='function'").changes;
db.close();
if (changes !== 1) process.exit(1);
`);
  const stagedDb = withStageActor(".semctx/.python-index-*/semctx.db",
    `${shellQuote(process.execPath)} ${shellQuote(actor)} "$stage"`);
  assert.equal(stagedDb.code, 1, stagedDb.err);
  assert.equal(stagedDb.out, "");
  assert.match(stagedDb.err, /rebuilt index facts differ from the published generation/u);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json"]);
  assert.deepEqual(inventory(), before);

  const stagedV3 = withStageActor(".semctx/.verification-state-*", 'printf %s forged > "$stage"');
  assert.equal(stagedV3.code, 1, stagedV3.err);
  assert.match(stagedV3.err, /index rebuilt but evidence was not recorded.*staged verification state changed/u);
  assert.deepEqual(JSON.parse(stagedV3.out), {
    indexRebuilt: true, evidenceRecorded: false, cause: "staged verification state changed",
  });
  assert(existsSync(database) && !existsSync(state));
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
  assert.deepEqual(inventory(), before);
  rmSync(database);

  const copy = join(temporary, "same-publication-bytes");
  const replacedV3 = withStageActor(".semctx/.verification-state-*",
    `/bin/cp "$stage" ${shellQuote(copy)} && /bin/mv ${shellQuote(copy)} "$stage"`);
  assert.equal(replacedV3.code, 1, replacedV3.err);
  assert.match(replacedV3.err, /index rebuilt but evidence was not recorded.*staged verification state changed/u);
  assert(!existsSync(state));
  const workspaceAfterReplacement = readdirSync(workspace).sort();
  const foreignStage = workspaceAfterReplacement.find(name => name.startsWith(".verification-state-"));
  assert(foreignStage);
  assert.deepEqual(workspaceAfterReplacement, [foreignStage, "config.json", "semctx.db"]);
  const foreign = join(workspace, foreignStage);
  assert.equal(JSON.parse(readFileSync(foreign, "utf8")).version, 3);
  assert.deepEqual(inventory(), before);
  rmSync(foreign);
  rmSync(database);

  const replacedDb = withStageActor(".semctx/.verification-state-*",
    `/bin/cp ${shellQuote(database)} ${shellQuote(copy)} && /bin/mv ${shellQuote(copy)} ${shellQuote(database)}`);
  assert.equal(replacedDb.code, 1, replacedDb.err);
  assert.match(replacedDb.err, /index rebuilt but evidence was not recorded.*SQLite changed before verification publication/u);
  assert(existsSync(database) && !existsSync(state));
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
  assert.deepEqual(inventory(), before);
  rmSync(database);

  const replacedConfig = withStageActor(".semctx/.verification-state-*",
    `/bin/cp ${shellQuote(configuration)} ${shellQuote(copy)} && /bin/mv ${shellQuote(copy)} ${shellQuote(configuration)}`);
  assert.equal(replacedConfig.code, 1, replacedConfig.err);
  assert.match(replacedConfig.err, /index rebuilt but evidence was not recorded.*retained mixed v2 input changed: config.json/u);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
  assert.deepEqual(inventory(), before);
  rmSync(database);

  writeFileSync(python, "def step(value):\n    return (\n");
  gitOutput("add", "--", "helpers/increment.py");
  gitOutput("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Partial Python parse");
  const malformed = inventory();
  const partiallyAnalyzed = run([native, ...args]);
  assert.equal(partiallyAnalyzed.code, 1, partiallyAnalyzed.err);
  assert.match(partiallyAnalyzed.err, /unsupported partial Python composition/u);
  assert.equal(partiallyAnalyzed.out, "");
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json"]);
  assert.deepEqual(inventory(), malformed);
  console.log("First native TypeScript and Python v2 record and current status match Bun with publication and read refusals");
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
