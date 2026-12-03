import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";

const unixTarget = new Map([
  ["darwin-arm64", "aarch64-apple-darwin"],
  ["linux-x64", "x86_64-unknown-linux-gnu"],
]).get(process.platform + "-" + process.arch);
const root = resolve(import.meta.dir, "..");
const crate = join(root, "rust/legacy-typescript-preview");
const cargoMetadata = z.object({
  resolve: z.object({ root: z.string() }),
  packages: z.array(z.object({ name: z.string(), version: z.string(), manifest_path: z.string() })),
});
const cargoArtifact = z.object({
  reason: z.literal("compiler-artifact"), package_id: z.string(),
  target: z.object({ name: z.string(), kind: z.array(z.string()) }), executable: z.string(),
});
const engineNotices = [
  ["rquickjs", "LICENSE", "0517c7f76916dcc6557b3c0e1c077f14dd05bfe8e0d7d2a2fa298fe0d49a790a"],
  ["rquickjs-sys", "quickjs/LICENSE", "98de27cc1e8c21a61cb242021aeb5b3711d694fab59fd75ad5b84c36b2c86b7e"],
] as const;

function run(command: string[], cwd: string, env = process.env): string {
  const result = Bun.spawnSync(command, { cwd, env });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString() || "build command failed");
  return result.stdout.toString();
}

function pins(name: string): [string, string][] {
  return readFileSync(join(crate, name), "utf8").trimEnd().split("\n").map(line => {
    const split = /^([a-f0-9]{64}) ([A-Za-z0-9_.+@/-]+)$/.exec(line);
    if (!split?.[1] || !split[2]) throw new Error("invalid build input coordinate");
    return [split[1], split[2]];
  });
}

function pinned(path: string, digest: string): Buffer {
  const meta = lstatSync(path);
  if (!meta.isFile() || meta.size > 12 * 1024 * 1024) throw new Error("invalid build input: " + path);
  const bytes = readFileSync(path);
  if (createHash("sha256").update(bytes).digest("hex") !== digest) throw new Error("pinned build input digest mismatch: " + path);
  return bytes;
}

const sources = [
  ["loadConfig", "packages/repository-store/src/workspace.ts"],
  ["discoverRepository", "packages/ts-analyzer/src/index.ts"],
  ["analyzePlaneARuntime", "packages/app-services/src/plane-a-runtime.ts"],
  ["CONTROL_FRESHNESS_TOOL_VERSION, fingerprintAnalysisInputs, fingerprintRepositoryFacts", "packages/app-services/src/freshness.ts"],
  ["createPlaneAIndexSnapshot, evaluateCapturedPlaneA", "packages/app-services/src/index-health.ts"],
  ["createUnresolvedReferenceIndex", "packages/app-services/src/unresolved-references.ts"],
  ["buildClaims, GraphIndex", "packages/context-engine/src/index.ts"],
  ["verifyRetainedDirectTypeClaims, verifyRetainedDirectTypeAndRootAdrClaims", "scripts/legacy-typescript-direct-claims.ts"],
] as const;
const entry = `const input = globalThis.fixtureInput;
const config = loadConfig(input.root);
const discovery = discoverRepository(config);
const indexed = analyzePlaneARuntime(config, discovery);
if (globalThis.capturedEvaluation) {
  globalThis.analysis = JSON.stringify(evaluateCapturedPlaneA(
    indexed.sidecar, indexed.workspaceProjection, config.version, indexed.sidecar.producerConfigurationDigest,
  ));
} else {
const claims = buildClaims(new GraphIndex(indexed.analysis.graph));
const typeClaims = globalThis.publicationRows && process.platform !== "win32"
  ? verifyRetainedDirectTypeClaims(input.files, discovery.files, indexed.analysis.graph, indexed.analysis.evidence, claims)
  : undefined;
const claimVerdict = globalThis.publicationRootAdr && typeClaims === "refused"
  ? verifyRetainedDirectTypeAndRootAdrClaims(input.files, input.fixtureReads, discovery.files, indexed.analysis.graph, indexed.analysis.evidence, claims)
  : typeClaims;
const repositoryGraphHash = fingerprintRepositoryFacts({...indexed.analysis, claims});
const references = createUnresolvedReferenceIndex(indexed.analysis.unresolvedReferences);
const snapshot = createPlaneAIndexSnapshot({
  capturedAt: input.capturedAt, repositoryGraphHash, unresolvedReferenceIndexHash: references.indexHash,
  sidecar: indexed.sidecar, workspace: indexed.workspaceProjection,
});
globalThis.analysis = JSON.stringify({snapshot, references, analysisInputHash: fingerprintAnalysisInputs(config, discovery.files), toolVersion: CONTROL_FRESHNESS_TOOL_VERSION, repositoryGraphHash, discovery,
  ...(globalThis.publicationRows ? {claimVerdict, rows: {graph: indexed.analysis.graph, evidence: indexed.analysis.evidence, claims}} : {}),
});
}
`;

