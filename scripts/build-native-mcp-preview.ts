import { copyFileSync, existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import {
  NATIVE_MCP_MANIFEST_NAME,
  NATIVE_MCP_WORKER_NAME,
  nativeMcpBundleManifest,
} from "../packages/mcp-server/src/native-mcp-bundle";
import { buildPortablePluginArtifacts, writePortableTypeScriptLibs } from "./build-plugin-runtime";

const root = resolve(import.meta.dir, "..");
const [requestedOutput, ...extra] = process.argv.slice(2);
if (!requestedOutput || extra.length > 0) throw new Error("usage: bun scripts/build-native-mcp-preview.ts <new-directory>");
const output = resolve(requestedOutput);
if (existsSync(output)) throw new Error("output already exists");

const staging = mkdtempSync(join(dirname(output), ".semctx-native-mcp-"));
const dist = join(staging, "dist");
const cargoTarget = join(staging, "target");
try {
  const built = Bun.spawnSync(
    ["cargo", "build", "--release", "--locked", "--manifest-path", "rust/app/Cargo.toml",
      "--bin", "semctx", "--target-dir", cargoTarget],
    { cwd: root, stdout: "inherit", stderr: "inherit" },
  );
  if (built.exitCode !== 0) throw new Error("native MCP worker build failed");

  mkdirSync(dist);
  for (const [path, bytes] of await buildPortablePluginArtifacts()) {
    const member = join(dist, path);
    mkdirSync(dirname(member), { recursive: true });
    writeFileSync(member, bytes);
  }
  writePortableTypeScriptLibs(dist);
  const compiled = process.platform === "win32" ? "semctx.exe" : "semctx";
  copyFileSync(join(cargoTarget, "release", compiled), join(dist, NATIVE_MCP_WORKER_NAME));
  writeFileSync(join(dist, NATIVE_MCP_MANIFEST_NAME), JSON.stringify(nativeMcpBundleManifest(dist)) + "\n");
  if (existsSync(output)) throw new Error("output already exists");
  renameSync(dist, output);
} finally {
  rmSync(staging, { recursive: true, force: true });
}
