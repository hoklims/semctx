import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { z } from "../packages/core/node_modules/zod";

const producerManifest = z.object({ name: z.string(), version: z.string() });
const cargoMetadata = z.object({
  resolve: z.object({ root: z.string() }),
  packages: z.array(producerManifest.extend({ license: z.string().nullable(), manifest_path: z.string() })),
});
const sharedLezerLicense = "568902fb66eaf1f11750e966b33fd7b5d7c618e65af09f35ef843635bcf5f1ba";
const lezerPackages = [
  ["python", "1.1.19", "54bd812a6d334e0c438b78a43cea74b67e882739fd3450115ddc7c52be5706c1"],
  ["common", "1.5.2", sharedLezerLicense],
  ["highlight", "1.2.3", sharedLezerLicense],
  ["lr", "1.4.10", sharedLezerLicense],
] as const;
const engineNotices = [
  ["rquickjs", "LICENSE", "0517c7f76916dcc6557b3c0e1c077f14dd05bfe8e0d7d2a2fa298fe0d49a790a"],
  ["rquickjs-sys", "quickjs/LICENSE", "98de27cc1e8c21a61cb242021aeb5b3711d694fab59fd75ad5b84c36b2c86b7e"],
] as const;
const cargoArtifact = z.object({
  reason: z.literal("compiler-artifact"),
  package_id: z.string(),
  target: z.object({ name: z.string(), kind: z.array(z.string()) }),
  executable: z.string(),
});

const args = parseArgs({ options: {
  "reference": { type: "string" },
  "output": { type: "string" },
  "target": { type: "string" },
}, strict: true }).values;
if (!args.reference || !args.output) throw new Error("expected --reference <locked checkout> --output <new directory>");
if (Bun.version !== "1.4.3") throw new Error("expected pinned Bun 1.4.3 to generate Python build inputs");
const reference = realpathSync(args.reference);
const root = resolve(import.meta.dir, "..");
const output = resolve(args.output);
const staging = mkdtempSync(join(dirname(output), ".semctx-python-build-"));
const manifest = join(root, "rust/python-extract/Cargo.toml");

function run(command: string[], cwd: string, env = process.env): string {
  const result = Bun.spawnSync(command, { cwd, env });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString() || "build command failed");
  return result.stdout.toString();
}
function pinnedNotice(path: string, label: string, expected: string): string {
  const bytes = readFileSync(path);
  if (createHash("sha256").update(bytes).digest("hex") !== expected) {
    throw new Error("pinned producer license digest mismatch: " + label);
  }
  return label + "\n" + bytes.toString("utf8");
}

try {
  const assets = join(staging, "inputs");
  mkdirSync(assets);
  const notices = [readFileSync(join(root, "NOTICE"), "utf8")];
  const analyzer = join(reference, "packages/python-analyzer/src/index.ts");
  const wrapper = join(staging, "wrapper.ts");
  writeFileSync(wrapper, `import { extractPython } from ${JSON.stringify(analyzer)};
globalThis.extractPinnedPython = (raw: string) => {
  try {
    const input = JSON.parse(raw);
    if (!Array.isArray(input) || !input.every((entry) => entry && typeof entry.relPath === "string" && typeof entry.source === "string")) {
      return JSON.stringify({ error: "Expected Python sources" });
    }
    return JSON.stringify({ result: extractPython(input) });
  } catch (error) {
    return JSON.stringify({ error: error instanceof Error ? error.message : String(error) });
  }
};
`);
  run([process.execPath, "build", wrapper, "--target", "browser", "--format", "esm", "--external", "@lezer/*", "--minify-whitespace",
    "--outfile", join(assets, "analyzer-esm.js")], reference);
  const python = realpathSync(Bun.resolveSync("@lezer/python", dirname(analyzer)));
  for (const [name, version, licenseDigest] of lezerPackages) {
    const entry = name === "python" ? python : realpathSync(Bun.resolveSync("@lezer/" + name, dirname(python)));
    const packageRoot = dirname(dirname(entry));
    const actual = producerManifest.parse(JSON.parse(readFileSync(join(packageRoot, "package.json"), "utf8")));
    if (actual.name !== "@lezer/" + name || actual.version !== version) throw new Error("unexpected locked Lezer module " + name);
    copyFileSync(join(packageRoot, "dist/index.js"), join(assets, name + ".js"));
    notices.push(pinnedNotice(join(packageRoot, "LICENSE"), actual.name + " " + actual.version, licenseDigest));
  }

  const metadata = cargoMetadata.parse(JSON.parse(run(["cargo", "metadata", "--locked", "--format-version=1", "--manifest-path", manifest,
    "--features", "pinned-lezer", ...(args.target ? ["--filter-platform", args.target] : [])], root)));
  for (const [name, license, licenseDigest] of engineNotices) {
    const pkg = metadata.packages.find((p) => p.name === name && p.version === "0.11.0");
    if (pkg === undefined || pkg.license !== "MIT") throw new Error("missing pinned engine license");
    notices.push(pinnedNotice(join(dirname(pkg.manifest_path), license), name + " " + pkg.version, licenseDigest));
  }

  const targetDir = join(staging, "target");
  const buildOutput = run(["cargo", "build", "--release", "--locked", "--manifest-path", manifest, "--target-dir", targetDir,
    "--features", "pinned-lezer", "--example", "python-sidecar", "--message-format=json-render-diagnostics", ...(args.target ? ["--target", args.target] : [])],
  root, { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: assets });
  const artifacts = buildOutput.trim().split("\n").flatMap((line): string[] => {
    const parsed = cargoArtifact.safeParse(JSON.parse(line));
    if (!parsed.success) return [];
    const artifact = parsed.data;
    return artifact.package_id === metadata.resolve.root &&
      artifact.target.name === "python-sidecar" && artifact.target.kind.includes("example")
      ? [artifact.executable] : [];
  });
  const [binary] = artifacts;
  if (artifacts.length !== 1 || binary === undefined || !isAbsolute(binary)) {
    throw new Error("expected exactly one Python sidecar executable from Cargo");
  }
  const executable = basename(binary);
  if (executable !== "python-sidecar" && executable !== "python-sidecar.exe") {
    throw new Error("unexpected Python sidecar executable filename from Cargo");
  }
  mkdirSync(output);
  try {
    copyFileSync(binary, join(output, executable));
    copyFileSync(join(root, "LICENSE"), join(output, "LICENSE"));
    writeFileSync(join(output, "NOTICE"), notices.join("\n"));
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
