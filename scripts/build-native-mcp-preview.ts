import { createHash } from "node:crypto";
import { copyWindowsV8ProductAssets, readWindowsV8Input, requireWindowsV8PrivateOutput, splitWindowsV8Args, windowsV8ProductFeature } from "./native-windows-v8-product";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { cargoExecutable, preparePinnedPythonAssets } from "./native-python-assets";
import { authorizationPreviewFeatures, copyGnuV8Assets, fileDigest, gnuV8ProductFeatures, gnu217ProductPreviewFlag, gnu217ProductSource, prepareProductPreview, productReceiptName, productSource, readGnuV8Input, requireGnu217Artifact, requireProductPreviewHost, splitGnuV8Args } from "./native-product-preview";
import { buildPortablePluginArtifacts, writePortableTypeScriptLibs } from "./build-plugin-runtime";

import { copyDarwinV8ProductAssets, darwinV8Feature, readDarwinV8Input, splitDarwinV8Args, verifyDarwinV8ProductAssets } from "./native-darwin-v8-product";

const root = resolve(import.meta.dir, "..");


const windowsArgs = splitWindowsV8Args(process.argv.slice(2));
const darwinArgs = splitDarwinV8Args(windowsArgs.args);
const { args, v8Coordinates } = splitGnuV8Args(darwinArgs.args);
if ([darwinArgs.coordinates, windowsArgs.coordinates, v8Coordinates].filter(Boolean).length > 1) throw new Error("expected one private V8 input");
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
const authorizationPreview = nativeMcp && finalOption === "--authorization-verifier-preview";
const productProducer = nativeMcp && finalOption === gnu217ProductPreviewFlag ? gnu217ProductPreviewFlag : undefined;
const productPreview = (nativeMcp && finalOption === "--product-preview") || productProducer !== undefined;
const windowsSqlV2Repeat = nativeMcp && finalOption === "--windows-sql-v2-repeat-record-preview";
const windowsSqlV2Preview = windowsSqlV2Repeat || (nativeMcp && finalOption === "--windows-sql-v2-first-record-preview");
const windowsTargetProposePreview = nativeMcp && finalOption === "--windows-target-propose-preview";
const targetArgs = windowsTargetProposePreview || windowsSqlV2Preview || pinnedPython || reconcilePreview || continuationPreview || changeOpenPreview || authorizationPreview || productPreview ? extra.slice(0, -1) : extra;
const target = nativeMcp && targetArgs.length === 2 && targetArgs[0] === "--target" ? targetArgs[1] : undefined;
const nativeTarget = /^(?:x86_64|aarch64)(?:-apple-darwin|-pc-windows-msvc|-unknown-linux-gnu)$/;
if (!requestedOutput || (targetArgs.length > 0 && !nativeTarget.test(target ?? ""))) {
  throw new Error("usage: bun scripts/build-native-mcp-preview.ts [--hybrid-cli | --native-cli | --native] <new-directory> [--target rust-triple with --native] [--python-index-preview | --python-index-first-record-preview | --python-index-workspace-first-probe | --python-workspace-unflagged-preview | --reconcile-diff-preview | --continuation-preview | --change-open-preview | --authorization-verifier-preview | --product-preview | --gnu217-product-preview | --windows-sql-v2-first-record-preview | --windows-sql-v2-repeat-record-preview | --windows-target-propose-preview with --native]");
}
const windowsBuild = process.platform === "win32" || target?.endsWith("-windows-msvc");
const windowsX64 = target === "x86_64-pc-windows-msvc"
  || (target === undefined && process.platform === "win32" && process.arch === "x64");
