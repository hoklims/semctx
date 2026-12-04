import { lstatSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import claude from "../plugins/claude-code/.mcp.json" with { type: "json" };
import codex from "../plugins/semctx-control/.mcp.json" with { type: "json" };

export const MCP_CONFIG_NAME = "semctx-mcp-config.mjs";
export const nativePreviewHost = `${process.platform}-${process.arch}`;
export const nativePreviewTarget = new Map([
  ["linux-x64", "x86_64-unknown-linux-gnu"],
  ["linux-arm64", "aarch64-unknown-linux-gnu"],
  ["darwin-x64", "x86_64-apple-darwin"],
  ["darwin-arm64", "aarch64-apple-darwin"],
  ["win32-x64", "x86_64-pc-windows-msvc"],
]).get(nativePreviewHost);
export const nativePreviewPackageName = `semctx-native-preview-${nativePreviewHost}`;
export const nativeMcpName = process.platform === "win32" ? "semctx-mcp.exe" : "semctx-mcp";

export function installedMcpConfig(host, directory) {
  if (host !== "claude" && host !== "codex") throw new Error("expected claude or codex");
  if (nativePreviewTarget === undefined) throw new Error(`native preview has no package target for ${nativePreviewHost}`);
  const installed = realpathSync(directory);
  const packageJson = JSON.parse(readFileSync(join(installed, "package.json"), "utf8"));
  if (packageJson?.name !== nativePreviewPackageName || packageJson.private !== true) {
    throw new Error(`expected an installed ${nativePreviewPackageName} package`);
  }
  const command = join(installed, nativeMcpName);
  if (!lstatSync(command, { throwIfNoEntry: false })?.isFile()) throw new Error("expected a regular packaged MCP executable");
  const existing = host === "claude" ? claude.mcpServers.semctx : { ...codex.mcpServers.semctx, cwd: installed };
  return { mcpServers: { semctx: { ...existing, command, args: [] } } };
}

const ownPath = fileURLToPath(import.meta.url);
if (process.argv[1] && realpathSync(process.argv[1]) === ownPath) {
  const [host, ...extra] = process.argv.slice(2);
  if (extra.length !== 0 || (host !== "claude" && host !== "codex")) {
    throw new Error("usage: node semctx-mcp-config.mjs <claude|codex>");
  }
  console.log(JSON.stringify(installedMcpConfig(host, dirname(ownPath)), null, 2));
}
