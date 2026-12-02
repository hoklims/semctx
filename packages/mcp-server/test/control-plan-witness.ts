import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_PLAN_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_PLAN_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-plan-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const tool = "semctx_control_plan";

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
  writeFileSync(join(directory, "schema.sql"), "CREATE TABLE account (id integer);\nCREATE TABLE payment (account_id integer REFERENCES account(id));\n");
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  if (scenario !== "delta-without-target") {
    run(process.execPath, "--preload", clock, cli, "setup", "--json");
    const evidencePath = ".semctx/semantic/evidence.sem";
    writeFileSync(join(directory, evidencePath),
      `evidence evidence.fixture.account\n  statement: Fixture verifies identity\n  status: ${scenario === "blocked" ? "proposed" : "tested"}\n`);
    run(process.execPath, cli, "change", "open", "fixture", "--statement", "Account identity",
      "--requires", "evidence.fixture.account", "--json");
    run(git, "add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic");
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace");
    assert.equal(run(git, "status", "--porcelain", "--untracked-files=all"), "");
    run(process.execPath, "--preload", clock, cli, "index", "--json");
    if (scenario === "stale") run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
  }
  const before = snapshot(directory);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-control-plan-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
      cwd: directory, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: directory },
    }));
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      const target = { id:"planned:fixture", commit:"git:target", capturedAt:"2026-03-04T05:06:07.000Z",
        elements:[], relations:[],
      };
      const response = await client.callTool({ name: tool, arguments: {
        repositoryRoot: directory, changeId: scenario === "missing-change" ? "change.absent" : "change.fixture",
        ...(["missing-target", "delta-without-target"].includes(scenario ?? "") ? {} : { target }),
        ...(scenario === "delta-without-target" ? { delta: {
          currentSnapshotId: "current:fixture", targetSnapshotId: "target:fixture",
          added: [], removed: [], changed: [], addedRelations: [], removedRelations: [],
          changedRelations: [], changedInvariantIds: [],
        } } : {}),
      } });
      console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(directory), before);
} finally { rmSync(scratch, { recursive: true, force: true }); }
