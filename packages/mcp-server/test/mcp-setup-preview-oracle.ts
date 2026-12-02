import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_MCP_NATIVE_PREVIEW;
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-mcp-setup-")));
const repositoryRoot = join(directory, "repository");
const tool = "semctx_setup";
const originalCli = join(import.meta.dir, "../../../apps/cli/src/index.ts");

function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: repositoryRoot, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function snapshot(root: string): Array<[string, number, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, number, string | undefined]> => {
    const path = join(root, name);
    const stat = statSync(path);
    if (stat.isDirectory()) return [[path, stat.mtimeMs, undefined], ...snapshot(path)];
    return [[path, stat.mtimeMs, readFileSync(path).toString("base64")]];
  });
}

try {
  mkdirSync(join(repositoryRoot, "migrations"), { recursive: true });
  writeFileSync(join(repositoryRoot, "migrations/fixture.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(repositoryRoot, ".gitignore"), ".semctx/\n");
  if (scenario?.startsWith("initialized") || scenario?.startsWith("polyglot-v1")) {
    const git = Bun.which("git");
    assert.ok(git);
    run(git, "init", "-q");
    run(git, "config", "core.autocrlf", "false");
    run(git, "add", "-f", ".gitignore", "migrations/fixture.sql");
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
    run(process.execPath, originalCli, "setup", "--json");
  }
  if (scenario?.startsWith("invalid-config")) {
    mkdirSync(join(repositoryRoot, ".semctx"));
    writeFileSync(join(repositoryRoot, ".semctx", "config.json"), "{bad");
  }
  const options = scenario === "invalid-confirm" ? { confirm: "true" }
    : scenario?.endsWith("-true") ? { confirm: true }
      : scenario?.endsWith("-false") ? { confirm: false } : {};
  const before = snapshot(repositoryRoot);
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-setup-preview-oracle", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const transport = new StdioClientTransport({
    command: binary ?? process.execPath,
    args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
    cwd: directory, stderr: "pipe",
    env: { ...environment, SEMCTX_ROOT: repositoryRoot, ...(binary === undefined ? {} : { PATH: directory }) },
  });
  try {
    await client.connect(transport);
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      const result = await client.callTool({
        name: tool, arguments: {
          repositoryRoot, ...options,
          ...(scenario?.startsWith("polyglot-v1") ? { polyglot: true } : {}),
        },
      });
      const report = result.structuredContent as Record<string, unknown> | undefined;
      if (report !== undefined) assert.equal(report["repositoryRoot"], repositoryRoot);
      if (report?.["kind"] === "setup_preflight") {
        assert.equal(report["requiresUserAuthorization"], true);
        const next = report["next"] as { arguments: Record<string, unknown> };
        assert.deepEqual(next.arguments, { repositoryRoot });
      }
      console.log(JSON.stringify(result).replaceAll(repositoryRoot, "<fixture-root>"));
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(repositoryRoot), before);
} finally { rmSync(directory, { recursive: true, force: true }); }
