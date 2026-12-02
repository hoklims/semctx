import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { cargoExecutable } from "./native-python-assets";

const cargoMetadata = z.object({
  resolve: z.object({ root: z.string() }),
  packages: z.array(z.object({ name: z.string(), version: z.string(), manifest_path: z.string() })),
});

const [checkout, destination, mode, ...extra] = process.argv.slice(2);
if (!checkout || !destination || extra.length ||
    (mode !== undefined && mode !== "--first-index" && mode !== "--app-first-index" && mode !== "--windows-read-only" && mode !== "--windows-first-index")) {
  throw new Error("expected <locked checkout> <new output directory> [--first-index | --app-first-index | --windows-read-only | --windows-first-index]");
}
const windowsReadOnly = mode === "--windows-read-only";
const windowsFirstIndex = mode === "--windows-first-index";
const windowsBuild = windowsReadOnly || windowsFirstIndex;
const windowsX64 = process.platform === "win32" && process.arch === "x64";
if ((windowsBuild && !windowsX64) || (process.platform === "win32" && !windowsBuild)) {
  throw new Error("Windows x64 requires --windows-read-only or --windows-first-index");
}
const app = mode === "--app-first-index";
const features = windowsReadOnly ? "sealed-recorded-reader" : app ? "native-only,rust-index-preview" : (mode === "--first-index" || windowsFirstIndex) ? "sealed-first-index" : "sealed-reader";
const target = windowsBuild ? "x86_64-pc-windows-msvc" : new Map([
  ["darwin-arm64", "aarch64-apple-darwin"],
  ["linux-arm64", "aarch64-unknown-linux-gnu"],
  ["linux-x64", "x86_64-unknown-linux-gnu"],
]).get(process.platform + "-" + process.arch);
if (Bun.version !== "1.4.3" || target === undefined) {
  throw new Error("expected Bun 1.4.3 on a supported native host");
}

const root = resolve(import.meta.dir, "..");
const reference = realpathSync(checkout);
const output = resolve(destination);
const crate = join(root, "rust/rust-extract/sealed-reader");
const manifest = app ? join(root, "rust/app/Cargo.toml") : join(crate, "Cargo.toml");
const binary = app ? "semctx" : "semctx-rust-markdown-observe";
const executableName = windowsBuild ? binary + ".exe" : binary;
const vendor = join(reference, "packages/rust-analyzer/vendor");

function checked(path: string, digest: string): Buffer {
  const stat = lstatSync(path);
  if (!stat.isFile() || stat.size > 2 * 1024 * 1024) throw new Error("invalid pinned input: " + path);
  const bytes = readFileSync(path);
  if (createHash("sha256").update(bytes).digest("hex") !== digest) {
    throw new Error("pinned input digest mismatch: " + path);
  }
  return bytes;
}

function pins(path: string): Array<[string, string]> {
  return readFileSync(path, "utf8").trimEnd().split(/\r?\n/u).map(line => {
    const match = /^([a-f0-9]{64}) ([A-Za-z0-9@._/-]+)$/.exec(line);
    if (!match?.[1] || !match[2]) throw new Error("invalid pin: " + path);
    return [match[1], match[2]];
  });
}

const staging = mkdtempSync(join(dirname(output), ".semctx-rust-observe-"));
try {
  function cargo(args: string[]): string {
    const result = Bun.spawnSync(["cargo", ...args], {
      cwd: root,
      env: { ...process.env, SEMCTX_PINNED_RUST_BUILD_INPUT: staging },
    });
    if (result.exitCode !== 0) throw new Error(result.stderr.toString() || "Cargo failed");
    return result.stdout.toString();
  }

  if (windowsBuild) {
    if (!/^host: x86_64-pc-windows-msvc$/mu.test(Bun.spawnSync(["rustc", "-vV"]).stdout.toString())) {
      throw new Error("Windows observer requires the native x64 MSVC Rust toolchain");
    }
    const cmake = Bun.spawnSync(["cmake", "--version"]);
    if (cmake.exitCode !== 0) throw new Error("Windows observer requires CMake for the pinned Wasmtime headers");
  }

  const grammar = pins(join(root, "rust/rust-extract/producer-inputs"));
  if (grammar.length !== 1 || grammar[0]?.[1] !== "tree-sitter-rust.wasm") {
    throw new Error("invalid Rust producer input coordinate");
  }
  const [digest, name] = grammar[0];
  writeFileSync(join(staging, name), checked(join(vendor, name), digest), { flag: "wx" });

  const metadata = cargoMetadata.parse(JSON.parse(cargo(["metadata", "--offline", "--locked", "--format-version=1",
    "--manifest-path", manifest, "--features", features, "--filter-platform", target])));
  const notices = [readFileSync(join(root, "NOTICE"), "utf8")];
  for (const [digest, relation] of pins(join(crate, "notice-inputs"))) {
    if (relation === "rust-grammar/LICENSE") {
      notices.push(relation + "\n" + checked(join(vendor, "LICENSE"), digest).toString("utf8"));
      continue;
    }
    const match = /^(tree-sitter|wasmtime)@([0-9.]+)\/LICENSE$/.exec(relation);
    const library = match && metadata.packages.find(pkg =>
      pkg.name === match[1] && pkg.version === match[2]);
    if (!library) throw new Error("missing pinned engine notice");
    notices.push(relation + "\n" + checked(join(dirname(library.manifest_path), "LICENSE"), digest).toString("utf8"));
  }

  const artifacts = cargo(["build", "--release", "--offline", "--locked", "--manifest-path", manifest,
    "--features", features, "--target", target, "--target-dir", join(staging, "target"), "--bin", binary, "--message-format=json"]);
  const executable = join(staging, "target", target, "release", executableName);
  const emitted = cargoExecutable(artifacts, metadata.resolve.root, binary, "bin");
  const physicalPath = windowsBuild ? realpathSync.native : realpathSync;
  if (physicalPath(emitted) !== physicalPath(executable)) {
    throw new Error("Cargo did not emit the expected private observer");
  }

  mkdirSync(output);
  try {
    copyFileSync(executable, join(output, executableName));
    copyFileSync(join(root, "LICENSE"), join(output, "LICENSE"));
    writeFileSync(join(output, "NOTICE"), notices.join("\n"), { flag: "wx" });
    writeFileSync(join(output, "package.json"), JSON.stringify({
      name: app ? "semctx-private-rust-index-app" : "semctx-private-rust-markdown-observer",
      version: "0.0.0", private: true, license: "Apache-2.0",
      os: [process.platform], cpu: [process.arch], ...(process.platform === "linux" ? { libc: ["glibc"] } : {}),
      files: [executableName, "LICENSE", "NOTICE"], bin: { [binary]: executableName },
    }, null, 2) + "\n", { flag: "wx" });
  } catch (error) {
    rmSync(output, { recursive: true, force: true });
    throw error;
  }
} finally {
  rmSync(staging, { recursive: true, force: true });
}
