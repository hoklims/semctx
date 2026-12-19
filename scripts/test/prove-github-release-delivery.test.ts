import { afterAll, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  chmodSync,
  existsSync,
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
  GITHUB_RELEASE_DELIVERY_AUTHORITY,
  GITHUB_RELEASE_DELIVERY_PROOF_KIND,
  GITHUB_RELEASE_DELIVERY_PROOF_SCHEMA_VERSION,
  REQUIRED_RELEASE_TARGETS,
  expectedArchiveAsset,
  proveGitHubReleaseDelivery,
  type ReleaseTarget,
} from "../prove-github-release-delivery";

const repoRoot = resolve(import.meta.dir, "..", "..");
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

function sha256(bytes: Uint8Array | string): string {
  return createHash("sha256").update(bytes).digest("hex");
}

interface ReleaseFixture {
  root: string;
  version: string;
  tag: string;
  assetsDir: string;
  packageJsonPath: string;
  extractedDir: string;
  digests: Record<ReleaseTarget, string>;
}

function createReleaseFixture(version = "0.5.3", targetForExtracted: ReleaseTarget = "linux-x64"): ReleaseFixture {
  const root = makeTempDir("semctx-gh-proof-");
  const tag = `v${version}`;
  const assetsDir = join(root, "assets");
  const extractedDir = join(root, "extracted");
  const packageJsonPath = join(root, "package.json");
  mkdirSync(assetsDir, { recursive: true });

  writeFileSync(packageJsonPath, `${JSON.stringify({ name: "semctx", version }, null, 2)}\n`);

  const baseUrl = `https://github.com/hoklims/semctx/releases/download/${tag}`;
  const digests = {} as Record<ReleaseTarget, string>;
  const checksumLines: string[] = [];
  const manifestTargets: Record<string, { asset: string; sha256: string; url: string; checksumsUrl: string }> = {};

  for (const target of REQUIRED_RELEASE_TARGETS) {
    const asset = expectedArchiveAsset(version, target);
    const payload = Buffer.from(`archive-bytes-for-${target}-v${version}\n`);
    writeFileSync(join(assetsDir, asset), payload);
    const digest = sha256(payload);
    digests[target] = digest;
    checksumLines.push(`${digest}  ${asset}`);
    manifestTargets[target] = {
      asset,
      sha256: digest,
      url: `${baseUrl}/${asset}`,
      checksumsUrl: `${baseUrl}/checksums.sha256`,
    };
  }

  checksumLines.sort((a, b) => a.split(/\s+/)[1]!.localeCompare(b.split(/\s+/)[1]!));
  writeFileSync(join(assetsDir, "checksums.sha256"), `${checksumLines.join("\n")}\n`);
  writeFileSync(
    join(assetsDir, "release-manifest.json"),
    `${JSON.stringify({ schemaVersion: 1, version, targets: manifestTargets }, null, 2)}\n`,
  );

  // Build valid extracted bundle
  const exe = targetForExtracted === "win32-x64" ? "semctx.exe" : "semctx";
  const indexer =
    targetForExtracted === "win32-x64" ? "semctx-typescript-indexer.exe" : "semctx-typescript-indexer";
  mkdirSync(join(extractedDir, "bin", "rust-parser"), { recursive: true });
  mkdirSync(join(extractedDir, "bin", "typescript-lib"), { recursive: true });

  const fileContents: Record<string, Buffer> = {
    [`bin/${exe}`]: Buffer.from(`#!/bin/sh\necho "${version}"\n`),
    [`bin/${indexer}`]: Buffer.from("fake-indexer-binary\n"),
    "bin/rust-parser/web-tree-sitter.wasm": Buffer.from("\0asm\x01\x00\x00\x00web"),
    "bin/rust-parser/tree-sitter-rust.wasm": Buffer.from("\0asm\x01\x00\x00\x00rust"),
    "bin/typescript-lib/lib.d.ts": Buffer.from("declare const x: 1;\n"),
    "bin/typescript-lib/lib.esnext.d.ts": Buffer.from("declare const y: 2;\n"),
  };
  const manifestFiles: Record<string, string> = {};
  for (const rel of Object.keys(fileContents).sort()) {
    const abs = join(extractedDir, ...rel.split("/"));
    writeFileSync(abs, fileContents[rel]!);
    if (process.platform !== "win32" && rel === `bin/${exe}`) {
      chmodSync(abs, 0o755);
    }
    manifestFiles[rel] = sha256(fileContents[rel]!);
  }
  writeFileSync(
    join(extractedDir, ".semctx-bundle-manifest.json"),
    `${JSON.stringify(
      {
        schemaVersion: 1,
        version,
        target: targetForExtracted,
        archiveAsset: expectedArchiveAsset(version, targetForExtracted),
        archiveSha256: digests[targetForExtracted],
        files: manifestFiles,
      },
      null,
      2,
    )}\n`,
  );

  return { root, version, tag, assetsDir, packageJsonPath, extractedDir, digests };
}

