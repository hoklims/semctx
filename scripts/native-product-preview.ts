import { windowsV8ProductFeature, windowsV8InputSchema, windowsV8Target, workerPath as windowsV8Worker, type readWindowsV8Input } from "./native-windows-v8-product";
import { constants, copyFileSync, lstatSync, mkdirSync, readFileSync, readdirSync } from "node:fs";
import { deepEqual } from "node:assert/strict";
import { dirname, join, resolve } from "node:path";
import { preparePinnedPythonAssets } from "./native-python-assets";
import { legacyTypeScriptNotices, rustObserverNotices, stagePinnedRustGrammar } from "./native-producer-notices";
import { darwinIntelV8InputSchema, darwinIntelV8Target, darwinV8Feature, darwinV8InputSchema, darwinV8Target, workerPath, type readDarwinV8Input } from "./native-darwin-v8-product";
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
  "sql-v2-windows-ordinary-repeat-record-preview",
  "windows-sql-verify-output-preview",
  "windows-python-workspace-unflagged-preview",
  "windows-python-markdown-read-proof",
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
  "windows-feedback-external-export-preview",
  "windows-feedback-update-preview",
  "windows-control-handoff-capture-proof",
  "windows-mcp-transition-authorization-proof",
  "windows-mcp-step-authorization-proof",
  "windows-mcp-deletion-authorization-proof",
  "mcp-verify-authorization-proof",
].join(",");

export const windowsProductControlFeatures = [
  "windows-control-architecture-preview",
  "windows-control-plan-preview",
].join(",");

export const windowsPythonMarkdownFirstRecordFeature = "windows-python-markdown-first-record-proof";
export const windowsPythonMarkdownFirstRecordEnabled =
  process.env.SEMCTX_WINDOWS_PRODUCT_PYTHON_MARKDOWN_FIRST_RECORD === "true";

export function productPreviewFeatures(target: string, v8 = false) {
  if (v8) {
    if (target !== productTargets["linux-arm64"]) throw new Error("private V8 features require Linux ARM64");
    return unixProductFeatures + "," + gnuArmV8Feature;
  }
  if (target !== productTargets["win32-x64"]) return unixProductFeatures;
  const features = windowsProductFeatures + "," + windowsProductControlFeatures;
  return windowsPythonMarkdownFirstRecordEnabled
    ? features + "," + windowsPythonMarkdownFirstRecordFeature
    : features;
}

const sha256 = z.string().regex(/^[a-f0-9]{64}$/u);
const gitHead = z.string().regex(/^[a-f0-9]{40}$/u);
export const gnu217ProductPreviewFlag = "--gnu217-product-preview";

const gnuArmV8Feature = "typescript-v8-dependency-free-record-preview";
const gnuArmV8Flag = "--private-gnu217-v8-input";
const gnuX64V8Flag = "--private-gnu217-x64-flat-v8-input";
export const gnuArmV8Worker = "libexec/v8-overlay";
const v8Member = (max: number) => z.object({ size: z.number().int().positive().max(max), sha256 }).strict();
const gnuV8Source = {sourceHead: gitHead, sourceTree: gitHead};
const gnuV8BunReference = z.object({
  "stock-index.stdout": v8Member(4 * 1024 * 1024),
  "stock.db": v8Member(64 * 1024 * 1024),
  "stock-v3.json": v8Member(1024 * 1024),
  "receipt.json": v8Member(64 * 1024),
  "bun-version.stdout": v8Member(64),
  "stock-index.exit": v8Member(64),
  "stock-index.stderr": z.object({ size: z.literal(0), sha256: z.literal("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855") }).strict(),
}).strict();
const gnuV8Fixture = {
  fixtureHead: gitHead, fixtureTree: gitHead, fixtureConfig: v8Member(1024 * 1024), bunReference: gnuV8BunReference,
};
const gnuV8Runtime = {
  [gnuArmV8Worker]: v8Member(64 * 1024 * 1024),
  "libexec/v8-inputs/analyzer.js": v8Member(32 * 1024 * 1024),
  "libexec/v8-inputs/sdk.json": v8Member(32 * 1024 * 1024),
  "libexec/v8-inputs/typescript.js": v8Member(32 * 1024 * 1024),
};
export const gnuArmV8InputSchema = z.object({
  schemaVersion: z.literal(2),
  profile: z.literal("gnu-arm64-v8-prebuild"),
  ...gnuV8Source, ...gnuV8Fixture,
  workerTarget: z.literal("aarch64-unknown-linux-musl"),
  runtime: z.object({
    ...gnuV8Runtime,
    "libexec/v8-inputs/dependency-free-claim-proof.js": v8Member(32 * 1024 * 1024),
    "libexec/v8-inputs/inventory.json": v8Member(1024 * 1024),
  }).strict(),
}).strict();

