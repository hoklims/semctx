import { constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import cli from "../apps/cli/package.json";
import claude from "../plugins/claude-code/.mcp.json";
import codex from "../plugins/semctx-control/.mcp.json";
import { prepareNativeTypeScriptAssets, TYPESCRIPT_PREVIEW_BIN } from "./native-typescript-assets";

const source = resolve(import.meta.dir, "..");
const host = `${process.platform}-${process.arch}`;
const target = new Map([
  ["linux-x64", "x86_64-unknown-linux-gnu"],
  ["linux-arm64", "aarch64-unknown-linux-gnu"],
  ["darwin-x64", "x86_64-apple-darwin"],
  ["darwin-arm64", "aarch64-apple-darwin"],
  ["win32-x64", "x86_64-pc-windows-msvc"],
]).get(host);
if (target === undefined) throw new Error(`native preview has no package target for ${host}`);

const suffix = process.platform === "win32" ? ".exe" : "";
const cliName = `semctx${suffix}`;
const mcpName = `semctx-mcp${suffix}`;
const name = `semctx-native-preview-${host}`;
const manifest = {
  name,
  version: cli.version,
  private: true,
  description: "Local Semctx native preview",
  license: cli.license,
  os: [process.platform],
  cpu: [process.arch],
  ...(process.platform === "linux" ? { libc: "glibc" } : {}),
  files: [cliName, mcpName, "LICENSE", "NOTICE"],
  bin: { semctx: cliName, "semctx-mcp": mcpName },
};

function packagePreview(output: string, rustTarget: string, options: { typescriptSdk?: string; pythonPreview: string | undefined }): void {
  if (options.pythonPreview === "--python-index-first-record-preview" && process.platform === "win32") {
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

function installedMcpConfig(host: "claude" | "codex", directory: string): unknown {
  const installed = realpathSync(directory);
  const packageJson: unknown = JSON.parse(readFileSync(join(installed, "package.json"), "utf8"));
  if (
    packageJson === null || typeof packageJson !== "object"
    || !("name" in packageJson) || packageJson.name !== name
    || !("private" in packageJson) || packageJson.private !== true
  ) {
    throw new Error(`expected an installed ${name} package`);
  }
  const command = join(installed, mcpName);
  if (!lstatSync(command).isFile()) throw new Error("expected a regular packaged MCP executable");
  const existing = host === "claude" ? claude.mcpServers.semctx : { ...codex.mcpServers.semctx, cwd: installed };
  return { mcpServers: { semctx: { ...existing, command, args: [] } } };
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const finalOption = args.at(-1);
  const pythonPreview = finalOption === "--python-index-preview" || finalOption === "--python-index-first-record-preview"
    ? finalOption : undefined;
  const packageArgs = pythonPreview ? args.slice(0, -1) : args;
  const [output, sdk, descriptor] = packageArgs;
  if (packageArgs.length === 1 && output && !output.startsWith("-")) {
    packagePreview(resolve(output), target, { pythonPreview });
  } else if (packageArgs.length === 3 && output && !output.startsWith("-") && sdk === "--typescript-sdk" && descriptor) {
    packagePreview(resolve(output), target, { pythonPreview, typescriptSdk: resolve(descriptor) });
  } else if (!pythonPreview && args.length === 3 && args[0] === "--mcp-config" && (args[1] === "claude" || args[1] === "codex") && args[2]) {
    console.log(JSON.stringify(installedMcpConfig(args[1], resolve(args[2])), null, 2));
  } else {
    throw new Error("usage: bun scripts/build-native-preview-package.ts <new-directory> [--typescript-sdk <pinned-descriptor>] [--python-index-preview | --python-index-first-record-preview] | --mcp-config <claude|codex> <installed-package>");
  }
}
