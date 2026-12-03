import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { linkSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const [era, scenario, surface] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_ARCHITECTURE_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_ARCHITECTURE_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-architecture-")));
const directory = join(scratch, "repository");
const clock = join(scratch, "clock.js");
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const database = join(directory, ".semctx/semctx.db");
const tool = "semctx_control_compare_architecture";
const cliMode = surface === "cli";
const windows = process.platform === "win32";
const gitConfig = join(scratch, "gitconfig");
const env = cliMode ? Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|NO_COLOR$|FORCE_COLOR$)/iu.test(name))) : process.env;
const fixtureEnv = cliMode ? { ...env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1" } : env;

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe",
    env: { ...fixtureEnv, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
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
    if (stat.isSymbolicLink()) return [[path, readlinkSync(path)]];
    return [[path, readFileSync(path).toString("base64")]];
  });
}

try {
  assert.ok(git);
  mkdirSync(directory);
  if (cliMode) writeFileSync(gitConfig, "");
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
  if (cliMode) {
    run(git, "config", "core.autocrlf", "false");
    run(git, "config", "core.excludesFile", gitConfig);
  }
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  if (scenario !== "uninitialized") {
    run(process.execPath, "--preload", clock, cli, "setup", "--json");
    const authoredPath = ".semctx/semantic/goals.sem";
    if (scenario?.startsWith("authored")) writeFileSync(join(directory, authoredPath),
      "goal goal.fixture.rationale\n  statement: Keep account identity\n  appliesAtLevel: 2\n");
    run(git, "add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic");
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

    if (scenario === "stale") run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "move head");
    if (scenario === "unindexed") rmSync(database);
  }
  const goal = { id:"semantic:goal.fixture.rationale", level:2, category:"goal", fingerprint:"target-property" };
  const invariant = { id:"semantic:invariant.fixture.identity", level:4, category:"invariant", fingerprint:"target-invariant" };
  const elements = scenario === "authored-remove" ? []
    : scenario === "authored-change" ? [invariant, goal] : [invariant];
  const relations = scenario === "authored-change" ? [{
    from: invariant.id, to: goal.id, relation:"preserves", fingerprint:"authored target",
  }] : [];
  const target = { id:"planned:fixture", commit:"git:target", capturedAt: scenario === "offset-target" ? "2026-03-04T05:06+0200"
    : scenario === "minute-target" ? "2026-03-04T05:06Z"
    : scenario === "precise-target" ? "2026-03-04T05:06:07.123456789012Z"
    : scenario === "invalid-date" ? "2026-02-29T05:06:07Z" : "2026-03-04T05:06:07.000Z",
    elements: scenario === "invalid-target" ? [invariant, invariant] : elements, relations,
  };
  if (cliMode) {
    assert.equal(Bun.version, "1.4.3");
    assert.ok(binary && scenario === "authored-change");
    const directoryTarget = ".semctx/working";
    const path = `${directoryTarget}/target.json`;
    const empty = `${directoryTarget}/empty.json`;
    const incomplete = `${directoryTarget}/incomplete.json`;
    const missing = `${directoryTarget}/missing.json`;
    mkdirSync(join(directory, directoryTarget), { recursive: true });
    writeFileSync(join(directory, path), JSON.stringify(target));
    writeFileSync(join(directory, empty), " \n");
    writeFileSync(join(directory, incomplete), "{");
    const unsupportedSchema = `${directoryTarget}/unadmitted.json`;
    writeFileSync(join(directory, unsupportedSchema), "{}");
    const refusedPaths = [unsupportedSchema, "../outside.json", `${directoryTarget}/absent/target.json`];
    const gitOnly = windows ? dirname(git) : join(scratch, "git-only");
    const outsideTarget = join(scratch, "outside-target");
    if (windows) {
      const linkedDirectory = join(directoryTarget, "linked");
      const linked = join(linkedDirectory, "target.json");
      const hardlinked = join(directoryTarget, "hardlink.json");
      const hardlinkSource = join(directoryTarget, "hardlink-source.json");
      writeFileSync(join(directory, hardlinkSource), JSON.stringify(target));
      linkSync(join(directory, hardlinkSource), join(directory, hardlinked));
      mkdirSync(outsideTarget);
      writeFileSync(join(outsideTarget, "target.json"), JSON.stringify(target));
      symlinkSync(outsideTarget, join(directory, linkedDirectory), "junction");
      refusedPaths.push(linked, hardlinked);
    } else {
      const linked = `${directoryTarget}/linked.json`;
      symlinkSync("target.json", join(directory, linked));
      refusedPaths.push(linked);
      mkdirSync(gitOnly);
      symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
      assert.deepEqual(readdirSync(gitOnly), ["git"]);
    }
    assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
    assert.equal(Bun.which("node", { PATH: gitOnly }), null);
    const state = () => [snapshot(directory), windows ? snapshot(outsideTarget) : [],
      readFileSync(join(directory, ".git/index")).toString("base64")];
    const before = state();
    const originalPath = Object.entries(fixtureEnv).find(([name]) => name.toUpperCase() === "PATH")?.[1];
    const withoutPath = Object.fromEntries(Object.entries(fixtureEnv).filter(([name]) => name.toUpperCase() !== "PATH"));
    const spawn = (command: string[], flags: string[], childPath: string | undefined) => {
      const child = Bun.spawnSync([...command, ...flags], { cwd: directory, stdout: "pipe", stderr: "pipe",
        env: { ...withoutPath, PATH: childPath }, timeout: 15_000 });
      assert.deepEqual(state(), before);
      return { status: child.exitCode, stdout: child.stdout.toString(), stderr: child.stderr.toString() };
    };
    for (const [arguments_, status, explanation] of [
      [["--target", path, "--json"], 0, "architecture_comparison"],
      [["--target", path], 0, "success: architecture comparison"],
      [["--target", path, "--root", directory, "--json"], 0, "architecture_comparison"],
      [["--target", empty], 1, "Unexpected EOF"],
      [["--target", incomplete], 1, "Expected '}'"],
      [["--target", missing], 1, "target architecture file does not exist"],
      [[], 1, "--target is required"],
    ] as const) {
      const flags = ["control", "compare-architecture", ...arguments_];
      const bun = spawn([process.execPath, cli], flags, originalPath);
      assert.equal(bun.status, status);
      assert.ok(`${bun.stdout}${bun.stderr}`.includes(explanation));
      assert.deepEqual(spawn([binary], flags, gitOnly), bun);
    }
    for (const outside of refusedPaths) {
      assert.deepEqual(spawn([binary], ["control", "compare-architecture", "--target", outside], gitOnly), {
        status: 2, stdout: "", stderr: "semctx: command or repository outside native preview scope\n",
      });
    }
    console.log(`CLI control compare-architecture matched 7 Bun invocations and kept ${refusedPaths.length} inputs outside preview`);
  } else {
    const before = snapshot(directory);
    const environment = Object.fromEntries(Object.entries(process.env).filter(
      (entry): entry is [string, string] => entry[1] !== undefined,
    ));
    const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
    const client = new Client({ name: "semctx-control-architecture-witness", version: "0.1.0" },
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
        const response = await client.callTool({ name: tool, arguments: { repositoryRoot: directory, target } });
        if (scenario === "tampered-index") {
          const report = response.structuredContent as Record<string, unknown> | undefined;
          assert.equal(report?.["terminalStatus"], "refused");
          assert.deepEqual(report?.["reasonCodes"], ["INDEX_STALE"]);
          assert.equal(report?.["payload"], null);
        }
        if (binary !== undefined && scenario === "dirty") {
          assert.equal(response.isError, true);
          assert.equal(response.structuredContent, undefined);
        }
        console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
      }
    } finally { await client.close(); }
    assert.deepEqual(snapshot(directory), before);
  }
} finally { rmSync(scratch, { recursive: true, force: true }); }
