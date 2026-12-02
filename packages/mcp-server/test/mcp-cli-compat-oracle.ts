import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import packageJson from "../package.json";

const [era, scenario] = process.argv.slice(2);
const native = process.env.SEMCTX_MCP_NATIVE_PREVIEW;
const scripts: Record<string, string> = {
  exact: `printf '%s\\n' '${packageJson.version}'`,
  mismatch: "printf '999.1.0\\n'",
  prerelease: "printf '999.1.0-rc.2+local\\n'",
  "large-version": "printf '184467440737095516160.1.0\\n'",
  "invalid-numeric": "printf '01.1.0\\n'",
  "invalid-identifier": "printf '1.1.0-01\\n'",
  "unicode-trim": `printf '\\357\\273\\277\\302\\240${packageJson.version}\\342\\200\\250'`,
  multi: "printf '1.0.0\\n2.0.0\\n'",
  nonzero: "printf '0.4.5\\n'; exit 7",
  "non-executable": "exit 1",
  "relative-path": `printf '%s\\n' '${packageJson.version}'`,
  timeout: "exec /bin/sleep 3",
};
const root = mkdtempSync(join(tmpdir(), "semctx-mcp-compat-root."));
try {
  const localBin = join(root, "bin");
  mkdirSync(localBin);
  const script = scenario === undefined ? undefined : scripts[scenario];
  const probeLog = join(root, "probe-log");
  if (script !== undefined) writeFileSync(join(localBin, "semctx"),
    `#!/bin/sh\n[ "$#" -eq 1 ] && [ "$1" = --version ] || exit 63\nprintf x >> "$SEMCTX_COMPAT_PROBE_LOG"\n${script}\n`,
    { mode: scenario === "non-executable" ? 0o600 : 0o700 });
  if (scenario === "path-cwd-decoy") {
    writeFileSync(join(root, "semctx"), '#!/bin/sh\nprintf x >> "$SEMCTX_COMPAT_PROBE_LOG"\nprintf "0.4.5\\n"\n',
      { mode: 0o700 });
  }
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-cli-compat-oracle", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const env = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  const transport = new StdioClientTransport({
    command: native ?? process.execPath,
    args: native === undefined ? [
      process.env.SEMCTX_MCP_ORACLE_ENTRY ?? join(import.meta.dir, "../src/index.ts"),
      ...(process.env.SEMCTX_MCP_ORACLE_OPT_IN === "1" ? ["--semctx-native-read-only"] : []),
    ] : ["--semctx-mcp-native-preview"],
    cwd: root,
    env: {
      ...env,
      PATH: scenario === "relative-path" ? `${delimiter}bin${delimiter}`
        : scenario === "path-cwd-decoy" ? `${delimiter}${localBin}${delimiter}` : localBin,
      SEMCTX_ROOT: root,
      SEMCTX_COMPAT_PROBE_LOG: probeLog,
    },
    stderr: "pipe",
  });
  try {
    await client.connect(transport);
    if (scenario === "catalogue") {
      const tools = await client.listTools();
      console.log(JSON.stringify(tools.tools.filter((tool) => tool.name === "semctx_cli_compatibility")));
    } else {
      console.log(JSON.stringify(await client.callTool({
        name: "semctx_cli_compatibility",
        arguments: { repositoryRoot: scenario === "invalid-root" ? "." : root },
      })));
      const executions = existsSync(probeLog) ? readFileSync(probeLog).length : 0;
      const expectedExecutions = script === undefined || scenario === "non-executable" ? 0 : 1;
      if (executions !== expectedExecutions) {
        throw Error(`expected ${expectedExecutions} probe executions, got ${executions}`);
      }
      if (existsSync(join(root, ".semctx"))) throw Error("version probe created a workspace");
    }
  } finally { await client.close(); }
} finally { rmSync(root, { force: true, recursive: true }); }
