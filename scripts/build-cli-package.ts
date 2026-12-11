import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { buildNativeProduct } from "./build-native-product";

function renderCliLauncher(version: string): string {
  return [
    "#!/usr/bin/env node",
    'import { spawnSync } from "node:child_process";',
    'import { createHash } from "node:crypto";',
    'import { existsSync, mkdirSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";',
    'import { homedir } from "node:os";',
    'import { dirname, join } from "node:path";',
    'import { fileURLToPath } from "node:url";',
    "",
    `const VERSION = ${JSON.stringify(version)};`,
    'const here = dirname(realpathSync(fileURLToPath(import.meta.url)));',
    'const exe = process.platform === "win32" ? "semctx.exe" : "semctx";',
    "",
    "function isRegularFile(path) {",
    "  try { return statSync(path).isFile(); } catch { return false; }",
    "}",
    "",
    "function cleanEnv() {",
    "  const env = { ...process.env };",
    "  for (const key of Object.keys(env)) {",
    '    const upper = key.toUpperCase();',
    '    if (upper === "NODE_OPTIONS" || upper === "BUN_CONFIG_FILE" || upper.startsWith("BUN_")) delete env[key];',
    "  }",
    "  return env;",
    "}",
    "",
    "function cacheRoot() {",
    '  const base = process.env.SEMCTX_CACHE_DIR',
    '    || (process.platform === "win32" && process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, "semctx") : join(homedir(), ".cache", "semctx"));',
    '  return join(base, "native", `v${VERSION}`, `${process.platform}-${process.arch}`);',
    "}",
    "",
    "function readManifestEntry() {",
    '  const manifestPath = join(here, "release-manifest.json");',
    '  const target = `${process.platform}-${process.arch}`;',
    "  if (isRegularFile(manifestPath)) {",
    '    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));',
    "    if (manifest && manifest.targets && manifest.targets[target]) return manifest.targets[target];",
    "  }",
    '  const ext = process.platform === "win32" ? "zip" : "tar.gz";',
    '  const asset = `semctx-v${VERSION}-${target}.${ext}`;',
    '  const baseUrl = process.env.SEMCTX_RELEASE_BASE_URL || `https://github.com/hoklims/semctx/releases/download/v${VERSION}`;',
    '  return { asset, url: `${baseUrl}/${asset}`, checksumsUrl: `${baseUrl}/checksums.sha256`, sha256: null };',
    "}",
    "",
    "async function ensureCachedBinary() {",
    "  const targetDir = cacheRoot();",
    '  const cachedBin = join(targetDir, "bin", exe);',
    "  if (isRegularFile(cachedBin)) return cachedBin;",
    "  const entry = readManifestEntry();",
    "  let expectedSha = entry.sha256;",
    "  if (!expectedSha && entry.checksumsUrl) {",
    "    const csResp = await fetch(entry.checksumsUrl);",
    "    if (!csResp.ok) throw new Error(`failed to fetch release checksums (${csResp.status})`);",
    "    const lines = (await csResp.text()).split(/\\r?\\n/);",
    "    for (const line of lines) {",
    "      const m = /^([0-9a-f]{64})\\s+\\*?(.+)$/i.exec(line.trim());",
    "      if (m && m[2].trim() === entry.asset) { expectedSha = m[1].toLowerCase(); break; }",
    "    }",
    "  }",
    "  if (!expectedSha) throw new Error(`no verified SHA-256 checksum found for ${entry.asset}`);",
    "  const resp = await fetch(entry.url);",
    "  if (!resp.ok) throw new Error(`failed to download ${entry.asset} (${resp.status})`);",
    "  const bytes = Buffer.from(await resp.arrayBuffer());",
    '  const actualSha = createHash("sha256").update(bytes).digest("hex");',
    "  if (actualSha !== expectedSha) {",
    "    throw new Error(`SHA-256 mismatch for ${entry.asset}: expected ${expectedSha}, got ${actualSha}`);",
    "  }",
    "  mkdirSync(dirname(targetDir), { recursive: true });",
    '  const stage = `${targetDir}.tmp-${process.pid}-${Date.now()}`;',
    "  mkdirSync(stage, { recursive: true });",
    "  const archivePath = join(stage, entry.asset);",
    "  writeFileSync(archivePath, bytes);",
    "  try {",
    '    const tarCandidates = process.platform === "win32"',
    '      ? [join(process.env.SystemRoot || "C:\\\\Windows", "System32", "tar.exe")]',
    '      : ["/usr/bin/tar", "/bin/tar"];',
    "    const systemTar = tarCandidates.find((p) => isRegularFile(p));",
    '    if (!systemTar) throw new Error("trusted system tar binary not found");',
    '    const extract = process.platform === "win32" && entry.asset.endsWith(".zip")',
    '      ? spawnSync(systemTar, ["-xf", archivePath, "-C", stage], { stdio: "pipe", env: cleanEnv() })',
    '      : spawnSync(systemTar, ["-xzf", archivePath, "-C", stage], { stdio: "pipe", env: cleanEnv() });',
    "    if (extract.status !== 0) {",
    '      throw new Error(`failed to extract ${entry.asset}: ${String(extract.stderr || "")}`);',
    "    }",
    "    rmSync(archivePath, { force: true });",
    "    if (!isRegularFile(join(stage, \"bin\", exe))) {",
    "      throw new Error(`extracted archive ${entry.asset} is missing bin/${exe}`);",
    "    }",
    "    if (existsSync(targetDir)) rmSync(stage, { recursive: true, force: true });",
    "    else renameSync(stage, targetDir);",
    "  } catch (err) {",
    "    rmSync(stage, { recursive: true, force: true });",
    "    throw err;",
    "  }",
    "  return cachedBin;",
    "}",
    "",
    "async function resolveBinary() {",
    "  if (process.env.SEMCTX_NATIVE_BIN_DIR) {",
    "    const override = join(process.env.SEMCTX_NATIVE_BIN_DIR, exe);",
    "    if (isRegularFile(override)) return override;",
    "  }",
    '  const colocated = join(here, "bin", exe);',
    "  if (isRegularFile(colocated)) return colocated;",
    "  return await ensureCachedBinary();",
    "}",
    "",
    "try {",
    "  const binary = await resolveBinary();",
    '  const result = spawnSync(binary, process.argv.slice(2), { stdio: "inherit", env: cleanEnv() });',
    "  if (result.error) {",
    '    process.stderr.write(`semctx native binary error: ${result.error.message}\\n`);',
    "    process.exit(1);",
    "  }",
    "  if (result.signal) {",
    "    process.kill(process.pid, result.signal);",
    "    process.exit(1);",
    "  }",
    "  process.exit(result.status ?? 1);",
    "} catch (error) {",
    '  process.stderr.write(`semctx native bootstrap error: ${error instanceof Error ? error.message : String(error)}\\n`);',
    "  process.exit(1);",
    "}",
    "",
  ].join("\n");
}

