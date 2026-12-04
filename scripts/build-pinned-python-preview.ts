import { copyFileSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { cargoExecutable, preparePinnedPythonAssets, runPinnedPythonBuild } from "./native-python-assets";

const args = parseArgs({ options: {
  "reference": { type: "string" },
  "output": { type: "string" },
  "target": { type: "string" },
}, strict: true }).values;
if (!args.reference || !args.output) throw new Error("expected --reference <locked checkout> --output <new directory>");
const reference = realpathSync(args.reference);
const root = resolve(import.meta.dir, "..");
const output = resolve(args.output);
const staging = mkdtempSync(join(dirname(output), ".semctx-python-build-"));
const manifest = join(root, "rust/python-extract/Cargo.toml");

try {
  const python = preparePinnedPythonAssets(reference, staging, manifest, "pinned-lezer", args.target);
  const targetDir = join(staging, "target");
  const buildOutput = runPinnedPythonBuild(["cargo", "build", "--release", "--locked", "--manifest-path", manifest, "--target-dir", targetDir,
    "--features", "pinned-lezer", "--example", "python-sidecar", "--message-format=json-render-diagnostics", ...(args.target ? ["--target", args.target] : [])],
  root, { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: python.input });
  const binary = cargoExecutable(buildOutput, python.packageId, "python-sidecar", "example");
  const executable = basename(binary);
  if (executable !== "python-sidecar" && executable !== "python-sidecar.exe") {
    throw new Error("unexpected Python sidecar executable filename from Cargo");
  }
  mkdirSync(output);
  try {
    copyFileSync(binary, join(output, executable));
    copyFileSync(join(root, "LICENSE"), join(output, "LICENSE"));
    writeFileSync(join(output, "NOTICE"), python.notice);
    writeFileSync(join(output, "package.json"), JSON.stringify({
      name: "semctx-private-python-producer", version: "0.0.0", private: true, license: "Apache-2.0",
      files: [executable, "LICENSE", "NOTICE"], bin: {"semctx-python-sidecar": executable},
    }, null, 2) + "\n");
  } catch (error) {
    rmSync(output, { recursive: true, force: true });
    throw error;
  }
} finally {
  rmSync(staging, { recursive: true, force: true });
}
