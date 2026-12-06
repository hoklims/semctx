import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { digestCanonical } from "@semantic-context/core";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const [binary, ...extra] = process.argv.slice(2);
const git = Bun.which("git");
assert(binary && extra.length === 0 && git);
assert.equal(Bun.version, "1.4.3");
const native = resolve(binary);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-setup-text-")));

function snapshot(root: string, publication = false): unknown[] {
  return readdirSync(root).sort().map(name => {
    const path = join(root, name);
    const stat = lstatSync(path, { bigint: true });
    const contents = stat.isDirectory() ? snapshot(path, publication)
      : publication && name === "semctx.db" ? null : readFileSync(path).toString("base64");
    return publication ? [name, stat.mode, contents] : [name, stat.mode, stat.ino, stat.mtimeNs, contents];
  });
}

function indexContents(path: string) {
  const database = new Database(path, { readonly: true });
  try {
    const schema = database.query("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
      .all() as { type: string; name: string; sql: string }[];
    const rows = new Map<string, unknown>();
    for (const { type, name } of schema) {
      if (type !== "table" || name === "meta") continue;
      const literal = '"' + name.replaceAll('"', '""') + '"';
      rows.set(name, database.query(`SELECT * FROM ${literal}`).all()
        .map(row => JSON.stringify(row)).sort());
    }
    const meta = new Map((database.query("SELECT key, value FROM meta ORDER BY key")
      .all() as { key: string; value: string }[]).map(({ key, value }) => [key, value] as const));
    const clock = meta.get("indexed_at");
    const controlKey = "control_index_snapshot_v1";
    const planeKey = "plane_a_index_snapshot_v1";
    const rawControl = meta.get(controlKey);
    const rawPlane = meta.get(planeKey);
    assert(clock && rawControl && rawPlane);
    assert.match(clock, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/u);
    const control = JSON.parse(rawControl);
    const plane = JSON.parse(rawPlane);
    assert.equal(control.capturedAt, clock);
    assert.equal(plane.capturedAt, clock);
    const hash = digestCanonical(plane);
    assert.equal(control.planeAIndexSnapshotHash, hash);
    const redactClock = (raw: string) => {
      const field = `"capturedAt":${JSON.stringify(clock)}`;
      assert.equal(raw.split(field).length, 2);
      return raw.replace(field, '"capturedAt":"<indexed time>"');
    };
    const normalizedPlane = redactClock(rawPlane);
    const hashField = `"planeAIndexSnapshotHash":"${hash}"`;
    assert.equal(rawControl.split(hashField).length, 2);
    meta.set("indexed_at", "<indexed time>");
    meta.set(planeKey, normalizedPlane);
    meta.set(controlKey, redactClock(rawControl).replace(hashField,
      `"planeAIndexSnapshotHash":"${digestCanonical(JSON.parse(normalizedPlane))}"`));
    return { schema, rows, meta };
  } finally { database.close(); }
}

try {
  const gitConfig = join(scratch, "gitconfig");
  writeFileSync(gitConfig, "");
  const environment = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !/^(?:GIT$|GIT_|GCM_|SEMCTX_)/iu.test(name)),
  );
  const env = {
    ...environment, PATH: dirname(git), NO_COLOR: "1",
    GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
  };
  assert.equal(Bun.which("bun", env), null);
  for (const [conflict, relative] of [[false, false], [true, false], [false, true], [true, true]]) {
    const name = `fixture ${conflict ? "conflict" : "clean"}${relative ? " relative" : ""}`;
    const root = join(scratch, name);
    const setupRoot = relative ? name : root;
    const setupCwd = relative ? scratch : root;
    mkdirSync(root);
    function run(command: string[], cwd = root) {
      const result = Bun.spawnSync(command, { cwd, env, stdout: "pipe", stderr: "pipe", timeout: 15_000 });
      assert.equal(result.signalCode, undefined, command.join(" "));
      return { exit: result.exitCode, stdout: result.stdout, stderr: result.stderr };
    }
    const gitCommand = (...args: string[]) => {
      const result = run([git, ...args]);
      assert.equal(result.exit, 0, result.stderr.toString());
    };
    gitCommand("init", "--template=", "-q");
    gitCommand("config", "maintenance.auto", "false");
    gitCommand("config", "core.autocrlf", "false");
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    writeFileSync(join(root, "schema.sql"), "CREATE TABLE account (id integer);\n");
    gitCommand("add", "-f", ".gitignore", "schema.sql");
    gitCommand("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "commit.gpgsign=false", "commit", "-qm", "seed");
    if (conflict) writeFileSync(join(root, ".semctx"), "fixture conflict");
    const before = snapshot(root);
    const args = ["setup", "--dry-run", "--root", setupRoot];
    const reference = run([process.execPath, cli, ...args], setupCwd);
    assert.equal(reference.exit, conflict ? 1 : 0, reference.stderr.toString());
    assert.deepEqual(snapshot(root), before);
    assert.deepEqual(run([native, ...args], setupCwd), reference);
    assert.deepEqual(snapshot(root), before);

    const setup = ["setup", "--root", setupRoot];
    const gitIndex = readFileSync(join(root, ".git", "index"));
    const trackedSource = readFileSync(join(root, "schema.sql"));
    const referenceSetup = run([process.execPath, cli, ...setup], setupCwd);
    assert.equal(referenceSetup.exit, conflict ? 1 : 0, referenceSetup.stderr.toString());
    if (conflict) {
      assert.deepEqual(snapshot(root), before);
      assert.deepEqual(run([native, ...setup], setupCwd), referenceSetup);
      assert.deepEqual(snapshot(root), before);
      continue;
    }
    const workspace = join(root, ".semctx");
    const observe = () => ({
      index: indexContents(join(workspace, "semctx.db")),
      workspace: snapshot(workspace, true),
      ignore: readFileSync(join(root, ".gitignore")),
      gitIndex: readFileSync(join(root, ".git", "index")),
      source: readFileSync(join(root, "schema.sql")),
    });
    const expected = observe();
    assert.deepEqual(expected.gitIndex, gitIndex);
    assert.deepEqual(expected.source, trackedSource);
    assert.equal(expected.workspace.some(row => Array.isArray(row) && row[0] === "verification-state.json"), false);
    rmSync(workspace, { recursive: true });
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    assert.deepEqual(run([native, ...setup], setupCwd), referenceSetup);
    assert.deepEqual(observe(), expected);
    assert.deepEqual(readFileSync(join(root, ".git", "index")), gitIndex);
    assert.deepEqual(readFileSync(join(root, "schema.sql")), trackedSource);

    gitCommand("add", ".gitignore");
    gitCommand("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "commit.gpgsign=false", "commit", "-qm", "setup ignore rules");
    mkdirSync(join(root, ".git", "info"), { recursive: true });
    writeFileSync(join(root, ".git", "info", "exclude"), ".semctx/\n");
    const notes = join(workspace, "semantic", "goals.sem");
    writeFileSync(notes, "# Fixture notes to retain\n");
    const recorded = run([process.execPath, cli, "index", "--record", "--json"]);
    assert.equal(recorded.exit, 0, recorded.stderr.toString());
    const preserved = () => ({
      ignore: readFileSync(join(root, ".gitignore")),
      gitIndex: readFileSync(join(root, ".git", "index")),
      source: readFileSync(join(root, "schema.sql")),
      workspace: snapshot(workspace).filter(row => Array.isArray(row) && row[0] !== "semctx.db"),
    });
    const retained = preserved();
    const referenceRerun = run([process.execPath, cli, ...setup], setupCwd);
    assert.equal(referenceRerun.exit, 0, referenceRerun.stderr.toString());
    assert(referenceRerun.stdout.toString().includes("config    existing, kept\n  ok semantic  already present\n  ·· index     analyzing"));
    const expectedRerun = observe();
    assert.deepEqual(preserved(), retained);
    assert.deepEqual(run([native, ...setup], setupCwd), referenceRerun);
    assert.deepEqual(observe(), expectedRerun);
    assert.deepEqual(preserved(), retained);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