const [requestedReference, requestedOutput, mode, ...extra] = process.argv.slice(2);
const inputsOnly = mode === "--prepare-inputs";
const windowsOrdinary = mode === "--windows-ordinary-first-record-app-preview";
const ordinaryRecordApp = mode === "--ordinary-record-app-preview" || windowsOrdinary;
const statusApp = mode === "--status-app-preview";
const app = ordinaryRecordApp || statusApp;
if (!requestedReference || !requestedOutput || extra.length || (mode !== undefined && !app && !inputsOnly)) {
  throw new Error("expected <locked reference checkout> <new output directory> [--ordinary-record-app-preview | --windows-ordinary-first-record-app-preview | --status-app-preview | --prepare-inputs]");
}
const binary = app ? "semctx" : "semctx-legacy-ts-observe";
const feature = windowsOrdinary ? "legacy-typescript-windows-ordinary-first-record-preview"
  : ordinaryRecordApp ? "legacy-typescript-ordinary-record-preview,legacy-typescript-dirty-worktree-preview"
  : statusApp ? "native-only,legacy-typescript-index-preview" : "embedded-legacy-typescript";
const manifest = join(app ? join(root, "rust/app") : crate, "Cargo.toml");
const packageName = ordinaryRecordApp ? "semctx-private-legacy-typescript-record"
  : statusApp ? "semctx-private-legacy-typescript-status" : "semctx-private-legacy-typescript-observer";
const windowsX64 = process.platform === "win32" && process.arch === "x64";
const target = windowsOrdinary && windowsX64 ? "x86_64-pc-windows-msvc" : unixTarget;
const executableName = windowsOrdinary ? binary + ".exe" : binary;
if (Bun.version !== "1.4.3" || (windowsOrdinary && !windowsX64) || (target === undefined && !(inputsOnly && windowsX64))) {
  throw new Error("expected Bun 1.4.3 on macOS ARM64, Linux x64, or Windows x64 for input preparation");
}
const reference = realpathSync(requestedReference);
const output = resolve(requestedOutput);
const staging = mkdtempSync(join(dirname(output), ".semctx-legacy-ts-"));
try {
  const wrapper = join(staging, "wrapper.ts");
  writeFileSync(wrapper, sources.map(([names, path]) => `import { ${names} } from ${JSON.stringify(join(reference, path))};\n`).join("") + entry);
  run([process.execPath, "build", wrapper, "--target=node", "--format=esm", "--external", "node:*", "--external", "bun:*",
    "--external", "typescript", "--minify-whitespace", "--outfile", join(staging, "analyzer.js")], reference);
  const compiler = realpathSync(Bun.resolveSync("typescript", join(reference, "packages/ts-analyzer/src")));
  const packageRoot = dirname(dirname(compiler));
  const compiledPins = new Map(pins("producer-inputs").map(([digest, name]) => [name, digest]));
  writeFileSync(join(staging, "typescript.js"), pinned(compiler, compiledPins.get("typescript.js") ?? ""));
  const libraries = readdirSync(join(packageRoot, "lib")).filter(name => /^lib(?:[.][a-z0-9.]+)?[.]d[.]ts$/.test(name)).sort();
  const inputs = [...libraries.map(name => "lib/" + name), "package.json"];
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const sdk = Object.fromEntries(inputs.map(name => {
    const path = join(packageRoot, name);
    const metadata = lstatSync(path);
    if (!metadata.isFile() || metadata.size > 4 * 1024 * 1024) throw new Error("invalid SDK input: " + name);
    return ["/__semctx_sdk/typescript/" + name, decoder.decode(readFileSync(path))];
  }));
  writeFileSync(join(staging, "sdk.json"), JSON.stringify(sdk));
  for (const [name, digest] of compiledPins) pinned(join(staging, name), digest);

  if (inputsOnly) {
    mkdirSync(output);
    try {
      for (const name of compiledPins.keys()) copyFileSync(join(staging, name), join(output, name));
    } catch (error) {
      rmSync(output, { recursive: true, force: true });
      throw error;
    }
  } else if (target !== undefined) {
    buildPackage(staging, target);
  }
} finally {
  rmSync(staging, { recursive: true, force: true });
}

