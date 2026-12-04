import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import scaffoldFiles from "../../semantic-engine/src/scaffold-files.json";

const binary = process.argv[2];
assert.ok(binary, "Expected the Rust MCP preview binary");
const git = Bun.which("git");
assert.ok(git, "Git is required for the setup witness");
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-mcp-confirm-")));
const repositoryRoot = join(directory, "repository");
const gitignore = join(repositoryRoot, ".gitignore");
const workspace = join(repositoryRoot, ".semctx");
const clock = join(directory, "clock.js");
const original = join(import.meta.dir, "../src/index.ts");
const path = process.platform === "win32" ? dirname(git) : join(directory, "bin");

function gitCall(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], {
    cwd: repositoryRoot, stdout: "pipe", stderr: "pipe",
    env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
  });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString().trim();
}

function artifacts(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    const path = join(root, name);
    const key = relative(repositoryRoot, path);
    if (statSync(path).isDirectory()) return [[key, undefined], ...artifacts(path)];
    if (name === "semctx.db") return [];
    return [[key, readFileSync(path).toString("base64")]];
  });
}

function effects() {
  const sqlite = new Database(join(workspace, "semctx.db"), { readonly: true });
  try {
    const tables = sqlite.query<{ name: string }, []>(
      "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
    ).all();
    return {
      gitignore: readFileSync(gitignore, "utf8"),
      artifacts: artifacts(workspace),
      tables: tables.map(({ name }) => {
        assert.match(name, /^[A-Za-z_]+$/);
        const rows = sqlite.query(`SELECT * FROM ${name}`).all()
          .map((row) => JSON.stringify(row)).sort();
        return [name, rows];
      }),
    };
  } finally { sqlite.close(); }
}

function structured(report: unknown, stage: string, reply: unknown): Record<string, unknown> {
  assert.ok(report !== null && typeof report === "object" && !Array.isArray(report),
    `${stage}: expected structured data in reply ${JSON.stringify(reply)}`);
  return report as Record<string, unknown>;
}