const gnuArmFlatTestProof = "libexec/v8-inputs/flat-test-coverage.js";
const gnuArmFlatTestFeature = "typescript-v8-linux-arm64-flat-test-record-preview";
const gnuArmFlatTestOrdinaryFeature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview";
const gnuArmFlatTestReadFeature = "typescript-v8-linux-arm64-flat-test-read-preview";
const gnuArmFlatTestProfile = "gnu-arm64-v8-flat-test-prebuild";
const gnuArmV8FlatTestInputSchema = gnuArmV8InputSchema.extend({
  schemaVersion: z.literal(3),
  profile: z.literal(gnuArmFlatTestProfile),
  tsExtrasRecordMode: z.literal("ordinary").optional(),
  tsExtras: z.object(gnuV8Fixture).extend({
    fixtureHead: z.literal("3ad702542b620506aef816470dda55973d222e3d"),
    fixtureTree: z.literal("1d429160f9c58b1244eb61dad794358ce83c7c51"),
  }).strict(),
  runtime: gnuArmV8InputSchema.shape.runtime.extend({
    [gnuArmFlatTestProof]: v8Member(32 * 1024 * 1024),
  }).strict(),
}).strict();
const gnuArmV8ProductInputSchema = z.discriminatedUnion("profile", [gnuArmV8InputSchema, gnuArmV8FlatTestInputSchema]);

export const gnuX64V8Readme = [
  "# Semctx private Linux x64 V8 pilot",
  "",
  "This GNU glibc 2.17 preview offers a bounded explicit TypeScript first-record path.",
  "",
  "`semctx index --record --json --legacy-typescript-v8-flat-record-preview`",
  "",
  "Ordinary TypeScript selection follows the existing product rules.",
  "This package is for local qualification of the retained worker and fixtures.",
  "",
].join("\n");

const gnuX64FlatRecordFeature = "typescript-v8-linux-x64-flat-record-preview";
const gnuX64FlatTestReadFeature = "typescript-v8-linux-x64-flat-test-read-preview";
const gnuX64FlatTestOrdinaryFeature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview";
export const gnuX64V8InputSchema = z.object({
  schemaVersion: z.literal(1),
  profile: z.literal("gnu-x64-flat-v8-prebuild"),
  ...gnuV8Source,
  workerTarget: z.literal("x86_64-unknown-linux-musl"),
  tsExtrasRecordMode: z.literal("ordinary").optional(),
  fixtures: z.object({
    hello: z.object(gnuV8Fixture).strict(),
    sort: z.object(gnuV8Fixture).strict(),
    "ts-extras": z.object(gnuV8Fixture).strict().optional(),
  }).strict(),
  runtime: z.object({
    ...gnuV8Runtime,
    "libexec/v8-inputs/flat-claims-proof.js": v8Member(32 * 1024 * 1024),
    "libexec/v8-inputs/flat-test-coverage.js": v8Member(32 * 1024 * 1024).optional(),
  }).strict(),
}).strict().refine(value =>
  Boolean(value.fixtures["ts-extras"]) === Boolean(value.runtime["libexec/v8-inputs/flat-test-coverage.js"]),
  "GNU x64 V8 test fixture and proof member must be provided together").refine(value =>
  value.tsExtrasRecordMode === undefined || value.fixtures["ts-extras"] !== undefined,
  "GNU x64 ordinary V8 record requires the measured ts-extras fixture and proof");

export function gnuX64V8Feature(input: z.infer<typeof gnuX64V8InputSchema>) {
  if (input.tsExtrasRecordMode === "ordinary") return gnuX64FlatTestReadFeature + "," + gnuX64FlatTestOrdinaryFeature;
  return input.fixtures["ts-extras"] ? gnuX64FlatTestReadFeature : gnuX64FlatRecordFeature;
}

type V8Input = z.infer<typeof gnuArmV8ProductInputSchema> | z.infer<typeof gnuX64V8InputSchema>;

export function gnuV8ProductFeatures(target: string, input?: V8Input) {
  if (input?.profile === "gnu-x64-flat-v8-prebuild") {
    return productPreviewFeatures(target) + "," + gnuX64V8Feature(input);
  }
  const base = productPreviewFeatures(target, input !== undefined);
  if (input?.profile !== gnuArmFlatTestProfile) return base;
  const flatTest = base + "," + gnuArmFlatTestFeature;
  return input.tsExtrasRecordMode === "ordinary"
    ? [flatTest, gnuArmFlatTestOrdinaryFeature, gnuArmFlatTestReadFeature].join(",") : flatTest;
}

