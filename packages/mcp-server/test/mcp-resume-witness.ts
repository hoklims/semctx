import { HandoffCapsuleSchema } from "@semantic-context/semantic-engine";
import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { lstatSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_RESUME_NATIVE;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-resume-")));
const git = Bun.which("git");
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const semantic = join(directory, ".semctx/semantic");
const working = join(directory, ".semctx/working");
const active = join(working, "active-change.sem");
const handoff = join(working, "handoff.json");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: directory, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}

function snapshot(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    if (name === ".git") return [];
    const path = join(root, name);
    const stat = lstatSync(path);
    if (stat.isSymbolicLink()) return [[path, readlinkSync(path)]];
    if (stat.isDirectory()) return [[path, undefined], ...snapshot(path)];
    return [[path, readFileSync(path).toString("base64")]];
  });
}

try {
  assert.ok(git);
  writeFileSync(join(directory, "schema.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(directory, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "add", "-f", ".gitignore", "schema.sql");
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  run(process.execPath, cli, "setup", "--json");
  writeFileSync(join(semantic, "evidence.sem"), "evidence evidence.fixture.account\n  statement: Fixture verifies identity\n  status: tested\n");
  if (scenario !== "empty" && scenario !== "catalogue") {
    run(process.execPath, cli, "change", "open", "fixture", "--statement", "Account identity",
      "--requires", "evidence.fixture.account,evidence.fixture.unconfirmed",
      "--preserves", "invariant.fixture.identity", "--json");
    run(process.execPath, cli, "semantic", "handoff", "--note", "Restore café context", "--json");
    if (scenario === "numeric-version") {
      writeFileSync(handoff, readFileSync(handoff, "utf8").replace('"version": 1,', '"version": 1.0,'));
    }
    if (scenario === "persisted-with-malformed-active") writeFileSync(active, "malformed working declaration\n");
    if (scenario === "malformed-json") writeFileSync(handoff, "{malformed");
    if (scenario === "unsupported-version") {
      const capsule = JSON.parse(readFileSync(handoff, "utf8")) as Record<string, unknown>;
      writeFileSync(handoff, JSON.stringify({ ...capsule, version: 2 }));
    }
    if (scenario === "linked") {
      const target = join(directory, "outside-capsule.json");
      writeFileSync(target, readFileSync(handoff));
      rmSync(handoff);
      symlinkSync(target, handoff);
    }
    if (scenario === "active-without-handoff") rmSync(handoff);
  }
  const before = snapshot(directory);
  if (scenario?.startsWith("persisted") || scenario === "numeric-version") {
    const cliResult = binary === undefined
      ? run(process.execPath, cli, "semantic", "resume", "--json")
      : run(binary, "semantic", "resume", "--json");
    assert.deepEqual(JSON.parse(cliResult), JSON.parse(readFileSync(handoff, "utf8")));
  }

  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-native-resume-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
      cwd: directory, stderr: "pipe", env: { ...environment, SEMCTX_ROOT: directory },
    }));
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === "semctx_resume")));
    } else {
      const response = await client.callTool({ name: "semctx_resume", arguments: { repositoryRoot: directory } });
      if (scenario === "active-without-handoff") {
        assert.notEqual(response.isError, true);
        const capsule = HandoffCapsuleSchema.parse(response.structuredContent);
        assert.equal(capsule.activeChangeId, "change.fixture");
        assert.deepEqual(capsule.proofsObtained, ["evidence.fixture.account"]);
        assert.deepEqual(capsule.pendingProofs, ["evidence.fixture.unconfirmed"]);
        assert.equal(response.content[0]?.type, "text");
        const block = response.content[0];
        assert.ok(block?.type === "text");
        assert.deepEqual(JSON.parse(block.text), response.structuredContent);
        const { createdAt } = capsule;
        assert.match(createdAt, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
        console.log(JSON.stringify(response).replaceAll(createdAt, "<createdAt>"));
      } else {
        console.log(JSON.stringify(response).replaceAll(directory, "<fixture-root>"));
      }
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(directory), before);
} finally { rmSync(directory, { recursive: true, force: true }); }