if (windowsSqlV2Preview && !(process.platform === "win32" && process.arch === "x64" && windowsX64)) {
  throw new Error(windowsSqlV2Repeat
    ? "WINDOWS_SQL_V2_REPEAT_RECORD_PREVIEW_UNSUPPORTED_PLATFORM"
    : "WINDOWS_SQL_V2_FIRST_RECORD_PREVIEW_UNSUPPORTED_PLATFORM");
}
if (windowsTargetProposePreview && !(process.platform === "win32" && process.arch === "x64" && windowsX64)) {
  throw new Error("WINDOWS_TARGET_PROPOSE_PREVIEW_UNSUPPORTED_PLATFORM");
}
if (continuationPreview && windowsBuild && !windowsX64) {
  throw new Error("CONTINUATION_PREVIEW_UNSUPPORTED_PLATFORM");
}
if (changeOpenPreview && windowsBuild) throw new Error("CHANGE_OPEN_PREVIEW_UNSUPPORTED_PLATFORM");
if (authorizationPreview && (windowsBuild || !["darwin", "linux"].includes(process.platform))) {
  throw new Error("AUTHORIZATION_VERIFIER_PREVIEW_UNSUPPORTED_PLATFORM");
}
const windowsPlainPython = pythonFeature === "python-index-preview" && process.platform === "win32"
  && process.arch === "x64" && (target === undefined || target === "x86_64-pc-windows-msvc");
if (pinnedPython && windowsBuild && !windowsPlainPython) {
  throw new Error("PYTHON_INDEX_PREVIEW_UNSUPPORTED_PLATFORM");
}
const productTarget = productPreview ? requireProductPreviewHost(target, productProducer) : undefined;
const v8 = v8Coordinates ? await readGnuV8Input(v8Coordinates, productProducer, productTarget, root) : undefined;
if (darwinArgs.coordinates && productProducer) throw new Error("Darwin V8 requires the ordinary product builder");
const darwin = darwinArgs.coordinates ? readDarwinV8Input(darwinArgs.coordinates, productTarget, root) : undefined;
if (windowsArgs.coordinates && productProducer) throw new Error("Windows V8 requires the ordinary product builder");
const windowsV8 = windowsArgs.coordinates ? readWindowsV8Input(windowsArgs.coordinates, productTarget, root) : undefined;
const output = resolve(requestedOutput);
if (windowsV8) requireWindowsV8PrivateOutput(root, output);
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
const feature = productTarget ? gnuV8ProductFeatures(productTarget, v8?.receipt)
  + (darwin ? "," + darwinV8Feature : windowsV8 ? "," + windowsV8ProductFeature(windowsV8.receipt) : "") : pythonFeature === "python-workspace-unflagged-preview"
  ? `${pythonFeature},sql-python-ordinary-record-preview`
  : pythonFeature ?? reconcileFeature ?? continuationFeatures ?? changeOpenFeature;
const nativeFeatures = [
  "native-only", windowsX64 && !productPreview ? "windows-support-preview" : undefined, feature,
  ...(authorizationPreview ? authorizationPreviewFeatures : []),
  windowsSqlV2Repeat ? "sql-v2-windows-ordinary-repeat-record-preview"
    : windowsSqlV2Preview ? "sql-v2-windows-ordinary-first-record-preview" : undefined,
  windowsTargetProposePreview ? "windows-mcp-target-propose-proof" : undefined,
]
  .filter(Boolean).join(",");
