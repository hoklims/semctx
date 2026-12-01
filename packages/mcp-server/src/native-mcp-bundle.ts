import { createHash } from "node:crypto";
import { lstatSync, readFileSync } from "node:fs";
import { basename, dirname, isAbsolute, join } from "node:path";

export const NATIVE_READ_ONLY_FLAG = "--semctx-native-read-only";
export const MCP_ENTRY_NAME = "semctx-mcp.js";
export const NATIVE_MCP_MANIFEST_NAME = "semctx-native-mcp.json";
export const NATIVE_MCP_WORKER_NAME = process.platform === "win32" ? "semctx-native-mcp.exe" : "semctx-native-mcp";

function regularFileDigest(path: string): string {
  if (!lstatSync(path).isFile()) throw new Error("expected a regular bundle member");
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

export function nativeMcpBundleManifest(directory: string) {
  return {
    schemaVersion: 1,
    platform: process.platform,
    arch: process.arch,
    entrySha256: regularFileDigest(join(directory, MCP_ENTRY_NAME)),
    sharedSha256: regularFileDigest(join(directory, "semctx-shared.js")),
    workerSha256: regularFileDigest(join(directory, NATIVE_MCP_WORKER_NAME)),
  };
}

export function nativeReadOnlyRequested(argv: readonly string[]): boolean {
  return argv.length === 3 && argv[2] === NATIVE_READ_ONLY_FLAG;
}

export function nativeMcpWorkerForBundle(entry: string, optedIn: boolean): string | undefined {
  if (!optedIn || !isAbsolute(entry) || basename(entry) !== MCP_ENTRY_NAME) return undefined;
  const directory = dirname(entry);
  const manifestPath = join(directory, NATIVE_MCP_MANIFEST_NAME);
  try {
    const metadata = lstatSync(manifestPath);
    if (!metadata.isFile() || metadata.size > 4096) return undefined;
    const manifest: unknown = JSON.parse(readFileSync(manifestPath, "utf8"));
    if (manifest === null || typeof manifest !== "object" || Array.isArray(manifest)) return undefined;
    const expected = Object.entries(nativeMcpBundleManifest(directory));
    if (Object.keys(manifest).length !== expected.length) return undefined;
    if (!expected.every(([key, value]) => Object.hasOwn(manifest, key) && Reflect.get(manifest, key) === value)) {
      return undefined;
    }
    return join(directory, NATIVE_MCP_WORKER_NAME);
  } catch {
    return undefined;
  }
}