export interface BuildCliPackageOptions {
  readonly releaseManifestPath?: string;
}

export async function buildCliPackage(
  repoRoot: string,
  outDir: string,
  options: BuildCliPackageOptions = {},
): Promise<string> {
  const root = resolve(repoRoot);
  const dist = resolve(outDir);
  const pkg = JSON.parse(readFileSync(resolve(root, "apps/cli/package.json"), "utf8")) as {
    version: string;
  };
  rmSync(dist, { recursive: true, force: true });
  mkdirSync(dist, { recursive: true });
  if (options.releaseManifestPath !== undefined) {
    const manifestSource = resolve(options.releaseManifestPath);
    if (!existsSync(manifestSource)) {
      throw new Error(`release manifest not found: ${manifestSource}`);
    }
    copyFileSync(manifestSource, resolve(dist, "release-manifest.json"));
  } else {
    await buildNativeProduct(root, dist);
  }
  const entrypoint = resolve(dist, "index.js");
  writeFileSync(entrypoint, renderCliLauncher(pkg.version));
  if (process.platform !== "win32") {
    chmodSync(entrypoint, 0o755);
  }
  return entrypoint;
}

if (import.meta.main) {
  const root = resolve(import.meta.dir, "..");
  const args = process.argv.slice(2);
  let releaseManifestPath: string | undefined;
  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === "--release-manifest") {
      const value = args[i + 1];
      if (!value) throw new Error("--release-manifest requires a path");
      releaseManifestPath = value;
      i += 1;
    } else {
      throw new Error(`unknown flag: ${args[i]}`);
    }
  }
  await buildCliPackage(
    root,
    resolve(root, "apps/cli/dist"),
    releaseManifestPath === undefined ? {} : { releaseManifestPath },
  );
  if (process.env["npm_lifecycle_event"] !== "prepack") {
    process.stdout.write(
      releaseManifestPath === undefined
        ? "built native npm CLI package with colocated TypeScript indexer\n"
        : "built cross-platform npm CLI launcher with verified release manifest\n",
    );
  }
}
