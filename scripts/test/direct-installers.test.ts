import { afterAll, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  expectedArchiveAsset,
  verifyExtractedBundle,
  type ReleaseTarget,
} from "../prove-github-release-delivery";

const repoRoot = resolve(import.meta.dir, "..", "..");
const installPs1Path = resolve(repoRoot, "scripts/install.ps1");
const installShPath = resolve(repoRoot, "scripts/install.sh");
const VERSION = "0.5.3";
const TAG = `v${VERSION}`;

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

function sha256(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function systemTarPath(): string {
  if (process.platform === "win32") {
    return join(process.env["SystemRoot"] ?? "C:\\Windows", "System32", "tar.exe");
  }
  return existsSync("/usr/bin/tar") ? "/usr/bin/tar" : "/bin/tar";
}

function createFakeArchive(
  workDir: string,
  target: ReleaseTarget,
  options: { omitIndexer?: boolean; omitWasm?: boolean; marker?: string } = {},
): { asset: string; bytes: Buffer; sha256: string } {
  const isWin = target === "win32-x64";
  const exe = isWin ? "semctx.exe" : "semctx";
  const indexer = isWin ? "semctx-typescript-indexer.exe" : "semctx-typescript-indexer";
  const stage = join(workDir, `src-${target}-${options.marker ?? "base"}`);
  rmSync(stage, { recursive: true, force: true });
  mkdirSync(join(stage, "bin", "rust-parser"), { recursive: true });
  mkdirSync(join(stage, "bin", "typescript-lib"), { recursive: true });

  if (isWin && process.platform === "win32") {
    copyFileSync(systemTarPath(), join(stage, "bin", exe));
  } else {
    const binPath = join(stage, "bin", exe);
    writeFileSync(binPath, `#!/bin/sh\necho "${VERSION}"\n`);
    if (process.platform !== "win32") chmodSync(binPath, 0o755);
  }
  if (!options.omitIndexer) {
    const idxPath = join(stage, "bin", indexer);
    writeFileSync(idxPath, `fake-indexer-${options.marker ?? "v1"}\n`);
    if (process.platform !== "win32") chmodSync(idxPath, 0o755);
  }
  writeFileSync(
    join(stage, "bin", "rust-parser", "web-tree-sitter.wasm"),
    Buffer.from("\0asm\x01\x00\x00\x00web"),
  );
  if (!options.omitWasm) {
    writeFileSync(
      join(stage, "bin", "rust-parser", "tree-sitter-rust.wasm"),
      Buffer.from("\0asm\x01\x00\x00\x00rust"),
    );
  }
  writeFileSync(join(stage, "bin", "typescript-lib", "lib.d.ts"), "declare const ok: true;\n");
  writeFileSync(join(stage, "bin", "typescript-lib", "lib.es2022.d.ts"), "declare const es2022: true;\n");

  const asset = expectedArchiveAsset(VERSION, target);
  const archivePath = join(workDir, `${options.marker ?? "base"}-${asset}`);
  const tar = systemTarPath();
  const tarArgs = isWin
    ? ["-a", "-cf", archivePath, "-C", stage, "bin"]
    : ["-czf", archivePath, "-C", stage, "bin"];
  const packed = Bun.spawnSync([tar, ...tarArgs], { stdout: "pipe", stderr: "pipe" });
  if (packed.exitCode !== 0) {
    throw new Error(`failed to pack ${asset}: ${new TextDecoder().decode(packed.stderr)}`);
  }
  const bytes = readFileSync(archivePath);
  return { asset, bytes, sha256: sha256(bytes) };
}

async function runAsync(
  command: string[],
  env: Record<string, string | undefined>,
): Promise<{ code: number; out: string; err: string }> {
  const child = Bun.spawn(command, { stdout: "pipe", stderr: "pipe", env });
  const [code, out, err] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  return { code, out, err };
}

function findPosixShell(): string | null {
  if (process.platform !== "win32") return "/bin/sh";
  const candidates = [
    "C:\\Program Files\\Git\\bin\\sh.exe",
    "C:\\Program Files\\Git\\usr\\bin\\sh.exe",
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  return null;
}

describe("direct GitHub Releases installers (install.sh and install.ps1)", () => {
  test("install.sh and install.ps1 enforce LF line endings, POSIX syntax, and zero npm coupling", async () => {
    const shSource = readFileSync(installShPath, "utf8");
    const ps1Source = readFileSync(installPs1Path, "utf8");

    expect(shSource.includes("\r\n")).toBe(false);
    expect(ps1Source.includes("\r\n")).toBe(false);

    expect(shSource.startsWith("#!/bin/sh\n")).toBe(true);
    expect(shSource).toContain("set -eu");
    expect(shSource).toContain("SEMCTX_VERSION");
    expect(shSource).toContain("SEMCTX_INSTALL_DIR");
    expect(shSource).toContain("SEMCTX_RELEASE_BASE_URL");
    expect(shSource).toContain("/releases/latest");
    expect(shSource).toContain("checksums.sha256");
    expect(shSource).toContain("bin/semctx-typescript-indexer");
    expect(shSource).toContain("bin/rust-parser/web-tree-sitter.wasm");
    expect(shSource).toContain("bin/rust-parser/tree-sitter-rust.wasm");
    expect(shSource).toContain("bin/typescript-lib");
    expect(shSource).toContain(".semctx-bundle-manifest.json");
    const shExec = shSource
      .split("\n")
      .filter((line) => !line.trimStart().startsWith("#"))
      .join("\n");
    const ps1Exec = ps1Source
      .split("\n")
      .filter((line) => !line.trimStart().startsWith("#"))
      .join("\n");
    expect(shExec).not.toMatch(/\bnpm\b/);

    expect(ps1Source).toContain("SEMCTX_VERSION");
    expect(ps1Source).toContain("SEMCTX_INSTALL_DIR");
    expect(ps1Source).toContain("SEMCTX_RELEASE_BASE_URL");
    expect(ps1Source).toContain("/releases/latest");
    expect(ps1Source).toContain("Get-FileHash");
    expect(ps1Source).toContain("bin/semctx-typescript-indexer.exe");
    expect(ps1Source).toContain("bin/rust-parser/web-tree-sitter.wasm");
    expect(ps1Source).toContain("bin/rust-parser/tree-sitter-rust.wasm");
    expect(ps1Source).toContain("bin/typescript-lib");
    expect(ps1Source).toContain(".semctx-bundle-manifest.json");
    expect(ps1Exec).not.toMatch(/\bnpm\b/);

    const posixShell = findPosixShell();
    if (posixShell !== null) {
      const syntax = await runAsync([posixShell, "-n", installShPath], process.env);
      expect(syntax.code, syntax.err).toBe(0);
    }
  });

  if (process.platform === "win32") {
    test("install.ps1 installs verified Windows bundle, resolves latest tag, and fails closed on bad SHA-256 or incomplete bundle", async () => {
      const workDir = makeTempDir("semctx-install-ps1-");
      const valid = createFakeArchive(workDir, "win32-x64", { marker: "valid" });
      const incomplete = createFakeArchive(workDir, "win32-x64", {
        marker: "incomplete",
        omitIndexer: true,
      });

      let mode: "valid" | "bad-sha" | "incomplete" = "valid";
      const server = Bun.serve({
        port: 0,
        hostname: "127.0.0.1",
        fetch(request) {
          const pathname = new URL(request.url).pathname;
          if (pathname === "/repos/hoklims/semctx/releases/latest") {
            return new Response(JSON.stringify({ tag_name: TAG }), {
              status: 200,
              headers: { "content-type": "application/json" },
            });
          }
          if (pathname === "/checksums.sha256") {
            if (mode === "bad-sha") {
              return new Response(`${"0".repeat(64)}  ${valid.asset}\n`, { status: 200 });
            }
            if (mode === "incomplete") {
              return new Response(`${incomplete.sha256}  ${incomplete.asset}\n`, { status: 200 });
            }
            return new Response(`${valid.sha256}  ${valid.asset}\n`, { status: 200 });
          }
          if (pathname === `/${valid.asset}`) {
            const body = mode === "incomplete" ? incomplete.bytes : valid.bytes;
            return new Response(body, { status: 200 });
          }
          return new Response("not found", { status: 404 });
        },
      });

      const baseUrl = `http://127.0.0.1:${server.port}`;
      const runPs1 = (extraEnv: Record<string, string>) =>
        runAsync(
          [
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            installPs1Path,
          ],
          {
            ...process.env,
            SEMCTX_RELEASE_BASE_URL: baseUrl,
            SEMCTX_API_BASE_URL: baseUrl,
            SEMCTX_VERSION: "",
            ...extraEnv,
          },
        );

      try {
        // 1. Success via /releases/latest resolution
        const installDir = join(workDir, "installed", "semctx");
        const okLatest = await runPs1({ SEMCTX_INSTALL_DIR: installDir });
        expect(okLatest.code, okLatest.err).toBe(0);
        expect(okLatest.out).toContain(`Installed semctx ${TAG} (win32-x64)`);

        const verified = verifyExtractedBundle({
          dir: installDir,
          version: VERSION,
          target: "win32-x64",
          expectedArchiveSha256: valid.sha256,
          requireBundleManifest: true,
        });
        expect(verified.ok, verified.errors.join("; ")).toBe(true);
        expect(verified.typescriptLibCount).toBe(2);

        // No temporary installer directories left behind
        const siblings = readdirSync(join(workDir, "installed"));
        expect(siblings).toEqual(["semctx"]);

        // 2. Atomic reinstall over existing install directory with explicit SEMCTX_VERSION
        const reinstall = await runPs1({
          SEMCTX_INSTALL_DIR: installDir,
          SEMCTX_VERSION: TAG,
        });
        expect(reinstall.code, reinstall.err).toBe(0);
        expect(readdirSync(join(workDir, "installed"))).toEqual(["semctx"]);

        // 3. Fail-closed on SHA-256 mismatch
        mode = "bad-sha";
        const badShaDir = join(workDir, "bad-sha", "semctx");
        const badSha = await runPs1({
          SEMCTX_INSTALL_DIR: badShaDir,
          SEMCTX_VERSION: TAG,
        });
        expect(badSha.code).not.toBe(0);
        expect(badSha.err).toContain("SHA-256 mismatch");
        expect(existsSync(badShaDir)).toBe(false);

        // 4. Fail-closed on incomplete bundle (valid archive SHA-256, missing companion)
        mode = "incomplete";
        const incompleteDir = join(workDir, "incomplete", "semctx");
        const badBundle = await runPs1({
          SEMCTX_INSTALL_DIR: incompleteDir,
          SEMCTX_VERSION: TAG,
        });
        expect(badBundle.code).not.toBe(0);
        expect(badBundle.err).toContain("semctx-typescript-indexer.exe");
        expect(existsSync(incompleteDir)).toBe(false);

        // 5. Fail-closed on SEMCTX_VERSION=main
        mode = "valid";
        const mainDir = join(workDir, "main-rejected", "semctx");
        const mainRejected = await runPs1({
          SEMCTX_INSTALL_DIR: mainDir,
          SEMCTX_VERSION: "main",
        });
        expect(mainRejected.code).not.toBe(0);
        expect(mainRejected.err).toContain("never 'main'");
        expect(existsSync(mainDir)).toBe(false);
      } finally {
        void server.stop(true);
      }
    }, 30_000);
  }

  if (process.platform === "linux" && (process.arch === "x64" || process.arch === "arm64")) {
    test("install.sh installs verified Linux bundle, symlinks CLI, and fails closed on bad SHA-256 or incomplete bundle", async () => {
      const target: ReleaseTarget = process.arch === "arm64" ? "linux-arm64" : "linux-x64";
      const workDir = makeTempDir("semctx-install-sh-");
      const valid = createFakeArchive(workDir, target, { marker: "valid" });
      const incomplete = createFakeArchive(workDir, target, {
        marker: "incomplete",
        omitIndexer: true,
      });

      let mode: "valid" | "bad-sha" | "incomplete" = "valid";
      const server = Bun.serve({
        port: 0,
        hostname: "127.0.0.1",
        fetch(request) {
          const pathname = new URL(request.url).pathname;
          if (pathname === "/repos/hoklims/semctx/releases/latest") {
            return new Response(JSON.stringify({ tag_name: TAG }), { status: 200 });
          }
          if (pathname === "/checksums.sha256") {
            if (mode === "bad-sha") {
              return new Response(`${"0".repeat(64)}  ${valid.asset}\n`, { status: 200 });
            }
            if (mode === "incomplete") {
              return new Response(`${incomplete.sha256}  ${incomplete.asset}\n`, { status: 200 });
            }
            return new Response(`${valid.sha256}  ${valid.asset}\n`, { status: 200 });
          }
          if (pathname === `/${valid.asset}`) {
            const body = mode === "incomplete" ? incomplete.bytes : valid.bytes;
            return new Response(body, { status: 200 });
          }
          return new Response("not found", { status: 404 });
        },
      });

      const baseUrl = `http://127.0.0.1:${server.port}`;
      const runSh = (extraEnv: Record<string, string>) =>
        runAsync(["/bin/sh", installShPath], {
          ...process.env,
          SEMCTX_RELEASE_BASE_URL: baseUrl,
          SEMCTX_API_BASE_URL: baseUrl,
          SEMCTX_VERSION: "",
          ...extraEnv,
        });

      try {
        const installDir = join(workDir, "share", "semctx");
        const binDir = join(workDir, "bin");
        const ok = await runSh({ SEMCTX_INSTALL_DIR: installDir, SEMCTX_BIN_DIR: binDir });
        expect(ok.code, ok.err).toBe(0);

        const verified = verifyExtractedBundle({
          dir: installDir,
          version: VERSION,
          target,
          expectedArchiveSha256: valid.sha256,
          requireBundleManifest: true,
          runVersionSmoke: true,
        });
        expect(verified.ok, verified.errors.join("; ")).toBe(true);
        expect(lstatSync(join(binDir, "semctx")).isSymbolicLink()).toBe(true);
        expect(readlinkSync(join(binDir, "semctx"))).toBe(join(installDir, "bin", "semctx"));

        mode = "bad-sha";
        const badShaDir = join(workDir, "bad-sha", "semctx");
        const badSha = await runSh({
          SEMCTX_INSTALL_DIR: badShaDir,
          SEMCTX_BIN_DIR: join(workDir, "bad-sha-bin"),
          SEMCTX_VERSION: TAG,
        });
        expect(badSha.code).not.toBe(0);
        expect(badSha.err).toContain("SHA-256 mismatch");
        expect(existsSync(badShaDir)).toBe(false);

        mode = "incomplete";
        const incompleteDir = join(workDir, "incomplete", "semctx");
        const badBundle = await runSh({
          SEMCTX_INSTALL_DIR: incompleteDir,
          SEMCTX_BIN_DIR: join(workDir, "incomplete-bin"),
          SEMCTX_VERSION: TAG,
        });
        expect(badBundle.code).not.toBe(0);
        expect(badBundle.err).toContain("semctx-typescript-indexer");
        expect(existsSync(incompleteDir)).toBe(false);

        mode = "valid";
        const mainRejected = await runSh({
          SEMCTX_INSTALL_DIR: join(workDir, "main-rejected", "semctx"),
          SEMCTX_BIN_DIR: join(workDir, "main-bin"),
          SEMCTX_VERSION: "main",
        });
        expect(mainRejected.code).not.toBe(0);
        expect(mainRejected.err).toContain("never 'main'");
      } finally {
        void server.stop(true);
      }
    }, 30_000);
  }
});
