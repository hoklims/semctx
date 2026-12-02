import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_TRACE_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_TRACE_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-trace-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const database = join(directory, ".semctx/semctx.db");
const tool = "semctx_control_trace";

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe",
    env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
  });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}

function snapshot(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    if (name === ".git") return [];
    const path = join(root, name);
    const stat = lstatSync(path);
    if (stat.isDirectory()) return [[path, undefined], ...snapshot(path)];
    return [[path, readFileSync(path).toString("base64")]];
  });
}

try {
  assert.ok(git);
  mkdirSync(directory);
  writeFileSync(clock, `
    const instant = Date.parse("2026-03-04T05:06:07.000Z");
    globalThis.Date = new Proxy(Date, {
      construct(target, args, ctor) { return Reflect.construct(target, args.length ? args : [instant], ctor) },
      get(target, key, receiver) { if (key === "now") return () => instant; return Reflect.get(target, key, receiver) },
    });
  `);
  writeFileSync(join(directory, "schema.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  let sourceId = "semantic:goal.fixture.absent";
  if (scenario !== "uninitialized") {
    run(process.execPath, "--preload", clock, cli, "setup", "--json");
    const authoredPath = ".semctx/semantic/goals.sem";
    if (scenario?.startsWith("authored-")) {
      writeFileSync(join(directory, authoredPath),
        "goal goal.fixture.rationale\n  statement: Keep account identity\n  appliesAtLevel: 2\n");
    }
    run(git, "add", "-f", ".gitignore", ".semctx/config.json",
      ...(scenario?.startsWith("authored-") ? [authoredPath] : []));
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace");
    run(process.execPath, "--preload", clock, cli, "index", "--json");
    const store = new Database(database, { readonly: true });
    try {
      const row = store.query<{ id: string }, []>("SELECT id FROM nodes ORDER BY id LIMIT 1").get();
      assert.ok(row);
      if (scenario !== "fresh-missing") sourceId = `repo:${row.id}`;
    } finally { store.close(); }
    if (scenario === "stale") {
      run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
    }
    if (scenario === "unindexed") rmSync(database);
    if (scenario === "tampered-index") {
      const writable = new Database(database);
      try { assert.ok(writable.run("DELETE FROM evidence").changes > 0); }
      finally { writable.close(); }
    }
    if (scenario?.startsWith("authored-")) sourceId = "semantic:goal.fixture.rationale";
    if (scenario === "authored-drift") {
      const file = join(directory, authoredPath);
      writeFileSync(file, readFileSync(file, "utf8").replace("Keep account identity", "Different objective"));
    }
    if (scenario === "authored-duplicate") {
      const file = join(directory, authoredPath);
      writeFileSync(file, readFileSync(file, "utf8").repeat(2));
    }


  }
  const before = snapshot(directory);
  const driftPath = join(directory, ".semctx/working/active-change.sem");
  const marker = join(scratch, "drift");
  const shim = scenario === "authored-during-read" ? join(scratch, "bin") : undefined;
  if (shim !== undefined) {
    assert.ok(binary !== undefined && process.platform !== "win32");
    mkdirSync(shim);
    writeFileSync(join(shim, "git"), `#!/bin/sh
case "$*" in
  *"--literal-pathspecs ls-tree"*".semctx/semantic/goals.sem")
    printf '%s\n' 'change change.fixture.drift' '  statement: Changed after capture' > "$SEMCTX_TRACE_DRIFT"
    : > "$SEMCTX_TRACE_MARKER"
    ;;
esac
exec "$SEMCTX_TRACE_REAL_GIT" "$@"
`, { mode: 0o755 });
  }

  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-control-trace-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
      cwd: directory, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: directory,
        ...(shim === undefined ? {} : { PATH: `${shim}:${environment["PATH"] ?? ""}`,
          SEMCTX_TRACE_REAL_GIT: git, SEMCTX_TRACE_DRIFT: driftPath, SEMCTX_TRACE_MARKER: marker }),
      },
    }));
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      const response = await client.callTool({ name: tool, arguments: {
        repositoryRoot: directory, sourceId: scenario === "invalid-coordinate" ? "semantic:" : sourceId,
        ...(scenario === "fresh-bounded" ? { maxDepth: 0, maxResults: 1, direction: "lower" } : {}),
        ...(scenario === "invalid-bounds" ? { maxDepth: 101 } : {}),
        ...(scenario === "invalid-level" ? { targetLevel: 7 } : {}),
        ...(scenario?.startsWith("authored-") ? { targetLevel: 2 } : {}),
      } });
      if (binary !== undefined && ["authored-drift", "authored-duplicate", "authored-during-read"].includes(scenario ?? "")) {
        assert.equal(response.isError, true);
        assert.equal(response.structuredContent, undefined);
      }
      console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
    }
  } finally { await client.close(); }
  if (shim !== undefined) {
    assert.ok(existsSync(marker), "The Git shim did not inject a post-capture working overlay");
    assert.equal(readFileSync(driftPath, "utf8"),
      "change change.fixture.drift\n  statement: Changed after capture\n");
    rmSync(driftPath);
  }
  assert.deepEqual(snapshot(directory), before);
} finally { rmSync(scratch, { recursive: true, force: true }); }
