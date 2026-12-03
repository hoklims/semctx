import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const [era, scenario, surface] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_PLAN_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_PLAN_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-plan-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const tool = "semctx_control_plan";
const fixtureEnvironment = surface === "cli"
  ? Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|NO_COLOR$|FORCE_COLOR$)/iu.test(name)))
  : process.env;
const gitConfiguration = surface === "cli"
  ? { GIT_CONFIG_GLOBAL: join(scratch, "empty-git-config"), GIT_CONFIG_NOSYSTEM: "1" }
  : undefined;

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe",
    env: { ...fixtureEnvironment, ...gitConfiguration, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
  });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}

function snapshot(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    if (name === ".git" && surface !== "cli") return [];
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
  if (gitConfiguration) writeFileSync(gitConfiguration.GIT_CONFIG_GLOBAL, "");
  run(git, "init", "-q");
  if (surface === "cli") {
    for (const [key, value] of [
      ["core.autocrlf", "false"], ["core.eol", "lf"], ["core.fsmonitor", "false"],
      ["maintenance.auto", "false"], ["gc.auto", "0"],
      ["core.excludesFile", join(scratch, "empty-git-config")],
    ] as const) run(git, "config", "--local", key, value);
  }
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
    if (surface === "cli" && scenario === "recorded") run(process.execPath, "--preload", clock, cli, "verify", "diff", "--record", "--json");
    if (scenario === "stale") run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
  }
  const before = snapshot(directory);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  if (surface === "cli") {
    assert.equal(Bun.version, "1.4.3");
    assert.ok(binary && ["missing-target", "blocked", "stale", "recorded"].includes(scenario ?? ""));
    const windows = process.platform === "win32";
    const gitOnly = windows ? dirname(git) : join(scratch, "git-only");
    if (!windows) {
      mkdirSync(gitOnly);
      symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
    }
    assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
    assert.equal(Bun.which("node", { PATH: gitOnly }), null);
    const baseline = join(directory, ".semctx/verification-state.json");
    if (scenario === "recorded") {
      assert.equal(JSON.parse(readFileSync(baseline, "utf8")).version, 3);
    } else {
      assert.equal(existsSync(baseline), false);
    }
    const originalPath = Object.entries(fixtureEnvironment).find(([name]) => name.toUpperCase() === "PATH")?.[1];
    const withoutPath = Object.fromEntries(Object.entries(fixtureEnvironment).filter(([name]) => name.toUpperCase() !== "PATH"));
    const env = { ...withoutPath, ...gitConfiguration, NO_COLOR: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" };
    const compare = (parameters: string[], code: number, outsideScope = false) => {
      const args = ["control", "plan", ...parameters];
      const saved = snapshot(directory);
      const invoke = (command: string[], path: string | undefined) =>
        Bun.spawnSync([...command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe",
          env: { ...env, PATH: path }, timeout: 15_000 });
      const original = outsideScope ? undefined : invoke([process.execPath, "--preload", clock, cli], originalPath);
      if (original !== undefined) {
        assert.equal(original.exitCode, code, original.stderr.toString());
        assert.deepEqual(snapshot(directory), saved);
      }
      const port = invoke([binary], gitOnly);
      assert.equal(port.exitCode, code, port.stderr.toString());
      if (original === undefined) {
        assert.equal(port.stdout.length, 0);
        assert.equal(port.stderr.toString(), "semctx: command or repository outside native preview scope\n");
      } else {
        assert.deepEqual(port.stdout, original.stdout);
        assert.deepEqual(port.stderr, original.stderr);
      }
      assert.deepEqual(snapshot(directory), saved);
      return port.stdout.toString();
    };
    if (scenario === "recorded") {
      const expected = run(process.execPath, "--preload", clock, cli, "control", "plan", "change.fixture", "--json");
      assert.equal(JSON.parse(expected).plan.blockedReason, "target_architecture_missing");
      assert.deepEqual(snapshot(directory), before);
      compare(["change.fixture", "--json"], 2, true);
    } else {
      const text = compare(["change.fixture"], 0);
      const report = JSON.parse(compare(["change.fixture", "--json"], 0));
      const reason = scenario === "stale" ? "control_inputs_stale" : scenario === "blocked"
        ? "required_evidence_unsatisfied" : "target_architecture_missing";
      assert.equal(report.plan.status, "BLOCKED");
      assert.equal(report.plan.blockedReason, reason);
      compare(["change.fixture", "--root", directory, "--json"], 0);
      assert.equal(text, `BLOCKED ${report.plan.id}: ${reason}\n`);
      compare([], 1);
      compare(["change.absent", "--json"], 1);
      compare(["invalid id", "--json"], 1);
      compare(["change.fixture", "--target=unused.json", "--json"], 2, true);
      compare(["change.fixture", "--delta=unused.json", "--json"], 2, true);
      compare(["change.fixture", "extra", "--json"], 2, true);
      if (windows) {
        const linked = join(scratch, "linked-repository");
        symlinkSync(directory, linked, "junction");
        compare(["change.fixture", "--root", linked, "--json"], 2, true);
      }
    }
    console.log(`control plan CLI: ${scenario}`);
  } else {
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
  }
  assert.deepEqual(snapshot(directory), before);
} finally { rmSync(scratch, { recursive: true, force: true }); }
