import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { digestCanonical } from "../packages/plane-a-internal/src/index";
import { cargoExecutable, preparePinnedPythonAssets, runPinnedPythonBuild } from "./native-python-assets";

assert.equal(process.platform, "win32", "expected a native Windows host");
const args = process.argv.slice(2);
const workspaceUnflagged = args[0] === "--workspace-unflagged";
const workspaceMode = args[0] === "--workspace" || workspaceUnflagged;
const [mode, npmCli, ...fixtureArgs] = workspaceMode ? args.slice(1) : args;
assert((!workspaceMode && mode === undefined)
  || (mode === "--npm-installed" && npmCli !== undefined && isAbsolute(npmCli)
    && (workspaceMode || fixtureArgs.length === 0)),
"usage: bun scripts/prove-windows-python-first-record.ts [--npm-installed <absolute npm-cli.js>] or --workspace|--workspace-unflagged --npm-installed <absolute npm-cli.js> [--itsdangerous-bundle <absolute local git bundle>] [--markupsafe-bundle <absolute local git bundle>]");
const fixtureBundles = new Map<string, string>();
for (let offset = 0; offset < fixtureArgs.length; offset += 2) {
  const name = fixtureArgs[offset];
  const bundle = fixtureArgs[offset + 1];
  assert(name === "--itsdangerous-bundle" || workspaceUnflagged && name === "--markupsafe-bundle");
  assert(bundle !== undefined && isAbsolute(bundle) && lstatSync(bundle).isFile());
  assert(!fixtureBundles.has(name));
  fixtureBundles.set(name, bundle);
}
const source = resolve(import.meta.dir, "..");
const host = "x86_64-pc-windows-msvc";
assert.match(runPinnedPythonBuild(["rustc", "-vV"], source), /^host: x86_64-pc-windows-msvc$/mu);
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-win-python-record-")));
const fixtureParent = join(scratch, "fixture parent");
const root = join(fixtureParent, "repository");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const statePath = join(workspace, "verification-state.json");
const manifest = "rust/app/Cargo.toml";
const mixedReadProof = process.env.SEMCTX_WINDOWS_PYTHON_MARKDOWN_READ_PROOF === "1";
assert(!mixedReadProof || workspaceUnflagged && npmCli !== undefined);
const pythonFeatures = workspaceUnflagged ? "windows-python-workspace-unflagged-preview" : workspaceMode
  ? "native-only,python-index-windows-first-record-proof,python-index-workspace-first-probe"
  : "native-only,python-index-windows-first-record-proof";
const features = mixedReadProof ? pythonFeatures + ",windows-python-markdown-read-proof" : pythonFeatures;
const expectedFiles = ["config.json", "semctx.db", "verification-state.json"];

function installProofBinary(binary: string, notice: string, npm: string) {
  const name = "semctx-native-preview-win32-x64";
  const member = "semctx.exe";
  const preview = join(scratch, "archive input");
  const consumer = join(scratch, "npm consumer");
  mkdirSync(preview);
  mkdirSync(consumer);
  copyFileSync(binary, join(preview, member));
  copyFileSync(join(source, "LICENSE"), join(preview, "LICENSE"));
  writeFileSync(join(preview, "NOTICE"), notice);
  writeFileSync(join(preview, "package.json"), JSON.stringify({
    name, version: "0.0.0", private: true, license: "Apache-2.0",
    os: ["win32"], cpu: ["x64"], files: [member, "LICENSE", "NOTICE"], bin: { semctx: member },
  }));
  const node = Bun.which("node");
  assert(node && lstatSync(npm).isFile(), "expected Node and an ordinary npm CLI file");
  const pack = runPinnedPythonBuild([node, npm, "pack", "--offline", "--ignore-scripts", "--json",
    "--pack-destination", consumer, preview], source);
  writeFileSync(join(consumer, "npm-pack.json"), pack);
  runPinnedPythonBuild([process.execPath, join(source, "scripts", "prepare-preview-consumer.ts"),
    "native", preview, consumer], source);
  const archive = join(consumer, name + "-0.0.0.tgz");
  const archiveHash = createHash("sha512").update(readFileSync(archive)).digest("hex");
  runPinnedPythonBuild([node, npm, "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund"], consumer);
  const installed = join(consumer, "node_modules", name, member);
  assert(lstatSync(installed).isFile());
  assert.deepEqual(readFileSync(installed), readFileSync(binary), "npm changed the native proof executable");
  return { installed, archive, archiveHash };
}

