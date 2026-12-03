import { constants, copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import cli from "../apps/cli/package.json";
import { prepareNativeTypeScriptAssets, TYPESCRIPT_PREVIEW_BIN } from "./native-typescript-assets";
import { installedMcpConfig, MCP_CONFIG_NAME, nativeMcpName, nativePreviewHost, nativePreviewPackageName, nativePreviewTarget } from "./semctx-mcp-config.mjs";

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

async function packagePreview(output: string, rustTarget: string, options: { typescriptSdk?: string; pythonPreview: string | undefined }): Promise<void> {
  if (options.pythonPreview !== undefined && options.pythonPreview !== "--python-index-preview" && process.platform === "win32") {
    throw new Error("PYTHON_INDEX_PREVIEW_UNSUPPORTED_PLATFORM");
  }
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
      process.execPath, join(source, "scripts/build-native-mcp-preview.ts"), "--native", packageDirectory, "--target", rustTarget,
      ...(options.pythonPreview ? [options.pythonPreview] : []),
    ], { cwd: source, stdout: "inherit", stderr: "inherit" });
    if (built.exitCode !== 0) throw new Error("native preview build failed");
    const config = await Bun.build({ entrypoints: [join(source, "scripts", MCP_CONFIG_NAME)], target: "node" });
    if (!config.success || config.outputs.length !== 1 || !config.outputs[0]) {
      throw new Error("native MCP config helper build failed");
    }
    await Bun.write(join(packageDirectory, MCP_CONFIG_NAME), config.outputs[0]);
    const packageManifest = typescriptFiles.length === 0 ? manifest : {
      ...manifest,
      files: [...manifest.files, ...typescriptFiles],
      bin: { ...manifest.bin, [TYPESCRIPT_PREVIEW_BIN]: TYPESCRIPT_PREVIEW_BIN + suffix },
    };
    mkdirSync(output);
    try {
      for (const file of manifest.files) {
        copyFileSync(join(packageDirectory, file), join(output, file), constants.COPYFILE_EXCL);
      }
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
  const args = process.argv.slice(2);
  const finalOption = args.at(-1);
  const pythonPreview = finalOption === "--python-index-preview"
    || finalOption === "--python-index-first-record-preview" || finalOption === "--python-index-workspace-first-probe"
    ? finalOption : undefined;
  const packageArgs = pythonPreview ? args.slice(0, -1) : args;
  const [output, sdk, descriptor] = packageArgs;
  if (packageArgs.length === 1 && output && !output.startsWith("-")) {
    await packagePreview(resolve(output), nativePreviewTarget, { pythonPreview });
  } else if (packageArgs.length === 3 && output && !output.startsWith("-") && sdk === "--typescript-sdk" && descriptor) {
    await packagePreview(resolve(output), nativePreviewTarget, { pythonPreview, typescriptSdk: resolve(descriptor) });
  } else if (!pythonPreview && args.length === 3 && args[0] === "--mcp-config" && (args[1] === "claude" || args[1] === "codex") && args[2]) {
    console.log(JSON.stringify(installedMcpConfig(args[1], resolve(args[2])), null, 2));
  } else {
    throw new Error("usage: bun scripts/build-native-preview-package.ts <new-directory> [--typescript-sdk <pinned-descriptor>] [--python-index-preview | --python-index-first-record-preview | --python-index-workspace-first-probe] | --mcp-config <claude|codex> <installed-package>");
  }
}
