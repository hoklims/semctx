import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { preparePinnedPythonAssets } from "./native-python-assets";
import { legacyTypeScriptNotices, rustObserverNotices, stagePinnedRustGrammar } from "./native-producer-notices";
import { z } from "../packages/core/node_modules/zod";

export const productReceiptName = "semctx-product-preview.json";
const productRust = "1.95.0";
const productTargets = {
  "darwin-arm64": "aarch64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-gnu",
} as const;

export function productPreviewPlatform() {
  if (process.arch === "arm64") {
    if (process.platform === "darwin") return "darwin-arm64";
    if (process.platform === "linux") return "linux-arm64";
  }
  throw new Error("product preview requires native macOS ARM64 or Debian 12 ARM64");
}
export const authorizationPreviewFeatures = [
  "mcp-verify-authorization-proof",
  "unix-mcp-deletion-authorization-proof",
  "unix-mcp-step-authorization-proof",
] as const;
export const productPreviewFeatures = [
  "typescript-python-ordinary-first-record-preview",
  "python-workspace-unflagged-preview",
  "sql-python-ordinary-record-preview",
  "rust-ordinary-record-preview",
  "handoff-explain-preview",
  "reconcile-diff-preview",
  "resume-v2-preview",
  "unix-mcp-change-open-proof",
  ...authorizationPreviewFeatures,
  "unix-mcp-target-propose-proof",
].join(",");

const sha256 = z.string().regex(/^[a-f0-9]{64}$/u);
export const productReceiptSchema = z.object({
  head: z.string().regex(/^[a-f0-9]{40}$/u),
  cargoLockSha256: sha256,
  artifactSha256: sha256,
  target: z.enum([productTargets["darwin-arm64"], productTargets["linux-arm64"]]),
  rustVersion: z.string().regex(/^release: 1\.95\.0$/mu),
  features: z.literal("native-only," + productPreviewFeatures),
}).refine(({ target, rustVersion }) => rustVersion.split("\n").includes("host: " + target),
  "product preview Rust host must match the receipt target");

export function requireProductPreviewHost(target: string | undefined) {
  const platform = productPreviewPlatform();
  const nativeTarget = productTargets[platform];
  if (target !== nativeTarget || Bun.version !== "1.4.3") {
    throw new Error("product preview requires pinned Bun 1.4.3 for " + nativeTarget);
  }
  if (platform === "linux-arm64") {
    const os = readFileSync("/etc/os-release", "utf8");
    if (!/^ID=debian$/mu.test(os) || !/^VERSION_ID="12"$/mu.test(os)) {
      throw new Error("product preview requires Debian 12 on Linux ARM64");
    }
  }
  return nativeTarget;
}

export async function fileDigest(path: string, algorithm: "sha256" | "sha512", encoding: "hex" | "base64"): Promise<string> {
  const hash = new Bun.CryptoHasher(algorithm);
  for await (const chunk of Bun.file(path).stream()) hash.update(chunk);
  return hash.digest(encoding);
}

function output(command: string[], cwd: string): string {
  const result = Bun.spawnSync(command, { cwd });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString() || "product preview command failed");
  return result.stdout.toString().trimEnd();
}

export function productSource(root: string) {
  if (output(["git", "status", "--porcelain=v1", "--untracked-files=normal"], root) !== "") {
    throw new Error("product preview requires a clean committed source checkout");
  }
  const head = output(["git", "rev-parse", "--verify", "HEAD"], root);
  const cargoLockSha256 = new Bun.CryptoHasher("sha256").update(readFileSync(join(root, "rust/app/Cargo.lock"))).digest("hex");
  return { head, cargoLockSha256 };
}

export function prepareProductPreview(root: string, staging: string, features: string, target: string | undefined) {
  const nativeTarget = requireProductPreviewHost(target);
  const source = productSource(root);
  const rustc = output(["rustup", "which", "--toolchain", productRust, "rustc"], root);
  const rustVersion = output([rustc, "-vV"], root);
  if (!rustVersion.split("\n").includes("host: " + nativeTarget) || !/^release: 1\.95\.0$/mu.test(rustVersion)) {
    throw new Error("product preview requires Rust 1.95.0 with native host " + nativeTarget);
  }
  const toolchain = { ...process.env, RUSTUP_TOOLCHAIN: productRust, RUSTC: rustc };
  const vendor = join(root, "packages/rust-analyzer/vendor");
  const rust = join(staging, "rust-inputs");
  mkdirSync(rust);
  stagePinnedRustGrammar(root, vendor, rust);
  const ts = join(staging, "typescript-inputs");
  const prepared = Bun.spawnSync([process.execPath, join(root, "scripts/build-legacy-typescript-preview.ts"),
    root, ts, "--prepare-inputs"], { cwd: root, stdout: "inherit", stderr: "inherit" });
  if (prepared.exitCode !== 0) throw new Error("pinned legacy TypeScript inputs failed");
  const python = preparePinnedPythonAssets(root, staging, "rust/app/Cargo.toml", features, target, { offline: true, env: toolchain });
  const notices = [
    python.notice,
    ...legacyTypeScriptNotices(root, root, python.packages),
    ...rustObserverNotices(root, vendor, python.packages),
  ];
  return {
    receipt: { ...source, target: nativeTarget, rustVersion, features },
    notice: notices.join("\n"),
    packageId: python.packageId,
    env: { ...toolchain,
      SEMCTX_LEGACY_TS_BUILD_INPUT: ts,
      SEMCTX_PINNED_LEZER_BUILD_INPUT: python.input,
      SEMCTX_PINNED_RUST_BUILD_INPUT: rust,
    },
  };
}