describe("GitHub Releases delivery proof (decoupled from npm)", () => {
  test("verifies a complete coherent release and emits a versioned receipt", () => {
    const fixture = createReleaseFixture("0.5.3", "linux-x64");
    const receiptPath = join(fixture.root, "receipts", "github-release-proof.json");
    const receipt = proveGitHubReleaseDelivery({
      tag: fixture.tag,
      assetsDir: fixture.assetsDir,
      packageJsonPath: fixture.packageJsonPath,
      releaseBaseUrl: `https://github.com/hoklims/semctx/releases/download/${fixture.tag}///`,
      extractedBundle: {
        dir: fixture.extractedDir,
        target: "linux-x64",
        requireBundleManifest: true,
      },
      receiptPath,
    });

    expect(receipt.ok, receipt.errors.join("; ")).toBe(true);
    expect(receipt.release.releaseBaseUrl).toBe(
      `https://github.com/hoklims/semctx/releases/download/${fixture.tag}`,
    );
    expect(receipt.schemaVersion).toBe(GITHUB_RELEASE_DELIVERY_PROOF_SCHEMA_VERSION);
    expect(receipt.kind).toBe(GITHUB_RELEASE_DELIVERY_PROOF_KIND);
    expect(receipt.authority).toBe(GITHUB_RELEASE_DELIVERY_AUTHORITY);
    expect(receipt.reasons).toEqual([]);
    expect(receipt.release.version).toBe("0.5.3");
    expect(receipt.release.packageVersion).toBe("0.5.3");
    for (const target of REQUIRED_RELEASE_TARGETS) {
      expect(receipt.assets.targets[target].ok).toBe(true);
      expect(receipt.assets.targets[target].actualSha256).toBe(fixture.digests[target]);
      expect(receipt.assets.targets[target].checksumsSha256).toBe(fixture.digests[target]);
      expect(receipt.assets.targets[target].manifestSha256).toBe(fixture.digests[target]);
    }
    expect(receipt.extractedBundle?.ok).toBe(true);
    expect(receipt.extractedBundle?.bundleManifestChecked).toBe(true);
    expect(receipt.extractedBundle?.typescriptLibCount).toBe(2);
    expect(existsSync(receiptPath)).toBe(true);
    expect(JSON.parse(readFileSync(receiptPath, "utf8"))).toEqual(receipt);
  });

  test("fails closed when one of the three target archives is missing or an extra asset is present", () => {
    const fixture = createReleaseFixture("0.5.3");
    rmSync(join(fixture.assetsDir, expectedArchiveAsset("0.5.3", "linux-arm64")), { force: true });

    const missing = proveGitHubReleaseDelivery({
      tag: fixture.tag,
      assetsDir: fixture.assetsDir,
      packageJsonPath: fixture.packageJsonPath,
    });
    expect(missing.ok).toBe(false);
    expect(missing.reasons).toContain("ASSET_SET_INCOMPLETE");
    expect(missing.reasons).toContain("ARCHIVE_MISSING");
    expect(missing.assets.targets["linux-arm64"].ok).toBe(false);

    const extraFixture = createReleaseFixture("0.5.3");
    writeFileSync(join(extraFixture.assetsDir, "rogue-extra.tar.gz"), "rogue\n");
    const extra = proveGitHubReleaseDelivery({
      tag: extraFixture.tag,
      assetsDir: extraFixture.assetsDir,
      packageJsonPath: extraFixture.packageJsonPath,
    });
    expect(extra.ok).toBe(false);
    expect(extra.reasons).toContain("UNEXPECTED_RELEASE_ASSET");
  });

  test("fails closed when archive bytes or checksums/manifest SHA-256 diverge", () => {
    // 1. Archive byte altered
    const alteredArchive = createReleaseFixture("0.5.3");
    const winAsset = join(alteredArchive.assetsDir, expectedArchiveAsset("0.5.3", "win32-x64"));
    writeFileSync(winAsset, Buffer.concat([readFileSync(winAsset), Buffer.from("tampered")]));
    const r1 = proveGitHubReleaseDelivery({
      tag: alteredArchive.tag,
      assetsDir: alteredArchive.assetsDir,
      packageJsonPath: alteredArchive.packageJsonPath,
    });
    expect(r1.ok).toBe(false);
    expect(r1.reasons).toContain("ARCHIVE_SHA256_MISMATCH");
    expect(r1.assets.targets["win32-x64"].ok).toBe(false);

    // 2. release-manifest.json digest altered relative to checksums.sha256
    const alteredManifest = createReleaseFixture("0.5.3");
    const manifestPath = join(alteredManifest.assetsDir, "release-manifest.json");
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as {
      schemaVersion: number;
      version: string;
      targets: Record<string, { asset: string; sha256: string; url: string; checksumsUrl: string }>;
    };
    manifest.targets["linux-x64"]!.sha256 = "f".repeat(64);
    writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
    const r2 = proveGitHubReleaseDelivery({
      tag: alteredManifest.tag,
      assetsDir: alteredManifest.assetsDir,
      packageJsonPath: alteredManifest.packageJsonPath,
    });
    expect(r2.ok).toBe(false);
    expect(r2.reasons).toContain("MANIFEST_SHA256_MISMATCH");
    expect(r2.reasons).toContain("ARCHIVE_SHA256_MISMATCH");
  });

  test("fails closed on version or tag inconsistency across tag, package.json, and release-manifest.json", () => {
    const fixture = createReleaseFixture("0.5.3");

    // package.json version mismatch
    writeFileSync(fixture.packageJsonPath, `${JSON.stringify({ name: "semctx", version: "0.5.2" })}\n`);
    const pkgMismatch = proveGitHubReleaseDelivery({
      tag: fixture.tag,
      assetsDir: fixture.assetsDir,
      packageJsonPath: fixture.packageJsonPath,
    });
    expect(pkgMismatch.ok).toBe(false);
    expect(pkgMismatch.reasons).toContain("PACKAGE_VERSION_MISMATCH");

    // release-manifest.json version mismatch
    const manifestFixture = createReleaseFixture("0.5.3");
    const manifestPath = join(manifestFixture.assetsDir, "release-manifest.json");
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as Record<string, unknown>;
    manifest["version"] = "0.5.4";
    writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
    const manifestMismatch = proveGitHubReleaseDelivery({
      tag: manifestFixture.tag,
      assetsDir: manifestFixture.assetsDir,
      packageJsonPath: manifestFixture.packageJsonPath,
    });
    expect(manifestMismatch.ok).toBe(false);
    expect(manifestMismatch.reasons).toContain("MANIFEST_VERSION_MISMATCH");

    // Invalid tag format (missing leading v)
    const badTag = proveGitHubReleaseDelivery({
      tag: "0.5.3",
      assetsDir: fixture.assetsDir,
      packageJsonPath: fixture.packageJsonPath,
    });
    expect(badTag.ok).toBe(false);
    expect(badTag.reasons).toContain("INVALID_TAG_OR_VERSION");
  });

  test("fails closed when extracted bundle is incomplete, tampered, or contains a symlink", () => {
    // Missing companion file
    const missingCompanion = createReleaseFixture("0.5.3", "win32-x64");
    rmSync(join(missingCompanion.extractedDir, "bin", "semctx-typescript-indexer.exe"), { force: true });
    const rMissing = proveGitHubReleaseDelivery({
      tag: missingCompanion.tag,
      assetsDir: missingCompanion.assetsDir,
      packageJsonPath: missingCompanion.packageJsonPath,
      extractedBundle: {
        dir: missingCompanion.extractedDir,
        target: "win32-x64",
        requireBundleManifest: true,
      },
    });
    expect(rMissing.ok).toBe(false);
    expect(rMissing.reasons).toContain("EXTRACTED_BUNDLE_INCOMPLETE");

    // Altered wasm byte against .semctx-bundle-manifest.json
    const tamperedWasm = createReleaseFixture("0.5.3", "linux-x64");
    writeFileSync(
      join(tamperedWasm.extractedDir, "bin", "rust-parser", "tree-sitter-rust.wasm"),
      Buffer.from("corrupted-wasm"),
    );
    const rTampered = proveGitHubReleaseDelivery({
      tag: tamperedWasm.tag,
      assetsDir: tamperedWasm.assetsDir,
      packageJsonPath: tamperedWasm.packageJsonPath,
      extractedBundle: {
        dir: tamperedWasm.extractedDir,
        target: "linux-x64",
        requireBundleManifest: true,
      },
    });
    expect(rTampered.ok).toBe(false);
    expect(rTampered.reasons).toContain("EXTRACTED_BUNDLE_DIGEST_MISMATCH");

    // Symlink inside extracted bundle
    const symlinkBundle = createReleaseFixture("0.5.3", "linux-x64");
    const outside = makeTempDir("semctx-outside-");
    symlinkSync(
      outside,
      join(symlinkBundle.extractedDir, "bin", "typescript-lib", "evil.d.ts"),
      process.platform === "win32" ? "junction" : "dir",
    );
    const rSymlink = proveGitHubReleaseDelivery({
      tag: symlinkBundle.tag,
      assetsDir: symlinkBundle.assetsDir,
      packageJsonPath: symlinkBundle.packageJsonPath,
      extractedBundle: {
        dir: symlinkBundle.extractedDir,
        target: "linux-x64",
        requireBundleManifest: true,
      },
    });
    expect(rSymlink.ok).toBe(false);
    expect(rSymlink.reasons).toContain("EXTRACTED_BUNDLE_SYMLINK");
  });

  test("CLI entrypoint exits 0 on valid release, exits 1 on failure, and never calls npm", () => {
    const scriptSource = readFileSync(
      resolve(repoRoot, "scripts/prove-github-release-delivery.ts"),
      "utf8",
    );
    expect(scriptSource).not.toMatch(/\bnpm\b/);

    const fixture = createReleaseFixture("0.5.3", "linux-x64");
    const okRun = Bun.spawnSync(
      [
        process.execPath,
        resolve(repoRoot, "scripts/prove-github-release-delivery.ts"),
        "--tag",
        fixture.tag,
        "--assets-dir",
        fixture.assetsDir,
        "--package-json",
        fixture.packageJsonPath,
        "--extracted-dir",
        fixture.extractedDir,
        "--extracted-target",
        "linux-x64",
        "--require-bundle-manifest",
      ],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(okRun.exitCode, new TextDecoder().decode(okRun.stderr)).toBe(0);
    const parsed = JSON.parse(new TextDecoder().decode(okRun.stdout)) as {
      ok: boolean;
      authority: string;
      kind: string;
    };
    expect(parsed.ok).toBe(true);
    expect(parsed.authority).toBe("github-releases");
    expect(parsed.kind).toBe("github_release_delivery_proof");

    rmSync(join(fixture.assetsDir, "checksums.sha256"), { force: true });
    const failRun = Bun.spawnSync(
      [
        process.execPath,
        resolve(repoRoot, "scripts/prove-github-release-delivery.ts"),
        "--tag",
        fixture.tag,
        "--assets-dir",
        fixture.assetsDir,
        "--package-json",
        fixture.packageJsonPath,
      ],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(failRun.exitCode).toBe(1);
  });
});