export function splitGnuV8Args(args: string[]) {
  const flag = args[0];
  if (flag !== gnuArmV8Flag && flag !== gnuX64V8Flag) return { args, v8Args: [] };
  const [, directory, receipt, digest] = args;
  if (!directory || !receipt || !digest || !sha256.safeParse(digest).success) {
    throw new Error("expected " + flag + " <assets> <receipt> <sha256>");
  }
  return { args: args.slice(4), v8Args: args.slice(0, 4), v8Coordinates: { directory, receipt, digest, x64: flag === gnuX64V8Flag } };
}

export async function verifyGnuV8Assets(directory: string, input: V8Input): Promise<void> {
  const bundle = join(directory, "libexec");
  const frozen = join(bundle, "v8-inputs");
  for (const [path, names] of [[bundle, ["v8-inputs", "v8-overlay"]],
    [frozen, Object.keys(input.runtime).filter(name => name.startsWith("libexec/v8-inputs/")).map(name => name.split("/").at(-1))]] as const) {
    if (!lstatSync(path).isDirectory()) throw new Error("unexpected V8 runtime directory: " + path);
    deepEqual(readdirSync(path).sort(), [...names].sort(), "unexpected V8 runtime inventory: " + path);
  }
  for (const [name, measured] of Object.entries(input.runtime)) {
    const file = join(directory, name);
    const info = lstatSync(file);
    if (!info.isFile() || info.size !== measured.size || (name === gnuArmV8Worker && !(info.mode & 0o100))
      || await fileDigest(file, "sha256", "hex") !== measured.sha256) {
      throw new Error("V8 runtime member differs: " + name);
    }
  }
}

async function verifyGnuV8References(reference: string, fixtures: Record<string, {bunReference: z.infer<typeof gnuV8BunReference>}>, label: string) {
  if (!lstatSync(reference).isDirectory()) throw new Error(`expected ordinary ${label} reference directory`);
  deepEqual(readdirSync(reference).sort(), Object.keys(fixtures).sort());
  for (const [fixture, {bunReference}] of Object.entries(fixtures)) {
    const fixtureDirectory = join(reference, fixture);
    if (!lstatSync(fixtureDirectory).isDirectory()) throw new Error(`expected ordinary ${label} fixture reference`);
    deepEqual(readdirSync(fixtureDirectory).sort(), Object.keys(bunReference).sort());
    for (const [name, measured] of Object.entries(bunReference)) {
      const path = join(fixtureDirectory, name);
      const facts = lstatSync(path);
      if (!facts.isFile() || facts.size !== measured.size || await fileDigest(path, "sha256", "hex") !== measured.sha256) {
        throw new Error(`${label} reference differs: ` + fixture + "/" + name);
      }
    }
  }
}

