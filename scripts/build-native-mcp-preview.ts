import { copyFileSync, existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import {
  NATIVE_MCP_MANIFEST_NAME,
  NATIVE_MCP_WORKER_NAME,
  nativeMcpBundleManifest,
} from "../packages/mcp-server/src/native-mcp-bundle";
import { buildPortablePluginArtifacts, writePortableTypeScriptLibs } from "./build-plugin-runtime";

const root = resolve(import.meta.dir, "..");
const args = process.argv.slice(2);
const mode = args[0];
const hybridCli = mode === "--hybrid-cli";
const nativeMcp = mode === "--native";
const native = nativeMcp || mode === "--native-cli";
const [requestedOutput, ...extra] = hybridCli || native ? args.slice(1) : args;
const target = nativeMcp && extra.length === 2 && extra[0] === "--target" ? extra[1] : undefined;
const nativeTarget = /^(?:x86_64|aarch64)(?:-apple-darwin|-pc-windows-msvc|-unknown-linux-gnu)$/;
if (!requestedOutput || (extra.length > 0 && !nativeTarget.test(target ?? ""))) {
  throw new Error("usage: bun scripts/build-native-mcp-preview.ts [--hybrid-cli | --native-cli | --native] <new-directory> [--target rust-triple with --native]");
}
const output = resolve(requestedOutput);
if (existsSync(output)) throw new Error("output already exists");

const staging = mkdtempSync(join(dirname(output), ".semctx-native-mcp-"));
const dist = join(staging, "dist");
const cargoTarget = join(staging, "target");
const cargoFeatures = native ? ["--features", "native-only"] : hybridCli ? ["--features", "packaged-fallback"] : [];
try {
  const built = Bun.spawnSync(
    ["cargo", "build", "--release", "--locked", "--manifest-path", "rust/app/Cargo.toml",
      "--bin", "semctx", "--target-dir", cargoTarget, ...cargoFeatures, ...(target ? ["--target", target] : [])],
    { cwd: root, stdout: "inherit", stderr: "inherit" },
  );
  if (built.exitCode !== 0) throw new Error(native ? "native preview build failed" : "native MCP worker build failed");

  mkdirSync(dist);
  const windows = target ? target.endsWith("-pc-windows-msvc") : process.platform === "win32";
  const suffix = windows ? ".exe" : "";
  const compiled = `semctx${suffix}`;
  const executable = join(target ? join(cargoTarget, target) : cargoTarget, "release", compiled);
  if (native || hybridCli) copyFileSync(executable, join(dist, compiled));
  if (native) {
    if (nativeMcp) copyFileSync(executable, join(dist, `semctx-mcp${suffix}`));
    for (const name of ["LICENSE", "NOTICE"]) copyFileSync(join(root, name), join(dist, name));
  } else {
    for (const [path, bytes] of await buildPortablePluginArtifacts()) {
      const member = join(dist, path);
      mkdirSync(dirname(member), { recursive: true });
      writeFileSync(member, bytes);
    }
    writePortableTypeScriptLibs(dist);
    copyFileSync(executable, join(dist, NATIVE_MCP_WORKER_NAME));
    if (hybridCli) {
      copyFileSync(process.execPath, join(dist, `bun${suffix}`));
    }
    writeFileSync(join(dist, NATIVE_MCP_MANIFEST_NAME), JSON.stringify(nativeMcpBundleManifest(dist)) + "\n");
  }
  if (existsSync(output)) throw new Error("output already exists");
  renameSync(dist, output);
} finally {
  rmSync(staging, { recursive: true, force: true });
}
