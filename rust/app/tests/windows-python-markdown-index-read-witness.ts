import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import defaults from "../../../packages/core/src/config-defaults-v1.json";
import { canonicalJson, digestCanonical } from "../../../packages/plane-a-internal/src/index";

const [candidate, ...options] = process.argv.slice(2);
const firstRecord = options.at(-1) === "--first-record";
if (firstRecord) options.pop();
const [featureOff, ...extra] = options;
assert(candidate && extra.length === 0);
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(Bun.version, "1.4.3");
const native = realpathSync.native(candidate);
const control = featureOff === undefined ? undefined : realpathSync.native(featureOff);
const gitPath = Bun.which("git");
assert(gitPath);
const git = gitPath;
const gitOnly = dirname(git);
assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
assert.equal(Bun.which("node", { PATH: gitOnly }), null);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-mixed-windows-read-")));
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => /^(?:SystemRoot|SystemDrive|WINDIR|ComSpec|PATHEXT)$/iu.test(name)));
Object.assign(env, {
  PATH: gitOnly, USERPROFILE: scratch, TEMP: scratch, TMP: scratch, NO_COLOR: "1",
  GIT_CONFIG_GLOBAL: join(scratch, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
  GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
});

function run(root: string, command: string[]) {
  const result = Bun.spawnSync(command, { cwd: root, env, stdin: "ignore", timeout: 45_000 });
  return { exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function requireExit(exit: number, reply: ReturnType<typeof run>) {
  assert.equal(reply.exit, exit, reply.stdout + reply.stderr);
}

const pinnedFixtures = {
  md: { head: "f187852239b3b3fa3bf207cbc8e8cdaf195c062e", tree: "6931ab5a81d1cdb18cc7b9208b5aba92206dfc51" },
  mdx: { head: "be1e4626c9478faed7ed724b64c322508b526a23", tree: "24f320dac359239fd10e56f97ac064aeb852b4c3" },
};

try {
  writeFileSync(join(scratch, "gitconfig"), "");
  for (const extension of ["md", "mdx"] as const) {
    const root = join(scratch, "fixture parent", `mixed-${extension}`);
    const workspace = join(root, ".semctx");
    const document = `README.${extension}`;
    const state = join(workspace, "verification-state.json");
    const database = join(workspace, "semctx.db");
    mkdirSync(workspace, { recursive: true });
    function gitCommand(...args: string[]) {
      const result = run(root, [git, "-c", "maintenance.auto=false", ...args]);
      requireExit(0, result);
      return result.stdout.trim();
    }
    gitCommand("init", "--template=", "--object-format=sha1", "-qb", "main");
    mkdirSync(join(root, ".git", "info"), { recursive: true });
    writeFileSync(join(root, ".git", "info", "exclude"), "/.semctx/\n");
    gitCommand("config", "core.autocrlf", "false");
    gitCommand("config", "diff.autoRefreshIndex", "false");
    const config = {
      ...defaults, version: 2, selectionMode: "globs-v1", docsDirs: [],
      include: [`**/*.${extension}`, "**/*.py"],
      languages: { typescript: "off", python: "on", markdown: "on", sql: "off" },
    };
    writeFileSync(join(workspace, "config.json"), JSON.stringify(config));
    writeFileSync(join(root, document), "# Example\n\nProject notes.\n");
    writeFileSync(join(root, "main.py"), "def answer():\n    return 40\n");
    writeFileSync(join(root, "pyproject.toml"),
      '[project]\nname = "fixture"\nversion = "1.0.0"\ndescription = "Example Python package"\n');
    gitCommand("add", "-f", "--", document, "main.py", "pyproject.toml");
    gitCommand("-c", "core.hooksPath=" + join(scratch, "no-hooks"), "-c", "user.name=Fixture",
      "-c", "user.email=fixture@example.test", "-c", "commit.gpgsign=false", "commit", "-qm", "base");
    const pinned = pinnedFixtures[extension];
    assert.equal(gitCommand("rev-parse", "--verify", "HEAD"), pinned.head);
    assert.equal(gitCommand("rev-parse", "--verify", "HEAD^{tree}"), pinned.tree);

    function snapshot(): [string, bigint, bigint, bigint, Buffer][] {
      const names = [".git/index", ".git/config", ".git/HEAD", ".git/refs/heads/main", ".git/info/exclude",
        document, "main.py", "pyproject.toml", ...readdirSync(workspace).sort().map(name => join(".semctx", name))];
      return names.map(name => {
        const path = join(root, name);
        const info = lstatSync(path, { bigint: true });
        assert(info.isFile(), path);
        return [name, info.ino, info.mode, info.mtimeNs, readFileSync(path)];
      });
    }
    const record = ["index", "--record", "--json"];
    const initial = snapshot();
    const refusal = {
      exit: 2, stdout: "", stderr: "semctx: command or repository outside native preview scope\n",
    };
    if (!firstRecord) {
      assert.deepEqual(run(root, [native, ...record]), refusal);
      assert.deepEqual(snapshot(), initial);
    }
    if (control !== undefined) {
      assert.deepEqual(run(root, [control, ...record]), refusal);
      assert.deepEqual(snapshot(), initial);
    }

    function firstPublication(reply: ReturnType<typeof run>) {
      requireExit(0, reply);
      assert.equal(reply.stderr, "");
      const payload = JSON.parse(reply.stdout);
      assert.equal(payload.verification.recorded, true);
      assert.equal(payload.verification.report.verdict, "PASS");
      const seal = payload.freshnessSeal;
      const v3 = readFileSync(state, "utf8");
      const stateBody = JSON.parse(v3);
      assert.equal(stateBody.version, 3);
      assert.equal(stateBody.verdict, "PASS");
      assert.equal(stateBody.recordedAt, seal.indexedAt);
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
      using db = new Database(database, { readonly: true });
      const metadata = db.query<{ key: string; value: string }, []>("SELECT key, value FROM meta").all();
      assert.equal(metadata.length, 10);
      const plane = JSON.parse(metadata.find(row => row.key === "plane_a_index_snapshot_v1")!.value);
      const planeHash = digestCanonical(plane);
      assert.equal(planeHash, seal.planeAIndexSnapshotHash);
      assert.equal(planeHash, seal.indexedPlaneAIndexSnapshotHash);
      const { sealHash, ...sealInput } = seal;
      const sealDigest = new Bun.CryptoHasher("sha256").update("semctx:control-freshness-seal:v1\0")
        .update(canonicalJson(sealInput)).digest("hex");
      assert.equal(sealHash, `sha256:${sealDigest}`);
      const tables = db.query<{ name: string }, []>("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").all();
      const rows = Object.fromEntries(tables.map(({ name }) => [name, db.query(`SELECT * FROM "${name}"`).all()
        .map(row => canonicalJson(row)).sort()]));
      return canonicalJson({stdout: reply.stdout, v3, rows}).replaceAll(seal.indexedAt, "<time>")
        .replaceAll(sealHash, "<seal>").replaceAll(planeHash, "<plane>");
    }

    const reference = run(root, [process.execPath, cli, ...record]);
    requireExit(0, reference);
    if (firstRecord) {
      const expected = firstPublication(reference);
      rmSync(database);
      rmSync(state);
      assert.deepEqual(snapshot(), initial);
      writeFileSync(state, "incumbent");
      const ownedElsewhere = snapshot();
      assert.deepEqual(run(root, [native, ...record]), refusal);
      assert.deepEqual(snapshot(), ownedElsewhere);
      rmSync(state);
      assert.deepEqual(firstPublication(run(root, [native, ...record])), expected);
      const published = new Set([join(".semctx", "semctx.db"), join(".semctx", "verification-state.json")]);
      assert.deepEqual(snapshot().filter(([name]) => !published.has(name)), initial);
    }
    const before = snapshot();
    for (const [command, code] of [["status", 0], ["index-health", 2]] as const) {
      for (const format of [[], ["--json"]]) {
        const args = [command, ...format];
        const expected = run(root, [process.execPath, cli, ...args]);
        requireExit(code, expected);
        assert(expected.stdout && !expected.stderr);
        assert.deepEqual(run(root, [native, ...args]), expected);
        if (control !== undefined) {
          const refused = run(root, [control, ...args]);
          requireExit(2, refused);
          assert.equal(refused.stdout, "");
        }
        assert.deepEqual(snapshot(), before);
      }
    }
    assert.deepEqual(run(root, [native, ...record]), refusal);
    assert.deepEqual(snapshot(), before);
    function refusesInputs() {
      const current = snapshot();
      for (const command of ["status", "index-health"]) {
        for (const format of [[], ["--json"]]) {
          const refusal = run(root, [native, command, ...format]);
          requireExit(2, refusal);
          assert.equal(refusal.stdout, "");
          assert.equal(refusal.stderr, "semctx: command or repository outside native preview scope\n");
          assert.deepEqual(snapshot(), current);
        }
      }
    }

    const valid = readFileSync(state, "utf8");
    const cleanDatabase = readFileSync(database);
    writeFileSync(state, valid.replace('"PASS"', '"WARN"'));
    assert.notEqual(readFileSync(state, "utf8"), valid);
    refusesInputs();
    writeFileSync(state, valid);

    {
      using writer = new Database(database, { readwrite: true });
      const metadata = writer.query("SELECT key, value FROM meta ORDER BY key").all();
      assert.equal(writer.query("UPDATE nodes SET name = 'changed document fact' WHERE kind = 'document'").run().changes, 1);
      assert.deepEqual(writer.query("SELECT key, value FROM meta ORDER BY key").all(), metadata);
      assert.deepEqual(writer.query("PRAGMA integrity_check").get(), { integrity_check: "ok" });
    }
    assert.notDeepEqual(readFileSync(database), cleanDatabase);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
    refusesInputs();
    writeFileSync(database, cleanDatabase);

    const walWriter = new Database(database, { readwrite: true });
    try {
      assert.deepEqual(walWriter.query("PRAGMA journal_mode = WAL").get(), { journal_mode: "wal" });
      walWriter.exec("PRAGMA wal_autocheckpoint = 0");
      assert.equal(walWriter.query("UPDATE nodes SET name = 'pending WAL document fact' WHERE kind = 'document'").run().changes, 1);
      assert(lstatSync(database + "-wal").size > 32);
      refusesInputs();
      assert.deepEqual(walWriter.query("PRAGMA journal_mode = DELETE").get(), { journal_mode: "delete" });
    } finally {
      walWriter.close();
    }
    assert(!existsSync(database + "-wal"));
    rmSync(database + "-shm", { force: true });
    writeFileSync(database, cleanDatabase);

    const junctionTarget = join(root, ".git", "mixed-workspace-target");
    renameSync(workspace, junctionTarget);
    symlinkSync(junctionTarget, workspace, "junction");
    try {
      const junction = lstatSync(workspace, { bigint: true });
      assert(junction.isSymbolicLink());
      assert.equal(realpathSync.native(workspace), realpathSync.native(junctionTarget));
      refusesInputs();
      const retained = lstatSync(workspace, { bigint: true });
      assert(retained.isSymbolicLink());
      assert.deepEqual([retained.ino, retained.mtimeNs], [junction.ino, junction.mtimeNs]);
      assert.equal(realpathSync.native(workspace), realpathSync.native(junctionTarget));
    } finally {
      rmSync(workspace);
      renameSync(junctionTarget, workspace);
    }
    const restored = snapshot();
    const expected = run(root, [process.execPath, cli, "status", "--json"]);
    requireExit(0, expected);
    assert.deepEqual(run(root, [native, "status", "--json"]), expected);
    assert.deepEqual(snapshot(), restored);
    console.log(`Windows x64 Python+${extension} status and index-health matched Bun at ${pinned.head} (${pinned.tree})`);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