export async function readGnuV8Input(coordinates: { directory: string; receipt: string; digest: string; x64: boolean },
  producer: typeof gnu217ProductPreviewFlag | undefined, target: string | undefined, root: string) {
  if (producer !== gnu217ProductPreviewFlag || target !== productTargets[coordinates.x64 ? "linux-x64" : "linux-arm64"]) {
    throw new Error("private V8 input requires the matching GNU 2.17 Linux producer");
  }
  const stat = lstatSync(coordinates.receipt);
  if (!stat.isFile() || stat.size > 64 * 1024) throw new Error("invalid V8 handoff evidence file");
  const raw = readFileSync(coordinates.receipt);
  if (!sha256.safeParse(coordinates.digest).success || new Bun.CryptoHasher("sha256").update(raw).digest("hex") !== coordinates.digest) {
    throw new Error("V8 handoff evidence digest differs");
  }
  const receipt = (coordinates.x64 ? gnuX64V8InputSchema : gnuArmV8ProductInputSchema).parse(JSON.parse(raw.toString()));
  const source = gnu217ProductSource(root);
  if (receipt.sourceHead !== source.head || receipt.sourceTree !== source.tree) throw new Error("V8 handoff source differs");
  const directory = resolve(coordinates.directory);
  if (!lstatSync(directory).isDirectory() || readdirSync(directory).join() !== "libexec") {
    throw new Error("unexpected V8 handoff directory");
  }
  await verifyGnuV8Assets(directory, receipt);
  const reference = join(dirname(resolve(coordinates.receipt)), "reference");
  if (receipt.profile === gnuArmFlatTestProfile) {
    await verifyGnuV8References(reference, {"ts-extras": receipt.tsExtras}, "GNU ARM64 V8");
    const pin = output(["git", "show", `${source.head}:rust/legacy-typescript-preview/tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256`], root);
    if (pin !== receipt.runtime[gnuArmFlatTestProof].sha256) throw new Error("GNU ARM64 V8 test coverage proof pin differs");
  }
  if (receipt.profile === "gnu-x64-flat-v8-prebuild") {
    await verifyGnuV8References(reference, receipt.fixtures, "GNU x64 V8");
    const producer = "rust/legacy-typescript-preview";
    const pins = output(["git", "show", `${source.head}:${producer}/producer-inputs`], root);
    for (const name of ["analyzer.js", "sdk.json", "typescript.js"] as const) {
      const measurement = receipt.runtime[`libexec/v8-inputs/${name}`];
      if (!pins.split(/\r?\n/u).includes(measurement.sha256 + " " + name)) throw new Error("GNU x64 V8 producer pin differs: " + name);
    }
    const proof = output(["git", "show", `${source.head}:${producer}/tests/native-v8-musl-arm64/driver/flat-claims-proof.sha256`], root);
    if (proof !== receipt.runtime["libexec/v8-inputs/flat-claims-proof.js"].sha256) throw new Error("GNU x64 V8 flat proof pin differs");
    const coverage = receipt.runtime["libexec/v8-inputs/flat-test-coverage.js"];
    if (coverage && output(["git", "show", `${source.head}:${producer}/tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256`], root) !== coverage.sha256) {
      throw new Error("GNU x64 V8 test coverage proof pin differs");
    }
  }
  return { directory, receipt };
}

export async function copyGnuV8Assets(source: string, destination: string, input: V8Input): Promise<void> {
  await verifyGnuV8Assets(source, input);
  for (const name of Object.keys(input.runtime)) {
    const file = join(destination, name);
    mkdirSync(dirname(file), { recursive: true });
    copyFileSync(join(source, name), file, constants.COPYFILE_EXCL);
  }
  await verifyGnuV8Assets(destination, input);
}

export { verifyGnuV8Assets as verifyGnuArmV8Assets };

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

function matchingWindowsProductFeatures(features: string, suffix = ""): boolean {
  const ordinary = "native-only," + windowsProductFeatures;
  return [ordinary, ordinary + "," + windowsProductControlFeatures].some(base =>
    features === base + suffix || features === base + "," + windowsPythonMarkdownFirstRecordFeature + suffix);
}

function matchingProduct({target, rustVersion, features}: z.infer<typeof productReceiptFields>): boolean {
  return rustVersion.split(/\r?\n/u).includes("host: " + target)
    && (target === productTargets["win32-x64"]
      ? matchingWindowsProductFeatures(features)
      : features === "native-only," + productPreviewFeatures(target));
}

export const productReceiptSchema = productReceiptFields.extend({ producerLibc: z.undefined(), v8: z.undefined() })
  .refine(matchingProduct, "product preview Rust host and features must match the receipt target");
function matchingDarwinV8Product({target, head, v8, rustVersion, features}: z.infer<typeof productReceiptFields> & {v8: {sourceHead: string}}) {
  return head === v8.sourceHead
    && rustVersion.split(/\r?\n/u).includes("host: " + target)
    && features === "native-only," + productPreviewFeatures(target) + "," + darwinV8Feature;
}

export const darwinV8ProductReceiptSchema = productReceiptFields.extend({
  target: z.literal(darwinV8Target), v8: darwinV8InputSchema,
}).strict().refine(matchingDarwinV8Product, "Darwin V8 product receipt must match the pinned target and features");
export const darwinIntelV8ProductReceiptSchema = productReceiptFields.extend({
  target: z.literal(darwinIntelV8Target), v8: darwinIntelV8InputSchema,
}).strict().refine(matchingDarwinV8Product, "Darwin Intel V8 product receipt must match the pinned target and features");
export const windowsV8ProductReceiptSchema = productReceiptFields.extend({
  target: z.literal(windowsV8Target), v8: windowsV8InputSchema,
}).strict().refine(value =>
  value.head === value.v8.sourceHead
    && value.rustVersion.split(/\r?\n/u).includes("host: " + value.target)
    && matchingWindowsProductFeatures(value.features, "," + windowsV8ProductFeature(value.v8)),
  "Windows V8 product receipt must match the pinned target and features");
