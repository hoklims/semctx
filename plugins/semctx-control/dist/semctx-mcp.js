#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { existsSync, realpathSync } from "node:fs";
import { dirname, isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";

const TOOL = "semctx-mcp";
const ext = process.platform === "win32" ? ".exe" : "";
const exe = TOOL + ext;
const cliExe = "semctx" + ext;
const selfFile = realpathSync(fileURLToPath(import.meta.url));
const distDir = dirname(selfFile);
const pluginRoot = dirname(distDir);
const cliArgs = process.argv.slice(2);

function spawnNative(binary, args) {
  const result = spawnSync(binary, args, { stdio: "inherit" });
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
  if (!existsSync(candidate)) return null;
  try {
    const real = realpathSync(candidate);
    const npmSibling = join(dirname(real), "bin", exe);
    if (existsSync(npmSibling)) return { binary: npmSibling, args: cliArgs };
    if (real !== selfFile && !/\.(?:m?js|cjs|cmd|bat)$/i.test(real)) {
      return { binary: real, args: cliArgs.length === 0 ? ["--semctx-mcp-native-preview"] : cliArgs };
    }
  } catch {}
  return null;
}

function resolveCandidate() {
  const local = [
    join(distDir, "bin", exe),
    join(distDir, exe),
    join(pluginRoot, "..", "..", "apps", "cli", "dist", "bin", exe),
  ];
  for (const candidate of local) {
    if (existsSync(candidate)) return { binary: candidate, args: cliArgs };
  }
  const cargoRelease = join(pluginRoot, "..", "..", "rust", "app", "target", "release", cliExe);
  if (existsSync(cargoRelease)) {
    return { binary: cargoRelease, args: cliArgs.length === 0 ? ["--semctx-mcp-native-preview"] : cliArgs };
  }
  const pathEntries = String(process.env.PATH || "")
    .split(process.platform === "win32" ? ";" : ":")
    .filter((entry) => entry.length > 0 && isAbsolute(entry));
  for (const entry of pathEntries) {
    const direct = join(entry, exe);
    if (existsSync(direct)) {
      try {
        const realDirect = realpathSync(direct);
        if (realDirect !== selfFile && !/\.(?:m?js|cjs|cmd|bat)$/i.test(realDirect)) {
          return { binary: direct, args: cliArgs };
        }
      } catch {}
    }
    for (const candidate of [join(entry, cliExe), join(entry, "node_modules", "semctx", "dist", "bin", exe), join(entry, "..", "lib", "node_modules", "semctx", "dist", "bin", exe)]) {
      if (existsSync(candidate) && candidate.endsWith(exe)) {
        try {
          const real = realpathSync(candidate);
          if (real !== selfFile && !/\.(?:m?js|cjs|cmd|bat)$/i.test(real)) return { binary: candidate, args: cliArgs };
        } catch {}
      }
      const resolved = resolveFromCliBinary(candidate);
      if (resolved !== null) return resolved;
    }
  }
  return null;
}

const resolved = resolveCandidate();
if (!resolved) {
  process.stderr.write(`${TOOL}: native binary not found; install semctx or build native artifacts before invoking plugin runtime\n`);
  process.exit(1);
}
spawnNative(resolved.binary, resolved.args);
