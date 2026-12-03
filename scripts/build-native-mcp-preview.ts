import { copyFileSync, existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import {
  NATIVE_MCP_MANIFEST_NAME,
  NATIVE_MCP_WORKER_NAME,
  nativeMcpBundleManifest,
} from "../packages/mcp-server/src/native-mcp-bundle";
import { cargoExecutable, preparePinnedPythonAssets } from "./native-python-assets";
import { buildPortablePluginArtifacts, writePortableTypeScriptLibs } from "./build-plugin-runtime";

const root = resolve(import.meta.dir, "..");
const args = process.argv.slice(2);
const mode = args[0];
const hybridCli = mode === "--hybrid-cli";
const nativeMcp = mode === "--native";
const native = nativeMcp || mode === "--native-cli";
const [requestedOutput, ...extra] = hybridCli || native ? args.slice(1) : args;
const finalOption = extra.at(-1);
const pythonFeature = nativeMcp && (finalOption === "--python-index-preview"
  || finalOption === "--python-index-first-record-preview" || finalOption === "--python-index-workspace-first-probe"
  || finalOption === "--python-workspace-unflagged-preview")
  ? finalOption.slice(2) : undefined;
const pinnedPython = pythonFeature !== undefined;
const reconcilePreview = nativeMcp && finalOption === "--reconcile-diff-preview";
const continuationPreview = nativeMcp && finalOption === "--continuation-preview";
const changeOpenPreview = nativeMcp && finalOption === "--change-open-preview";
const targetArgs = pinnedPython || reconcilePreview || continuationPreview || changeOpenPreview ? extra.slice(0, -1) : extra;
const target = nativeMcp && targetArgs.length === 2 && targetArgs[0] === "--target" ? targetArgs[1] : undefined;
const nativeTarget = /^(?:x86_64|aarch64)(?:-apple-darwin|-pc-windows-msvc|-unknown-linux-gnu)$/;
if (!requestedOutput || (targetArgs.length > 0 && !nativeTarget.test(target ?? ""))) {
  throw new Error("usage: bun scripts/build-native-mcp-preview.ts [--hybrid-cli | --native-cli | --native] <new-directory> [--target rust-triple with --native] [--python-index-preview | --python-index-first-record-preview | --python-index-workspace-first-probe | --python-workspace-unflagged-preview | --reconcile-diff-preview | --continuation-preview | --change-open-preview with --native]");
}
const windowsBuild = process.platform === "win32" || target?.endsWith("-windows-msvc");
const windowsX64 = target === "x86_64-pc-windows-msvc"
  || (target === undefined && process.platform === "win32" && process.arch === "x64");
if (continuationPreview && windowsBuild && !windowsX64) {
  throw new Error("CONTINUATION_PREVIEW_UNSUPPORTED_PLATFORM");
}
if (changeOpenPreview && windowsBuild) throw new Error("CHANGE_OPEN_PREVIEW_UNSUPPORTED_PLATFORM");
const windowsPlainPython = pythonFeature === "python-index-preview" && process.platform === "win32"
  && process.arch === "x64" && (target === undefined || target === "x86_64-pc-windows-msvc");
if (pinnedPython && windowsBuild && !windowsPlainPython) {
  throw new Error("PYTHON_INDEX_PREVIEW_UNSUPPORTED_PLATFORM");
}
const output = resolve(requestedOutput);
if (existsSync(output)) throw new Error("output already exists");

const staging = mkdtempSync(join(dirname(output), ".semctx-native-mcp-"));
const dist = join(staging, "dist");
const cargoTarget = join(staging, "target");
const reconcileFeature = reconcilePreview
  ? windowsBuild ? "windows-reconcile-diff-preview" : "reconcile-diff-preview"
  : undefined;
const continuationFeatures = continuationPreview
  ? windowsBuild ? "windows-handoff-explain-preview,windows-reconcile-diff-preview"
    : "handoff-explain-preview,reconcile-diff-preview,resume-v2-preview,unix-mcp-change-open-proof"
  : undefined;
const changeOpenFeature = changeOpenPreview ? "unix-mcp-change-open-proof" : undefined;
const feature = pythonFeature === "python-workspace-unflagged-preview"
  ? `${pythonFeature},sql-python-ordinary-record-preview`
  : pythonFeature ?? reconcileFeature ?? continuationFeatures ?? changeOpenFeature;
const nativeFeatures = ["native-only", windowsX64 ? "windows-support-preview" : undefined, feature]
  .filter(Boolean).join(",");
const cargoFeatures = native ? ["--features", nativeFeatures] : hybridCli ? ["--features", "packaged-fallback"] : [];
try {
  const python = pinnedPython
    ? preparePinnedPythonAssets(root, staging, "rust/app/Cargo.toml", nativeFeatures, target)
    : undefined;
  const built = Bun.spawnSync(
    ["cargo", "build", "--release", "--locked", "--manifest-path", "rust/app/Cargo.toml",
      "--bin", "semctx", "--target-dir", cargoTarget, ...cargoFeatures, ...(target ? ["--target", target] : []),
      ...(python ? ["--message-format=json-render-diagnostics"] : [])],
    python
      ? { cwd: root, stdout: "pipe", stderr: "inherit",
        env: { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: python.input } }
      : { cwd: root, stdout: "inherit", stderr: "inherit" },
  );
  if (built.exitCode !== 0) throw new Error(native ? "native preview build failed" : "native MCP worker build failed");

  mkdirSync(dist);
  const windows = target ? target.endsWith("-pc-windows-msvc") : process.platform === "win32";
  const suffix = windows ? ".exe" : "";
  const compiled = `semctx${suffix}`;
  const executable = python
    ? cargoExecutable(built.stdout?.toString() ?? "", python.packageId, "semctx", "bin")
    : join(target ? join(cargoTarget, target) : cargoTarget, "release", compiled);
  if (basename(executable) !== compiled) throw new Error("unexpected native preview name from Cargo");
  if (native || hybridCli) copyFileSync(executable, join(dist, compiled));
  if (native) {
    if (nativeMcp) copyFileSync(executable, join(dist, `semctx-mcp${suffix}`));
    copyFileSync(join(root, "LICENSE"), join(dist, "LICENSE"));
    if (python) writeFileSync(join(dist, "NOTICE"), python.notice);
    else copyFileSync(join(root, "NOTICE"), join(dist, "NOTICE"));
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
