import assert from "node:assert/strict";
import { spawn, spawnSync, version, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const [binaryArg, configArg, verifyArg, priorArg, recordArg, ...extra] = process.argv.slice(2);
assert(binaryArg && configArg && extra.length === 0 && (verifyArg === undefined || verifyArg === "--verify"));
assert(priorArg === undefined || priorArg === "--prior");
assert(recordArg === undefined || (recordArg === "--record-first" && priorArg === "--prior" && verifyArg === "--verify"));
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(version, "1.4.3");
const binary = realpathSync.native(binaryArg);
const config = resolve(configArg);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");

const temp = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-capture-")));
const git = which("git");
assert(git);
const gitPath = dirname(git);
assert.equal(which("bun", { PATH: gitPath }), null);
assert.equal(which("node", { PATH: gitPath }), null);
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
env.PATH = gitPath;
env.GIT_CONFIG_GLOBAL = join(temp, "empty.gitconfig");
env.GIT_CONFIG_NOSYSTEM = "1";
writeFileSync(env.GIT_CONFIG_GLOBAL, "");

function snapshot(root) {
  return readdirSync(root, { recursive: true }).sort().map(name => {
    const path = join(root, name);
    const stat = statSync(path, { bigint: true });
    const hash = stat.isFile() ? createHash("sha256").update(readFileSync(path)).digest("hex") : null;
    return [name, hash, stat.mtimeNs.toString()];
  });
}

function run(cmd, args, cwd) {
  const result = spawnSync([cmd, ...args], { cwd, env, timeout: 30_000 });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  assert.equal(result.stderr.toString(), "");
  return result.stdout.toString();
}

try {
  const root = join(temp, "repository");
  mkdirSync(join(root, ".semctx"), { recursive: true });
  const fixtures = new Map([
    [".gitignore", ".semctx/\n"],
    ["tsconfig.json", JSON.stringify({ compilerOptions: { moduleResolution: "bundler", baseUrl: ".", paths: { "@domain/*": ["src/*"] } }, include: ["src/**/*.ts", "src/**/*.tsx"], exclude: ["src/private/**"] })],
    ["src/math.ts", "export function total(): number { return 42; }\n"],
    ["src/features/card.tsx", "export const Card = 'card';\n"],
    ["src/features/deep/leaf.ts", "export const leaf = 1;\n"],
    ["src/private/excluded.ts", "export const excluded = 1;\n"],
  ]);
  fixtures.set("src/cart.ts", 'import { total } from "@domain/math";\nexport function cartTotal(): number { return total(); }\n');
  for (const [name, contents] of fixtures) {
    const path = join(root, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, contents);
  }
  copyFileSync(config, join(root, ".semctx", "config.json"));
  const invokeGit = (...args) => run(git, ["-c", `core.hooksPath=${temp}`, ...args], root);
  invokeGit("init", "--quiet", "-b", "main");
  invokeGit("config", "core.autocrlf", "false");
  invokeGit("add", "-f", "--", ...fixtures.keys());
  invokeGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture");

  const firstFlags = ["index", "--legacy-typescript-index-preview", "--json"];
  const output = (exe, flags, cwd = root, runEnv = env) => {
    const result = spawnSync([exe, ...flags], { cwd, env: runEnv, timeout: 45_000 });
    return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
  };
  const verifyFlags = ["verify", "diff", "--format", "json", "--legacy-typescript-index-preview"];
  const priorFlags = ["status", "--json", "--legacy-typescript-index-preview", "--legacy-typescript-prior-preview"];
  const refuse = (flags, cwd = root) => {
    const before = snapshot(root);
    const result = output(binary, flags, cwd);
    if (flags.includes("--legacy-typescript-prior-preview")) {
      assert.equal(result.code, 2, result.err);
      assert.equal(result.out, "");
    } else {
      assert.equal(result.code, 1, result.err);
      assert.equal(result.out, "");
      assert.match(result.err, flags[0] === "verify"
        ? /LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED/u
        : /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
    }
    assert.deepEqual(snapshot(root), before);
  };
  const workspace = join(root, ".semctx");
  const database = join(workspace, "semctx.db");
  const initial = snapshot(root);
  if (priorArg) refuse(priorFlags);
  const reference = output(process.execPath, [cli, "index", "--json"]);
  assert.equal(reference.code, 0, reference.err);
  assert.equal(reference.err, "");
  const referenceSeal = JSON.parse(reference.out).freshnessSeal;
  const saved = join(temp, "reference.db");
  renameSync(database, saved);
  const files = tree => tree.filter(row => row[1] !== null);
  assert.deepEqual(files(snapshot(root)), files(initial));

  for (const flag of ["--record", "--summary"]) refuse([...firstFlags, flag]);
  const plain = output(binary, ["index", "--json"]);
  assert.equal(plain.code, 2, plain.err);
  for (const name of ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"]) {
    const path = join(workspace, name);
    writeFileSync(path, "already owned");
    refuse(firstFlags);
    rmSync(path);
  }

  const shell = process.env.ComSpec ?? process.env.COMSPEC;
  assert(shell);
  const refuseJunctions = flags => {
    const aliases = mkdtempSync(join(tmpdir(), "semctx-ts-first-alias-"));
    try {
      for (const [name, target, suffix] of [["leaf junction", root, ""], ["ancestor junction", temp, "repository"]]) {
        const alias = join(aliases, name);
        run(shell, ["/d", "/c", "mklink", "/J", alias, target], temp);
        try {
          refuse([...flags, "--root", join(alias, suffix)], temp);
        } finally {
          run(shell, ["/d", "/c", "rmdir", alias], temp);
        }
      }
    } finally {
      rmSync(aliases, { recursive: true, force: true });
    }
  };
  refuseJunctions(firstFlags);
  writeFileSync(join(root, "src", "math.ts"), "export function total(): number { return 73; }\n");
  refuse(firstFlags);
  const cleanSource = join(root, "src", "math.ts");
  writeFileSync(cleanSource, fixtures.get("src/math.ts"));
  const previousDay = new Date(Date.now() - 86400000);
  utimesSync(cleanSource, previousDay, previousDay);
  const clean = files(snapshot(root));

  const attempt = flags => {
    const child = spawn([binary, ...flags], { cwd: root, env, stdout: "pipe", stderr: "pipe" });
    return Promise.all([child.exited, new Response(child.stdout).text(), new Response(child.stderr).text()]);
  };
  const attempts = await Promise.all([attempt(firstFlags), attempt([...firstFlags, "--root", root])]);
  assert(attempts.filter(([code]) => code === 0).length <= 1, JSON.stringify(attempts));
  for (const [code, rejectedOut, rejectedErr] of attempts.filter(([code]) => code !== 0)) {
    assert.equal(code, 1, rejectedErr);
    assert.equal(rejectedOut, "");
    assert.match(rejectedErr, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
  }
  if (attempts.every(([code]) => code !== 0)) {
    assert.deepEqual(files(snapshot(root)), clean);
    attempts.push(await attempt(firstFlags));
  }
  const success = attempts.find(([code]) => code === 0);
  assert(success, JSON.stringify(attempts));
  const [, out, err] = success;
  assert.equal(err, "");
  const actualSeal = JSON.parse(out).freshnessSeal;
  assert(Date.parse(actualSeal.indexedAt) >= Date.parse(referenceSeal.indexedAt));
  const clockFields = ["indexedAt", "planeAIndexSnapshotHash", "sealHash"];
  const normalize = raw => clockFields.reduce((text, key) => {
    assert.equal(typeof actualSeal[key], "string");
    assert.equal(typeof referenceSeal[key], "string");
    return text.replaceAll(actualSeal[key], referenceSeal[key]);
  }, raw);
  assert.equal(normalize(out), reference.out);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
  assert.deepEqual(files(snapshot(root)).filter(row => row[0].replaceAll("\\", "/") !== ".semctx/semctx.db"), clean);

  const inspect = path => {
    const db = new Database(path, { readonly: true });
    try {
      return {
        rows: Object.fromEntries(["nodes", "edges", "evidence", "claims"].map(table => [table, db.query(`SELECT * FROM ${table} ORDER BY id`).all()])),
        meta: Object.fromEntries(db.query("SELECT key,value FROM meta").all().map(row => [row.key, row.value])),
      };
    } finally { db.close(); }
  };
  const indexed = inspect(database);
  const expected = inspect(saved);
  assert.deepEqual(indexed.rows, expected.rows);
  assert.equal(Object.keys(indexed.meta).length, 10);
  assert.deepEqual(Object.fromEntries(Object.entries(indexed.meta).map(([key, value]) => [key, normalize(value)])), expected.meta);
  const written = snapshot(root);
  if (priorArg) refuse(priorFlags);
  const status = output(binary, ["status", "--json", "--legacy-typescript-index-preview"]);
  assert.equal(status.code, 0, status.err);
  assert.equal(JSON.parse(status.out).verdict, "FRESH");
  assert.deepEqual(status, output(process.execPath, [cli, "status", "--json"]));
  assert.deepEqual(snapshot(root), written);
  refuse(firstFlags);
  if (verifyArg) {
    const implicit = output(binary, verifyFlags);
    assert.deepEqual(snapshot(root), written);
    const explicit = output(binary, [...verifyFlags, "--root", root], temp);
    assert.deepEqual(snapshot(root), written);
    const referenceVerify = output(process.execPath, [cli, "verify", "diff", "--format", "json"]);
    assert.equal(referenceVerify.code, 0, referenceVerify.err);
    const report = JSON.parse(referenceVerify.out);
    assert.equal(report.verdict, "PASS");
    assert.deepEqual(report.unknowns, ["No changes detected in the diff."]);
    assert.deepEqual(implicit, referenceVerify);
    assert.deepEqual(explicit, referenceVerify);
    refuse([...verifyFlags, "--record"]);
    refuse([...verifyFlags, "--base", "HEAD"]);
    refuseJunctions(verifyFlags);
    for (const name of ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"]) {
      const sidecar = join(workspace, name);
      writeFileSync(sidecar, "already owned");
      refuse(verifyFlags);
      rmSync(sidecar);
    }
    writeFileSync(cleanSource, "export function total(): number { return 73; }\n");
    refuse(verifyFlags);
    writeFileSync(cleanSource, fixtures.get("src/math.ts"));
  }
  const baseline = join(workspace, "verification-state.json");
  if (recordArg) renameSync(database, join(temp, "unrecorded.db"));
  const referenceRecord = output(process.execPath, [cli, "index", "--record", "--json"]);
  assert.equal(referenceRecord.code, 0, referenceRecord.err);
  if (recordArg) {
    const historic = { database: join(temp, "bun-record.db"), baseline: join(temp, "bun-record.json") };
    const expectedRecord = JSON.parse(referenceRecord.out);
    const expectedStatus = output(process.execPath, [cli, "status", "--json"]);
    assert.equal(expectedStatus.code, 0, expectedStatus.err);
    renameSync(database, historic.database);
    renameSync(baseline, historic.baseline);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json"]);
    const recordFlags = [...firstFlags, "--record", "--legacy-typescript-record-preview"];
    const before = files(snapshot(root));
    const actual = output(binary, recordFlags);
    assert.equal(actual.code, referenceRecord.code, actual.err);
    assert.equal(actual.err, referenceRecord.err);
    const recorded = JSON.parse(actual.out);
    assert.deepEqual(recorded.verification, expectedRecord.verification);
    assert.equal(recorded.verification.report.verdict, "PASS");
    assert.deepEqual(recorded.verification.report.unknowns, ["No changes detected in the diff."]);
    assert(Date.parse(recorded.freshnessSeal.indexedAt) >= Date.parse(expectedRecord.freshnessSeal.indexedAt));
    const normalizeRecord = raw => clockFields.reduce(
      (text, key) => text.replaceAll(recorded.freshnessSeal[key], expectedRecord.freshnessSeal[key]), raw,
    );
    assert.equal(normalizeRecord(actual.out), referenceRecord.out);
    const recordedDb = inspect(database);
    const referenceDb = inspect(historic.database);
    assert.deepEqual(recordedDb.rows, referenceDb.rows);
    assert.equal(Object.keys(recordedDb.meta).length, 10);
    assert.deepEqual(
      Object.fromEntries(Object.entries(recordedDb.meta).map(([key, value]) => [key, normalizeRecord(value)])),
      referenceDb.meta,
    );
    const recordedBaseline = readFileSync(baseline, "utf8");
    assert.equal(JSON.parse(recordedBaseline).recordedAt, recorded.freshnessSeal.indexedAt);
    assert.equal(normalizeRecord(recordedBaseline), readFileSync(historic.baseline, "utf8"));
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
    assert.deepEqual(files(snapshot(root)).filter(row => ![
      ".semctx/semctx.db", ".semctx/verification-state.json",
    ].includes(row[0].replaceAll("\\", "/"))), before);
    const after = snapshot(root);
    const read = output(binary, priorFlags);
    assert.equal(read.code, expectedStatus.code, read.err);
    assert.equal(read.err, expectedStatus.err);
    assert.equal(normalizeRecord(read.out), expectedStatus.out);
    assert.deepEqual(snapshot(root), after);
    refuse(recordFlags);
    renameSync(database, join(temp, "rust-record.db"));
    refuse(recordFlags);
    renameSync(baseline, join(temp, "rust-record.json"));
    const shimDir = join(temp, "late Git source edit");
    mkdirSync(shimDir);
    const shim = join(shimDir, "git.exe");
    const rustc = which("rustc");
    assert(rustc);
    const compile = spawnSync([rustc, "--edition=2024", "-o", shim, join(import.meta.dir, "windows-record-git-shim.rs")], {
      timeout: 60_000,
    });
    assert.equal(compile.exitCode, 0, compile.stderr.toString());
    const updater = join(temp, "mutate-test-metadata.mjs");
    writeFileSync(updater, [
      'import { Database } from "bun:sqlite";',
      'const [path, key] = process.argv.slice(2);',
      'const database = new Database(path, { readwrite: true, create: false });',
      'try { database.query("UPDATE meta SET value = ? WHERE key = ?").run("mutated by test", key); }',
      'finally { database.close(); }',
    ].join("\n"));
    const partial = (mode, expectedCause, workspaceNames = ["config.json", "semctx.db"]) => {
      const marker = join(temp, `record-interference-${mode}`);
      const result = output(binary, recordFlags, root, {
        ...env,
        PATH: shimDir,
        SEMC_TS_SHIM_GIT: git,
        SEMC_TS_SHIM_SOURCE: cleanSource,
        SEMC_TS_SHIM_MARKER: marker,
        SEMC_TS_SHIM_MODE: mode,
        SEMC_TS_SHIM_BUN: process.execPath,
        SEMC_TS_SHIM_UPDATER: updater,
      });
      assert(readdirSync(temp).includes(`record-interference-${mode}`), JSON.stringify(result));
      assert.equal(readFileSync(marker, "utf8"), "ran");
      assert.equal(result.code, 1, result.err);
      assert.match(result.err, /index rebuilt but evidence was not recorded/u);
      const details = JSON.parse(result.out);
      assert.equal(details.indexRebuilt, true);
      assert.equal(details.evidenceRecorded, false);
      assert.match(details.cause, expectedCause);
      assert.deepEqual(readdirSync(workspace).sort(), workspaceNames);
    };
    partial("source", /tracked content differs|inputs changed/u);
    assert.equal(readFileSync(cleanSource, "utf8"), "export function total(): number { return 73; }\n");
    writeFileSync(cleanSource, fixtures.get("src/math.ts"));
    rmSync(database);
    for (const key of ["indexed_at", "edge_count"]) {
      partial(key, /rebuilt index metadata differs/u);
      assert.equal(inspect(database).meta[key], "mutated by test");
      rmSync(database);
    }
    partial("wal", /checkpointed database alone/u, ["config.json", "semctx.db", "semctx.db-wal"]);
    assert.equal(readFileSync(join(workspace, "semctx.db-wal"), "utf8"), "racing WAL");
    rmSync(join(workspace, "semctx.db-wal"));
    rmSync(database);
    renameSync(historic.database, database);
    renameSync(historic.baseline, baseline);
    console.log("Windows x64 TypeScript v1 first Rust --record: exact Bun report, SQLite rows, ten metadata and v3 with generation clock normalized, exact prior reader and no extra file writes");
    console.log("Windows x64 TypeScript v1 interrupted recording: source drift, altered indexed_at and edge_count, and WAL leave the index in place and no v3");
  }
  const baselineBytes = readFileSync(baseline, "utf8");
  const state = JSON.parse(baselineBytes);
  assert.equal(state.version, 3);
  assert.equal(state.verdict, "PASS");
  if (verifyArg) {
    refuse(verifyFlags);
    console.log("Windows x64 TypeScript v1: exact Bun clean verify diff JSON over first Rust index, without writes; junction, sidecar, dirty-source, range, record and genuine v3 refusals");
  }
  if (priorArg) {
    const expectedPrior = output(process.execPath, [cli, "status", "--json"]);
    const writtenPrior = snapshot(root);
    assert.equal(expectedPrior.code, 0, expectedPrior.err);
    const report = JSON.parse(expectedPrior.out);
    assert.equal(report.verdict, "FRESH");
    assert.equal(report.freshnessSeal.indexedAt, state.recordedAt);
    refuseJunctions(priorFlags);
    assert.deepEqual(output(binary, priorFlags), expectedPrior);
    assert.deepEqual(output(binary, [...priorFlags, "--root", root], temp), expectedPrior);
    assert.deepEqual(snapshot(root), writtenPrior);
    refuseJunctions(priorFlags);
    for (const [field, value] of [["verdict", "WARN"], ["recordedAt", "2000-01-01T00:00:00.000Z"]]) {
      writeFileSync(baseline, baselineBytes.replace(JSON.stringify(state[field]), JSON.stringify(value)));
      refuse(priorFlags);
    }
    writeFileSync(baseline, "{");
    refuse(priorFlags);
    writeFileSync(baseline, baselineBytes);
    for (const name of ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"]) {
      const sidecar = join(workspace, name);
      writeFileSync(sidecar, "already owned");
      refuse(priorFlags);
      rmSync(sidecar);
    }
    writeFileSync(cleanSource, "export function total(): number { return 73; }\n");
    refuse(priorFlags);
    writeFileSync(cleanSource, fixtures.get("src/math.ts"));
    invokeGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "changed HEAD only");
    refuse(priorFlags);
    console.log("Windows x64 TypeScript v1: exact Bun FRESH from authentic same-generation v3, no writes, and absent, altered, stale or unsafe evidence refused");
  }
  renameSync(database, join(temp, "recorded.db"));
  refuse(firstFlags);
  console.log("Windows x64 TypeScript v1 first index: exact Bun JSON and SQLite with the capture clock normalized, FRESH status, no-clobber, junction, dirty-source, sidecar and genuine v3 refusals");
} finally {
  rmSync(temp, { recursive: true, force: true });
}
