import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";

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
  const result = Bun.spawnSync([command, ...args], { cwd: repositoryRoot, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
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

function structured(report: unknown): Record<string, unknown> {
  assert.ok(report !== null && typeof report === "object" && !Array.isArray(report));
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
  if (process.platform !== "win32") {
    mkdirSync(path);
    symlinkSync(git, join(path, "git"));
  }
  assert.equal(Bun.which("bun", { PATH: path }), null);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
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
      const body = structured(actual.structuredContent);
      assert.equal(body["kind"], "setup");
      assert.equal(body["verdict"], "SETUP_READY");
      const stamp = structured(body["freshnessSeal"])["indexedAt"];
      assert.equal(typeof stamp, "string");
      const nativeEffects = effects();
      const repeated = await confirmed(preview);
      assert.equal(repeated.isError, true);
      assert.equal(repeated.structuredContent, undefined);
      assert.deepEqual(effects(), nativeEffects);
      assert.ok(!existsSync(join(workspace, "verification-state.json")));
      await preview.close();
      rmSync(workspace, { recursive: true });
      writeFileSync(gitignore, ".semctx/\n");
      writeFileSync(clock, `
        const instant = Date.parse(${JSON.stringify(stamp)});
        globalThis.Date = new Proxy(Date, {
          construct(target, args, ctor) { return Reflect.construct(target, args.length ? args : [instant], ctor) },
          get(target, property, receiver) { if (property === "now") return () => instant; return Reflect.get(target, property, receiver) },
        });
      `);
      await reference.connect(connection(process.execPath, ["--preload", clock, original]));
      const expected = await confirmed(reference);
      assert.deepEqual(actual, expected);
      assert.deepEqual(nativeEffects, effects());
      assert.ok(!existsSync(join(workspace, "verification-state.json")));
    } finally { await Promise.all([preview.close(), reference.close()]); }
    rmSync(workspace, { recursive: true });
    writeFileSync(gitignore, ".semctx/\n");
  }
  console.log("Matched explicitly confirmed setup reports and SQL/scaffold effects in both MCP eras");
} finally { rmSync(directory, { recursive: true, force: true }); }
