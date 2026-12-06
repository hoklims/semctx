import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { preparePinnedPythonAssets } from "./native-python-assets";
import { legacyTypeScriptNotices, rustObserverNotices, stagePinnedRustGrammar } from "./native-producer-notices";
import { z } from "../packages/core/node_modules/zod";

export const productReceiptName = "semctx-product-preview.json";
const productRust = "1.95.0";
const productTargets = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-gnu",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "win32-x64": "x86_64-pc-windows-msvc",
} as const;

export function productPreviewPlatform() {
  if (process.arch === "arm64") {
    if (process.platform === "darwin") return "darwin-arm64";
    if (process.platform === "linux") return "linux-arm64";
  }
  if (process.arch === "x64") {
    if (process.platform === "darwin") return "darwin-x64";
    if (process.platform === "linux") return "linux-x64";
    if (process.platform === "win32") return "win32-x64";
  }
  throw new Error("product preview requires native macOS or Debian 12 on ARM64 or x64, or Windows x64");
}
export const authorizationPreviewFeatures = [
  "mcp-verify-authorization-proof",
  "unix-mcp-deletion-authorization-proof",
  "unix-mcp-step-authorization-proof",
] as const;
const unixProductFeatures = [
  "sql-v2-ordinary-record-preview",
  "typescript-python-ordinary-first-record-preview",
  "python-workspace-unflagged-preview",
  "sql-python-ordinary-record-preview",
  "rust-ordinary-record-preview",
  "handoff-explain-preview",
  "reconcile-diff-preview",
  "resume-v2-preview",
  "control-handoff-capture-cli-preview",
  "init-preset-dry-run-preview",
  "unix-mcp-change-open-proof",
  "unix-mcp-legacy-handoff-proof",
  "unix-mcp-change-update-proof",
  "unix-mcp-change-close-proof",
  "unix-mcp-control-handoff-capture-proof",
  ...authorizationPreviewFeatures,
  "unix-mcp-target-propose-proof",
].join(",");

const windowsProductFeatures = [
  "windows-support-preview",
  "sql-v2-windows-ordinary-first-record-preview",
  "windows-sql-verify-output-preview",
  "windows-python-workspace-unflagged-preview",
  "legacy-typescript-windows-ordinary-first-record-preview",
  "windows-rust-ordinary-status-preview",
  "windows-handoff-explain-preview",
  "windows-reconcile-diff-preview",
  "windows-resume-v2-read-proof",
  "windows-mcp-change-open-proof",
  "windows-mcp-legacy-handoff-proof",
  "windows-mcp-change-update-proof",
  "windows-mcp-change-close-proof",
  "windows-mcp-target-propose-proof",
  "windows-feedback-read-preview",
  "windows-feedback-update-preview",
  "windows-control-handoff-capture-proof",
  "windows-mcp-transition-authorization-proof",
  "windows-mcp-step-authorization-proof",
  "windows-mcp-deletion-authorization-proof",
  "mcp-verify-authorization-proof",
].join(",");

export function productPreviewFeatures(target: string) {
  return target === productTargets["win32-x64"] ? windowsProductFeatures : unixProductFeatures;
}

const sha256 = z.string().regex(/^[a-f0-9]{64}$/u);
const gitHead = z.string().regex(/^[a-f0-9]{40}$/u);
export const gnu217ProductPreviewFlag = "--gnu217-product-preview";

const productReceiptFields = z.object({
  head: gitHead,
  cargoLockSha256: sha256,
  artifactSha256: sha256,
  target: z.enum([
    productTargets["darwin-arm64"], productTargets["darwin-x64"],
    productTargets["linux-arm64"], productTargets["linux-x64"], productTargets["win32-x64"],
  ]),
  rustVersion: z.string().regex(/^release: 1\.95\.0$/mu),
  features: z.string(),
});

function matchingProduct({target, rustVersion, features}: z.infer<typeof productReceiptFields>): boolean {
  return rustVersion.split(/\r?\n/u).includes("host: " + target) && features === "native-only," + productPreviewFeatures(target);
}

export const productReceiptSchema = productReceiptFields.extend({ producerLibc: z.undefined() })
  .refine(matchingProduct, "product preview Rust host and features must match the receipt target");
const gnu217Targets = z.enum([productTargets["linux-arm64"], productTargets["linux-x64"]]);

export function gnu217ProductTarget() {
  return gnu217Targets.parse(productTargets[productPreviewPlatform()]);
}

