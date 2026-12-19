import { afterAll, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  BUNDLE_MANIFEST_FILENAME,
  BUNDLE_MANIFEST_SCHEMA_VERSION,
  buildCliPackage,
} from "../build-cli-package";

const repoRoot = resolve(import.meta.dir, "..", "..");
const cliPkg = JSON.parse(readFileSync(resolve(repoRoot, "apps/cli/package.json"), "utf8")) as {
  version: string;
};
const VERSION = cliPkg.version;
const TARGET = `${process.platform}-${process.arch}`;
const EXT = process.platform === "win32" ? "zip" : "tar.gz";
const EXE = process.platform === "win32" ? "semctx.exe" : "semctx";
const INDEXER_EXE =
  process.platform === "win32" ? "semctx-typescript-indexer.exe" : "semctx-typescript-indexer";
const ASSET = `semctx-v${VERSION}-${TARGET}.${EXT}`;

const tempRoots: string[] = [];

afterAll(() => {
  for (const dir of tempRoots) {
    rmSync(dir, { recursive: true, force: true });
  }
});

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempRoots.push(dir);
  return dir;
}

function sha256Bytes(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function systemTarPath(): string {
  if (process.platform === "win32") {
    return join(process.env["SystemRoot"] ?? "C:\\Windows", "System32", "tar.exe");
  }
  return existsSync("/usr/bin/tar") ? "/usr/bin/tar" : "/bin/tar";
}

function writeExecutableStub(destination: string): void {
  if (process.platform === "win32") {
    copyFileSync(systemTarPath(), destination);
    return;
  }
  writeFileSync(destination, "#!/bin/sh\necho \"semctx-fixture-ok\"\n");
  chmodSync(destination, 0o755);
}

function createBundleArchive(
  workDir: string,
  options: { omitIndexer?: boolean; emptyTsLib?: boolean; wasmTag?: string } = {},
): { archiveBytes: Buffer; archiveSha256: string } {
  const stage = join(workDir, "bundle-src");
  rmSync(stage, { recursive: true, force: true });
  mkdirSync(join(stage, "bin", "rust-parser"), { recursive: true });
  mkdirSync(join(stage, "bin", "typescript-lib"), { recursive: true });

  writeExecutableStub(join(stage, "bin", EXE));
  if (!options.omitIndexer) {
    writeFileSync(join(stage, "bin", INDEXER_EXE), "fake-typescript-indexer-payload\n");
    if (process.platform !== "win32") chmodSync(join(stage, "bin", INDEXER_EXE), 0o755);
  }
  const wasmTag = options.wasmTag ?? "v1";
  writeFileSync(
    join(stage, "bin", "rust-parser", "web-tree-sitter.wasm"),
    Buffer.from(`\0asm\x01\x00\x00\x00web-${wasmTag}`),
  );
  writeFileSync(
    join(stage, "bin", "rust-parser", "tree-sitter-rust.wasm"),
    Buffer.from(`\0asm\x01\x00\x00\x00rust-${wasmTag}`),
  );
  if (!options.emptyTsLib) {
    writeFileSync(join(stage, "bin", "typescript-lib", "lib.d.ts"), "declare const semctxLib: 1;\n");
    writeFileSync(
      join(stage, "bin", "typescript-lib", "lib.esnext.d.ts"),
      "declare const semctxEsNext: 1;\n",
    );
  }

  const archivePath = join(workDir, ASSET);
  const tar = systemTarPath();
  const args =
    process.platform === "win32"
      ? ["-a", "-cf", archivePath, "-C", stage, "bin"]
      : ["-czf", archivePath, "-C", stage, "bin"];
  const packed = Bun.spawnSync([tar, ...args], { stdout: "pipe", stderr: "pipe" });
  if (packed.exitCode !== 0) {
    throw new Error(`failed to pack test bundle: ${new TextDecoder().decode(packed.stderr)}`);
  }
  const archiveBytes = readFileSync(archivePath);
  return { archiveBytes, archiveSha256: sha256Bytes(archiveBytes) };
}

interface LauncherFixture {
  entrypoint: string;
  cacheDir: string;
  targetDir: string;
  baseUrl: string;
  archiveSha256: string;
  stats: { archiveHits: number; checksumsHits: number };
  setFailRequests: (fail: boolean) => void;
  stop: () => void;
}

async function createLauncherFixture(options: {
  useReleaseManifest?: boolean;
  omitIndexer?: boolean;
  emptyTsLib?: boolean;
} = {}): Promise<LauncherFixture> {
  const root = makeTempDir("semctx-launcher-cache-");
  const { archiveBytes, archiveSha256 } = createBundleArchive(root, {
    ...(options.omitIndexer !== undefined ? { omitIndexer: options.omitIndexer } : {}),
    ...(options.emptyTsLib !== undefined ? { emptyTsLib: options.emptyTsLib } : {}),
  });
  const stats = { archiveHits: 0, checksumsHits: 0 };
  let failRequests = false;

  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch(request) {
      if (failRequests) {
        return new Response("server disabled for offline test", { status: 503 });
      }
      const pathname = new URL(request.url).pathname;
      if (pathname === `/${ASSET}`) {
        stats.archiveHits += 1;
        return new Response(archiveBytes, { status: 200 });
      }
      if (pathname === "/checksums.sha256") {
        stats.checksumsHits += 1;
        return new Response(`${archiveSha256}  ${ASSET}\n`, { status: 200 });
      }
      return new Response("not found", { status: 404 });
    },
  });

  const baseUrl = `http://127.0.0.1:${server.port}`;
  const distDir = join(root, "dist");
  const manifestPath = join(root, "release-manifest.json");
  const releaseManifest = {
    schemaVersion: 1,
    version: VERSION,
    targets: {
      [TARGET]: {
        asset: ASSET,
        sha256: archiveSha256,
        url: `${baseUrl}/${ASSET}`,
        checksumsUrl: `${baseUrl}/checksums.sha256`,
      },
    },
  };
  writeFileSync(manifestPath, `${JSON.stringify(releaseManifest, null, 2)}\n`);

  const entrypoint = await buildCliPackage(
    repoRoot,
    distDir,
    options.useReleaseManifest === false ? { releaseManifestPath: manifestPath } : { releaseManifestPath: manifestPath },
  );
  if (options.useReleaseManifest === false) {
    rmSync(join(distDir, "release-manifest.json"), { force: true });
  }

  const cacheDir = join(root, "cache");
  const targetDir = join(cacheDir, "native", `v${VERSION}`, TARGET);
  return {
    entrypoint,
    cacheDir,
    targetDir,
    baseUrl,
    archiveSha256,
    stats,
    setFailRequests: (fail: boolean) => {
      failRequests = fail;
    },
    stop: () => {
      void server.stop(true);
    },
  };
}

