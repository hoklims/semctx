import { spawn } from "node:child_process";
import { lstatSync, readFileSync, realpathSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = realpathSync(dirname(fileURLToPath(import.meta.url)));
export const nativePreviewPlatforms = Object.freeze(["linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64", "win32-x64"]);
const host = `${process.platform}-${process.arch}`;

function resolveExecutable(tool, selector) {
  const name = `semctx-native-preview-${host}`;
  if (selector.optionalDependencies[name] !== selector.version) throw new Error(`missing exact platform dependency ${name}`);
  const npmModules = dirname(root);
  if (basename(npmModules) !== "node_modules") throw new Error("expected an npm-installed selector package");
  const nested = join(root, "node_modules", name);
  const installed = lstatSync(nested, { throwIfNoEntry: false }) ? nested : join(npmModules, name);
  if (!lstatSync(installed, { throwIfNoEntry: false })?.isDirectory() || realpathSync(installed) !== installed) {
    throw new Error(`required platform package ${name}@${selector.version} is absent or not an ordinary directory`);
  }
  const manifestPath = join(installed, "package.json");
  if (!lstatSync(manifestPath, { throwIfNoEntry: false })?.isFile()) throw new Error(`invalid platform package manifest ${name}`);
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  const file = tool + (process.platform === "win32" ? ".exe" : "");
  if (
    manifest.name !== name || manifest.version !== selector.version || manifest.private !== true
    || manifest.os?.length !== 1 || manifest.os[0] !== process.platform
    || manifest.cpu?.length !== 1 || manifest.cpu[0] !== process.arch
    || (process.platform === "linux" && manifest.libc !== "glibc")
    || !Array.isArray(manifest.files) || !manifest.files.includes(file)
  ) {
    throw new Error(`platform package does not match ${name}@${selector.version}`);
  }
  return ordinaryExecutable(installed, file);
}

function ordinaryExecutable(directory, file) {
  const executable = join(directory, file);
  if (!lstatSync(executable, { throwIfNoEntry: false })?.isFile()) throw new Error(`missing ordinary platform executable ${file}`);
  return executable;
}

export function launch(tool) {
  const selector = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
  launchResolved(() => resolveExecutable(tool, selector));
}

export function launchEmbeddedCli(args = process.argv.slice(2)) {
  launchResolved(() => {
    const directory = join(root, "native", host);
    if (!lstatSync(directory, { throwIfNoEntry: false })?.isDirectory() || realpathSync(directory) !== directory) {
      throw new Error(`native preview payload for ${host} is absent or not an ordinary directory`);
    }
    return ordinaryExecutable(directory, process.platform === "win32" ? "semctx.exe" : "semctx");
  }, args);
}

export function launchEmbeddedMcp() {
  const args = process.argv.slice(2);
  launchEmbeddedCli(args.length === 0 ? ["--semctx-mcp-native-preview"] : args);
}

function launchResolved(resolve, args = process.argv.slice(2)) {
  let child;
  const forwardTerminate = () => child?.kill("SIGTERM");
  const forwardInterrupt = () => child?.kill("SIGINT");
  const stopForwarding = () => {
    process.off("SIGTERM", forwardTerminate);
    process.off("SIGINT", forwardInterrupt);
  };
  try {
    if (!nativePreviewPlatforms.includes(host) || (process.platform === "linux" && !process.report.getReport().header.glibcVersionRuntime)) {
      throw new Error(`native preview has no package target for ${host}`);
    }
    const executable = resolve();
    if (process.platform !== "win32") {
      process.on("SIGTERM", forwardTerminate);
      process.on("SIGINT", forwardInterrupt);
    }
    child = spawn(executable, args, { stdio: "inherit", shell: false });
    child.once("error", (error) => {
      stopForwarding();
      failure(error);
    });
    child.once("exit", (code, signal) => {
      stopForwarding();
      if (signal && process.platform !== "win32") process.kill(process.pid, signal);
      else process.exitCode = code ?? 1;
    });
  } catch (error) {
    stopForwarding();
    failure(error);
  }
}

function failure(error) {
  process.stderr.write(`semctx: ${error.message}\n`);
  process.exitCode = 1;
}