function buildPackage(staging: string, target: string): void {
  const metadata = cargoMetadata.parse(JSON.parse(run(["cargo", "metadata", "--offline", "--locked", "--format-version=1", "--manifest-path", manifest,
    "--features", feature, "--filter-platform", target], root)));
  const notices = [readFileSync(join(root, "NOTICE"), "utf8")];
  for (const [digest, path] of pins("notice-inputs")) notices.push(path + "\n" + pinned(join(reference, path), digest).toString("utf8"));
  for (const [name, path, digest] of engineNotices) {
    const engine = metadata.packages.find(pkg => pkg.name === name && pkg.version === "0.11.0");
    if (!engine) throw new Error("missing pinned engine dependency " + name);
    notices.push(name + "\n" + pinned(join(dirname(engine.manifest_path), path), digest).toString("utf8"));
  }

  const targetDir = join(staging, "target");
  const artifact = run(["cargo", "build", "--release", "--offline", "--locked", "--manifest-path", manifest, "--target-dir", targetDir,
    "--target", target, "--features", feature, "--bin", binary, "--message-format=json-render-diagnostics"], root,
    { ...process.env, SEMCTX_LEGACY_TS_BUILD_INPUT: staging });
  const emitted = artifact.trimEnd().split("\n").flatMap((line): string[] => {
    const parsed = cargoArtifact.safeParse(JSON.parse(line));
    return parsed.success && parsed.data.package_id === metadata.resolve.root &&
      parsed.data.target.name === binary && parsed.data.target.kind.includes("bin") ? [parsed.data.executable] : [];
  });
  const executable = join(targetDir, target, "release", executableName);
  const physicalPath = windowsOrdinary ? realpathSync.native : realpathSync;
  if (emitted.length !== 1 || physicalPath(emitted[0] ?? "") !== physicalPath(executable)) {
    throw new Error("Cargo did not emit the exact expected legacy TypeScript preview binary");
  }
  mkdirSync(output);
  try {
    copyFileSync(executable, join(output, executableName));
    copyFileSync(join(root, "LICENSE"), join(output, "LICENSE"));
    writeFileSync(join(output, "NOTICE"), notices.join("\n"), { flag: "wx" });
    writeFileSync(join(output, "package.json"), JSON.stringify({
      name: packageName, version: "0.0.0", private: true, license: "Apache-2.0",
      os: [process.platform], cpu: [process.arch], ...(process.platform === "linux" ? {libc: "glibc"} : {}), files: [executableName, "LICENSE", "NOTICE"], bin: { [binary]: executableName },
    }, null, 2) + "\n", { flag: "wx" });
  } catch (error) {
    rmSync(output, { recursive: true, force: true });
    throw error;
  }
}