function record(value: unknown): Record<string, unknown> {
  assert(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}

function stored() {
  const index = new Database(database, { readonly: true });
  try {
    assert.equal(index.query<{ integrity_check: string }, []>("PRAGMA integrity_check").get()?.integrity_check, "ok");
    const metadata = Object.fromEntries(index.query<{ key: string; value: string }, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({ key, value }) => [key, key.endsWith("_v1") ? record(JSON.parse(value)) : value]));
    const rows = ["nodes", "edges", "claims", "evidence", "task_frames", "context_packs"].map((table) =>
      index.query("SELECT * FROM " + table + " ORDER BY id").all());
    return { metadata, rows };
  } finally { index.close(); }
}

function prove() {
  const producer = preparePinnedPythonAssets(source, scratch, manifest, features, host);
  const targetDirectory = join(scratch, "target");
  const buildEnvironment = { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: producer.input };
  const buildJson = runPinnedPythonBuild([
    "cargo", "build", "--locked", "--release", "--manifest-path", manifest,
    "--features", features, "--target", host, "--target-dir", targetDirectory,
    "--bin", "semctx", "--message-format=json-render-diagnostics",
  ], source, buildEnvironment);
  const binary = cargoExecutable(buildJson, producer.packageId, "semctx", "bin");
  const installation = npmCli === undefined ? undefined : installProofBinary(binary, producer.notice, npmCli);
  const native = installation?.installed ?? binary;
  const git = Bun.which("git");
  assert(git !== null);
  const gitPath = dirname(git);
  assert(Bun.which("git", { PATH: gitPath }));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
  env["GIT_CONFIG_GLOBAL"] = join(scratch, "gitconfig");
  env["GIT_CONFIG_NOSYSTEM"] = "1";
  env["NO_COLOR"] = "1";
  env["PATH"] = gitPath;

  function run(argv: string[], code: number, environment = env, cwd = root) {
    const timeout = 30_000;
    const started = performance.now();
    const result = Bun.spawnSync(argv, { cwd, env: environment, timeout });
    const output = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
    assert.equal(result.exitCode, code,
      `${JSON.stringify(argv)} after ${Math.round(performance.now() - started)} ms (limit ${timeout} ms, signal ${result.signalCode ?? "none"})\n`
      + output.stderr + output.stdout);
    return output;
  }
  function runGit(args: string[]) {
    run([git!, "-c", `core.hooksPath=${scratch}`, ...args], 0);
  }
  function reference(args: string[], code = 0) {
    return run([process.execPath, join(source, "apps/cli/src/index.ts"), ...args], code);
  }

  function verifyInstallation() {
    if (installation) {
      assert.equal(createHash("sha512").update(readFileSync(installation.archive)).digest("hex"), installation.archiveHash);
      assert.deepEqual(readFileSync(installation.installed), readFileSync(binary));
      console.log("Windows Python private npm evidence preserved exact archive and executable bytes");
    }
  }

  function runLateRefusals(test: string) {
    const lateRefusals = runPinnedPythonBuild([
      "cargo", "test", "--locked", "--release", "--manifest-path", manifest,
      "--features", features, "--target", host, "--target-dir", targetDirectory, "--bin", "semctx",
      test,
    ], source, buildEnvironment);
    assert.match(lateRefusals, /test result: ok\. 1 passed;/u);
  }

  function runWorkspaceWitness(args: string[] = []) {
    assert(installation);
    const witness = [process.execPath, join(source, "rust/app/tests/python-workspace-first-preview-witness.ts"),
      installation.installed, ...args];
    console.log(runPinnedPythonBuild(witness, source, {
      ...process.env,
      SEMCTX_WITNESS_PYTHON_UNFLAGGED: workspaceUnflagged ? "1" : "0",
      SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS: "0",
      SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD: "0",
      SEMCTX_WITNESS_PYTHON_WINDOWS_FEATURE_OFF_ONLY: workspaceMode ? "0" : "1",
    }).trimEnd());
  }

  if (workspaceMode) {
    runWorkspaceWitness();
    if (mixedReadProof) {
      assert(installation);
      const witness = join(source, "rust/app/tests/windows-python-markdown-index-read-witness.ts");
      console.log(runPinnedPythonBuild([process.execPath, witness, installation.installed], source).trimEnd());
    }
    runLateRefusals("workspace_first_revalidates_after_staging");
    verifyInstallation();
    for (const [option, bundle] of fixtureBundles) {
      runWorkspaceWitness([option, bundle]);
      verifyInstallation();
    }
    return;
  }
  if (installation) runWorkspaceWitness();

  mkdirSync(workspace, { recursive: true });
  runGit(["init", "-q", "-b", "main"]);
  runGit(["config", "core.autocrlf", "false"]);
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "fixture.py"), "from external import *\ndef selected(): return 1\n");
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  runGit(["add", "-f", ".gitignore", "fixture.py"]);
  runGit(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);

  const direct = ["verify", "diff", "--record", "--json"];
  const rebuild = ["index", "--record", "--json"];
  assert.match(run([native, ...direct], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  const python = join(root, "fixture.py");
  const originalPython = readFileSync(python);
  const config = readFileSync(join(workspace, "config.json"));
  const editedPython = "from external import *\ndef selected(): return 2\n";
  writeFileSync(python, editedPython);
  assert.match(run([native, ...rebuild], 1).stderr, /first Python evidence requires a clean working tree/u);
  assert.equal(readFileSync(python, "utf8"), editedPython);
  assert.deepEqual(readFileSync(join(workspace, "config.json")), config);
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  writeFileSync(python, originalPython);
  const nativeIndex = record(JSON.parse(run([native, ...rebuild], 0).stdout));
  const baseline = readFileSync(statePath, "utf8");
  const state = record(JSON.parse(baseline));
  const clock = state["recordedAt"];
  assert(typeof clock === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u.test(clock));
  assert.equal(state["version"], 3);
  assert.equal(state["verdict"], "PASS");
  assert.equal(state["verdict"], record(record(nativeIndex["verification"])["report"])["verdict"]);
  assert.equal(record(nativeIndex["freshnessSeal"])["indexedAt"], clock);
  const nativeStore = stored();
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
  const bytes = readFileSync(database);
  for (const [command, code] of [["status", 0], ["index-health", 2]] as const) {
    const args = [command, "--json"];
    assert.deepEqual(JSON.parse(run([native, ...args], code).stdout), JSON.parse(reference(args, code).stdout));
  }
  assert.match(run([native, ...direct], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readFileSync(database), bytes);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);

  rmSync(database);
  assert.match(run([native, ...rebuild], 1).stderr, /first Python index requires workspace containing only config/u);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "verification-state.json"]);
  rmSync(statePath);
  const referenceIndex = record(JSON.parse(reference(rebuild).stdout));
  const referenceState = record(JSON.parse(readFileSync(statePath, "utf8")));
  const referenceStore = stored();
  assert.equal(record(referenceIndex["freshnessSeal"])["indexedAt"], referenceState["recordedAt"]);
  referenceState["recordedAt"] = clock;
  assert.equal(JSON.stringify(referenceState, null, 2) + "\n", baseline);
  const plane = record(referenceStore.metadata["plane_a_index_snapshot_v1"]);
  const control = record(referenceStore.metadata["control_index_snapshot_v1"]);
  plane["capturedAt"] = clock;
  const planeHash = digestCanonical(plane);
  control["capturedAt"] = clock;
  control["planeAIndexSnapshotHash"] = planeHash;
  referenceStore.metadata["indexed_at"] = clock;
  const seal = record(referenceIndex["freshnessSeal"]);
  seal["indexedAt"] = clock;
  seal["planeAIndexSnapshotHash"] = planeHash;
  seal["indexedPlaneAIndexSnapshotHash"] = planeHash;
  delete seal["sealHash"];
  seal["sealHash"] = "sha256:" + createHash("sha256")
    .update("semctx:control-freshness-seal:v1\0").update(serializeControlReport(seal)).digest("hex");
  assert.deepEqual(nativeIndex, referenceIndex);
  assert.deepEqual(nativeStore, referenceStore);
  console.log("Windows Python first-record parity passed: report, verification state, SQLite rows and metadata");

  writeFileSync(database, bytes);
  writeFileSync(statePath, baseline);
  {
    using index = new Database(database);
    index.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)", ["frame", "prior task", "{}", "2026-01-01T00:00:00.000Z"]);
    index.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)", ["pack", "frame", "{}", "2026-01-01T00:00:00.000Z"]);
  }
  const seeded = readFileSync(database);
  const seededRows = stored().rows;
  const repeated = record(JSON.parse(run([native, ...rebuild], 0).stdout));
  const repeatedBytes = readFileSync(statePath);
  const repeatedState = record(JSON.parse(repeatedBytes.toString("utf8")));
  const repeatedClock = repeatedState["recordedAt"];
  assert(typeof repeatedClock === "string");
  assert.equal(record(repeated["freshnessSeal"])["indexedAt"], repeatedClock);
  const repeatedStore = stored();
  assert.deepEqual(repeatedStore.rows, seededRows);
  assert.deepEqual({ ...repeatedState, recordedAt: clock }, state);
  writeFileSync(database, seeded);
  writeFileSync(statePath, baseline);
  const repeatClock = join(source, "rust/rust-extract/sealed-reader/tests/clock.mjs");
  const repeatReference = run([process.execPath, "--preload", repeatClock,
    join(source, "apps/cli/src/index.ts"), ...rebuild], 0,
    { ...env, SEMCTX_FIXTURE_CAPTURED_AT: repeatedClock });
  assert.deepEqual(JSON.parse(repeatReference.stdout), repeated);
  assert.deepEqual(readFileSync(statePath), repeatedBytes);
  assert.deepEqual(stored(), repeatedStore);
  writeFileSync(database, bytes);
  writeFileSync(statePath, baseline);
  console.log("Windows Python repeat recording passed: report, v3 and user rows");
  const verify = ["verify", "diff", "--json"];
  const verified = record(JSON.parse(run([native, ...verify], 0).stdout));
  assert.equal(verified["verdict"], "PASS");
  assert.deepEqual(verified, JSON.parse(reference(verify).stdout));
  rmSync(statePath);
  assert.match(run([native, ...verify], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readFileSync(database), bytes);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
  writeFileSync(statePath, baseline);
  for (const flags of [["--staged"], ["--base", "HEAD"]]) {
    assert.match(run([native, ...verify, ...flags], 2).stderr, /outside native preview scope/u);
  }
  writeFileSync(python, editedPython);
  const oldDatabase = readFileSync(database);
  const oldV3 = readFileSync(statePath);
  {
    writeFileSync(database, seeded);
    const transitionGitIndex = join(root, ".git", "index");
    const initialGitIndex = readFileSync(transitionGitIndex);
    for (const [field, altered] of [["verdict", "WARN"], ["recordedAt", "2000-01-01T00:00:00.000Z"]] as const) {
      const invalidPrior = record(JSON.parse(oldV3.toString("utf8")));
      assert.notEqual(invalidPrior[field], altered);
      invalidPrior[field] = altered;
      const alteredPrior = Buffer.from(JSON.stringify(invalidPrior, null, 2) + "\n");
      writeFileSync(statePath, alteredPrior);
      assert.match(run([native, ...rebuild], 1).stderr, /prior Python verification differs from the canonical clean PASS/u);
      assert.deepEqual(readFileSync(transitionGitIndex), initialGitIndex);
      assert.deepEqual(readFileSync(database), seeded);
      assert.deepEqual(readFileSync(statePath), alteredPrior);
    }
    writeFileSync(statePath, oldV3);

    const transitioned = record(JSON.parse(run([native, ...rebuild], 0).stdout));
    const transitionedBaseline = readFileSync(statePath);
    const transitionedDb = readFileSync(database);
    const transitionedStore = stored();
    const transitionedV3 = record(JSON.parse(transitionedBaseline.toString("utf8")));
    assert.equal(transitionedV3["verdict"], "WARN");
    const transitionedClock = transitionedV3["recordedAt"];
    assert(typeof transitionedClock === "string");
    const nativeHealth = record(JSON.parse(run([native, "index-health", "--python-index-preview", "--json"], 2).stdout));
    assert.equal(record(nativeHealth["binding"])["status"], "valid");
    assert.equal(record(nativeHealth["freshness"])["canRunHighRiskControl"], true);
    assert.deepEqual(JSON.parse(run([native, ...verify, "--python-index-preview"], 0).stdout),
      record(transitioned["verification"])["report"]);
    assert.deepEqual(readFileSync(transitionGitIndex), initialGitIndex);
    assert.deepEqual(readFileSync(database), transitionedDb);
    assert.deepEqual(readFileSync(statePath), transitionedBaseline);
    assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);

    writeFileSync(database, seeded);
    writeFileSync(statePath, oldV3);
    const dirtyReference = run([process.execPath, "--preload", repeatClock,
      join(source, "apps/cli/src/index.ts"), ...rebuild], 0,
      { ...env, SEMCTX_FIXTURE_CAPTURED_AT: transitionedClock });
    assert.deepEqual(JSON.parse(dirtyReference.stdout), transitioned);
    assert.deepEqual(readFileSync(statePath), transitionedBaseline);
    assert.deepEqual(stored(), transitionedStore);
    assert.deepEqual(transitionedStore.rows.slice(4), seededRows.slice(4));
    {
      using normalized = new Database(database);
      assert.deepEqual(normalized.query("PRAGMA journal_mode = DELETE").get(), { journal_mode: "delete" });
    }
    writeFileSync(database, oldDatabase);
    writeFileSync(statePath, oldV3);
    console.log("Windows Python dirty recording passed: stale PASS, WARN, immutable readback and six SQLite tables");
  }
  const generated = record(JSON.parse(reference(rebuild).stdout));
  assert.equal(record(record(generated["verification"])["report"])["verdict"], "WARN");
  const bunRows = stored();
  {
    using normalized = new Database(database);
    assert.deepEqual(normalized.query("PRAGMA journal_mode = DELETE").get(), { journal_mode: "delete" });
  }
  assert.deepEqual(stored(), bunRows);
  const recordedDb = readFileSync(database);
  const recordedV3 = readFileSync(statePath);
  const gitIndex = join(root, ".git", "index");
  const reports = [["status", 0], ["index-health", 2], ["verify diff", 0]] as const;
  const previewFlag = "--python-index-preview";
  const compareDirty = () => {
    for (const [command, code] of reports) {
      const flags = [...command.split(" "), "--json"];
      const expected = record(JSON.parse(reference(flags, code).stdout));
      assert.match(run([native, ...flags], 2).stderr, /outside native preview scope/u);
      utimesSync(join(root, ".gitignore"), 1_600_000_000, 1_600_000_000);
      const identity = readFileSync(gitIndex);
      assert.deepEqual(JSON.parse(run([native, ...flags, previewFlag], code).stdout), expected);
      assert.deepEqual(JSON.parse(run([native, ...flags, previewFlag, "--root", root], code, env, scratch).stdout), expected);
      assert.deepEqual(readFileSync(gitIndex), identity);
      assert.deepEqual(readFileSync(database), recordedDb);
      assert.deepEqual(readFileSync(statePath), recordedV3);
    }
  };
  compareDirty();
  for (const [command] of reports) {
    const identity = readFileSync(gitIndex);
    const outOfScope = run([native, ...command.split(" "), previewFlag], 2);
    assert.match(outOfScope.stderr, /outside native preview scope/u);
    assert.equal(outOfScope.stdout, "");
    assert.deepEqual(readFileSync(gitIndex), identity);
    assert.deepEqual(readFileSync(database), recordedDb);
    assert.deepEqual(readFileSync(statePath), recordedV3);
  }
  const directAlias = join(scratch, "direct alias");
  const parentAlias = join(scratch, "parent alias");
  symlinkSync(root, directAlias, "junction");
  symlinkSync(fixtureParent, parentAlias, "junction");
  for (const [command] of reports) {
    const args = [...command.split(" "), "--json"];
    for (const alias of [directAlias, join(parentAlias, "repository")]) {
      const identity = readFileSync(gitIndex);
      assert.match(run([native, ...args, previewFlag, "--root", alias], 2, env, scratch).stderr, /outside native preview scope/u);
      assert.deepEqual(readFileSync(gitIndex), identity);
      assert.deepEqual(readFileSync(database), recordedDb);
      assert.deepEqual(readFileSync(statePath), recordedV3);
    }
  }
  rmSync(directAlias);
  rmSync(parentAlias);
  const assertDirtyRefusal = (scope: string) => {
    const identity = readFileSync(gitIndex);
    const db = readFileSync(database);
    const v3 = readFileSync(statePath);
    for (const [command] of reports) {
      assert.match(run([native, ...command.split(" "), "--json", previewFlag], 2).stderr, /outside native preview scope/u, scope);
    }
    assert.deepEqual(readFileSync(gitIndex), identity, scope);
    assert.deepEqual(readFileSync(database), db);
    assert.deepEqual(readFileSync(statePath), v3);
  };
  const changedV3 = record(JSON.parse(recordedV3.toString("utf8")));
  changedV3["verdict"] = "PASS";
  writeFileSync(statePath, JSON.stringify(changedV3, null, 2) + "\n");
  assertDirtyRefusal("v3 verdict");
  writeFileSync(statePath, recordedV3);
  const wal = database + "-wal";
  writeFileSync(wal, "");
  assertDirtyRefusal("WAL");
  assert.equal(readFileSync(wal).length, 0);
  rmSync(wal);
  runGit(["add", "--", "fixture.py"]);
  assertDirtyRefusal("staged index");
  runGit(["reset", "HEAD", "--", "fixture.py"]);
  writeFileSync(database, oldDatabase);
  writeFileSync(statePath, oldV3);
  const stale = record(JSON.parse(run([native, ...verify], 3).stdout));
  assert.equal(stale["verdict"], "BLOCK");
  assert.deepEqual(stale, JSON.parse(reference(verify, 3).stdout));
  assert.deepEqual(readFileSync(database), bytes);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.equal(readFileSync(python, "utf8"), editedPython);
  runGit(["add", "--", "fixture.py"]);
  utimesSync(python, 1_600_000_000, 1_600_000_000);
  const staged = [...verify, "--staged"];
  const index = join(root, ".git", "index");
  const indexBefore = readFileSync(index);
  const stagedReport = record(JSON.parse(run([native, ...staged], 3).stdout));
  assert.equal(stagedReport["verdict"], "BLOCK");
  assert.deepEqual(readFileSync(index), indexBefore);
  assert.deepEqual(readFileSync(database), bytes);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(stagedReport, JSON.parse(reference(staged, 3).stdout));
  writeFileSync(python, editedPython.replace("return 2", "return 3"));
  assert.match(run([native, ...staged], 2).stderr, /outside native preview scope/u);
  writeFileSync(python, editedPython);
  runGit(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "stale"]);
  assert.match(run([native, ...verify], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readFileSync(database), bytes);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
  const configPath = join(workspace, "config.json");
  const originalConfig = readFileSync(configPath);
  const twoHunkSource = "def first(): return 1\n" + "# gap\n".repeat(12) + "def second(): return 1\n";
  writeFileSync(python, twoHunkSource);
  runGit(["add", "--", "fixture.py"]);
  runGit(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "two hunk base"]);
  reference(rebuild);
  writeFileSync(python, twoHunkSource.replaceAll("return 1", "return 2"));
  assert.equal(record(record(record(JSON.parse(reference(rebuild).stdout))["verification"])["report"])["verdict"], "WARN");
  {
    using checkpointed = new Database(database);
    assert.deepEqual(checkpointed.query("PRAGMA journal_mode = DELETE").get(), { journal_mode: "delete" });
  }
  assertDirtyRefusal("two genuine recorded hunks");
  writeFileSync(configPath, originalConfig.toString("utf8").replace('"**/*.py"', '"fixture.py"'));
  assertDirtyRefusal("outside strict Python selection");
  writeFileSync(configPath, originalConfig);
  console.log("Windows Python verified-read parity and immutable refusals passed");
  runLateRefusals("stale_read_refuses_late_postimage_and_checkpoint_sidecar_changes");
  verifyInstallation();
}

try {
  prove();
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
