#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";

const TOOL = "semctx-mcp";
const LOCKSTEP_VERSION = "0.5.1";
const ext = process.platform === "win32" ? ".exe" : "";
const exe = TOOL + ext;
const cliExe = "semctx" + ext;
const selfFile = realpathSync(fileURLToPath(import.meta.url));
const distDir = dirname(selfFile);
const pluginRoot = dirname(distDir);
const cliArgs = process.argv.slice(2);
const mcpFromCliArgs = cliArgs.length === 0 ? ["--semctx-mcp-native-preview"] : cliArgs;

function isRegularFile(path) {
  try { return statSync(path).isFile(); } catch { return false; }
}

function cleanEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    const upper = key.toUpperCase();
    if (upper === "NODE_OPTIONS" || upper === "BUN_CONFIG_FILE" || upper.startsWith("BUN_")) delete env[key];
  }
  return env;
}

function spawnNative(binary, args) {
  const result = spawnSync(binary, args, { stdio: "inherit", env: cleanEnv() });
  if (result.error) {
    process.stderr.write(`${TOOL} native binary error: ${result.error.message}\n`);
    process.exit(1);
  }
  if (result.signal) {
    process.kill(process.pid, result.signal);
    process.exit(1);
  }
  process.exit(result.status ?? 1);
}

function resolveFromCliBinary(candidate) {
  if (!isRegularFile(candidate)) return null;
  try {
    const real = realpathSync(candidate);
    const npmSibling = join(dirname(real), "bin", exe);
    if (isRegularFile(npmSibling)) return { binary: npmSibling, args: cliArgs };
    const npmCliSibling = join(dirname(real), "bin", cliExe);
    if (isRegularFile(npmCliSibling)) return { binary: npmCliSibling, args: mcpFromCliArgs };
    if (real !== selfFile && !/\.(?:m?js|cjs|cmd|bat|ps1)$/i.test(real)) {
      return { binary: real, args: mcpFromCliArgs };
    }
  } catch {}
  return null;
}

function cacheRoot() {
  const base = process.env.SEMCTX_CACHE_DIR
    || (process.platform === "win32" && process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, "semctx") : join(homedir(), ".cache", "semctx"));
  return join(base, "native", `v${LOCKSTEP_VERSION}`, `${process.platform}-${process.arch}`);
}

function resolveCandidate() {
  if (process.env.SEMCTX_NATIVE_BIN_DIR) {
    const overrideExe = join(process.env.SEMCTX_NATIVE_BIN_DIR, exe);
    if (isRegularFile(overrideExe)) return { binary: overrideExe, args: cliArgs };
    const overrideCli = join(process.env.SEMCTX_NATIVE_BIN_DIR, cliExe);
    if (isRegularFile(overrideCli)) return { binary: overrideCli, args: mcpFromCliArgs };
  }
  const local = [
    join(distDir, "bin", exe),
    join(distDir, exe),
    join(pluginRoot, "..", "..", "apps", "cli", "dist", "bin", exe),
  ];
  for (const candidate of local) {
    if (isRegularFile(candidate)) return { binary: candidate, args: cliArgs };
  }
  const localCli = [
    join(distDir, "bin", cliExe),
    join(pluginRoot, "..", "..", "apps", "cli", "dist", "bin", cliExe),
    join(pluginRoot, "..", "..", "rust", "app", "target", "release", cliExe),
    join(cacheRoot(), "bin", cliExe),
  ];
  for (const candidate of localCli) {
    if (isRegularFile(candidate)) return { binary: candidate, args: mcpFromCliArgs };
  }
  const pathEntries = String(process.env.PATH || "")
    .split(process.platform === "win32" ? ";" : ":")
    .filter((entry) => entry.length > 0 && isAbsolute(entry));
  for (const entry of pathEntries) {
    const direct = join(entry, exe);
    if (isRegularFile(direct)) {
      try {
        const realDirect = realpathSync(direct);
        if (realDirect !== selfFile && !/\.(?:m?js|cjs|cmd|bat|ps1)$/i.test(realDirect)) {
          return { binary: direct, args: cliArgs };
        }
      } catch {}
    }
    for (const candidate of [
      join(entry, cliExe),
      join(entry, "node_modules", "semctx", "dist", "bin", exe),
      join(entry, "node_modules", "semctx", "dist", "bin", cliExe),
      join(entry, "..", "lib", "node_modules", "semctx", "dist", "bin", exe),
      join(entry, "..", "lib", "node_modules", "semctx", "dist", "bin", cliExe),
    ]) {
      if (isRegularFile(candidate)) {
        try {
          const real = realpathSync(candidate);
          if (real !== selfFile && !/\.(?:m?js|cjs|cmd|bat|ps1)$/i.test(real)) {
            return { binary: candidate, args: candidate.endsWith(exe) ? cliArgs : mcpFromCliArgs };
          }
        } catch {}
      }
      const resolved = resolveFromCliBinary(candidate);
      if (resolved !== null) return resolved;
    }
  }
  return null;
}