try {
  mkdirSync(join(repositoryRoot, "migrations"), { recursive: true });
  writeFileSync(gitignore, ".semctx/\n");
  writeFileSync(join(repositoryRoot, "migrations/fixture.sql"), "CREATE TABLE account (id integer);\n");
  gitCall(git, "init", "-q");
  gitCall(git, "config", "core.autocrlf", "false");
  gitCall(git, "add", "-f", ".gitignore", "migrations/fixture.sql");
  gitCall(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  const originalHead = gitCall(git, "rev-parse", "HEAD");
  const stabilize = () => {
    const versionedScaffold = Object.keys(scaffoldFiles).map((name) => `.semctx/semantic/${name}`);
    gitCall(git, "add", "-f", "--", ".gitignore", ".semctx/config.json", ...versionedScaffold);
    gitCall(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "versioned scaffold");
    assert.equal(gitCall(git, "status", "--porcelain=v1", "--untracked-files=all"), "");
    const localState = [".semctx/semctx.db", ".semctx/verification-state.json"];
    assert.deepEqual(gitCall(git, "check-ignore", "--", ...localState).split(/\r?\n/u), localState);
  };
  if (process.platform !== "win32") {
    mkdirSync(path);
    symlinkSync(git, join(path, "git"));
  }
  assert.equal(Bun.which("bun", { PATH: path }), null);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    const era = mode === "legacy" ? mode : mode.pin;
    const makeClient = () => new Client({ name: "semctx-setup-confirm-witness", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    const connection = (command: string, args: string[], path?: string) =>
      new StdioClientTransport({ command, args, cwd: directory, stderr: "pipe",
        env: { ...environment, SEMCTX_ROOT: repositoryRoot, ...(path === undefined ? {} : { PATH: path }) } });
    const preview = makeClient();
    const reference = makeClient();
    const confirmed = async (client: Client) => client.callTool({
      name: "semctx_setup", arguments: { repositoryRoot, confirm: true },
    });
    try {
      await preview.connect(connection(resolve(binary), ["--semctx-mcp-native-preview"], path));
      const actual = await confirmed(preview);
      const body = structured(actual.structuredContent, `${era} native initial setup`, actual);
      assert.equal(body["kind"], "setup");
      assert.equal(body["verdict"], "SETUP_READY");
      const stamp = structured(body["freshnessSeal"], `${era} native initial freshness seal`, actual)["indexedAt"];
      assert.ok(typeof stamp === "string");
      const nativeEffects = effects();
      stabilize();
      const beforePreflight = readFileSync(join(workspace, "semctx.db"));
      const preflight = await preview.callTool({
        name: "semctx_setup", arguments: { repositoryRoot, confirm: false },
      });
      assert.equal(structured(preflight.structuredContent, `${era} native initialized preflight`, preflight)["initialized"], true);
      assert.deepEqual(readFileSync(join(workspace, "semctx.db")), beforePreflight);
      const repeated = await confirmed(preview);
      const repeatedBody = structured(repeated.structuredContent, `${era} native repeated setup`, repeated);
      assert.equal(repeatedBody["alreadyInitialized"], true);
      assert.equal(repeatedBody["configWritten"], false);
      const repeatedStamp = structured(repeatedBody["freshnessSeal"], `${era} native repeated freshness seal`, repeated)["indexedAt"];
      assert.ok(typeof repeatedStamp === "string");
      const repeatedEffects = effects();
      assert.ok(!existsSync(join(workspace, "verification-state.json")));
      await preview.close();
      rmSync(workspace, { recursive: true });
      gitCall(git, "reset", "--hard", originalHead);
      const setTime = (time: string) => writeFileSync(clock, `
        const instant = Date.parse(${JSON.stringify(time)});
        globalThis.Date = new Proxy(Date, {
          construct(target, args, ctor) { return Reflect.construct(target, args.length ? args : [instant], ctor) },
          get(target, property, receiver) { if (property === "now") return () => instant; return Reflect.get(target, property, receiver) },
        });
      `);
      setTime(stamp);
      await reference.connect(connection(process.execPath, ["--preload", clock, original]));
      const expected = await confirmed(reference);
      assert.deepEqual(actual, expected);
      assert.deepEqual(nativeEffects, effects());
      await reference.close();
      stabilize();
      setTime(repeatedStamp);
      const referenceReindex = makeClient();
      try {
        await referenceReindex.connect(connection(process.execPath, ["--preload", clock, original]));
        const expectedPreflight = await referenceReindex.callTool({
          name: "semctx_setup", arguments: { repositoryRoot, confirm: false },
        });
        assert.deepEqual(preflight, expectedPreflight);
        assert.deepEqual(repeated, await confirmed(referenceReindex));
        assert.deepEqual(repeatedEffects, effects());
        const recorded: ReturnType<typeof Bun.spawnSync> = Bun.spawnSync([resolve(binary), "index", "--record", "--json", "--root", repositoryRoot], {
          cwd: directory, env: { ...environment, PATH: path }, stdout: "pipe", stderr: "pipe",
        });
        assert.equal(recorded.exitCode, 0, recorded.stderr?.toString() ?? "index --record failed");
        const baseline = join(workspace, "verification-state.json");
        const baselineBytes = readFileSync(baseline);
        const tracked = join(repositoryRoot, "migrations/fixture.sql");
        writeFileSync(tracked, "CREATE TABLE account (id integer, label text);\n");
        gitCall(git, "add", "migrations/fixture.sql");
        gitCall(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "new schema");
        const prior = effects();
        const database = join(workspace, "semctx.db");
        const priorDb = readFileSync(database);
        const previewStale = makeClient();
        const referenceStale = makeClient();
        try {
          await previewStale.connect(connection(resolve(binary), ["--semctx-mcp-native-preview"], path));
          const stale = await confirmed(previewStale);
          const staleBody = structured(stale.structuredContent, `${era} native stale setup`, stale);
          assert.notEqual(stale.isError, true, `${era} native stale setup: ${JSON.stringify(stale)}`);
          assert.equal(staleBody["kind"], "setup");
          assert.equal(staleBody["alreadyInitialized"], true);
          assert.equal(staleBody["verdict"], "SETUP_NOT_READY");
          assert.equal(staleBody["setupReady"], false);
          assert.equal(staleBody["analysisReady"], false);
          const health = structured(staleBody["indexHealth"], `${era} native stale index health`, stale);
          assert.deepEqual(health["freshness"], {
            verdict: "UNSEALED", canRunHighRiskControl: false, reasons: ["SEMANTIC_LIFECYCLE_INVALID"],
          });
          const seal = structured(staleBody["freshnessSeal"], `${era} native stale freshness seal`, stale);
          const staleStamp = seal["indexedAt"];
          assert.ok(typeof staleStamp === "string");
          assert.equal(seal["indexedHeadCommit"], gitCall(git, "rev-parse", "HEAD"));
          assert.deepEqual(readFileSync(baseline), baselineBytes);
          const staleEffects = effects();
          assert.deepEqual(staleEffects.artifacts, prior.artifacts);
          assert.equal(staleEffects.gitignore, prior.gitignore);
          assert.notDeepEqual(staleEffects.tables, prior.tables);
          await previewStale.close();

          writeFileSync(database, priorDb);
          assert.deepEqual(effects(), prior);
          setTime(staleStamp);
          await referenceStale.connect(connection(process.execPath, ["--preload", clock, original]));
          assert.deepEqual(stale, await confirmed(referenceStale));
          assert.deepEqual(staleEffects, effects());
          assert.deepEqual(readFileSync(baseline), baselineBytes);
        } finally { await Promise.all([previewStale.close(), referenceStale.close()]); }

      } finally { await referenceReindex.close(); }

      assert.ok(existsSync(join(workspace, "verification-state.json")));
    } finally { await Promise.all([preview.close(), reference.close()]); }
    rmSync(workspace, { recursive: true });
    gitCall(git, "reset", "--hard", originalHead);
  }
  console.log("Verified both MCP eras for confirmed SQL setup, preflight and baseline preservation");
} finally { rmSync(directory, { recursive: true, force: true }); }
