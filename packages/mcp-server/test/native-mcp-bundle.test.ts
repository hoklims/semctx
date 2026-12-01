import { test, expect } from "bun:test";
import { createHash } from "node:crypto";
import { mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { nativeMcpWorkerForBundle, nativeReadOnlyRequested } from "../src/native-mcp-bundle";

const digest = (content: string) => createHash("sha256").update(content).digest("hex");
const workerName = process.platform === "win32" ? "semctx-native-mcp.exe" : "semctx-native-mcp";

test("binds an opted-in MCP entry to its same-build worker and shared chunk", () => {
  const bundle = mkdtempSync(join(tmpdir(), "semctx-mcp-bundle."));
  const entry = join(bundle, "semctx-mcp.js");
  const shared = join(bundle, "semctx-shared.js");
  const worker = join(bundle, workerName);
  const manifestPath = join(bundle, "semctx-native-mcp.json");
  const manifest = {
    schemaVersion: 1,
    platform: process.platform,
    arch: process.arch,
    entrySha256: digest("entry"),
    sharedSha256: digest("shared"),
    workerSha256: digest("worker"),
  };
  try {
    writeFileSync(entry, "entry");
    writeFileSync(shared, "shared");
    writeFileSync(worker, "worker");
    expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    writeFileSync(manifestPath, JSON.stringify(manifest));
    expect(nativeMcpWorkerForBundle(entry, false)).toBeUndefined();
    expect(nativeReadOnlyRequested(["bun", entry, worker])).toBe(false);
    expect(nativeMcpWorkerForBundle(entry, true)).toBe(worker);
    expect(nativeReadOnlyRequested(["bun", entry, "--semctx-native-read-only"])).toBe(true);
    expect(nativeReadOnlyRequested(["bun", entry])).toBe(false);
    expect(nativeMcpWorkerForBundle(shared, true)).toBeUndefined();

    writeFileSync(worker, "different worker");
    expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    writeFileSync(worker, "worker");
    writeFileSync(shared, "different chunk");
    expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    writeFileSync(shared, "shared");
    writeFileSync(entry, "different entry");
    expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    writeFileSync(entry, "entry");
    writeFileSync(manifestPath, JSON.stringify({ ...manifest, arch: "riscv64" }));
    expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    writeFileSync(manifestPath, JSON.stringify({ ...manifest, path: worker }));
    expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    writeFileSync(manifestPath, JSON.stringify(manifest));

    if (process.platform !== "win32") {
      const moved = join(bundle, "moved-worker");
      renameSync(worker, moved);
      symlinkSync(moved, worker);
      expect(nativeMcpWorkerForBundle(entry, true)).toBeUndefined();
    }
  } finally { rmSync(bundle, { recursive: true, force: true }); }
});
