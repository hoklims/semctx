import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { formatRefinementRelation } from "@semantic-context/semantic-dsl";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const [era, scenario, surface] = process.argv.slice(2);
const traceCli = surface === "trace-cli";
const trace = surface === "trace";
const graph = surface === "graph";
const explain = surface === "explain";
const resume = surface === "resume";
const coverage = surface === "coverage" || surface === "coverage-cli";
const cliMode = traceCli || surface === "cli" || surface === "coverage-cli";
const binary = coverage ? process.env.SEMCTX_CONTROL_COVERAGE_NATIVE : process.env.SEMCTX_CONTROL_TRAVERSAL_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_TRAVERSAL_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-traversal-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const database = join(directory, ".semctx/semctx.db");
const tool = trace ? "semctx_control_trace"
  : resume ? "semctx_resume"
  : explain ? "semctx_control_explain_why"
  : graph ? "semctx_control_graph"
  : coverage ? "semctx_control_refinement_coverage"
  : "semctx_control_traversal";
const sameLevel = ["same-level-lower", "same-level-lift", "same-level-low"].includes(scenario ?? "");
const wrongDirection = ["wrong-direction", "wrong-direction-range"].includes(scenario ?? "");
const sourceId = ["lift", "same-level-low"].includes(scenario ?? "")
  ? "semantic:goal.fixture.low" : "semantic:goal.fixture.high";
const direction = scenario === "lift" || scenario === "same-level-lift" || wrongDirection ? "lift" : "lower";
const targetLevel = ["seal-mismatch-outside-hop", "wrong-direction-range"].includes(scenario ?? "") ? 0
  : ["lift", "same-level-lift", "same-level-lower"].includes(scenario ?? "") ? 2 : 1;
const maxDepth = scenario === "bounded" || scenario === "same-level-lower" ? 0 : 1;

const fixtureEnvironment = cliMode
  ? Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|NO_COLOR$|FORCE_COLOR$)/iu.test(name)))
  : process.env;
