import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";

export const GITHUB_RELEASE_DELIVERY_PROOF_SCHEMA_VERSION = 1 as const;
export const GITHUB_RELEASE_DELIVERY_PROOF_KIND = "github_release_delivery_proof" as const;
export const GITHUB_RELEASE_DELIVERY_AUTHORITY = "github-releases" as const;

export const REQUIRED_RELEASE_TARGETS = [
  "linux-x64",
  "linux-arm64",
  "win32-x64",
] as const;

export type ReleaseTarget = (typeof REQUIRED_RELEASE_TARGETS)[number];

export type GitHubReleaseProofReason =
  | "INVALID_TAG_OR_VERSION"
  | "PACKAGE_MANIFEST_UNREADABLE"
  | "PACKAGE_VERSION_MISMATCH"
  | "ASSETS_DIR_UNREADABLE"
  | "ASSET_SET_INCOMPLETE"
  | "UNEXPECTED_RELEASE_ASSET"
  | "ASSET_IS_SYMLINK"
  | "CHECKSUMS_UNREADABLE"
  | "CHECKSUMS_MALFORMED"
  | "CHECKSUMS_DUPLICATE_ASSET"
  | "CHECKSUMS_ASSET_MISMATCH"
  | "MANIFEST_UNREADABLE"
  | "MANIFEST_SCHEMA_INVALID"
  | "MANIFEST_VERSION_MISMATCH"
  | "MANIFEST_TARGET_MISMATCH"
  | "MANIFEST_URL_MISMATCH"
  | "MANIFEST_SHA256_MISMATCH"
  | "ARCHIVE_MISSING"
  | "ARCHIVE_UNREADABLE"
  | "ARCHIVE_SHA256_MISMATCH"
  | "EXTRACTED_BUNDLE_MISSING"
  | "EXTRACTED_BUNDLE_SYMLINK"
  | "EXTRACTED_BUNDLE_INCOMPLETE"
  | "EXTRACTED_BUNDLE_MANIFEST_INVALID"
  | "EXTRACTED_BUNDLE_DIGEST_MISMATCH"
  | "SMOKE_VERSION_FAILED"
  | "SMOKE_VERSION_MISMATCH";

export interface TargetArchiveVerification {
  readonly target: ReleaseTarget;
  readonly asset: string;
  readonly present: boolean;
  readonly sizeBytes: number | null;
  readonly checksumsSha256: string | null;
  readonly manifestSha256: string | null;
  readonly actualSha256: string | null;
  readonly url: string | null;
  readonly checksumsUrl: string | null;
  readonly ok: boolean;
}

export interface ExtractedBundleVerification {
  readonly dir: string;
  readonly target: ReleaseTarget;
  readonly ok: boolean;
  readonly requiredFilesCount: number;
  readonly typescriptLibCount: number;
  readonly bundleManifestChecked: boolean;
  readonly smokeVersion: {
    readonly ran: boolean;
    readonly ok: boolean;
    readonly exitCode: number | null;
    readonly output: string | null;
  };
  readonly reasons: readonly GitHubReleaseProofReason[];
  readonly errors: readonly string[];
}

export interface GitHubReleaseDeliveryProofReceipt {
  readonly schemaVersion: typeof GITHUB_RELEASE_DELIVERY_PROOF_SCHEMA_VERSION;
  readonly kind: typeof GITHUB_RELEASE_DELIVERY_PROOF_KIND;
  readonly authority: typeof GITHUB_RELEASE_DELIVERY_AUTHORITY;
  readonly ok: boolean;
  readonly generatedAt: string;
  readonly release: {
    readonly repository: string;
    readonly tag: string;
    readonly version: string | null;
    readonly packageVersion: string | null;
    readonly releaseBaseUrl: string | null;
  };
  readonly assets: {
    readonly expected: readonly string[];
    readonly observed: readonly string[];
    readonly checksumsSha256: string | null;
    readonly manifestSha256: string | null;
    readonly targets: Record<ReleaseTarget, TargetArchiveVerification>;
  };
  readonly extractedBundle: ExtractedBundleVerification | null;
  readonly reasons: readonly GitHubReleaseProofReason[];
  readonly errors: readonly string[];
}

export interface ExtractedBundleOptions {
  readonly dir: string;
  readonly target?: ReleaseTarget;
  readonly runVersionSmoke?: boolean;
  readonly requireBundleManifest?: boolean;
}

export interface ProveGitHubReleaseOptions {
  readonly tag: string;
  readonly assetsDir: string;
  readonly packageJsonPath?: string;
  readonly repository?: string;
  readonly releaseBaseUrl?: string;
  readonly extractedBundle?: ExtractedBundleOptions;
  readonly receiptPath?: string;
}

