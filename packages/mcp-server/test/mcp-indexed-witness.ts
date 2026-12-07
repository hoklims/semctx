import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const binary = process.argv[2];
assert.ok(binary, "expected the Rust semctx executable");
const native = resolve(binary);
const gitPath = Bun.which("git");
assert.ok(gitPath, "Git is required for the indexed witness");
const git = gitPath;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-mcp-sql-")));
const root = join(directory, "fixture repository");
const ignoredConfig = join(directory, "missing-gitconfig");
const env = { ...process.env, GIT_CONFIG_GLOBAL: ignoredConfig, GIT_CONFIG_NOSYSTEM: "1" };
const packagePath = process.platform === "win32" ? dirname(git) : join(directory, "bin");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: root, env, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function fields(value: unknown): Record<string, unknown> {
  assert.ok(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}

try {
  mkdirSync(join(root, "migrations"), { recursive: true });
  for (const [file, table] of [["a", "account"], ["b", "invoice"]]) {
    writeFileSync(join(root, "migrations", `${file}.sql`), `CREATE TABLE ${table} (id integer);\n`);
  }
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  if (process.platform !== "win32") {
    mkdirSync(packagePath);
    symlinkSync(git, join(packagePath, "git"));
  }
  assert.equal(Bun.which("bun", { PATH: packagePath }), null);
  run(git, "init", "-q");
  run(git, "config", "core.autocrlf", "false");
  run(git, "config", "core.excludesFile", ignoredConfig);
  const originalCli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
  run(process.execPath, originalCli, "init", "--json");
  run(git, "add", "-f", ".gitignore", ".semctx/config.json", "migrations/a.sql", "migrations/b.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  run(process.execPath, originalCli, "index", "--record", "--json");

  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    const makeClient = () => new Client({ name: "semctx-mcp-indexed-witness", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    const [original, preview] = [makeClient(), makeClient()];
    const inherited = Object.fromEntries(Object.entries(env).filter(
      (entry): entry is [string, string] => entry[1] !== undefined,
    ));
    const start = (command: string, args: string[], path: string | undefined) => new StdioClientTransport({
      command, args, cwd: directory, stderr: "pipe",
      env: { ...inherited, SEMCTX_ROOT: root, ...(path === undefined ? {} : { PATH: path }) },
    });
    try {
      await original.connect(start(process.execPath, [join(import.meta.dir, "../src/index.ts")], undefined));
      await preview.connect(start(native, ["--semctx-mcp-native-preview"], packagePath));
      const same = async (name: string, args: Record<string, unknown> = {}) => {
        const request = { name, arguments: { repositoryRoot: root, ...args } };
        const expected = await original.callTool(request);
        const actual = await preview.callTool(request);
        assert.deepEqual(actual, expected, JSON.stringify(request.arguments));
        return actual;
      };
      const inspection = await same("semctx_inspect", { query: "migrations", kind: "any" });
      const matches = fields(inspection.structuredContent)["matchedNodes"];
      assert.ok(Array.isArray(matches) && matches.length > 0);
      await same("semctx_inspect", { query: "unknown", kind: "symbol" });
      await same("semctx_inspect", { query: "migrations" });
      const persisted = ["semctx.db", "verification-state.json"]
        .map((file) => join(root, ".semctx", file));
      const beforeVerify = persisted.map((file) => readFileSync(file));
      const report = await same("semctx_verify_change");
      assert.equal(fields(report.structuredContent)["verdict"], "PASS");
      await same("semctx_verify_change", { gitDiff: "\u00a0\n\ufeff\u2002" });
      const provided = await preview.callTool({
        name: "semctx_verify_change",
        arguments: { repositoryRoot: root, gitDiff: "diff --git a/migrations/a.sql b/migrations/a.sql" },
      });
      assert.equal(provided.isError, true);
      assert.equal(provided.structuredContent, undefined);
      assert.deepEqual(provided.content, [{
        type: "text", text: JSON.stringify({ code: "UNSUPPORTED", error: "Operation is unsupported" }),
      }]);
      assert.deepEqual(persisted.map((file) => readFileSync(file)), beforeVerify);
      const status = await same("semctx_control_status");
      assert.equal(fields(status.structuredContent)["verdict"], "FRESH");
      const summary = await same("semctx_index_health");
      assert.equal(fields(summary.structuredContent)["kind"], "index_health");
      assert.equal(fields(summary.structuredContent)["status"], "degraded");
      const first = await same("semctx_index_health", { section: "candidates", limit: 1 });
      const page = fields(fields(first.structuredContent)["page"]);
      assert.equal(typeof page["nextCursor"], "string");
      const second = await same("semctx_index_health", { section: "candidates", cursor: page["nextCursor"], limit: 1 });
      assert.equal(fields(fields(second.structuredContent)["page"])["offset"], 1);
      const refused = await same("semctx_index_health", { section: "capabilities", cursor: page["nextCursor"] });
      assert.equal(refused.isError, true);
      run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "commit", "--allow-empty", "-qm", "advance HEAD");
      const staleStatus = await same("semctx_control_status");
      assert.equal(fields(staleStatus.structuredContent)["verdict"], "STALE");
      if (process.platform !== "win32") {
        const staleGraph = fields((await same("semctx_control_graph")).structuredContent);
        assert.equal(staleGraph["terminalStatus"], "refused");
        assert.deepEqual(staleGraph["reasonCodes"], ["INDEX_STALE"]);
        assert.equal(staleGraph["payload"], null);
      }
      const stale = await same("semctx_index_health", { section: "candidates", cursor: page["nextCursor"] });
      assert.equal(stale.isError, true);
      assert.match(stale.content[0]?.type === "text" ? stale.content[0].text : "", /INDEX_HEALTH_CURSOR_STALE/);
      run(git, "reset", "--soft", "HEAD^");
      const candidates = async (basename: string) => {
        const response = await same("semctx_inspect", { query: `migrations/${basename}.sql` });
        return fields(response.structuredContent)["matchedNodes"];
      };
      const previous = await candidates("a");
      assert.ok(Array.isArray(previous) && previous.length > 0);
      assert.deepEqual(await candidates("new"), []);
      const moveMigration = (from: string, to: string) => {
        run(git, "mv", `migrations/${from}.sql`, `migrations/${to}.sql`);
        run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
          "commit", "-qm", `rename ${from} to ${to}`);
        run(process.execPath, originalCli, "index", "--record", "--json");
      };
      moveMigration("a", "new");
      assert.deepEqual(await candidates("a"), []);
      const current = await candidates("new");
      assert.ok(Array.isArray(current) && current.length > 0);
      moveMigration("new", "a");

      const migration = join(root, "migrations", "a.sql");
      const source = readFileSync(migration, "utf8");
      writeFileSync(migration, source + "-- Extend the indexed working tree.\n");
      run(process.execPath, originalCli, "index", "--record", "--json");
      const dirtyStatus = await same("semctx_control_status");
      assert.equal(fields(dirtyStatus.structuredContent)["verdict"], "DIRTY_KNOWN");
      if (process.platform !== "win32") {
        const graphInputs = [...persisted, migration, join(root, ".git/index")];
        const sidecars = ["semctx.db-wal", "semctx.db-shm"].map((file) => join(root, ".semctx", file));
        const snapshotGraphInputs = () => ({
          bytes: graphInputs.map((file) => readFileSync(file)),
          sidecarPresence: sidecars.map((file) => existsSync(file)),
        });
        const beforeDirtyGraph = snapshotGraphInputs();
        const dirtyGraph = await same("semctx_control_graph");
        const graph = fields(dirtyGraph.structuredContent);
        assert.equal(graph["terminalStatus"], "success");
        assert.equal(fields(graph["freshness"])["verdict"], "DIRTY_KNOWN");
        const nodes = fields(graph["payload"])["nodes"];
        assert.ok(Array.isArray(nodes) && nodes.length > 0);
        assert.deepEqual(snapshotGraphInputs(), beforeDirtyGraph);
      }
      const beforeDirtyVerify = persisted.map((file) => readFileSync(file));
      const dirtyVerification = await same("semctx_verify_change");
      assert.deepEqual(fields(dirtyVerification.structuredContent)["changedFiles"], ["migrations/a.sql"]);
      assert.deepEqual(persisted.map((file) => readFileSync(file)), beforeDirtyVerify);
      run(git, "add", "migrations/a.sql");
      if (process.platform !== "win32") {
        const protectedPaths = [...persisted, migration, join(root, ".git/index")];
        const stagedBefore = protectedPaths.map((file) => readFileSync(file));
        const staged = fields((await same("semctx_verify_change")).structuredContent);
        assert.equal(staged["verdict"], "PASS");
        assert.deepEqual(staged["changedFiles"], ["migrations/a.sql"]);
        assert.deepEqual(staged["unknowns"], [
          "Could not confirm index binding (STALE: WORKING_DIFF_MISMATCH); impact is reported without a freshness proof.",
        ]);
        assert.deepEqual(protectedPaths.map((file) => readFileSync(file)), stagedBefore);
      } else {
        const staged = await preview.callTool({
          name: "semctx_verify_change", arguments: { repositoryRoot: root },
        });
        assert.equal(staged.isError, true);
        assert.equal(staged.structuredContent, undefined);
      }
      assert.deepEqual(persisted.map((file) => readFileSync(file)), beforeDirtyVerify);
      run(git, "reset", "HEAD", "--", "migrations/a.sql");
      writeFileSync(migration, source);
      run(process.execPath, originalCli, "index", "--record", "--json");
    } finally { await Promise.all([original.close(), preview.close()]); }
  }
  console.log("Matched indexed status, index health pagination, inspection, verification and live refresh in both MCP protocol eras");
} finally { rmSync(directory, { recursive: true, force: true }); }