export const gnu217ProductReceiptSchema = productReceiptFields.extend({
  target: gnu217Targets,
  producerLibc: z.literal("glibc 2.17"),
  bunLockSha256: sha256,
  tree: gitHead,
}).strict().refine(matchingProduct, "GNU 2.17 product receipt must match the pinned Linux target and features");

export function requireProductPreviewHost(target: string | undefined, producer?: typeof gnu217ProductPreviewFlag) {
  const platform = productPreviewPlatform();
  const nativeTarget = productTargets[platform];
  if (target !== nativeTarget || Bun.version !== "1.4.3") {
    throw new Error("product preview requires pinned Bun 1.4.3 for " + nativeTarget);
  }
  if (producer === gnu217ProductPreviewFlag) {
    if ((platform !== "linux-arm64" && platform !== "linux-x64") || output(["getconf", "GNU_LIBC_VERSION"], "/") !== "glibc 2.17") {
      throw new Error("GNU 2.17 product preview requires its native Linux producer");
    }
    return nativeTarget;
  }
  if (platform === "linux-arm64" || platform === "linux-x64") {
    const os = readFileSync("/etc/os-release", "utf8");
    if (!/^ID=debian$/mu.test(os) || !/^VERSION_ID="12"$/mu.test(os)) {
      throw new Error("product preview requires Debian 12 on Linux");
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

export function gnu217ProductSource(root: string, expectedHead = process.env.SEMCTX_GNU217_PRODUCT_HEAD) {
  const source = productSource(root);
  if (source.head !== gitHead.parse(expectedHead)
    || output(["git", "rev-parse", "--show-toplevel"], root) !== root) {
    throw new Error("GNU 2.17 product preview requires the expected source checkout");
  }
  return {
    ...source,
    tree: gitHead.parse(output(["git", "rev-parse", "HEAD^{tree}"], root)),
    bunLockSha256: new Bun.CryptoHasher("sha256").update(readFileSync(join(root, "bun.lock"))).digest("hex"),
    producerLibc: "glibc 2.17" as const,
  };
}

export function requireGnu217Artifact(binary: string, root: string): void {
  const target = gnu217ProductTarget();
  const [machine, interpreter] = target === productTargets["linux-arm64"]
    ? ["AArch64", "/lib/ld-linux-aarch64.so.1"]
    : ["Advanced Micro Devices X86-64", "/lib64/ld-linux-x86-64.so.2"];
  const header = output(["readelf", "-W", "-h", binary], root);
  const loaderRequest = `[Requesting program interpreter: ${interpreter}]`;
  if (!header.split("\n").some((line) => /^\s*Machine:/u.test(line) && line.split(":")[1]?.trim() === machine)
    || !output(["readelf", "-W", "-l", binary], root).includes(loaderRequest)) {
    throw new Error("GNU 2.17 product preview requires the expected loader for " + target);
  }
  const versions = [...output(["readelf", "-W", "-V", binary], root).matchAll(/Name: (GLIBC_\S+)/gu)];
  if (versions.length === 0 || versions.some(([,version]) => !/^GLIBC_2\.(?:[0-9]|1[0-6])(?:\.[0-9]+)?$|^GLIBC_2\.17(?:\.0)?$/u.test(version ?? ""))) {
    throw new Error("GNU 2.17 product preview requires a compatible GLIBC symbol ceiling");
  }
  const loader = Bun.spawnSync(["ldd", "-r", binary], { cwd: root, env: { ...process.env, LC_ALL: "C" } });
  if (loader.exitCode !== 0 || /not found|undefined symbol/u.test(loader.stdout.toString() + loader.stderr.toString())) {
    throw new Error("GNU 2.17 product preview did not resolve on the producer loader");
  }
}

export function prepareProductPreview(root: string, staging: string, features: string, target: string | undefined, producer?: typeof gnu217ProductPreviewFlag) {
  const nativeTarget = requireProductPreviewHost(target, producer);
  const source = producer ? gnu217ProductSource(root) : productSource(root);
  const rustc = producer ? Bun.which("rustc") : output(["rustup", "which", "--toolchain", productRust, "rustc"], root);
  if (!rustc) throw new Error("product preview requires the selected rustc");
  if (producer && !output(["cargo", "-V"], root).startsWith("cargo 1.95.0 ")) {
    throw new Error("GNU 2.17 product preview requires pinned Cargo 1.95.0");
  }
  const rustVersion = output([rustc, "-vV"], root);
  if (!rustVersion.split(/\r?\n/u).includes("host: " + nativeTarget) || !/^release: 1\.95\.0$/mu.test(rustVersion)) {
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