async function runLauncher(fixture: LauncherFixture, extraEnv: Record<string, string> = {}): Promise<{
  code: number;
  out: string;
  err: string;
}> {
  const child = Bun.spawn(["node", fixture.entrypoint, "--version"], {
    stdout: "pipe",
    stderr: "pipe",
    env: {
      ...process.env,
      SEMCTX_CACHE_DIR: fixture.cacheDir,
      SEMCTX_RELEASE_BASE_URL: fixture.baseUrl,
      SEMCTX_NATIVE_BIN_DIR: "",
      ...extraEnv,
    },
  });
  const [code, out, err] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  return { code, out, err };
}

describe("hardened CLI launcher bundle cache", () => {
  test("populates bundle manifest on first launch and reuses valid complete cache without downloading", async () => {
    const fixture = await createLauncherFixture({ useReleaseManifest: true });
    try {
      const first = await runLauncher(fixture);
      expect(first.code, first.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(1);

      const manifestPath = join(fixture.targetDir, BUNDLE_MANIFEST_FILENAME);
      expect(existsSync(manifestPath)).toBe(true);
      const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as {
        schemaVersion: number;
        version: string;
        target: string;
        archiveAsset: string;
        archiveSha256: string;
        files: Record<string, string>;
      };
      expect(manifest.schemaVersion).toBe(BUNDLE_MANIFEST_SCHEMA_VERSION);
      expect(manifest.version).toBe(VERSION);
      expect(manifest.target).toBe(TARGET);
      expect(manifest.archiveAsset).toBe(ASSET);
      expect(manifest.archiveSha256).toBe(fixture.archiveSha256);
      expect(Object.keys(manifest.files)).toContain(`bin/${EXE}`);
      expect(Object.keys(manifest.files)).toContain(`bin/${INDEXER_EXE}`);
      expect(Object.keys(manifest.files)).toContain("bin/rust-parser/web-tree-sitter.wasm");
      expect(Object.keys(manifest.files)).toContain("bin/rust-parser/tree-sitter-rust.wasm");
      expect(Object.keys(manifest.files)).toContain("bin/typescript-lib/lib.d.ts");
      expect(Object.keys(manifest.files)).toContain("bin/typescript-lib/lib.esnext.d.ts");

      fixture.setFailRequests(true);
      const second = await runLauncher(fixture);
      expect(second.code, second.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(1);
    } finally {
      fixture.stop();
    }
  });

  test("rejects and re-downloads cache when companion binary or typescript-lib file is missing", async () => {
    const fixture = await createLauncherFixture({ useReleaseManifest: true });
    try {
      expect((await runLauncher(fixture)).code).toBe(0);
      expect(fixture.stats.archiveHits).toBe(1);

      // Remove required companion binary
      rmSync(join(fixture.targetDir, "bin", INDEXER_EXE), { force: true });

      // Fail closed when offline: never executes incomplete cache
      fixture.setFailRequests(true);
      const offline = await runLauncher(fixture);
      expect(offline.code).not.toBe(0);
      expect(existsSync(fixture.targetDir)).toBe(false);

      // Re-download restores complete cache
      fixture.setFailRequests(false);
      const recovered = await runLauncher(fixture);
      expect(recovered.code, recovered.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(2);
      expect(existsSync(join(fixture.targetDir, "bin", INDEXER_EXE))).toBe(true);

      // Remove all files from bin/typescript-lib
      rmSync(join(fixture.targetDir, "bin", "typescript-lib", "lib.d.ts"), { force: true });
      rmSync(join(fixture.targetDir, "bin", "typescript-lib", "lib.esnext.d.ts"), { force: true });
      const recoveredTsLib = await runLauncher(fixture);
      expect(recoveredTsLib.code, recoveredTsLib.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(3);
      expect(existsSync(join(fixture.targetDir, "bin", "typescript-lib", "lib.d.ts"))).toBe(true);
    } finally {
      fixture.stop();
    }
  });

  test("rejects and re-downloads cache when a byte is altered in binary or wasm", async () => {
    const fixture = await createLauncherFixture({ useReleaseManifest: true });
    try {
      expect((await runLauncher(fixture)).code).toBe(0);
      expect(fixture.stats.archiveHits).toBe(1);

      // Tamper 1 byte in cached semctx binary (append 1 byte so PE/shell remains runnable if unchecked)
      const binPath = join(fixture.targetDir, "bin", EXE);
      const originalBin = readFileSync(binPath);
      writeFileSync(binPath, Buffer.concat([originalBin, Buffer.from([0x20])]));

      fixture.setFailRequests(true);
      const offlineBin = await runLauncher(fixture);
      expect(offlineBin.code).not.toBe(0);

      fixture.setFailRequests(false);
      const restoredBin = await runLauncher(fixture);
      expect(restoredBin.code, restoredBin.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(2);
      expect(readFileSync(binPath)).toEqual(originalBin);

      // Tamper 1 byte in cached web-tree-sitter.wasm
      const wasmPath = join(fixture.targetDir, "bin", "rust-parser", "web-tree-sitter.wasm");
      const originalWasm = readFileSync(wasmPath);
      const tamperedWasm = Buffer.from(originalWasm);
      tamperedWasm[tamperedWasm.length - 1] = (tamperedWasm[tamperedWasm.length - 1] ?? 0) ^ 0xff;
      writeFileSync(wasmPath, tamperedWasm);

      fixture.setFailRequests(true);
      const offlineWasm = await runLauncher(fixture);
      expect(offlineWasm.code).not.toBe(0);

      fixture.setFailRequests(false);
      const restoredWasm = await runLauncher(fixture);
      expect(restoredWasm.code, restoredWasm.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(3);
      expect(readFileSync(wasmPath)).toEqual(originalWasm);
    } finally {
      fixture.stop();
    }
  });

  test("rejects and re-downloads cache when manifest version or archiveSha256 diverges", async () => {
    const fixture = await createLauncherFixture({ useReleaseManifest: true });
    try {
      expect((await runLauncher(fixture)).code).toBe(0);
      expect(fixture.stats.archiveHits).toBe(1);

      const manifestPath = join(fixture.targetDir, BUNDLE_MANIFEST_FILENAME);
      const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as Record<string, unknown>;

      // Divergent version
      writeFileSync(manifestPath, `${JSON.stringify({ ...manifest, version: "0.0.1-stale" }, null, 2)}\n`);
      fixture.setFailRequests(true);
      expect((await runLauncher(fixture)).code).not.toBe(0);

      fixture.setFailRequests(false);
      const afterVersionMismatch = await runLauncher(fixture);
      expect(afterVersionMismatch.code, afterVersionMismatch.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(2);

      // Divergent archiveSha256
      const freshManifest = JSON.parse(readFileSync(manifestPath, "utf8")) as Record<string, unknown>;
      writeFileSync(
        manifestPath,
        `${JSON.stringify({ ...freshManifest, archiveSha256: "0".repeat(64) }, null, 2)}\n`,
      );
      const afterDigestMismatch = await runLauncher(fixture);
      expect(afterDigestMismatch.code, afterDigestMismatch.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(3);
    } finally {
      fixture.stop();
    }
  });

  test("rejects symbolic links in the cache and cleans up without traversing outside targets", async () => {
    const fixture = await createLauncherFixture({ useReleaseManifest: true });
    const outsideDir = makeTempDir("semctx-outside-sentinel-");
    const sentinelFile = join(outsideDir, "sentinel.txt");
    writeFileSync(sentinelFile, "must-remain-untouched\n");

    try {
      expect((await runLauncher(fixture)).code).toBe(0);
      expect(fixture.stats.archiveHits).toBe(1);

      // Case A: symlink/junction planted inside bin/typescript-lib/
      const plantedLink = join(fixture.targetDir, "bin", "typescript-lib", "link-escape.d.ts");
      symlinkSync(outsideDir, plantedLink, process.platform === "win32" ? "junction" : "dir");
      expect(lstatSync(plantedLink).isSymbolicLink()).toBe(true);

      fixture.setFailRequests(true);
      const offlineInsideLink = await runLauncher(fixture);
      expect(offlineInsideLink.code).not.toBe(0);
      expect(existsSync(sentinelFile)).toBe(true);
      expect(readFileSync(sentinelFile, "utf8")).toBe("must-remain-untouched\n");

      fixture.setFailRequests(false);
      const recoveredInsideLink = await runLauncher(fixture);
      expect(recoveredInsideLink.code, recoveredInsideLink.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(2);
      expect(existsSync(sentinelFile)).toBe(true);

      // Case B: targetDir itself replaced by a symlink/junction pointing outside
      rmSync(fixture.targetDir, { recursive: true, force: true });
      symlinkSync(outsideDir, fixture.targetDir, process.platform === "win32" ? "junction" : "dir");
      expect(lstatSync(fixture.targetDir).isSymbolicLink()).toBe(true);

      fixture.setFailRequests(true);
      const offlineRootLink = await runLauncher(fixture);
      expect(offlineRootLink.code).not.toBe(0);
      expect(existsSync(sentinelFile)).toBe(true);
      expect(readFileSync(sentinelFile, "utf8")).toBe("must-remain-untouched\n");

      fixture.setFailRequests(false);
      const recoveredRootLink = await runLauncher(fixture);
      expect(recoveredRootLink.code, recoveredRootLink.err).toBe(0);
      expect(fixture.stats.archiveHits).toBe(3);
      expect(lstatSync(fixture.targetDir).isSymbolicLink()).toBe(false);
      expect(existsSync(sentinelFile)).toBe(true);
    } finally {
      fixture.stop();
    }
  });

  test("fails closed on extraction when archive is missing required companion files", async () => {
    const fixture = await createLauncherFixture({
      useReleaseManifest: false,
      omitIndexer: true,
    });
    try {
      const result = await runLauncher(fixture);
      expect(result.code).not.toBe(0);
      expect(result.err).toContain(INDEXER_EXE);
      expect(existsSync(fixture.targetDir)).toBe(false);
    } finally {
      fixture.stop();
    }
  });
});
