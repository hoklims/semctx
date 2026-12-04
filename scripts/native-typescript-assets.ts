import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import provenance from "../tools/rust-ts-r0/provenance.json";

const source = resolve(import.meta.dir, "..");
const probeManifest = "tools/rust-ts-r0/Cargo.toml";
const compilerSource = /^git\+https:\/\/github\.com\/hoklims\/ts-rust\.git\?rev=([0-9a-f]{40})#\1$/;
const cargoMetadata = z.object({
  packages: z.array(z.object({
    name: z.string(),
    source: z.string().nullable(),
    manifest_path: z.string(),
  })),
});

const cargoArtifact = z.object({
  reason: z.literal("compiler-artifact"),
  target: z.object({ name: z.string() }),
  executable: z.string(),
});

export const TYPESCRIPT_PREVIEW_BIN = "semctx-typescript-index";

function pinnedFile(path: string, digest: string, label: string): Buffer {
  let bytes: Buffer;
  try {
    const metadata = lstatSync(path);
    if (!metadata.isFile() || metadata.size > 4 * 1024 * 1024) throw new Error("expected bounded regular file");
    bytes = readFileSync(path);
  } catch (error) {
    throw new Error(`unable to read the TypeScript ${label}`, { cause: error });
  }
  if (createHash("sha256").update(bytes).digest("hex") !== digest) {
    throw new Error(`TypeScript ${label} digest mismatch`);
  }
  return bytes;
}

export function lockedCompilerCheckout(metadata: string): { checkout: string; revision: string } {
  const dependencies = cargoMetadata.parse(JSON.parse(metadata)).packages;
  const compiler = dependencies.filter((dependency) => dependency.name === "ts_goport");
  const [locked] = compiler;
  const revision = locked?.source && compilerSource.exec(locked.source)?.[1];
  if (compiler.length !== 1 || !locked || !revision || !isAbsolute(locked.manifest_path)) {
    throw new Error("expected one locked ts-rust compiler checkout");
  }
  const crate = dirname(locked.manifest_path);
  if (basename(locked.manifest_path) !== "Cargo.toml" || basename(crate) !== "ts_goport" || basename(dirname(crate)) !== "crates") {
    throw new Error("expected a ts_goport manifest inside the compiler checkout");
  }
  return { checkout: resolve(crate, "..", ".."), revision };
}

function compilerNotices(rustTarget: string): Map<string, Uint8Array> {
  const metadata = Bun.spawnSync([
    "cargo", "metadata", "--offline", "--locked", "--format-version", "1",
    "--manifest-path", probeManifest, "--filter-platform", rustTarget,
  ], { cwd: source, stdout: "pipe", stderr: "inherit" });
  if (metadata.exitCode !== 0) throw new Error("unable to read locked TypeScript compiler metadata");
  const { checkout, revision } = lockedCompilerCheckout(metadata.stdout.toString());
  const files = [
    "LICENSE",
    "NOTICE.md",
    "UPSTREAM.md",
    "licenses/Go-LICENSE.txt",
    "licenses/TypeScript-LICENSE.txt",
    "licenses/TypeScript-NOTICE.txt",
    "licenses/Unicode-LICENSE.txt",
    "licenses/vscode-languageserver-node-LICENSE.txt",
  ];
  const gitEnvironment = Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/i.test(name)));
  return new Map(files.map((file) => {
    const blob = Bun.spawnSync(["git", "--no-replace-objects", "-C", checkout, "show", `${revision}:${file}`], {
      cwd: source, env: gitEnvironment, stdout: "pipe", stderr: "inherit",
    });
    if (blob.exitCode !== 0 || blob.stdout.length === 0) throw new Error(`missing locked TypeScript compiler notice: ${file}`);
    return [`ts-rust-notices/${file}`, blob.stdout];
  }));
}

export function prepareNativeTypeScriptAssets(sdk: string, rustTarget: string, staging: string): string[] {
  const input = pinnedFile(sdk, provenance.sdk.descriptor_sha256, "SDK descriptor");
  if (process.env["GOPORT_BUILD_VERSION"] !== undefined) throw new Error("TypeScript compiler build version override is unsupported");
  const notices = compilerNotices(rustTarget);
  notices.set("typescript-sdk/sdk-input.json", input);
  for (const notice of provenance.sdk.notices) {
    const bytes = pinnedFile(join(source, "tools/rust-ts-r0", notice.path), notice.stored_sha256, "SDK notice");
    notices.set(`typescript-sdk/${basename(notice.path)}`, bytes);
  }

  const suffix = process.platform === "win32" ? ".exe" : "";
  const binaries: string[] = [];
  for (const [manifest, binary] of [
    [probeManifest, "semctx-r0-probe"],
    ["rust/typescript-index/Cargo.toml", TYPESCRIPT_PREVIEW_BIN],
  ] as const) {
    const compiler = manifest === probeManifest;
    const targetDirectory = compiler
      ? resolve(source, process.env["CARGO_TARGET_DIR"] ?? "tools/rust-ts-r0/target")
      : join(staging, "target");
    const buildTarget = compiler ? [] : ["--target", rustTarget];
    const built = Bun.spawnSync([
      "cargo", "build", "--release", "--offline", "--locked", "--manifest-path", manifest,
      "--target-dir", targetDirectory, ...buildTarget, "--bin", binary, "--message-format=json-render-diagnostics",
    ], { cwd: source, stdout: "pipe", stderr: "inherit" });
    if (built.exitCode !== 0) throw new Error(`unable to build TypeScript preview binary: ${binary}`);
    const file = binary + suffix;
    const expected = join(compiler ? targetDirectory : join(targetDirectory, rustTarget), "release", file);
    const artifacts = built.stdout.toString().trim().split("\n").flatMap((line) => {
      const artifact = cargoArtifact.safeParse(JSON.parse(line));
      return artifact.success && artifact.data.target.name === binary ? [artifact.data.executable] : [];
    });
    if (artifacts.length !== 1 || resolve(artifacts[0] ?? "") !== expected) {
      throw new Error(`expected the native TypeScript preview binary from Cargo: ${binary}`);
    }
    copyFileSync(expected, join(staging, file));
    binaries.push(file);
  }
  for (const [file, bytes] of notices) {
    const output = join(staging, file);
    mkdirSync(dirname(output), { recursive: true });
    writeFileSync(output, bytes);
  }
  return [...binaries, ...notices.keys()];
}
