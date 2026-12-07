import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { spawnSync, which } from "bun";
import { createHash } from "node:crypto";
import { copyFileSync, linkSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { productReceiptSchema, windowsV8ProductReceiptSchema } from "../../../scripts/native-product-preview.ts";

const [binary, checkout, mode, featureOffPath, manifestSha256, ...extra] = process.argv.slice(2);
const product = mode === "--ordinary-product";
const ordinary = product || mode === "--ordinary";
assert(binary && checkout && extra.length === 0 && (ordinary ? featureOffPath : mode === undefined && featureOffPath === undefined)
  && (product ? /^[a-f0-9]{64}$/u.test(manifestSha256 ?? "") : manifestSha256 === undefined),
  "expected <semctx> <pinned public Git checkout> [--ordinary <feature-off semctx> | --ordinary-product <feature-off semctx> <verified manifest SHA-256>]");
assert.equal(process.versions.bun, "1.4.3");
const windows = process.platform === "win32" && process.arch === "x64";
assert(windows || process.platform === "darwin" && process.arch === "arm64", "expected Windows x64 or the macOS ARM64 model");
const sha = "b8a501d57f4008d5f15e623e59d5b51d08a0d4a5";
const tree = "b799d5763541486842d87c863adc466c5e709863";
const blob = "40bf68d009ccc7660c41084f372b3f08eb9176cb";
const source = "hello-world.ts";
const native = realpathSync.native(binary);
const upstream = realpathSync.native(checkout);
const featureOff = ordinary ? realpathSync.native(featureOffPath) : null;
if (ordinary) {
  assert(windows, "ordinary installed proof requires Windows x64");
  const manifest = readFileSync(join(dirname(native), "package.json"));
  const installed = JSON.parse(manifest.toString("utf8"));
  if (product) {
    assert.equal(createHash("sha256").update(manifest).digest("hex"), manifestSha256);
    assert.equal(installed.name, "semctx-native-preview-win32-x64");
    assert.equal(basename(dirname(native)), installed.name);
    assert.equal(basename(native), "semctx.exe");
    const standard = Object.hasOwn(installed, "semctxProductPreview");
    const retainedV8 = Object.hasOwn(installed, "semctxWindowsV8ProductPreview");
    assert.notEqual(standard, retainedV8);
    const receipt = retainedV8
      ? windowsV8ProductReceiptSchema.parse(installed.semctxWindowsV8ProductPreview)
      : productReceiptSchema.parse(installed.semctxProductPreview);
    assert.equal(receipt.target, "x86_64-pc-windows-msvc");
  } else {
    assert.equal(installed.name, "semctx-private-legacy-typescript-record");
  }
  assert.equal(installed.private, true);
  assert.deepEqual(installed.os, ["win32"]);
  assert.deepEqual(installed.cpu, ["x64"]);
  assert.deepEqual(installed.bin, product
    ? { semctx: "semctx.exe", "semctx-mcp": "semctx-mcp.exe" }
    : { semctx: "semctx.exe" });
}
const repo = resolve(import.meta.dir, "../../..");
const git = which("git");
const hostPath = Object.entries(process.env).find(([name]) => name.toUpperCase() === "PATH")?.[1];
assert(git && hostPath);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-pinned-record-")));
const fixture = join(scratch, "hello-typescript");
const workspace = join(fixture, ".semctx");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const gitConfig = join(scratch, "empty.gitconfig");
const gitPath = windows ? dirname(git) : join(scratch, "git-only");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(name)));
Object.assign(env, { PATH: gitPath, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1",
  GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" });

function run(argv, cwd = fixture, environment = env) {
  const result = spawnSync(argv, { cwd, env: environment, timeout: 45_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function invokeGit(cwd, ...args) {
  const result = run([git, "-c", "core.autocrlf=false", "-c", "maintenance.auto=false", ...args],
    cwd, { ...env, PATH: hostPath });
  assert.equal(result.code, 0, `fixture git ${args[0]} exited ${result.code}: ${result.err || result.out || "no output"}`);
  return result.out;
}

function inventory() {
  return readdirSync(fixture, { recursive: true }).sort().map(name => {
    const path = join(fixture, name);
    const stat = lstatSync(path, { bigint: true });
    assert(stat.isFile() || stat.isDirectory(), name);
    return [name.replaceAll("\\", "/"), stat.mtimeNs.toString(), stat.isFile()
      ? createHash("sha256").update(readFileSync(path)).digest("hex") : null];
  });
}

function nonPublicationFiles() {
  return inventory().filter(([name]) => ![".semctx", ".semctx/semctx.db", ".semctx/verification-state.json"].includes(name));
}

function readIndex(path) {
  const db = new Database(path, { readonly: true });
  try {
    const tables = ["claims", "context_packs", "edges", "evidence", "meta", "nodes", "task_frames"];
    assert.deepEqual(db.query("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").all().map(row => row.name), tables);
    return Object.fromEntries(tables.map(table => [table, db.query(`SELECT * FROM ${table} ORDER BY 1`).all()]));
  } finally { db.close(); }
}

try {
  if (!windows) {
    mkdirSync(gitPath);
    symlinkSync(git, join(gitPath, "git"));
  }
  writeFileSync(gitConfig, "");
  for (const runtime of ["bun", "node"]) assert.equal(which(runtime, { PATH: gitPath }), null);
  invokeGit(scratch, "clone", "--no-local", "--no-checkout", "--", upstream, fixture);
  invokeGit(fixture, "checkout", "--detach", sha);
  assert.equal(invokeGit(fixture, "rev-parse", "HEAD").trim(), sha);
  assert.equal(invokeGit(fixture, "rev-parse", "HEAD^{tree}").trim(), tree);
  assert.equal(invokeGit(fixture, "rev-parse", "--is-shallow-repository").trim(), "false");
  assert.equal(invokeGit(fixture, "ls-tree", "-r", "-z", "HEAD"), `100644 blob ${blob}\t${source}\0`);
  assert.equal(invokeGit(fixture, "hash-object", "--no-filters", source).trim(), blob);
  assert.deepEqual(readdirSync(fixture).sort(), [".git", source]);
  writeFileSync(join(fixture, ".git/info/exclude"), ".semctx/\n");
  mkdirSync(workspace);
  copyFileSync(join(repo, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), join(workspace, "config.json"));
  assert.equal(invokeGit(fixture, "status", "--porcelain", "--untracked-files=all"), "");
  assert.deepEqual(readdirSync(workspace), ["config.json"]);

  const referenceCli = [process.execPath, join(repo, "apps/cli/src/index.ts")];
  const preview = ["--legacy-typescript-index-preview"];
  const statusFlags = ["status", "--json", ...preview, ...(windows ? ["--legacy-typescript-prior-preview"] : [])];
  if (ordinary) {
    const clock = join(repo, "rust/rust-extract/sealed-reader/tests/clock.mjs");
    const refused = inventory();
    for (const flags of [["--record"], ["--record", "--json"]]) {
      const result = run([featureOff, "index", ...flags]);
      assert.equal(result.code, 2, result.err);
      assert.equal(result.out, "");
      assert.match(result.err, /outside native preview scope/u);
    }
    for (const flags of [["--json"], ["--record", "--workers", "2"]]) {
      const result = run([native, "index", ...flags]);
      assert.equal(result.code, 2, result.err);
      assert.equal(result.out, "");
      assert.match(result.err, /outside native preview scope/u);
    }
    assert.deepEqual(inventory(), refused);
    const alias = join(scratch, "source-hard-link");
    linkSync(join(fixture, source), alias);
    const linked = inventory();
    const hardlink = run([native, "index", "--record", "--json"]);
    assert.equal(hardlink.code, 2, hardlink.err);
    assert.equal(hardlink.out, "");
    assert.deepEqual(inventory(), linked);
    rmSync(alias);

    for (const [label, flags] of [["json", ["--json"]], ["text", []]]) {
      const permitted = nonPublicationFiles();
      const actual = run([native, "index", "--record", ...flags]);
      assert.equal(actual.code, 0, actual.err);
      assert.equal(actual.err, "");
      const evidence = readFileSync(state);
      const baseline = JSON.parse(evidence.toString());
      assert.equal(baseline.version, 3);
      assert.equal(baseline.headCommit, sha);
      assert.equal(baseline.verdict, "PASS");
      const rows = readIndex(database);
      assert.equal(rows.meta.length, 10);
      assert.equal(rows.meta.find(row => row.key === "indexed_at")?.value, baseline.recordedAt);
      assert.deepEqual(nonPublicationFiles(), permitted);
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);

      const incumbent = inventory();
      const retry = run([native, "index", "--record", ...flags]);
      assert.equal(retry.code, 1, retry.err);
      assert.equal(retry.out, "");
      assert.match(retry.err, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
      assert.deepEqual(inventory(), incumbent);
      const status = run([native, ...statusFlags]);

      renameSync(database, join(scratch, "ordinary-" + label + ".db"));
      renameSync(state, join(scratch, "ordinary-" + label + ".json"));
      assert.deepEqual(readdirSync(workspace), ["config.json"]);
      const [bun, cli] = referenceCli;
      const expected = run([bun, "--preload", clock, cli, "index", "--record", ...flags],
        fixture, { ...env, SEMCTX_FIXTURE_CAPTURED_AT: baseline.recordedAt });
      assert.deepEqual(actual, expected);
      assert.deepEqual(readIndex(database), rows);
      assert.deepEqual(readFileSync(state), evidence);
      assert.deepEqual(status, run([...referenceCli, "status", "--json"]));
      rmSync(database);
      rmSync(state);
    }
    console.log("Windows x64 installed private TypeScript: ordinary first JSON and text, seven SQLite tables and v3 match Bun exactly at identical generation times; activation and incumbent safeguards passed");
  }

  const reference = run([...referenceCli, "index", "--record", "--json"]);
  assert.equal(reference.code, 0, reference.err);
  assert.equal(reference.err, "");
  const referenceReport = JSON.parse(reference.out);
  const referenceStatus = run([...referenceCli, "status", "--json"]);
  assert.equal(referenceStatus.code, 0, referenceStatus.err);
  const referenceDatabase = join(scratch, "reference.db");
  const referenceState = join(scratch, "reference-state.json");
  renameSync(database, referenceDatabase);
  renameSync(state, referenceState);
  const before = nonPublicationFiles();
  assert.deepEqual(readdirSync(workspace), ["config.json"]);

  const argv = [native, "index", "--record", "--json", ...preview, "--legacy-typescript-record-preview"];
  const actual = run(argv);
  assert.equal(actual.code, reference.code, actual.err);
  assert.equal(actual.err, reference.err);
  const report = JSON.parse(actual.out);
  assert.equal(report.claims, 0);
  assert.equal(report.verification.recorded, true);
  assert.equal(report.verification.report.verdict, "PASS");
  assert.deepEqual(report.verification.report.unknowns, ["No changes detected in the diff."]);
  const seal = report.freshnessSeal;
  const oldSeal = referenceReport.freshnessSeal;
  const normalize = raw => ["indexedAt", "planeAIndexSnapshotHash", "sealHash"].reduce((value, key) => {
    assert.equal(typeof seal[key], "string");
    assert.equal(typeof oldSeal[key], "string");
    return value.replaceAll(seal[key], oldSeal[key]);
  }, raw);
  assert(Date.parse(seal.indexedAt) >= Date.parse(oldSeal.indexedAt));
  assert.equal(normalize(actual.out), reference.out);
  const expectedRows = readIndex(referenceDatabase);
  const actualRows = readIndex(database);
  assert.equal(actualRows.meta.length, 10);
  actualRows.meta = actualRows.meta.map(({ key, value }) => ({ key, value: normalize(value) }));
  assert.deepEqual(actualRows, expectedRows);
  const evidence = readFileSync(state, "utf8");
  assert.equal(JSON.parse(evidence).version, 3);
  assert.equal(JSON.parse(evidence).headCommit, sha);
  assert.equal(JSON.parse(evidence).recordedAt, seal.indexedAt);
  assert.equal(normalize(evidence), readFileSync(referenceState, "utf8"));
  assert.deepEqual(nonPublicationFiles(), before);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);

  const published = inventory();
  const status = run([native, ...statusFlags]);
  assert.equal(status.code, referenceStatus.code, status.err);
  assert.equal(status.err, referenceStatus.err);
  assert.equal(normalize(status.out), referenceStatus.out);
  assert.equal(JSON.parse(status.out).verdict, "FRESH");
  const retry = run(argv);
  assert.equal(retry.code, 1, retry.err);
  assert.equal(retry.out, "");
  assert.match(retry.err, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
  assert.deepEqual(inventory(), published);
  console.log(`${windows ? "Windows x64" : "macOS ARM64 companion"}: public pinned hello-world.ts first Rust --record agrees with Bun on report, seven SQLite tables, ten metadata values and v3; FRESH reader and repeated record refusal preserve bytes`);
  if (ordinary) {
    rmSync(database);
    rmSync(state);
    const ordinaryArgs = ["index", "--record", "--json"];
    const sourcePath = join(fixture, source);
    const direct = "export type Scope =\n  | 1\n  | -1;\nexport type Generic<T> = { value: T };\n";
    const commitSource = (text, message) => {
      writeFileSync(sourcePath, text);
      invokeGit(fixture, "add", "--", source);
      invokeGit(fixture, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", message);
    };
    const refusal = (executable, args, code, diagnostic) => {
      const before = inventory();
      const refused = run([executable, ...args]);
      assert.equal(refused.code, code, refused.err);
      assert.equal(refused.out, "");
      assert.match(refused.err, diagnostic);
      assert.deepEqual(inventory(), before);
    };

    commitSource(direct + "export interface Other { value: number }\n", "Mix direct and other type claims");
    refusal(native, ordinaryArgs, 1, /unsupported legacy TypeScript first-index facts/u);
    commitSource(direct, "Keep two directly exported type contracts");
    refusal(featureOff, ordinaryArgs, 2, /outside native preview scope/u);
    refusal(native, argv.slice(1), 1, /unsupported legacy TypeScript first-index facts/u);
    const directAlias = join(scratch, "direct-claim-source-hardlink");
    linkSync(sourcePath, directAlias);
    try {
      refusal(native, ordinaryArgs, 2, /outside native preview scope/u);
    } finally { rmSync(directAlias); }
    writeFileSync(sourcePath, direct + "// uncommitted\n");
    refusal(native, ordinaryArgs, 1, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
    invokeGit(fixture, "restore", "--", source);
    assert.deepEqual(readdirSync(workspace), ["config.json"]);

    const incumbentFiles = nonPublicationFiles();
    const indexed = run([native, ...ordinaryArgs]);
    assert.equal(indexed.code, 0, indexed.err);
    assert.equal(indexed.err, "");
    const report = JSON.parse(indexed.out);
    assert.equal(report.claims, 2);
    assert.equal(report.verification.report.verdict, "PASS");
    const directRows = readIndex(database);
    assert.equal(directRows.meta.length, 10);
    assert.deepEqual(directRows.claims.map(row => [
      row.kind,
      JSON.parse(row.subject_node_ids),
      JSON.parse(row.evidence_ids),
      row.verification_status,
      JSON.parse(row.tags),
    ]), [
      ["contract", [`sym:type:${source}:Generic`], [`ev:code:${source}:4:4`], "statically_verified", ["contract", "exported"]],
      ["contract", [`sym:type:${source}:Scope`], [`ev:code:${source}:1:3`], "statically_verified", ["contract", "exported"]],
    ]);
    const checkpoint = readFileSync(state);
    const recorded = JSON.parse(checkpoint.toString());
    assert.equal(recorded.version, 3);
    assert.equal(recorded.headCommit, invokeGit(fixture, "rev-parse", "HEAD").trim());
    assert.equal(recorded.verdict, "PASS");
    assert.deepEqual(nonPublicationFiles(), incumbentFiles);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);

    const beforeRead = inventory();
    const fresh = run([native, ...statusFlags]);
    assert.equal(fresh.code, 0, fresh.err);
    assert.equal(JSON.parse(fresh.out).verdict, "FRESH");
    assert.deepEqual(inventory(), beforeRead);
    refusal(native, ordinaryArgs, 1, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
    renameSync(database, join(scratch, "direct-claims-native.db"));
    renameSync(state, join(scratch, "direct-claims-native.json"));
    const [bun, cli] = referenceCli;
    const clock = join(repo, "rust/rust-extract/sealed-reader/tests/clock.mjs");
    const oracle = run([bun, "--preload", clock, cli, ...ordinaryArgs], fixture,
      { ...env, SEMCTX_FIXTURE_CAPTURED_AT: recorded.recordedAt });
    assert.deepEqual(indexed, oracle);
    assert.deepEqual(readIndex(database), directRows);
    assert.deepEqual(readFileSync(state), checkpoint);
    assert.deepEqual(fresh, run([...referenceCli, "status", "--json"]));
    console.log("Windows x64 installed private TypeScript: first directly exported type contracts match Bun report, SQLite and v3; readback and refusal effects passed");
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
