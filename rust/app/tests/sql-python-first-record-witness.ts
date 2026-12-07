import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { chmodSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import defaults from "../../../packages/core/src/config-defaults-v1.json";
import { canonicalJson, digestCanonical } from "../../../packages/plane-a-internal/src/index";

const [binary, mode, ...extra] = process.argv.slice(2);
assert(binary && extra.length === 0 && (mode === undefined || mode === "--ordinary-preview" || mode === "--ordinary-disabled"));
const native = resolve(binary);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|SEMCTX_)/u.test(name)));
Object.assign(env, {
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1",
  GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z", GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z",
  NO_COLOR: "1",
});
const args = ["index", "--record", "--json"];
const temporary = mkdtempSync(join(tmpdir(), "semctx-sql-python-"));
const root = join(temporary, "mixed");
const workspace = join(root, ".semctx");
const configuration = join(workspace, "config.json");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const sql = "CREATE TABLE account (id integer primary key);\n";
const python = "def answer():\n    return 40\n";
const gitOnly = join(temporary, "git-only");
const git = Bun.which("git");
assert(git);
const gitBinary: string = git;
const config = {
  ...defaults, version: 2, selectionMode: "globs-v1", docsDirs: [],
  include: ["**/*.sql", "**/*.py"],
  languages: { typescript: "off", python: "on", markdown: "off", sql: "on" },
};

type Companion = "sql" | "md" | "mdx";
const projectManifest = '[project]\nname = "fixture"\nversion = "1.0.0"\n';

function fixture(companion: Companion = "sql", manifest?: string) {
  rmSync(root, { force: true, recursive: true });
  rmSync(gitOnly, { force: true, recursive: true });
  mkdirSync(workspace, { recursive: true });
  mkdirSync(gitOnly);
  const companionPath = companion === "sql" ? "migrations/schema.sql" : `README.${companion}`;
  if (companion === "sql") mkdirSync(join(root, "migrations"));
  const projected = companion === "sql" ? config : {
    ...config,
    include: [`**/*.${companion}`, "**/*.py"],
    languages: { ...config.languages, markdown: "on", sql: "off" },
  };
  writeFileSync(configuration, JSON.stringify(projected));
  writeFileSync(join(root, "main.py"), python);
  writeFileSync(join(root, companionPath), companion === "sql" ? sql : "# Example\n\nProject notes.\n");
  symlinkSync(gitBinary, join(gitOnly, "git"));
  function runGit(...gitArgs: string[]) {
    const result = Bun.spawnSync([gitBinary, "-c", "maintenance.auto=false", ...gitArgs], { cwd: root, env });
    assert.equal(result.exitCode, 0, result.stderr.toString());
  }
  runGit("init", "--template=", "-q", "-b", "main");
  mkdirSync(join(root, ".git", "hooks"));
  mkdirSync(join(root, ".git", "info"), { recursive: true });
  writeFileSync(join(root, ".git", "info", "exclude"), "/.semctx/\n");
  runGit("config", "core.autocrlf", "false");
  if (manifest !== undefined) writeFileSync(join(root, "pyproject.toml"), manifest);
  runGit("add", "-f", "--", "main.py", companionPath, ...(manifest === undefined ? [] : ["pyproject.toml"]));
  runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "mixed");
  return companionPath;
}

function record(reference = false, ordinary = false) {
  const cmd = reference
    ? [process.execPath, cli, ...args]
    : [native, ...args, ...(ordinary ? [] : ["--sql-python-first-record-preview"])];
  return Bun.spawnSync(cmd, { cwd: root, env: { ...env, PATH: gitOnly } });
}

const reads = [["status"], ["index-health"], ["verify", "diff"]] as const;

function read(reference: boolean, command: readonly string[], json: boolean) {
  const cmd = reference ? [process.execPath, cli] : [native];
  return Bun.spawnSync([...cmd, ...command, ...(json ? ["--json"] : [])], {
    cwd: root, env: { ...env, PATH: gitOnly },
  });
}

function retainedInputs(companionPath: string, manifest?: string) {
  return [".git/index", ".git/config", ".git/HEAD", ".git/refs/heads/main", ".git/info/exclude",
    ".semctx/config.json", "main.py", companionPath,
    ...(manifest === undefined ? [] : ["pyproject.toml"])].map(name => {
    const path = join(root, name);
    const stat = lstatSync(path, { bigint: true });
    assert(stat.isFile(), name);
    return [stat.ino, stat.mode, stat.mtimeNs, readFileSync(path)];
  });
}