const SHA256_RE = /^[0-9a-f]{64}$/;
const SEMVER_TAG_RE = /^v((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?)$/;
const BUNDLE_MANIFEST_FILENAME = ".semctx-bundle-manifest.json";

export function targetArchiveExtension(target: ReleaseTarget): "tar.gz" | "zip" {
  return target === "win32-x64" ? "zip" : "tar.gz";
}

export function expectedArchiveAsset(version: string, target: ReleaseTarget): string {
  return `semctx-v${version}-${target}.${targetArchiveExtension(target)}`;
}

export function expectedReleaseAssetNames(version: string): string[] {
  return [
    ...REQUIRED_RELEASE_TARGETS.map((target) => expectedArchiveAsset(version, target)),
    "checksums.sha256",
    "release-manifest.json",
  ].sort();
}

export function hostReleaseTarget(): ReleaseTarget {
  const candidate = `${process.platform}-${process.arch}`;
  if (candidate === "linux-x64" || candidate === "linux-arm64" || candidate === "win32-x64") {
    return candidate;
  }
  throw new Error(`unsupported host release target: ${candidate}`);
}

function sha256Buffer(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function isRegularFileNoFollow(path: string): boolean {
  try {
    const st = lstatSync(path);
    return st.isFile() && !st.isSymbolicLink();
  } catch {
    return false;
  }
}

function isRealDirectoryNoFollow(path: string): boolean {
  try {
    const st = lstatSync(path);
    return st.isDirectory() && !st.isSymbolicLink();
  } catch {
    return false;
  }
}

function isSymlink(path: string): boolean {
  try {
    return lstatSync(path).isSymbolicLink();
  } catch {
    return false;
  }
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isSafeRelPath(relPath: string): boolean {
  if (relPath.length === 0 || relPath.includes("\\") || relPath.includes("\0") || relPath.startsWith("/")) {
    return false;
  }
  return relPath.split("/").every((segment) => segment.length > 0 && segment !== "." && segment !== "..");
}

function cleanSmokeEnv(): Record<string, string | undefined> {
  const env: Record<string, string | undefined> = { ...process.env };
  for (const key of Object.keys(env)) {
    const upper = key.toUpperCase();
    if (upper === "NODE_OPTIONS" || upper === "BUN_CONFIG_FILE" || upper.startsWith("BUN_")) {
      delete env[key];
    }
  }
  return env;
}

function findSymlinkOrSpecial(rootDir: string): string | null {
  let rootStat;
  try {
    rootStat = lstatSync(rootDir);
  } catch {
    return rootDir;
  }
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) return ".";
  const stack: Array<{ abs: string; rel: string }> = [{ abs: rootDir, rel: "" }];
  while (stack.length > 0) {
    const current = stack.pop()!;
    let entries: string[];
    try {
      entries = readdirSync(current.abs).sort();
    } catch {
      return current.rel || ".";
    }
    for (const name of entries) {
      const abs = join(current.abs, name);
      const rel = current.rel ? `${current.rel}/${name}` : name;
      let st;
      try {
        st = lstatSync(abs);
      } catch {
        return rel;
      }
      if (st.isSymbolicLink()) return rel;
      if (st.isDirectory()) stack.push({ abs, rel });
      else if (!st.isFile()) return rel;
    }
  }
  return null;
}

function pushIssue(
  reasons: GitHubReleaseProofReason[],
  errors: string[],
  reason: GitHubReleaseProofReason,
  message: string,
): void {
  if (!reasons.includes(reason)) reasons.push(reason);
  errors.push(message);
}

export function verifyExtractedBundle(options: {
  readonly dir: string;
  readonly version: string;
  readonly target: ReleaseTarget;
  readonly expectedArchiveSha256?: string | null;
  readonly runVersionSmoke?: boolean;
  readonly requireBundleManifest?: boolean;
}): ExtractedBundleVerification {
  const reasons: GitHubReleaseProofReason[] = [];
  const errors: string[] = [];
  const bundleDir = resolve(options.dir);
  const exe = options.target === "win32-x64" ? "semctx.exe" : "semctx";
  const indexerExe =
    options.target === "win32-x64" ? "semctx-typescript-indexer.exe" : "semctx-typescript-indexer";
  const expectedAsset = expectedArchiveAsset(options.version, options.target);

  let requiredFilesCount = 0;
  let typescriptLibCount = 0;
  let bundleManifestChecked = false;
  const smokeVersion: {
    ran: boolean;
    ok: boolean;
    exitCode: number | null;
    output: string | null;
  } = {
    ran: false,
    ok: false,
    exitCode: null,
    output: null,
  };

  if (!isRealDirectoryNoFollow(bundleDir)) {
    if (isSymlink(bundleDir)) {
      pushIssue(reasons, errors, "EXTRACTED_BUNDLE_SYMLINK", `extracted bundle root is a symlink: ${bundleDir}`);
    } else {
      pushIssue(reasons, errors, "EXTRACTED_BUNDLE_MISSING", `extracted bundle directory not found: ${bundleDir}`);
    }
    return {
      dir: bundleDir,
      target: options.target,
      ok: false,
      requiredFilesCount,
      typescriptLibCount,
      bundleManifestChecked,
      smokeVersion,
      reasons,
      errors,
    };
  }

  const badEntry = findSymlinkOrSpecial(bundleDir);
  if (badEntry !== null) {
    pushIssue(
      reasons,
      errors,
      "EXTRACTED_BUNDLE_SYMLINK",
      `extracted bundle contains symlink or non-regular entry: ${badEntry}`,
    );
  }

  const binDir = join(bundleDir, "bin");
  const rustParserDir = join(binDir, "rust-parser");
  const tsLibDir = join(binDir, "typescript-lib");
  const fixedRequired = [
    `bin/${exe}`,
    `bin/${indexerExe}`,
    "bin/rust-parser/web-tree-sitter.wasm",
    "bin/rust-parser/tree-sitter-rust.wasm",
  ];
  const requiredFiles: string[] = [];

  if (!isRealDirectoryNoFollow(binDir)) {
    pushIssue(reasons, errors, "EXTRACTED_BUNDLE_INCOMPLETE", "missing bin/ directory");
  }
  if (!isRealDirectoryNoFollow(rustParserDir)) {
    pushIssue(reasons, errors, "EXTRACTED_BUNDLE_INCOMPLETE", "missing bin/rust-parser/ directory");
  }
  if (!isRealDirectoryNoFollow(tsLibDir)) {
    pushIssue(reasons, errors, "EXTRACTED_BUNDLE_INCOMPLETE", "missing bin/typescript-lib/ directory");
  }

  for (const rel of fixedRequired) {
    const full = join(bundleDir, ...rel.split("/"));
    if (!isRegularFileNoFollow(full)) {
      pushIssue(reasons, errors, "EXTRACTED_BUNDLE_INCOMPLETE", `missing required bundle file: ${rel}`);
    } else {
      requiredFiles.push(rel);
    }
  }

  if (isRealDirectoryNoFollow(tsLibDir)) {
    const entries = readdirSync(tsLibDir).sort();
    if (entries.length === 0) {
      pushIssue(reasons, errors, "EXTRACTED_BUNDLE_INCOMPLETE", "bin/typescript-lib/ directory is empty");
    }
    for (const name of entries) {
      const full = join(tsLibDir, name);
      if (!name.endsWith(".d.ts") || !isRegularFileNoFollow(full)) {
        pushIssue(
          reasons,
          errors,
          "EXTRACTED_BUNDLE_INCOMPLETE",
          `invalid entry in bin/typescript-lib/: ${name}`,
        );
      } else {
        typescriptLibCount += 1;
        requiredFiles.push(`bin/typescript-lib/${name}`);
      }
    }
  }

  requiredFiles.sort();
  requiredFilesCount = requiredFiles.length;

  const manifestPath = join(bundleDir, BUNDLE_MANIFEST_FILENAME);
  const hasManifest = isRegularFileNoFollow(manifestPath);
  if (hasManifest || options.requireBundleManifest) {
    bundleManifestChecked = true;
    if (!hasManifest) {
      pushIssue(
        reasons,
        errors,
        "EXTRACTED_BUNDLE_MANIFEST_INVALID",
        `missing required ${BUNDLE_MANIFEST_FILENAME}`,
      );
    } else {
      try {
        const parsed: unknown = JSON.parse(readFileSync(manifestPath, "utf8"));
        if (!isPlainObject(parsed)) {
          pushIssue(reasons, errors, "EXTRACTED_BUNDLE_MANIFEST_INVALID", "bundle manifest must be a JSON object");
        } else {
          if (parsed["schemaVersion"] !== 1) {
            pushIssue(reasons, errors, "EXTRACTED_BUNDLE_MANIFEST_INVALID", "bundle manifest schemaVersion must be 1");
          }
          if (parsed["version"] !== options.version) {
            pushIssue(
              reasons,
              errors,
              "EXTRACTED_BUNDLE_MANIFEST_INVALID",
              `bundle manifest version mismatch: expected ${options.version}, got ${String(parsed["version"])}`,
            );
          }
          if (parsed["target"] !== options.target) {
            pushIssue(
              reasons,
              errors,
              "EXTRACTED_BUNDLE_MANIFEST_INVALID",
              `bundle manifest target mismatch: expected ${options.target}, got ${String(parsed["target"])}`,
            );
          }
          if (parsed["archiveAsset"] !== expectedAsset) {
            pushIssue(
              reasons,
              errors,
              "EXTRACTED_BUNDLE_MANIFEST_INVALID",
              `bundle manifest archiveAsset mismatch: expected ${expectedAsset}, got ${String(parsed["archiveAsset"])}`,
            );
          }
          const archiveSha = parsed["archiveSha256"];
          if (typeof archiveSha !== "string" || !SHA256_RE.test(archiveSha)) {
            pushIssue(reasons, errors, "EXTRACTED_BUNDLE_MANIFEST_INVALID", "bundle manifest archiveSha256 is invalid");
          } else if (
            typeof options.expectedArchiveSha256 === "string"
            && options.expectedArchiveSha256.length > 0
            && archiveSha !== options.expectedArchiveSha256.toLowerCase()
          ) {
            pushIssue(
              reasons,
              errors,
              "EXTRACTED_BUNDLE_DIGEST_MISMATCH",
              `bundle manifest archiveSha256 ${archiveSha} != expected ${options.expectedArchiveSha256}`,
            );
          }
          const filesObj = parsed["files"];
          if (!isPlainObject(filesObj)) {
            pushIssue(reasons, errors, "EXTRACTED_BUNDLE_MANIFEST_INVALID", "bundle manifest files must be an object");
          } else {
            for (const rel of requiredFiles) {
              if (!Object.prototype.hasOwnProperty.call(filesObj, rel)) {
                pushIssue(
                  reasons,
                  errors,
                  "EXTRACTED_BUNDLE_MANIFEST_INVALID",
                  `bundle manifest missing required file entry: ${rel}`,
                );
              }
            }
            for (const [rel, digest] of Object.entries(filesObj)) {
              if (!isSafeRelPath(rel) || typeof digest !== "string" || !SHA256_RE.test(digest)) {
                pushIssue(
                  reasons,
                  errors,
                  "EXTRACTED_BUNDLE_MANIFEST_INVALID",
                  `invalid bundle manifest entry: ${rel}`,
                );
                continue;
              }
              const full = join(bundleDir, ...rel.split("/"));
              if (!isRegularFileNoFollow(full)) {
                pushIssue(reasons, errors, "EXTRACTED_BUNDLE_INCOMPLETE", `bundle manifest file missing: ${rel}`);
                continue;
              }
              const actual = sha256Buffer(readFileSync(full));
              if (actual !== digest) {
                pushIssue(
                  reasons,
                  errors,
                  "EXTRACTED_BUNDLE_DIGEST_MISMATCH",
                  `bundle file SHA-256 mismatch for ${rel}: expected ${digest}, got ${actual}`,
                );
              }
            }
          }
        }
      } catch (error) {
        pushIssue(
          reasons,
          errors,
          "EXTRACTED_BUNDLE_MANIFEST_INVALID",
          `failed to parse ${BUNDLE_MANIFEST_FILENAME}: ${error instanceof Error ? error.message : String(error)}`,
        );
      }
    }
  }

  if (options.runVersionSmoke) {
    if (reasons.length === 0) {
      const cliBin = join(binDir, exe);
      const result = spawnSync(cliBin, ["--version"], {
        stdio: "pipe",
        env: cleanSmokeEnv(),
        encoding: "utf8",
      });
      smokeVersion.ran = true;
      smokeVersion.exitCode = result.status ?? 1;
      const trimmed = (result.stdout ?? "").trim();
      smokeVersion.output = trimmed;
      if (result.error || result.status !== 0) {
        pushIssue(
          reasons,
          errors,
          "SMOKE_VERSION_FAILED",
          `smoke --version failed (${result.status ?? "error"}): ${result.error ? result.error.message : (result.stderr ?? "").trim()}`,
        );
      } else if (trimmed !== options.version) {
        pushIssue(
          reasons,
          errors,
          "SMOKE_VERSION_MISMATCH",
          `smoke --version output mismatch: expected ${options.version}, got ${trimmed}`,
        );
      } else {
        smokeVersion.ok = true;
      }
    } else {
      pushIssue(
        reasons,
        errors,
        "SMOKE_VERSION_FAILED",
        "smoke --version withheld because extracted bundle verification failed",
      );
    }
  }

  return {
    dir: bundleDir,
    target: options.target,
    ok: reasons.length === 0,
    requiredFilesCount,
    typescriptLibCount,
    bundleManifestChecked,
    smokeVersion,
    reasons,
    errors,
  };
}

function emptyTargetResult(target: ReleaseTarget, version: string | null): TargetArchiveVerification {
  return {
    target,
    asset: version ? expectedArchiveAsset(version, target) : `semctx-<unknown>-${target}.${targetArchiveExtension(target)}`,
    present: false,
    sizeBytes: null,
    checksumsSha256: null,
    manifestSha256: null,
    actualSha256: null,
    url: null,
    checksumsUrl: null,
    ok: false,
  };
}

export function proveGitHubReleaseDelivery(
  options: ProveGitHubReleaseOptions,
): GitHubReleaseDeliveryProofReceipt {
  const reasons: GitHubReleaseProofReason[] = [];
  const errors: string[] = [];
  const repository = options.repository ?? "hoklims/semctx";
  const repoRoot = resolve(import.meta.dir, "..");
  const packageJsonPath = resolve(options.packageJsonPath ?? join(repoRoot, "apps/cli/package.json"));
  const assetsDir = resolve(options.assetsDir);

  const tagMatch = SEMVER_TAG_RE.exec(options.tag);
  const version = tagMatch ? (tagMatch[1] ?? null) : null;
  if (version === null) {
    pushIssue(
      reasons,
      errors,
      "INVALID_TAG_OR_VERSION",
      `release tag must match v<semver>, got: ${options.tag}`,
    );
  }

  const releaseBaseUrl =
    options.releaseBaseUrl !== undefined
      ? options.releaseBaseUrl.replace(/\/+$/, "")
      : (version !== null ? `https://github.com/${repository}/releases/download/v${version}` : null);

  let packageVersion: string | null = null;
  try {
    const pkgRaw: unknown = JSON.parse(readFileSync(packageJsonPath, "utf8"));
    if (!isPlainObject(pkgRaw) || typeof pkgRaw["version"] !== "string" || pkgRaw["name"] !== "semctx") {
      pushIssue(
        reasons,
        errors,
        "PACKAGE_MANIFEST_UNREADABLE",
        `invalid apps/cli/package.json at ${packageJsonPath}`,
      );
    } else {
      packageVersion = pkgRaw["version"];
      if (version !== null && packageVersion !== version) {
        pushIssue(
          reasons,
          errors,
          "PACKAGE_VERSION_MISMATCH",
          `tag version ${version} does not match apps/cli/package.json version ${packageVersion}`,
        );
      }
    }
  } catch (error) {
    pushIssue(
      reasons,
      errors,
      "PACKAGE_MANIFEST_UNREADABLE",
      `cannot read ${packageJsonPath}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }

  const expectedAssets = version !== null ? expectedReleaseAssetNames(version) : [];
  let observedAssets: string[] = [];
  const targetResults: Record<ReleaseTarget, TargetArchiveVerification> = {
    "linux-x64": emptyTargetResult("linux-x64", version),
    "linux-arm64": emptyTargetResult("linux-arm64", version),
    "win32-x64": emptyTargetResult("win32-x64", version),
  };

  if (!isRealDirectoryNoFollow(assetsDir)) {
    pushIssue(
      reasons,
      errors,
      "ASSETS_DIR_UNREADABLE",
      `release assets directory is missing or not a real directory: ${assetsDir}`,
    );
  } else {
    try {
      observedAssets = readdirSync(assetsDir).sort();
    } catch (error) {
      pushIssue(
        reasons,
        errors,
        "ASSETS_DIR_UNREADABLE",
        `failed to list ${assetsDir}: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }

  for (const name of observedAssets) {
    const full = join(assetsDir, name);
    if (!isRegularFileNoFollow(full)) {
      pushIssue(reasons, errors, "ASSET_IS_SYMLINK", `release asset is a symlink or non-regular entry: ${name}`);
    }
  }

  if (version !== null && observedAssets.length > 0) {
    for (const expected of expectedAssets) {
      if (!observedAssets.includes(expected)) {
        pushIssue(reasons, errors, "ASSET_SET_INCOMPLETE", `missing required release asset: ${expected}`);
      }
    }
    for (const observed of observedAssets) {
      if (!expectedAssets.includes(observed)) {
        pushIssue(reasons, errors, "UNEXPECTED_RELEASE_ASSET", `unexpected extra release asset: ${observed}`);
      }
    }
  } else if (version !== null && isRealDirectoryNoFollow(assetsDir)) {
    pushIssue(reasons, errors, "ASSET_SET_INCOMPLETE", "release assets directory is empty");
  }

  // Parse checksums.sha256
  const checksumsPath = join(assetsDir, "checksums.sha256");
  let checksumsSha256: string | null = null;
  const checksumsByAsset = new Map<string, string>();
  if (!isRegularFileNoFollow(checksumsPath)) {
    pushIssue(reasons, errors, "CHECKSUMS_UNREADABLE", `missing or non-regular checksums.sha256 in ${assetsDir}`);
  } else {
    const rawChecksums = readFileSync(checksumsPath);
    checksumsSha256 = sha256Buffer(rawChecksums);
    const lines = rawChecksums
      .toString("utf8")
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
    if (lines.length === 0) {
      pushIssue(reasons, errors, "CHECKSUMS_MALFORMED", "checksums.sha256 is empty");
    }
    for (const line of lines) {
      const match = /^([0-9a-f]{64})\s+\*?(.+)$/i.exec(line);
      if (!match) {
        pushIssue(reasons, errors, "CHECKSUMS_MALFORMED", `malformed checksums.sha256 line: ${line}`);
        continue;
      }
      const digest = match[1]!.toLowerCase();
      const asset = match[2]!.trim();
      if (checksumsByAsset.has(asset)) {
        pushIssue(reasons, errors, "CHECKSUMS_DUPLICATE_ASSET", `duplicate checksum entry for ${asset}`);
        continue;
      }
      checksumsByAsset.set(asset, digest);
    }
    if (version !== null) {
      const expectedArchiveNames = REQUIRED_RELEASE_TARGETS.map((target) => expectedArchiveAsset(version, target)).sort();
      const observedChecksumAssets = [...checksumsByAsset.keys()].sort();
      if (JSON.stringify(observedChecksumAssets) !== JSON.stringify(expectedArchiveNames)) {
        pushIssue(
          reasons,
          errors,
          "CHECKSUMS_ASSET_MISMATCH",
          `checksums.sha256 entries [${observedChecksumAssets.join(", ")}] do not match expected archives [${expectedArchiveNames.join(", ")}]`,
        );
      }
    }
  }

  // Parse release-manifest.json
  const manifestPath = join(assetsDir, "release-manifest.json");
  let manifestSha256: string | null = null;
  const manifestTargets: Partial<
    Record<ReleaseTarget, { asset: string; sha256: string; url: string; checksumsUrl: string }>
  > = {};
  if (!isRegularFileNoFollow(manifestPath)) {
    pushIssue(reasons, errors, "MANIFEST_UNREADABLE", `missing or non-regular release-manifest.json in ${assetsDir}`);
  } else {
    const rawManifest = readFileSync(manifestPath);
    manifestSha256 = sha256Buffer(rawManifest);
    try {
      const parsed: unknown = JSON.parse(rawManifest.toString("utf8"));
      if (!isPlainObject(parsed)) {
        pushIssue(reasons, errors, "MANIFEST_SCHEMA_INVALID", "release-manifest.json must be a JSON object");
      } else {
        if (parsed["schemaVersion"] !== 1) {
          pushIssue(reasons, errors, "MANIFEST_SCHEMA_INVALID", "release-manifest.json schemaVersion must be 1");
        }
        if (typeof parsed["version"] !== "string" || (version !== null && parsed["version"] !== version)) {
          pushIssue(
            reasons,
            errors,
            "MANIFEST_VERSION_MISMATCH",
            `release-manifest.json version ${String(parsed["version"])} != expected ${String(version)}`,
          );
        }
        const targetsRaw = parsed["targets"];
        if (!isPlainObject(targetsRaw)) {
          pushIssue(reasons, errors, "MANIFEST_SCHEMA_INVALID", "release-manifest.json targets must be an object");
        } else {
          const observedKeys = Object.keys(targetsRaw).sort();
          const expectedKeys = [...REQUIRED_RELEASE_TARGETS].sort();
          if (JSON.stringify(observedKeys) !== JSON.stringify(expectedKeys)) {
            pushIssue(
              reasons,
              errors,
              "MANIFEST_TARGET_MISMATCH",
              `release-manifest.json targets [${observedKeys.join(", ")}] != [${expectedKeys.join(", ")}]`,
            );
          }
          for (const target of REQUIRED_RELEASE_TARGETS) {
            const entry = targetsRaw[target];
            if (!isPlainObject(entry)) {
              pushIssue(reasons, errors, "MANIFEST_TARGET_MISMATCH", `missing or invalid manifest target: ${target}`);
              continue;
            }
            const asset = entry["asset"];
            const sha256 = entry["sha256"];
            const url = entry["url"];
            const checksumsUrl = entry["checksumsUrl"];
            if (
              typeof asset !== "string"
              || typeof sha256 !== "string"
              || !SHA256_RE.test(sha256.toLowerCase())
              || typeof url !== "string"
              || typeof checksumsUrl !== "string"
            ) {
              pushIssue(reasons, errors, "MANIFEST_SCHEMA_INVALID", `invalid target fields for ${target}`);
              continue;
            }
            manifestTargets[target] = {
              asset,
              sha256: sha256.toLowerCase(),
              url,
              checksumsUrl,
            };
            if (version !== null) {
              const expectedAsset = expectedArchiveAsset(version, target);
              if (asset !== expectedAsset) {
                pushIssue(
                  reasons,
                  errors,
                  "MANIFEST_TARGET_MISMATCH",
                  `manifest target ${target} asset ${asset} != expected ${expectedAsset}`,
                );
              }
              if (releaseBaseUrl !== null) {
                const expectedUrl = `${releaseBaseUrl}/${expectedAsset}`;
                const expectedChecksumsUrl = `${releaseBaseUrl}/checksums.sha256`;
                if (url !== expectedUrl || checksumsUrl !== expectedChecksumsUrl) {
                  pushIssue(
                    reasons,
                    errors,
                    "MANIFEST_URL_MISMATCH",
                    `manifest URLs for ${target} do not match ${releaseBaseUrl}`,
                  );
                }
              }
            }
          }
        }
      }
    } catch (error) {
      pushIssue(
        reasons,
        errors,
        "MANIFEST_UNREADABLE",
        `failed to parse release-manifest.json: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }

  // Cross-check SHA-256 across checksums.sha256, release-manifest.json, and archive bytes
  if (version !== null) {
    for (const target of REQUIRED_RELEASE_TARGETS) {
      const asset = expectedArchiveAsset(version, target);
      const archivePath = join(assetsDir, asset);
      const csSha = checksumsByAsset.get(asset) ?? null;
      const manifestEntry = manifestTargets[target];
      const mfSha = manifestEntry?.sha256 ?? null;
      let present = false;
      let sizeBytes: number | null = null;
      let actualSha: string | null = null;
      let targetOk = true;

      if (!isRegularFileNoFollow(archivePath)) {
        targetOk = false;
        pushIssue(reasons, errors, "ARCHIVE_MISSING", `missing or non-regular archive: ${asset}`);
      } else {
        present = true;
        try {
          const bytes = readFileSync(archivePath);
          sizeBytes = bytes.byteLength;
          if (sizeBytes === 0) {
            targetOk = false;
            pushIssue(reasons, errors, "ARCHIVE_UNREADABLE", `archive is empty: ${asset}`);
          } else {
            actualSha = sha256Buffer(bytes);
          }
        } catch (error) {
          targetOk = false;
          pushIssue(
            reasons,
            errors,
            "ARCHIVE_UNREADABLE",
            `cannot read archive ${asset}: ${error instanceof Error ? error.message : String(error)}`,
          );
        }
      }

      if (csSha === null || mfSha === null) {
        targetOk = false;
      } else if (csSha !== mfSha) {
        targetOk = false;
        pushIssue(
          reasons,
          errors,
          "MANIFEST_SHA256_MISMATCH",
          `SHA-256 mismatch between checksums.sha256 (${csSha}) and release-manifest.json (${mfSha}) for ${asset}`,
        );
      }

      if (actualSha !== null) {
        if (csSha !== null && actualSha !== csSha) {
          targetOk = false;
          pushIssue(
            reasons,
            errors,
            "ARCHIVE_SHA256_MISMATCH",
            `archive ${asset} SHA-256 ${actualSha} != checksums.sha256 ${csSha}`,
          );
        }
        if (mfSha !== null && actualSha !== mfSha) {
          targetOk = false;
          pushIssue(
            reasons,
            errors,
            "ARCHIVE_SHA256_MISMATCH",
            `archive ${asset} SHA-256 ${actualSha} != release-manifest.json ${mfSha}`,
          );
        }
      }

      targetResults[target] = {
        target,
        asset,
        present,
        sizeBytes,
        checksumsSha256: csSha,
        manifestSha256: mfSha,
        actualSha256: actualSha,
        url: manifestEntry?.url ?? null,
        checksumsUrl: manifestEntry?.checksumsUrl ?? null,
        ok: targetOk && actualSha !== null && csSha === actualSha && mfSha === actualSha,
      };
    }
  }

  let extractedBundle: ExtractedBundleVerification | null = null;
  if (options.extractedBundle !== undefined && version !== null) {
    const bundleTarget = options.extractedBundle.target ?? hostReleaseTarget();
    const expectedArchiveSha = targetResults[bundleTarget].actualSha256;
    extractedBundle = verifyExtractedBundle({
      dir: options.extractedBundle.dir,
      version,
      target: bundleTarget,
      expectedArchiveSha256: expectedArchiveSha,
      ...(options.extractedBundle.runVersionSmoke !== undefined
        ? { runVersionSmoke: options.extractedBundle.runVersionSmoke }
        : {}),
      ...(options.extractedBundle.requireBundleManifest !== undefined
        ? { requireBundleManifest: options.extractedBundle.requireBundleManifest }
        : {}),
    });
    for (const reason of extractedBundle.reasons) {
      if (!reasons.includes(reason)) reasons.push(reason);
    }
    for (const err of extractedBundle.errors) {
      errors.push(err);
    }
  }

  const receipt: GitHubReleaseDeliveryProofReceipt = {
    schemaVersion: GITHUB_RELEASE_DELIVERY_PROOF_SCHEMA_VERSION,
    kind: GITHUB_RELEASE_DELIVERY_PROOF_KIND,
    authority: GITHUB_RELEASE_DELIVERY_AUTHORITY,
    ok: reasons.length === 0,
    generatedAt: new Date().toISOString(),
    release: {
      repository,
      tag: options.tag,
      version,
      packageVersion,
      releaseBaseUrl,
    },
    assets: {
      expected: expectedAssets,
      observed: observedAssets,
      checksumsSha256,
      manifestSha256,
      targets: targetResults,
    },
    extractedBundle,
    reasons,
    errors,
  };

  if (options.receiptPath !== undefined) {
    const outPath = resolve(options.receiptPath);
    mkdirSync(dirname(outPath), { recursive: true });
    writeFileSync(outPath, `${JSON.stringify(receipt, null, 2)}\n`);
  }

  return receipt;
}

function parseCliArgs(argv: readonly string[]): ProveGitHubReleaseOptions {
  let tag: string | undefined;
  let assetsDir: string | undefined;
  let packageJsonPath: string | undefined;
  let repository: string | undefined;
  let releaseBaseUrl: string | undefined;
  let extractedDir: string | undefined;
  let extractedTarget: ReleaseTarget | undefined;
  let runVersionSmoke = false;
  let requireBundleManifest = false;
  let receiptPath: string | undefined;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = (): string => {
      const value = argv[i + 1];
      if (!value) throw new Error(`${arg} requires a value`);
      i += 1;
      return value;
    };
    if (arg === "--tag") tag = next();
    else if (arg === "--assets-dir") assetsDir = next();
    else if (arg === "--package-json") packageJsonPath = next();
    else if (arg === "--repository") repository = next();
    else if (arg === "--release-base-url") releaseBaseUrl = next().replace(/\/+$/, "");
    else if (arg === "--extracted-dir") extractedDir = next();
    else if (arg === "--extracted-target") {
      const value = next();
      if (value !== "linux-x64" && value !== "linux-arm64" && value !== "win32-x64") {
        throw new Error(`invalid --extracted-target: ${value}`);
      }
      extractedTarget = value;
    } else if (arg === "--smoke-version") runVersionSmoke = true;
    else if (arg === "--require-bundle-manifest") requireBundleManifest = true;
    else if (arg === "--receipt") receiptPath = next();
    else throw new Error(`unknown flag: ${arg}`);
  }

  if (!tag || !assetsDir) {
    throw new Error(
      "usage: bun scripts/prove-github-release-delivery.ts --tag v<version> --assets-dir <dir> [--package-json <path>] [--extracted-dir <dir>] [--smoke-version] [--receipt <path>]",
    );
  }

  return {
    tag,
    assetsDir,
    ...(packageJsonPath !== undefined ? { packageJsonPath } : {}),
    ...(repository !== undefined ? { repository } : {}),
    ...(releaseBaseUrl !== undefined ? { releaseBaseUrl } : {}),
    ...(extractedDir !== undefined
      ? {
          extractedBundle: {
            dir: extractedDir,
            ...(extractedTarget !== undefined ? { target: extractedTarget } : {}),
            runVersionSmoke,
            requireBundleManifest,
          },
        }
      : {}),
    ...(receiptPath !== undefined ? { receiptPath } : {}),
  };
}

if (import.meta.main) {
  const options = parseCliArgs(process.argv.slice(2));
  const receipt = proveGitHubReleaseDelivery(options);
  process.stdout.write(`${JSON.stringify(receipt, null, 2)}\n`);
  process.exit(receipt.ok ? 0 : 1);
}