const cargoFeatures = native ? ["--features", nativeFeatures] : hybridCli ? ["--features", "packaged-fallback"] : [];
try {
  const python = pinnedPython
    ? preparePinnedPythonAssets(root, staging, "rust/app/Cargo.toml", nativeFeatures, target)
    : undefined;
  const product = productPreview ? prepareProductPreview(root, staging, nativeFeatures, target, productProducer, v8, darwin, windowsV8) : undefined;
  const expectedPackage = product ?? python;
  if (windowsArgs.coordinates) readWindowsV8Input(windowsArgs.coordinates, productTarget, root);
  const built = Bun.spawnSync(
    ["cargo", "build", "--release", "--locked", "--manifest-path", "rust/app/Cargo.toml",
      "--bin", "semctx", "--target-dir", cargoTarget, ...cargoFeatures, ...(target ? ["--target", target] : []),
      ...(product ? ["--offline"] : []), ...(expectedPackage ? ["--message-format=json-render-diagnostics"] : [])],
    product
      ? { cwd: root, stdout: "pipe", stderr: "inherit", env: product.env }
      : python
      ? { cwd: root, stdout: "pipe", stderr: "inherit",
        env: { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: python.input } }
      : { cwd: root, stdout: "inherit", stderr: "inherit" },
  );
  if (built.exitCode !== 0) throw new Error(native ? "native preview build failed" : "native MCP worker build failed");

  mkdirSync(dist);
  const windows = target ? target.endsWith("-pc-windows-msvc") : process.platform === "win32";
  const suffix = windows ? ".exe" : "";
  const compiled = `semctx${suffix}`;
  const executable = expectedPackage
    ? cargoExecutable(built.stdout?.toString() ?? "", expectedPackage.packageId, "semctx", "bin")
    : join(target ? join(cargoTarget, target) : cargoTarget, "release", compiled);
  if (basename(executable) !== compiled) throw new Error("unexpected native preview name from Cargo");
  if (product && realpathSync.native(executable) !== realpathSync.native(join(cargoTarget, product.receipt.target, "release", compiled))) {
    throw new Error("Cargo did not emit the exact expected product preview binary");
  }
  if (product) {
    const current = productProducer ? gnu217ProductSource(root) : productSource(root);
    if (Object.entries(current).some(([key, value]) => !(key in product.receipt) ||
      product.receipt[key as keyof typeof product.receipt] !== value)) {
      throw new Error("product preview source changed during Cargo build");
    }
    if (productProducer) requireGnu217Artifact(executable, root);
    const artifactSha256 = await fileDigest(executable, "sha256", "hex");
    writeFileSync(join(dist, productReceiptName), JSON.stringify({ ...product.receipt, artifactSha256 }) + "\n", { flag: "wx" });
  }
  if (v8Coordinates) {
    const retained = await readGnuV8Input(v8Coordinates, productProducer, productTarget, root);
    await copyGnuV8Assets(retained.directory, dist, retained.receipt);
  }
  if (darwin) {
    verifyDarwinV8ProductAssets(darwin.directory, darwin.receipt, root);
    copyDarwinV8ProductAssets(darwin.directory, dist, darwin.receipt);
  }
  if (windowsArgs.coordinates) {
    const retained = readWindowsV8Input(windowsArgs.coordinates, productTarget, root);
    copyWindowsV8ProductAssets(retained.directory, dist, retained.receipt);
  }
  if (native || hybridCli) copyFileSync(executable, join(dist, compiled));
  if (native) {
    if (nativeMcp) copyFileSync(executable, join(dist, `semctx-mcp${suffix}`));
    copyFileSync(join(root, "LICENSE"), join(dist, "LICENSE"));
    if (expectedPackage) writeFileSync(join(dist, "NOTICE"), expectedPackage.notice);
    else copyFileSync(join(root, "NOTICE"), join(dist, "NOTICE"));
  } else {
    for (const [path, bytes] of await buildPortablePluginArtifacts()) {
      const member = join(dist, path);
      mkdirSync(dirname(member), { recursive: true });
      writeFileSync(member, bytes);
    }
    writePortableTypeScriptLibs(dist);
    copyFileSync(executable, join(dist, "semctx-mcp-worker"));
    if (hybridCli) {
      copyFileSync(process.execPath, join(dist, `bun${suffix}`));
    }
    const digest = (file: string) => {
      if (!lstatSync(file).isFile()) throw new Error("expected a regular bundle member");
      return createHash("sha256").update(readFileSync(file)).digest("hex");
    };
    writeFileSync(join(dist, "semctx-native-mcp.json"), JSON.stringify({
      schemaVersion: 1,
      platform: process.platform,
      arch: process.arch,
      entrySha256: digest(join(dist, "semctx-mcp.js")),
      sharedSha256: digest(join(dist, "semctx-shared.js")),
      workerSha256: digest(join(dist, "semctx-mcp-worker")),
    }) + "\n");
  }
  if (existsSync(output)) throw new Error("output already exists");
  renameSync(dist, output);
} finally {
  rmSync(staging, { recursive: true, force: true });
}