const gnu217Targets = z.enum([productTargets["linux-arm64"], productTargets["linux-x64"]]);

export function gnu217ProductTarget() {
  return gnu217Targets.parse(productTargets[productPreviewPlatform()]);
}

const gnu217ProductReceiptFields = productReceiptFields.extend({
  target: gnu217Targets,
  producerLibc: z.literal("glibc 2.17"),
  bunLockSha256: sha256,
  tree: gitHead,
});
export const gnu217ProductReceiptSchema = gnu217ProductReceiptFields.extend({
  v8: gnuArmV8ProductInputSchema.optional(),
}).strict().refine(value => value.v8
  ? value.target === productTargets["linux-arm64"] && value.head === value.v8.sourceHead && value.tree === value.v8.sourceTree
    && value.rustVersion.split(/\r?\n/u).includes("host: " + value.target)
    && value.features === "native-only," + gnuV8ProductFeatures(value.target, value.v8)
  : matchingProduct(value), "GNU 2.17 product receipt must match the pinned Linux target and features");

export const gnu217X64V8ProductReceiptSchema = gnu217ProductReceiptFields.extend({
  target: z.literal(productTargets["linux-x64"]),
  v8: gnuX64V8InputSchema,
}).strict().refine(value =>
  value.head === value.v8.sourceHead && value.tree === value.v8.sourceTree
    && value.rustVersion.split(/\r?\n/u).includes("host: " + value.target)
    && value.features === "native-only," + productPreviewFeatures(value.target) + "," + gnuX64V8Feature(value.v8),
  "GNU 2.17 x64 V8 product receipt must match the pinned target and opt-in features");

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

export function prepareProductPreview(root: string, staging: string, features: string, target: string | undefined, producer?: typeof gnu217ProductPreviewFlag, v8?: Awaited<ReturnType<typeof readGnuV8Input>>, darwin?: ReturnType<typeof readDarwinV8Input>, windows?: ReturnType<typeof readWindowsV8Input>) {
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
  const worker = windows?.receipt.runtime[windowsV8Worker] ?? darwin?.receipt.runtime[workerPath] ?? v8?.receipt.runtime[gnuArmV8Worker];
  const toolchain = { ...process.env, RUSTUP_TOOLCHAIN: productRust, RUSTC: rustc,
    SEMCTX_PRIVATE_V8_WORKER_SHA256: worker?.sha256,
    SEMCTX_PRIVATE_V8_WORKER_LENGTH: worker?.size.toString(),
    SEMCTX_PRIVATE_V8_FLAT_TEST_PROOF_SHA256: v8?.receipt.profile === gnuArmFlatTestProfile
      ? v8.receipt.runtime[gnuArmFlatTestProof].sha256 : undefined,
    SEMCTX_PRIVATE_WINDOWS_V8_ASSETS_SHA256: windows?.receipt.hostAssetManifestSha256,
    SEMCTX_PRIVATE_V8_WORKER_CDHASH: darwin?.receipt.workerCdHash,
  };
  const vendor = join(root, "packages/rust-analyzer/vendor");
  const rust = join(staging, "rust-inputs");
  mkdirSync(rust);
  stagePinnedRustGrammar(root, vendor, rust);
  const retained = windows ?? darwin ?? v8;
  const ts = retained ? join(retained.directory, "libexec/v8-inputs") : join(staging, "typescript-inputs");
  if (!retained) {
    const prepared = Bun.spawnSync([process.execPath, join(root, "scripts/build-legacy-typescript-preview.ts"),
      root, ts, "--prepare-inputs"], { cwd: root, stdout: "inherit", stderr: "inherit" });
    if (prepared.exitCode !== 0) throw new Error("pinned legacy TypeScript inputs failed");
  }
  const python = preparePinnedPythonAssets(root, staging, "rust/app/Cargo.toml", features, target, { offline: true, env: toolchain });
  const notices = [
    python.notice,
    ...legacyTypeScriptNotices(root, root, python.packages),
    ...rustObserverNotices(root, vendor, python.packages),
  ];
  return {
    receipt: { ...source, target: nativeTarget, rustVersion, features, ...(retained ? { v8: retained.receipt } : {}) },
    notice: notices.join("\n"),
    packageId: python.packageId,
    env: { ...toolchain,
      SEMCTX_LEGACY_TS_BUILD_INPUT: ts,
      SEMCTX_PINNED_LEZER_BUILD_INPUT: python.input,
      SEMCTX_PINNED_RUST_BUILD_INPUT: rust,
    },
  };
}