const gitConfiguration = cliMode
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
  if (gitConfiguration) writeFileSync(gitConfiguration.GIT_CONFIG_GLOBAL, "");
  run(git, "init", "-q");
  if (cliMode) {
    for (const [key, value] of [
      ["core.autocrlf", "false"], ["core.eol", "lf"], ["core.fsmonitor", "false"],
      ["maintenance.auto", "false"], ["gc.auto", "0"],
    ] as const) run(git, "config", "--local", key, value);
  }
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  if (scenario !== "uninitialized") {
    run(process.execPath, "--preload", clock, cli, "setup", "--json");
    const authoredPath = ".semctx/semantic/goals.sem";
    const proof = "Fixture: payment depends on account identity.\n";
    writeFileSync(join(directory, "proof.txt"), proof);
    const relation = formatRefinementRelation({
      schemaVersion: 1, id: "relation.fixture.one-hop", kind: "decomposes_to",
      source: { plane: "B", kind: "semantic_node", nodeId: "goal.fixture.high" },
      target: { plane: "B", kind: "semantic_node", nodeId: "goal.fixture.low" },
      epistemicStatus: "human_declared", provenance: "author",
      evidenceRefs: [{ schemaVersion: 1, kind: "document_span", locator: "proof.txt",
        digest: { algorithm: "sha256", value: createHash("sha256").update(proof).digest("hex") } }],
    });
    writeFileSync(join(directory, authoredPath),
      "goal goal.fixture.high\n  statement: Keep account identity\n  appliesAtLevel: 2\n\ngoal goal.fixture.low\n  statement: Preserve account references\n  appliesAtLevel: 1\n\n" + relation);
    if (scenario === "untracked-proof") {
      writeFileSync(join(directory, ".git/info/exclude"), "proof.txt\n");
    }
    run(git, "add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic",
      ...(scenario === "untracked-proof" ? [] : ["proof.txt"]));
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace");
    assert.equal(run(git, "status", "--porcelain", "--untracked-files=all"), "");
    if (scenario === "dirty") writeFileSync(join(directory, "schema.sql"),
      "CREATE TABLE account (id integer, label text);\n");
    run(process.execPath, "--preload", clock, cli, "index", "--json");
    if (scenario === "tampered-index") {
      const writable = new Database(database);
      try { assert.ok(writable.run("DELETE FROM evidence").changes > 0); }
      finally { writable.close(); }
    }

    if (scenario === "proof-drift") writeFileSync(join(directory, "proof.txt"), "Other proof\n");
    if (scenario === "stale" || scenario === "stale-seal-mismatch") run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
    if (scenario === "unindexed") rmSync(database);
  }
  const before = snapshot(directory);
  const gitIndex = readFileSync(join(directory, ".git/index"));
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  if (cliMode) {
    assert.equal(Bun.version, "1.4.3");
    if (!traceCli) assert.ok(binary);
    const supportedScenarios = coverage
      ? ["lower", "lift", "bounded", "stale", "seal-mismatch-outside-hop", "index-seal-mismatch"]
      : ["lower", "lift", "bounded", "stale", "untracked-proof", "proof-drift", "tampered-index"];
    assert.ok(scenario && (sameLevel || wrongDirection || supportedScenarios.includes(scenario)));
    const subcommand = traceCli ? "trace" : coverage ? "coverage" : "traversal";
    const windows = process.platform === "win32";
    const nativePath = windows ? dirname(git) : join(scratch, "git-only");
    if (!windows) {
      mkdirSync(nativePath);
      symlinkSync(realpathSync.native(git), join(nativePath, "git"));
    }
    const search = { PATH: nativePath, cwd: directory };
    assert.ok(Bun.which("git", search));
    assert.equal(Bun.which("bun", search), null);
    assert.equal(Bun.which("node", search), null);
    const originalPath = Object.entries(fixtureEnvironment).find(([name]) => name.toUpperCase() === "PATH")?.[1];
    const env = {
      ...Object.fromEntries(Object.entries(fixtureEnvironment).filter(([name]) => name.toUpperCase() !== "PATH")),
      ...gitConfiguration, NO_COLOR: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0",
    };
    const state = () => [snapshot(directory), readFileSync(join(directory, ".git/index")).toString("base64")];
    const compare = (arguments_: string[], code: number, outsideScope = false) => {
      const args = ["control", subcommand, ...arguments_];
      const saved = state();
      const invoke = (command: string[], childPath?: string) =>
        Bun.spawnSync([...command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe",
          env: { ...env, PATH: childPath ?? originalPath } });
      const original = outsideScope ? undefined : invoke([process.execPath, "--preload", clock, cli]);
      if (original !== undefined) {
        assert.equal(original.exitCode, code, original.stderr.toString());
        assert.deepEqual(state(), saved);
      }
      if (binary === undefined) {
        assert.ok(original);
        console.log(JSON.stringify({ args, code: original.exitCode, stdout: original.stdout.toString(),
          stderr: original.stderr.toString() }).replaceAll(directory, "<fixture-root>"));
        return original.stdout.toString();
      }
      const port = invoke([binary], nativePath);
      if (original === undefined) {
        assert.equal(port.exitCode, 2, port.stderr.toString());
        assert.equal(port.stdout.length, 0);
        assert.equal(port.stderr.toString(), "semctx: command or repository outside native preview scope\n");
      } else {
        assert.equal(port.exitCode, code, port.stderr.toString());
        assert.deepEqual(port.stdout, original.stdout);
        assert.deepEqual(port.stderr, original.stderr);
      }
      assert.deepEqual(state(), saved);
      return port.stdout.toString();
    };
    const sourceSealMismatch = coverage && scenario === "seal-mismatch-outside-hop";
    const indexSealMismatch = coverage && scenario === "index-seal-mismatch";
    const flags = [sourceId, "--direction", direction, "--to", String(targetLevel),
      "--max-depth", String(maxDepth), "--max-results", "1"];
    if (sourceSealMismatch || indexSealMismatch) {
      flags.push(sourceSealMismatch ? "--source-seal" : "--index-seal", `sha256:${"0".repeat(64)}`);
    }
    const outsideScope = ["untracked-proof", "proof-drift", "tampered-index"].includes(scenario);
    if (traceCli) {
      const expectedCode = scenario === "stale" ? 3 : 0;
      const text = compare(flags, expectedCode);
      const serialized = compare([...flags, "--json"], expectedCode);
      if (expectedCode === 0) {
        const terminal = wrongDirection ? "empty" : scenario === "bounded" ? "budget_exhausted" : "success";
        const count = terminal === "success" ? 1 : 0;
        assert.equal(JSON.parse(serialized).terminalStatus, terminal);
        assert.equal(text, `${direction} ${sourceId} -> L${targetLevel}: ${count} path(s)${terminal === "budget_exhausted" ? " (truncated)" : ""}\n`);
      }
      console.log(`control trace CLI: ${scenario}`);
    } else {
      const text = compare(flags, 0, outsideScope);
      const serialized = compare([...flags, "--json"], 0, outsideScope);
      if (!outsideScope) {
        const sealedRefusal = scenario === "stale" || sourceSealMismatch || indexSealMismatch;
        const expectedStatus = sealedRefusal ? "refused"
          : wrongDirection ? "empty" : scenario === "bounded" ? "budget_exhausted" : "success";
        const report = JSON.parse(serialized);
        assert.equal(report.terminalStatus, expectedStatus);
        const count = expectedStatus === "success" ? (coverage && !sameLevel ? 2 : 1) : 0;
        assert.equal(text, `${expectedStatus}: ${count} ${coverage ? "level(s) covered" : "path(s)"}\n`);
        if (coverage) {
          assert.equal(report.payload?.coveredLevels.length ?? 0, count);
          if (sourceSealMismatch || indexSealMismatch) assert.equal(report.freshness.verdict, "FRESH");
          if (scenario === "lower") {
            compare([...flags, "--root", directory], 0);
            compare([...flags, "--root", directory, "--json"], 0);
            if (windows) {
              const linkedRoot = join(scratch, "linked fixture");
              symlinkSync(directory, linkedRoot, "junction");
              try {
                compare([...flags, "--root", linkedRoot, "--json"], 2, true);
              } finally { rmSync(linkedRoot); }
            }
          }
        }
        if (sealedRefusal) {
          assert.deepEqual(report.reasonCodes, ["INDEX_STALE"]);
          assert.equal(report.payload, null);
        }
        if (!coverage || scenario === "lower") {
          compare([], 1);
          compare(["unqualified", "--json"], 1);
          compare(["semantic:goal.fixture.high", "--direction=sideways", "--json"], 1);
          compare(["semantic:goal.fixture.high", "--to=7", "--json"], 1);
        }
      }
      console.log(`control ${subcommand} CLI: ${scenario}`);
    }
  } else {
    const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
    const client = new Client({ name: "semctx-control-traversal-witness", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    if (binary !== undefined && process.platform !== "win32") {
      const candidatePath = join(scratch, "mcp-git-only");
      mkdirSync(candidatePath);
      symlinkSync(realpathSync.native(git), join(candidatePath, "git"));
      assert.equal(Bun.which("bun", { PATH: candidatePath }), null);
      environment.PATH = candidatePath;
    }
    try {
      await client.connect(new StdioClientTransport({
        command: binary ?? process.execPath,
        args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
        cwd: directory, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: directory },
      }));
      if (scenario === "catalogue") {
        console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
      } else {
        const coordinates = explain ? { repositoryRoot: directory, sourceId: scenario === "unknown" ? "semantic:goal.missing" : sourceId, maxDepth: 0, maxResults: 1 }
          : graph || resume ? { repositoryRoot: directory }
          : { repositoryRoot: directory, sourceId, direction, targetLevel, maxDepth, maxResults: 1 };
        let sealArguments = {};
        if (coverage && scenario === "seal-match") {
          const observed = await client.callTool({ name: "semctx_control_traversal", arguments: coordinates });
          const content = observed.structuredContent as { freshness?: { seal?: { sealHash?: string } } } | undefined;
          const hash = content?.freshness?.seal?.sealHash;
          assert.ok(hash);
          sealArguments = { sourceSeal: hash, indexSeal: hash };
        }
        const response = await client.callTool({ name: tool, arguments: {
          ...coordinates, ...sealArguments,
          ...(coverage && scenario?.includes("seal-mismatch") ? { sourceSeal: `sha256:${"0".repeat(64)}` } : {}),
          ...(coverage && scenario === "invalid-seal" ? { indexSeal: "invalid" } : {}),
        } });
        if (explain) {
          assert.equal(response.isError, undefined);
          const report = response.structuredContent as {
            terminalStatus: string; reasonCodes: string[]; payload: { paths?: unknown[] } | null;
          };
          if (scenario === "stale") {
            assert.equal(report.terminalStatus, "refused");
            assert.deepEqual(report.reasonCodes, ["INDEX_STALE"]);
            assert.equal(report.payload, null);
          } else if (scenario === "unknown") {
            assert.equal(report.terminalStatus, "empty");
            assert.deepEqual(report.reasonCodes, ["COORDINATE_UNKNOWN"]);
          } else {
            assert.equal(report.terminalStatus, "success");
            assert.deepEqual(report.reasonCodes, []);
            assert.deepEqual(report.payload?.paths, [{ nodes: [sourceId], edges: [] }]);
          }
        }
        if (binary !== undefined && ["proof-drift", "untracked-proof"].includes(scenario ?? "")) {
          assert.equal(response.isError, true);
          assert.equal(response.structuredContent, undefined);
        }
        console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
      }
    } finally { await client.close(); }
  }
  assert.deepEqual(snapshot(directory), before);
  assert.deepEqual(readFileSync(join(directory, ".git/index")), gitIndex);
} finally { rmSync(scratch, { recursive: true, force: true }); }
