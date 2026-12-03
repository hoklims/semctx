import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { preparePinnedPythonAssets } from "./native-python-assets";
import { legacyTypeScriptNotices, rustObserverNotices, stagePinnedRustGrammar } from "./native-producer-notices";
import { z } from "../packages/core/node_modules/zod";

export const productReceiptName = "semctx-product-preview.json";
const productRust = "1.95.0";
const productTarget = "aarch64-apple-darwin";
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
].join(",");

const sha256 = z.string().regex(/^[a-f0-9]{64}$/u);
export const productReceiptSchema = z.object({
  head: z.string().regex(/^[a-f0-9]{40}$/u),
  cargoLockSha256: sha256,
  artifactSha256: sha256,
  target: z.literal(productTarget),
  rustVersion: z.string().regex(/^release: 1\.95\.0$/mu).regex(/^host: aarch64-apple-darwin$/mu),
  features: z.literal("native-only," + productPreviewFeatures),
});

export function requireProductPreviewHost(target: string | undefined): void {
  if (process.platform !== "darwin" || process.arch !== "arm64" || target !== productTarget || Bun.version !== "1.4.3") {
    throw new Error("product preview requires pinned Bun 1.4.3 on native macOS ARM64");
  }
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
  const source = productSource(root);
  const rustc = output(["rustup", "which", "--toolchain", productRust, "rustc"], root);
  const rustVersion = output([rustc, "-vV"], root);
  if (!/^host: aarch64-apple-darwin$/mu.test(rustVersion) || !/^release: 1\.95\.0$/mu.test(rustVersion)) {
    throw new Error("product preview requires native macOS ARM64 Rust 1.95.0");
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
    receipt: { ...source, target: productTarget, rustVersion, features },
    notice: notices.join("\n"),
    packageId: python.packageId,
    env: { ...toolchain,
      SEMCTX_LEGACY_TS_BUILD_INPUT: ts,
      SEMCTX_PINNED_LEZER_BUILD_INPUT: python.input,
      SEMCTX_PINNED_RUST_BUILD_INPUT: rust,
    },
  };
}