function observed(reference: boolean, repeat = false, companion: Companion = "sql", manifest?: string) {
  const companionPath = fixture(companion, manifest);
  const markdown = companion !== "sql";
  const inputs = markdown ? retainedInputs(companionPath, manifest) : undefined;
  let seededAt: string | undefined;
  if (repeat) {
    const first = record(reference, true);
    assert.equal(first.exitCode, 0, first.stderr.toString());
    seededAt = JSON.parse(first.stdout.toString()).freshnessSeal.indexedAt;
    const store = new Database(database, { readwrite: true });
    try {
      store.query("INSERT INTO task_frames VALUES (?, ?, ?, ?)").run("task-repeat", "Inspect migration", "{}", "2026-01-01T00:00:00Z");
      store.query("INSERT INTO context_packs VALUES (?, ?, ?, ?)").run("pack-repeat", "task-repeat", "{}", "2026-01-01T00:00:00Z");
    } finally {
      store.close();
    }
    const before = [configuration, database, state].map(path => readFileSync(path));
    const refused = record();
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.match(refused.stderr.toString(), /requires an absent generation and verification state/u);
    assert.deepEqual([configuration, database, state].map(path => readFileSync(path)), before);
  }
  const result = record(reference, repeat || markdown);
  if (inputs) assert.deepEqual(retainedInputs(companionPath, manifest), inputs);
  assert.equal(result.exitCode, 0, result.stderr.toString());
  assert.equal(result.stderr.toString(), "");
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
  const payload = JSON.parse(result.stdout.toString());
  const seal = payload.freshnessSeal;
  const verification = JSON.parse(readFileSync(state, "utf8"));
  assert.equal(verification.version, 3);
  assert.equal(verification.verdict, "PASS");
  assert.equal(verification.recordedAt, seal.indexedAt);
  if (seededAt !== undefined) assert(Date.parse(seededAt) < Date.parse(seal.indexedAt));
  const db = new Database(database, { readonly: true });
  try {
    const meta = Object.fromEntries(db.query<{ key: string, value: string }, []>("SELECT * FROM meta").all()
      .map(row => [row.key, row.value]));
    const planeJson = meta.plane_a_index_snapshot_v1;
    assert.ok(planeJson);
    const plane = JSON.parse(planeJson);
    assert.deepEqual(plane.sidecar.scope.selectedPaths, ["main.py", companionPath].sort());
    if (manifest !== undefined) {
      assert.deepEqual(plane.workspace.edges.map((edge: { from: string }) => edge.from),
        [`doc:${companionPath}`, "mod:main.py", "workspace:."]);
      assert.deepEqual(plane.sidecar.discoveryLedger.filter((entry: { selectionDecision: string }) =>
        entry.selectionDecision === "selected").map((entry: { scope: { workspaceUnitId: string } }) =>
        entry.scope.workspaceUnitId), ["workspace:.", "workspace:."]);
    }
    assert.equal(plane.capturedAt, seal.indexedAt);
    const planeHash = digestCanonical(plane);
    assert.equal(planeHash, seal.planeAIndexSnapshotHash);
    assert.equal(planeHash, seal.indexedPlaneAIndexSnapshotHash);
    const { sealHash, ...sealInput } = seal;
    const digest = new Bun.CryptoHasher("sha256").update("semctx:control-freshness-seal:v1\0")
      .update(canonicalJson(sealInput)).digest("hex");
    assert.equal(sealHash, `sha256:${digest}`);
    const tables = db.query<{ name: string }, []>("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").all();
    const rows = Object.fromEntries(tables.map(({ name }) => [name, db.query(`SELECT * FROM "${name}"`).all()
      .map(row => canonicalJson(row)).sort()]));
    assert.equal(Object.keys(meta).length, 10);
    assert.equal(rows.nodes?.length, 4);
    assert.equal(rows.edges?.length, 3);
    assert.equal(rows.evidence?.length, 3);
    if (repeat) {
      assert.deepEqual(db.query("SELECT * FROM task_frames").all(), [
        { id: "task-repeat", raw_task: "Inspect migration", payload: "{}", created_at: "2026-01-01T00:00:00Z" },
      ]);
      assert.deepEqual(db.query("SELECT * FROM context_packs").all(), [
        { id: "pack-repeat", task_id: "task-repeat", payload: "{}", generated_at: "2026-01-01T00:00:00Z" },
      ]);
    }
    const originals = [configuration, database, state].map(path => readFileSync(path));
    const observations = reads.flatMap(command => [true, false].map(json => {
      const result = read(reference, command, json);
      assert.equal(result.exitCode, command[0] === "index-health" ? 2 : 0, result.stderr.toString());
      assert.equal(result.stderr.toString(), "");
      assert(result.stdout.length > 0);
      if (json) {
        const payload = JSON.parse(result.stdout.toString());
        switch (command[0]) {
          case "status":
            assert.equal(payload.verdict, "FRESH");
            break;
          case "index-health":
            assert.equal(payload.coverage.status, "partial");
            break;
          case "verify":
            assert.equal(payload.verdict, "PASS");
            break;
        }
      }
      return result.stdout.toString();
    }));
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
    assert.deepEqual([configuration, database, state].map(path => readFileSync(path)), originals);
    if (inputs) assert.deepEqual(retainedInputs(companionPath, manifest), inputs);
    return canonicalJson({ stdout: result.stdout.toString(), state: readFileSync(state, "utf8"), rows, observations })
      .replaceAll(seal.indexedAt, "<time>").replaceAll(sealHash, "<seal>").replaceAll(planeHash, "<plane>");
  } finally {
    db.close();
  }
}

