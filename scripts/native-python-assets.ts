import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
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

export function runPinnedPythonBuild(command: string[], cwd: string, env = process.env): string {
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

export function preparePinnedPythonAssets(reference: string, staging: string, manifest: string,
  features: string, target?: string, options: { offline?: boolean; env?: NodeJS.ProcessEnv } = {}) {
  if (Bun.version !== "1.4.3") throw new Error("expected pinned Bun 1.4.3 to generate Python build inputs");
  const root = resolve(import.meta.dir, "..");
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
  runPinnedPythonBuild([process.execPath, "build", wrapper, "--target", "browser", "--format", "esm", "--external", "@lezer/*", "--minify-whitespace",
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

  const metadata = cargoMetadata.parse(JSON.parse(runPinnedPythonBuild(["cargo", "metadata", "--locked", "--format-version=1", "--manifest-path", manifest,
    "--features", features, ...(options.offline ? ["--offline"] : []), ...(target ? ["--filter-platform", target] : [])], root, options.env)));
  for (const [name, license, licenseDigest] of engineNotices) {
    const pkg = metadata.packages.find((p) => p.name === name && p.version === "0.11.0");
    if (pkg === undefined || pkg.license !== "MIT") throw new Error("missing pinned engine license");
    notices.push(pinnedNotice(join(dirname(pkg.manifest_path), license), name + " " + pkg.version, licenseDigest));
  }

  return { input: assets, notice: notices.join("\n"), packageId: metadata.resolve.root, packages: metadata.packages };
}

export function cargoExecutable(output: string, packageId: string, name: string, kind: string): string {
  const artifacts = output.trim().split("\n").flatMap((line): string[] => {
    const parsed = cargoArtifact.safeParse(JSON.parse(line));
    if (!parsed.success) return [];
    const artifact = parsed.data;
    return artifact.package_id === packageId && artifact.target.name === name && artifact.target.kind.includes(kind)
      ? [artifact.executable] : [];
  });
  const [binary] = artifacts;
  if (artifacts.length !== 1 || binary === undefined || !isAbsolute(binary)) {
    throw new Error("expected exactly one native executable from Cargo: " + name);
  }
  return binary;
}
