import { copyWindowsV8ProductAssets, requireWindowsV8PrivateOutput, splitWindowsV8Args } from "./native-windows-v8-product";
import { constants, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import cli from "../apps/cli/package.json";
import { copyGnuV8Assets, darwinIntelV8ProductReceiptSchema, darwinV8ProductReceiptSchema, gnu217ProductPreviewFlag, gnu217ProductReceiptSchema, gnuX64V8Readme, gnu217X64V8ProductReceiptSchema, productReceiptName, productReceiptSchema, requireProductPreviewHost, splitGnuV8Args, windowsV8ProductReceiptSchema } from "./native-product-preview";
import { prepareNativeTypeScriptAssets, TYPESCRIPT_PREVIEW_BIN } from "./native-typescript-assets";
import { installedMcpConfig, MCP_CONFIG_NAME, nativeMcpName, nativePreviewHost, nativePreviewPackageName, nativePreviewTarget } from "./semctx-mcp-config.mjs";

import { copyDarwinV8ProductAssets, darwinIntelV8Target, splitDarwinV8Args } from "./native-darwin-v8-product";

const source = resolve(import.meta.dir, "..");
if (nativePreviewTarget === undefined) throw new Error(`native preview has no package target for ${nativePreviewHost}`);

const suffix = process.platform === "win32" ? ".exe" : "";
const cliName = `semctx${suffix}`;
const manifest = {
  name: nativePreviewPackageName,
  version: cli.version,
  private: true,
  description: "Local Semctx native preview",
  license: cli.license,
  os: [process.platform],
  cpu: [process.arch],
  ...(process.platform === "linux" ? { libc: "glibc" } : {}),
  files: [cliName, nativeMcpName, MCP_CONFIG_NAME, "LICENSE", "NOTICE"],
  bin: { semctx: cliName, "semctx-mcp": nativeMcpName },
};

export { manifest as nativePreviewPackageManifest };

type PreviewOption = "--python-index-preview" | "--python-index-first-record-preview"
  | "--python-index-workspace-first-probe" | "--python-workspace-unflagged-preview" | "--reconcile-diff-preview" | "--continuation-preview" | "--change-open-preview" | "--product-preview"
  | "--windows-sql-v2-first-record-preview" | "--windows-sql-v2-repeat-record-preview" | "--windows-target-propose-preview" | "--authorization-verifier-preview" | typeof gnu217ProductPreviewFlag;

async function packagePreview(output: string, rustTarget: string, options: { typescriptSdk?: string; preview?: PreviewOption; v8Args?: string[]; darwinV8?: boolean; windowsV8?: boolean; gnuX64V8?: boolean }): Promise<void> {
  if ((options.preview === "--python-index-first-record-preview" || options.preview === "--python-index-workspace-first-probe"
    || options.preview === "--python-workspace-unflagged-preview")
    && process.platform === "win32") {
    throw new Error("PYTHON_INDEX_PREVIEW_UNSUPPORTED_PLATFORM");
  }
  if (options.preview === "--change-open-preview" && process.platform === "win32") {
    throw new Error("CHANGE_OPEN_PREVIEW_UNSUPPORTED_PLATFORM");
  }
  if ((options.preview === "--windows-sql-v2-first-record-preview" || options.preview === "--windows-sql-v2-repeat-record-preview")
    && (process.platform !== "win32" || process.arch !== "x64" || rustTarget !== "x86_64-pc-windows-msvc")) {
    throw new Error(options.preview === "--windows-sql-v2-repeat-record-preview"
      ? "WINDOWS_SQL_V2_REPEAT_RECORD_PREVIEW_UNSUPPORTED_PLATFORM"
      : "WINDOWS_SQL_V2_FIRST_RECORD_PREVIEW_UNSUPPORTED_PLATFORM");
  }
  if (options.preview === "--windows-target-propose-preview"
    && (process.platform !== "win32" || process.arch !== "x64" || rustTarget !== "x86_64-pc-windows-msvc")) {
    throw new Error("WINDOWS_TARGET_PROPOSE_PREVIEW_UNSUPPORTED_PLATFORM");
  }
  if (options.preview === "--authorization-verifier-preview" && !["darwin", "linux"].includes(process.platform)) {
    throw new Error("AUTHORIZATION_VERIFIER_PREVIEW_UNSUPPORTED_PLATFORM");
  }
  if (options.windowsV8) requireWindowsV8PrivateOutput(source, output);
  const oldProduct = options.preview === gnu217ProductPreviewFlag;
  if (oldProduct || options.preview === "--product-preview") requireProductPreviewHost(rustTarget, oldProduct ? gnu217ProductPreviewFlag : undefined);
  if (existsSync(output)) throw new Error("output already exists");
  const staging = mkdtempSync(join(dirname(output), ".semctx-native-package-"));
  const packageDirectory = join(staging, "package");
  const typescriptDirectory = join(staging, "typescript");
  try {
    let typescriptFiles: string[] = [];
    if (options.typescriptSdk !== undefined) {
      mkdirSync(typescriptDirectory);
      typescriptFiles = prepareNativeTypeScriptAssets(options.typescriptSdk, rustTarget, typescriptDirectory);
    }
    const built = Bun.spawnSync([
      process.execPath, join(source, "scripts/build-native-mcp-preview.ts"), ...(options.v8Args ?? []), "--native", packageDirectory, "--target", rustTarget,
      ...(options.preview ? [options.preview] : []),
    ], { cwd: source, stdout: "inherit", stderr: "inherit" });
    if (built.exitCode !== 0) throw new Error("native preview build failed");
    const config = await Bun.build({ entrypoints: [join(source, "scripts", MCP_CONFIG_NAME)], target: "node" });
    if (!config.success || config.outputs.length !== 1 || !config.outputs[0]) {
      throw new Error("native MCP config helper build failed");
    }
    await Bun.write(join(packageDirectory, MCP_CONFIG_NAME), config.outputs[0]);
    const gnuProduct = oldProduct
      ? (options.gnuX64V8 ? gnu217X64V8ProductReceiptSchema : gnu217ProductReceiptSchema).parse(JSON.parse(readFileSync(join(packageDirectory, productReceiptName), "utf8")))
      : undefined;
    const intelDarwin = rustTarget === darwinIntelV8Target;
    const darwinProduct = options.darwinV8
      ? (intelDarwin ? darwinIntelV8ProductReceiptSchema : darwinV8ProductReceiptSchema).parse(JSON.parse(readFileSync(join(packageDirectory, productReceiptName), "utf8")))
      : undefined;
    const windowsProduct = options.windowsV8
      ? windowsV8ProductReceiptSchema.parse(JSON.parse(readFileSync(join(packageDirectory, productReceiptName), "utf8")))
      : undefined;
    if (Boolean(gnuProduct?.v8 || darwinProduct || windowsProduct) !== Boolean(options.v8Args?.length)) throw new Error("V8 product receipt profile mismatch");
    const packageManifest = gnuProduct ? {
      ...manifest,
      [options.gnuX64V8 ? "semctxGnu217X64V8ProductPreview" : "semctxGnu217ProductPreview"]: gnuProduct,
      ...(gnuProduct.v8 ? { files: [...manifest.files, ...Object.keys(gnuProduct.v8.runtime), ...(options.gnuX64V8 ? ["README.md"] : [])] } : {}),
    } : darwinProduct ? {
      ...manifest,
      [intelDarwin ? "semctxDarwinIntelV8ProductPreview" : "semctxDarwinV8ProductPreview"]: darwinProduct,
      files: [...manifest.files, ...Object.keys(darwinProduct.v8.runtime)],
    } : windowsProduct ? {
      ...manifest,
      semctxWindowsV8ProductPreview: windowsProduct,
      files: [...manifest.files, ...Object.keys(windowsProduct.v8.runtime)],
    } : options.preview === "--product-preview" ? {
      ...manifest,
      semctxProductPreview: productReceiptSchema.parse(JSON.parse(readFileSync(join(packageDirectory, productReceiptName), "utf8"))),
    } : typescriptFiles.length === 0 ? manifest : {
      ...manifest,
      files: [...manifest.files, ...typescriptFiles],
      bin: { ...manifest.bin, [TYPESCRIPT_PREVIEW_BIN]: TYPESCRIPT_PREVIEW_BIN + suffix },
    };
    mkdirSync(output);
    try {
      for (const file of manifest.files) {
        copyFileSync(join(packageDirectory, file), join(output, file), constants.COPYFILE_EXCL);
      }
      if (gnuProduct?.v8) await copyGnuV8Assets(packageDirectory, output, gnuProduct.v8);
      if (options.gnuX64V8) writeFileSync(join(output, "README.md"), gnuX64V8Readme, {flag: "wx"});
      if (darwinProduct) copyDarwinV8ProductAssets(packageDirectory, output, darwinProduct.v8);
      if (windowsProduct) copyWindowsV8ProductAssets(packageDirectory, output, windowsProduct.v8);
      for (const file of typescriptFiles) {
        const destination = join(output, file);
        mkdirSync(dirname(destination), { recursive: true });
        copyFileSync(join(typescriptDirectory, file), destination, constants.COPYFILE_EXCL);
      }
      writeFileSync(join(output, "package.json"), JSON.stringify(packageManifest, null, 2) + "\n", { flag: "wx" });
    } catch (error) {
      rmSync(output, { recursive: true, force: true });
      throw error;
    }
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const windowsV8 = splitWindowsV8Args(process.argv.slice(2));
  const darwin = splitDarwinV8Args(windowsV8.args);
  const { args, v8Args, v8Coordinates } = splitGnuV8Args(darwin.args);
  if ([darwin.coordinates, windowsV8.coordinates, v8Args.length].filter(Boolean).length > 1) throw new Error("expected one private V8 input");
  const finalOption = args.at(-1);
  const preview = finalOption === "--python-index-preview"
    || finalOption === "--python-index-first-record-preview" || finalOption === "--python-index-workspace-first-probe"
    || finalOption === "--python-workspace-unflagged-preview" || finalOption === "--reconcile-diff-preview" || finalOption === "--continuation-preview" || finalOption === "--change-open-preview" || finalOption === "--product-preview"
    || finalOption === gnu217ProductPreviewFlag || finalOption === "--windows-sql-v2-first-record-preview" || finalOption === "--windows-sql-v2-repeat-record-preview" || finalOption === "--windows-target-propose-preview" || finalOption === "--authorization-verifier-preview"
    ? finalOption : undefined;
  if (v8Args.length && preview !== gnu217ProductPreviewFlag) throw new Error("private V8 input requires the GNU 2.17 package");
  if (darwin.coordinates && preview !== "--product-preview") throw new Error("Darwin V8 input requires the ordinary product package");
  if (windowsV8.coordinates && preview !== "--product-preview") throw new Error("Windows V8 input requires the ordinary product package");
  const packageArgs = preview ? args.slice(0, -1) : args;
  const [output, sdk, descriptor] = packageArgs;
  if (packageArgs.length === 1 && output && !output.startsWith("-")) {
    await packagePreview(resolve(output), nativePreviewTarget, { ...(preview ? { preview } : {}), v8Args: darwin.coordinates ? darwin.v8Args : windowsV8.coordinates ? windowsV8.v8Args : v8Args, darwinV8: Boolean(darwin.coordinates), windowsV8: Boolean(windowsV8.coordinates), gnuX64V8: v8Coordinates?.x64 });
  } else if (preview !== "--reconcile-diff-preview" && preview !== "--continuation-preview" && preview !== "--change-open-preview" && preview !== "--product-preview"
    && preview !== gnu217ProductPreviewFlag && preview !== "--windows-sql-v2-first-record-preview" && preview !== "--windows-sql-v2-repeat-record-preview" && preview !== "--windows-target-propose-preview" && preview !== "--authorization-verifier-preview" && packageArgs.length === 3 && output && !output.startsWith("-") && sdk === "--typescript-sdk" && descriptor) {
    await packagePreview(resolve(output), nativePreviewTarget, { ...(preview ? { preview } : {}), typescriptSdk: resolve(descriptor) });
  } else if (!preview && args.length === 3 && args[0] === "--mcp-config" && (args[1] === "claude" || args[1] === "codex") && args[2]) {
    console.log(JSON.stringify(installedMcpConfig(args[1], resolve(args[2])), null, 2));
  } else {
    throw new Error("usage: bun scripts/build-native-preview-package.ts <new-directory> [--typescript-sdk <pinned-descriptor>] [--python-index-preview | --python-index-first-record-preview | --python-index-workspace-first-probe | --python-workspace-unflagged-preview] | <new-directory> [--reconcile-diff-preview | --continuation-preview | --change-open-preview | --authorization-verifier-preview | --product-preview | --gnu217-product-preview | --windows-sql-v2-first-record-preview | --windows-sql-v2-repeat-record-preview | --windows-target-propose-preview] | --mcp-config <claude|codex> <installed-package>");
  }
}
