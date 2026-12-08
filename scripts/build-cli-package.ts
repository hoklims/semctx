import { chmodSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { buildNativeProduct } from "./build-native-product";

const LAUNCHER = [
  "#!/usr/bin/env node",
  'import { spawnSync } from "node:child_process";',
  'import { realpathSync } from "node:fs";',
  'import { dirname, join } from "node:path";',
  'import { fileURLToPath } from "node:url";',
  "",
  "const here = dirname(realpathSync(fileURLToPath(import.meta.url)));",
  'const binary = join(here, "bin", process.platform === "win32" ? "semctx.exe" : "semctx");',
  'const result = spawnSync(binary, process.argv.slice(2), { stdio: "inherit" });',
  "if (result.error) {",
  "  process.stderr.write(`semctx native binary error: ${result.error.message}\\n`);",
  "  process.exit(1);",
  "}",
  "if (result.signal) {",
  "  process.kill(process.pid, result.signal);",
  "  process.exit(1);",
  "}",
  "process.exit(result.status ?? 1);",
  "",
].join("\n");

export async function buildCliPackage(repoRoot: string, outDir: string): Promise<string> {
  const dist = resolve(outDir);
  rmSync(dist, { recursive: true, force: true });
  mkdirSync(dist, { recursive: true });
  await buildNativeProduct(repoRoot, dist);
  const entrypoint = resolve(dist, "index.js");
  writeFileSync(entrypoint, LAUNCHER);
  if (process.platform !== "win32") {
    chmodSync(entrypoint, 0o755);
  }
  return entrypoint;
}

if (import.meta.main) {
  const root = resolve(import.meta.dir, "..");
  await buildCliPackage(root, resolve(root, "apps/cli/dist"));
}

if (process.env["npm_lifecycle_event"] !== "prepack") {
  process.stdout.write("built native npm CLI package with colocated TypeScript indexer\n");
}
