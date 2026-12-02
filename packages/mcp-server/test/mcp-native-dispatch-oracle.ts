import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario, rawExtra] = process.argv.slice(2);
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-native-dispatch-")));
const first = join(directory, "first");
const second = join(directory, "second");
const native = process.env.SEMCTX_MCP_NATIVE_PREVIEW;
try {
  mkdirSync(first);
  mkdirSync(second);
  if (scenario === "semantic-empty" || scenario === "semantic-valid" || scenario === "semantic-invalid") {
    const semantic = join(first, ".semctx", "semantic");
    mkdirSync(semantic, { recursive: true });
    if (scenario === "semantic-valid") {
      writeFileSync(join(semantic, "goal.sem"), "goal goal.fixture.readable\n  statement: Keep reports readable.\n  status: declared\n");
    }
    if (scenario === "semantic-invalid") {
      writeFileSync(join(semantic, "goal.sem"), "goal malformed\n  statement: Report invalid identifiers.\n  status: declared\n");
    }
  }
  if (scenario === "verify-initialized-empty") {
    const originalCli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
    const init = Bun.spawnSync([process.execPath, originalCli, "init", "--json"], { cwd: first });
    if (init.exitCode !== 0) throw new Error(init.stderr.toString());
  }
  if (scenario === "unindexed" || scenario === "inspect-unindexed" || scenario === "verify-unindexed") {
    mkdirSync(join(first, ".semctx"));
    writeFileSync(join(first, ".semctx", "config.json"), "{}");
  }
  const client = new Client({ name: "semctx-native-dispatch-parity", version: "0.1.0" },
    { versionNegotiation: { mode: era === "modern" ? { pin: "2026-07-28" } : "legacy", probe: { timeoutMs: 10_000 } } });
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  delete environment.SEMCTX_ROOT;
  const transport = new StdioClientTransport({
    command: native ?? process.execPath,
    args: native === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
    cwd: directory,
    env: { ...environment, ...(native === undefined ? {} : { PATH: directory }) },
    stderr: "pipe",
  });
  const statusTool = "semctx_control_status";
  const semanticTool = "semctx_semantic_check";
  const healthTool = "semctx_index_health";
  const inspectTool = "semctx_inspect";
  const verifyTool = "semctx_verify_change";
  const name = scenario?.startsWith("semantic-") ? semanticTool
    : scenario?.startsWith("health-") ? healthTool
      : scenario?.startsWith("inspect-") ? inspectTool
        : scenario?.startsWith("verify-") ? verifyTool : statusTool;
  try {
    await client.connect(transport);
    if (scenario === "catalogue") {
      const tools = (await client.listTools()).tools.filter((tool) => [statusTool, semanticTool, healthTool, inspectTool, verifyTool].includes(tool.name));
      console.log(JSON.stringify(tools));
    } else {
      const extra = rawExtra === undefined ? {} : JSON.parse(rawExtra) as Record<string, unknown>;
      const call = (repositoryRoot?: string) => client.callTool({ name,
        arguments: { repositoryRoot, ...extra } });
      if (scenario === "mismatch") await call(first);
      const target = scenario === "relative" || scenario === "semantic-relative" ? "."
        : scenario === "absent" ? undefined
          : scenario === "missing" ? join(directory, "missing")
            : scenario === "mismatch" ? second : first;
      console.log(JSON.stringify(await call(target)));
    }
  } finally { await client.close(); }
} finally { rmSync(directory, { recursive: true, force: true }); }