function inject(staged: string, mutation: string) {
  const gitShim = join(gitOnly, "git");
  rmSync(gitShim);
  writeFileSync(gitShim, `#!/bin/sh
for item in ${staged}; do
  if [ -f "$item" ] && [ ! -e "${marker}" ]; then
    ( ${mutation} ) || exit 1
    : > "${marker}"
  fi
done
exec "${gitBinary}" "$@"
`);
  chmodSync(gitShim, 0o755);
}

const marker = join(gitOnly, "mutated");
try {
  assert.equal(observed(true), observed(false));
  if (mode === "--ordinary-preview") {
    assert.equal(observed(true, true), observed(false, true));
    for (const companion of ["md", "mdx"] as const) {
      assert.equal(observed(true, false, companion), observed(false, false, companion));
      const manifest = companion === "mdx" ? projectManifest + 'description = "Example Python package"\n' : projectManifest;
      assert.equal(observed(true, false, companion, manifest), observed(false, false, companion, manifest));
      assert.equal(observed(true, true, companion), observed(false, true, companion));
      assert.equal(observed(true, true, companion, manifest), observed(false, true, companion, manifest));
    }
  }
  if (mode === "--ordinary-preview") {
    for (const manifest of [
      projectManifest + "description =\n",
      projectManifest.replace('"fixture"', '"fi\\u0078ture"'),
      projectManifest + 'description = "first"\ndescription = "second"\n',
    ]) {
      const companionPath = fixture("md", manifest);
      const before = retainedInputs(companionPath, manifest);
      const refusal = record(false, true);
      assert.equal(refusal.exitCode, 2);
      assert.equal(refusal.stdout.toString(), "");
      assert.equal(refusal.stderr.toString(), "semctx: command or repository outside native preview scope\n");
      assert.deepEqual(readdirSync(workspace).sort(), ["config.json"]);
      assert.deepEqual(retainedInputs(companionPath, manifest), before);
    }
  }
  if (mode === "--ordinary-disabled") {
    fixture();
    const refused = record(false, true);
    assert.equal(refused.exitCode, 2, refused.stderr.toString());
    assert.match(refused.stderr.toString(), /outside native preview scope/u);
    assert(!existsSync(database) && !existsSync(state));
  }
  for (const change of ["forged-state", "tampered-metadata", "tampered-facts", "active-wal", "dirty-source"]) {
    fixture();
    assert.equal(record().exitCode, 0);
    if (change === "forged-state") {
      const intact = readFileSync(state, "utf8");
      const forged = intact.replace(/("verdict":\s*)"PASS"/u, '$1"BLOCK"');
      assert.notEqual(forged, intact);
      assert.equal(JSON.parse(forged).verdict, "BLOCK");
      writeFileSync(state, forged);
    } else if (change === "tampered-metadata" || change === "tampered-facts") {
      const db = new Database(database);
      try {
        db.run(change === "tampered-metadata"
          ? "UPDATE meta SET value = '7' WHERE key = 'node_count'"
          : "UPDATE nodes SET name = 'forged' WHERE kind = 'migration'");
      } finally {
        db.close();
      }
    } else if (change === "active-wal") {
      writeFileSync(join(workspace, "semctx.db-wal"), "");
    } else {
      writeFileSync(join(root, "main.py"), "pass\n");
    }
    const names = readdirSync(workspace).sort();
    const before = names.map(name => readFileSync(join(workspace, name)));
    if (mode === "--ordinary-preview" &&
      (change === "forged-state" || change === "tampered-metadata" || change === "tampered-facts")) {
      const result = record(false, true);
      assert.equal(result.exitCode, 2, result.stderr.toString());
      assert.equal(result.stdout.toString(), "");
      assert.match(result.stderr.toString(), /outside native preview scope/u);
      assert.deepEqual(readdirSync(workspace).sort(), names);
      assert.deepEqual(names.map(name => readFileSync(join(workspace, name))), before);
    }
    for (const command of reads) {
      const result = read(false, command, true);
      assert.equal(result.exitCode, 2, result.stderr.toString());
      assert.equal(result.stdout.toString(), "");
    }
    assert.deepEqual(readdirSync(workspace).sort(), names);
    assert.deepEqual(names.map(name => readFileSync(join(workspace, name))), before);
  }
  const verifyDriftCases: [Companion, string][] = [["sql", "semctx.db"], ["sql", "verification-state.json"]];
  if (mode === "--ordinary-preview") {
    verifyDriftCases.push(["md", "semctx.db"], ["mdx", "verification-state.json"]);
  }
  for (const [companion, file] of verifyDriftCases) {
    fixture(companion, companion === "sql" ? undefined : projectManifest);
    assert.equal(record(false, companion !== "sql").exitCode, 0);
    const gitShim = join(gitOnly, "git");
    rmSync(gitShim);
    writeFileSync(gitShim, `#!/bin/sh
case " $* " in
*" ls-tree -r -z --full-tree "*)
if [ -e "${marker}.bound" ] && [ ! -e "${marker}" ]; then
  ( /bin/cp .semctx/${file} .semctx/copy && /usr/bin/cmp .semctx/${file} .semctx/copy && /bin/mv .semctx/copy .semctx/${file} ) || exit 1
  : > "${marker}"
fi
;;
*" ls-tree -r -z "*) : > "${marker}.bound" ;;
esac
exec "${gitBinary}" "$@"
`);
    chmodSync(gitShim, 0o755);
    const inputs = [database, state, join(root, ".git/index"), configuration];
    const before = inputs.map(path => readFileSync(path));
    const result = read(false, ["verify", "diff"], true);
    assert(existsSync(marker), result.stderr.toString());
    assert.equal(result.exitCode, 2, result.stderr.toString());
    assert.equal(result.stdout.toString(), "");
    assert.equal(result.stderr.toString(), "semctx: command or repository outside native preview scope\n");
    assert.deepEqual(inputs.map(path => readFileSync(path)), before);
  }
  for (const [path, content] of [["extra.py", "pass\n"], ["main.py", "pass\n"], [".semctx/semctx.db", "incumbent"], [".semctx/verification-state.json", "incumbent"], [".semctx/semctx.db-wal", "incumbent"]] as const) {
    fixture();
    const changed = join(root, path);
    writeFileSync(changed, content);
    const before = readdirSync(workspace).sort();
    const result = record();
    assert.equal(result.exitCode, 2, result.stderr.toString());
    assert.equal(result.stdout.toString(), "");
    assert.deepEqual(readdirSync(workspace).sort(), before);
    assert.equal(readFileSync(changed, "utf8"), content);
  }
  for (const change of [
    "printf ' ' >> .semctx/config.json",
    "printf '\\n# late\\n' >> main.py",
    ": > .semctx/semctx.db-wal",
    "printf late >> .semctx/semctx.db",
    "/bin/cp .semctx/semctx.db .semctx/copy && /usr/bin/cmp .semctx/semctx.db .semctx/copy && /bin/mv .semctx/copy .semctx/semctx.db",
    "printf incumbent > .semctx/verification-state.json",
  ]) {
    fixture();
    inject(".semctx/.verification-state-*", change);
    const result = record();
    assert.equal(result.exitCode, 1, result.stderr.toString());
    assert.equal(JSON.parse(result.stdout.toString()).evidenceRecorded, false);
    assert(existsSync(marker) && existsSync(database));
    if (change.includes("/usr/bin/cmp")) {
      assert.match(result.stderr.toString(), /mixed index bytes changed before verification/u);
    }
    if (change.endsWith("/verification-state.json")) {
      assert.equal(readFileSync(state, "utf8"), "incumbent");
    } else {
      assert(!existsSync(state));
    }
  }
  fixture();
  inject(".semctx/.python-index-*/semctx.db", "/bin/dd if=/dev/zero bs=1048576 count=1 >> \"$item\" 2>/dev/null");
  const oversized = record();
  assert.equal(oversized.exitCode, 2, oversized.stderr.toString());
  assert.match(oversized.stderr.toString(), /expected bounded ordinary input/u);
  assert(existsSync(marker) && !existsSync(database) && !existsSync(state));
  fixture();
  inject(".semctx/.python-index-*/semctx.db", "printf incumbent > .semctx/semctx.db");
  const conflicting = record();
  assert.equal(conflicting.exitCode, 2, conflicting.stderr.toString());
  assert(existsSync(marker) && !existsSync(state));
  assert.equal(readFileSync(database, "utf8"), "incumbent");
} finally {
  rmSync(temporary, { force: true, recursive: true });
}