async function bootstrapReleaseBinary() {
  if (process.env.SEMCTX_DISABLE_AUTO_DOWNLOAD === "1") return null;
  const targetDir = cacheRoot();
  const cachedCli = join(targetDir, "bin", cliExe);
  if (isRegularFile(cachedCli)) return { binary: cachedCli, args: mcpFromCliArgs };
  const target = `${process.platform}-${process.arch}`;
  const archiveExt = process.platform === "win32" ? "zip" : "tar.gz";
  const asset = `semctx-v${LOCKSTEP_VERSION}-${target}.${archiveExt}`;
  const baseUrl = process.env.SEMCTX_RELEASE_BASE_URL || `https://github.com/hoklims/semctx/releases/download/v${LOCKSTEP_VERSION}`;
  const csResp = await fetch(`${baseUrl}/checksums.sha256`);
  if (!csResp.ok) return null;
  let expectedSha = null;
  for (const line of (await csResp.text()).split(/\r?\n/)) {
    const m = /^([0-9a-f]{64})\s+\*?(.+)$/i.exec(line.trim());
    if (m && m[2].trim() === asset) { expectedSha = m[1].toLowerCase(); break; }
  }
  if (!expectedSha) return null;
  const resp = await fetch(`${baseUrl}/${asset}`);
  if (!resp.ok) return null;
  const bytes = Buffer.from(await resp.arrayBuffer());
  const actualSha = createHash("sha256").update(bytes).digest("hex");
  if (actualSha !== expectedSha) {
    throw new Error(`SHA-256 mismatch for ${asset}: expected ${expectedSha}, got ${actualSha}`);
  }
  mkdirSync(dirname(targetDir), { recursive: true });
  const stage = `${targetDir}.tmp-${process.pid}-${Date.now()}`;
  mkdirSync(stage, { recursive: true });
  const archivePath = join(stage, asset);
  writeFileSync(archivePath, bytes);
  try {
    const tarCandidates = process.platform === "win32"
      ? [join(process.env.SystemRoot || "C:\\Windows", "System32", "tar.exe")]
      : ["/usr/bin/tar", "/bin/tar"];
    const systemTar = tarCandidates.find((p) => isRegularFile(p));
    if (!systemTar) return null;
    const extract = process.platform === "win32" && asset.endsWith(".zip")
      ? spawnSync(systemTar, ["-xf", archivePath, "-C", stage], { stdio: "pipe", env: cleanEnv() })
      : spawnSync(systemTar, ["-xzf", archivePath, "-C", stage], { stdio: "pipe", env: cleanEnv() });
    if (extract.status !== 0) return null;
    rmSync(archivePath, { force: true });
    if (!isRegularFile(join(stage, "bin", cliExe))) return null;
    if (existsSync(targetDir)) rmSync(stage, { recursive: true, force: true });
    else renameSync(stage, targetDir);
  } catch (err) {
    rmSync(stage, { recursive: true, force: true });
    throw err;
  }
  return { binary: cachedCli, args: mcpFromCliArgs };
}

let resolved = resolveCandidate();
if (!resolved) {
  try {
    resolved = await bootstrapReleaseBinary();
  } catch (error) {
    process.stderr.write(`${TOOL}: native bootstrap error: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  }
}
if (!resolved) {
  process.stderr.write(`${TOOL}: native binary not found; install semctx or build native artifacts before invoking plugin runtime\n`);
  process.exit(1);
}
spawnNative(resolved.binary, resolved.args);
