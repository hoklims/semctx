import assert from "node:assert/strict";
import { constants, copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { nativePreviewPackageManifest } from "./build-native-preview-package";
import { copyGnuArmV8Assets, fileDigest, gnu217ProductPreviewFlag, gnu217ProductReceiptSchema, gnu217ProductSource, gnu217ProductTarget, requireProductPreviewHost, splitGnuArmV8Args, verifyGnuArmV8Assets } from "./native-product-preview";

const source = resolve(import.meta.dir, "..");
const members = [...nativePreviewPackageManifest.files, "package.json"];
const sortedMembers = [...members].sort();
const receiptName = "producer.json";
type Source = ReturnType<typeof gnu217ProductSource>;

function owned(path: string, directory: boolean) {
  const stat = lstatSync(path);
  assert(directory ? stat.isDirectory() : stat.isFile(), "expected an ordinary GNU 2.17 handoff entry");
  assert.equal(stat.uid, process.getuid?.(), "GNU 2.17 handoff owner differs");
  assert.equal(realpathSync(path), path, "GNU 2.17 handoff path resolves elsewhere");
  return stat;
}

function readMetadata(path: string): string {
  assert(owned(path, false).size <= 256 * 1024, "GNU 2.17 handoff metadata exceeds its bound");
  return readFileSync(path, "utf8");
}

async function measure(pkg: string, expected: Source): Promise<string> {
  owned(pkg, true);
  for (const name of members) owned(join(pkg, name), false);
  const manifest: unknown = JSON.parse(readMetadata(join(pkg, "package.json")));
  assert(manifest && typeof manifest === "object" && "semctxGnu217ProductPreview" in manifest,
    "GNU 2.17 handoff manifest has no product receipt");
  const product = gnu217ProductReceiptSchema.parse(manifest.semctxGnu217ProductPreview);
  assert.equal(product.target, gnu217ProductTarget(), "GNU 2.17 handoff target differs");
  const runtime = product.v8 ? Object.keys(product.v8.runtime) : [];
  assert.deepEqual(readdirSync(pkg).sort(), [...sortedMembers, ...(product.v8 ? ["libexec"] : [])].sort());
  if (product.v8) {
    owned(join(pkg, "libexec"), true);
    owned(join(pkg, "libexec", "v8-inputs"), true);
    for (const name of runtime) owned(join(pkg, name), false);
    await verifyGnuArmV8Assets(pkg, product.v8);
  }
  for (const field of ["head", "tree", "cargoLockSha256", "bunLockSha256", "producerLibc"] as const) {
    assert.equal(product[field], expected[field], "GNU 2.17 handoff source coordinate differs: " + field);
  }
  assert(isDeepStrictEqual(manifest, {
    ...nativePreviewPackageManifest, semctxGnu217ProductPreview: product,
    ...(product.v8 ? { files: [...nativePreviewPackageManifest.files, ...runtime] } : {}),
  }),
    "GNU 2.17 handoff manifest differs from the canonical private package");
  const files = Object.fromEntries(await Promise.all([...sortedMembers, ...runtime].sort().map(async (name) =>
    [name, await fileDigest(join(pkg, name), "sha256", "hex")] as const)));
  assert.equal(files.semctx, product.artifactSha256);
  assert.equal(files["semctx-mcp"], product.artifactSha256);
  return JSON.stringify({ profile: "cargo-release-locked-full-product-gnu217", product, files }, null, 2) + "\n";
}

async function publishPackage(pkg: string, destination: string, expected: Source, receipt: string): Promise<void> {
  mkdirSync(destination, { mode: 0o700 });
  owned(destination, true);
  try {
    for (const name of members) copyFileSync(join(pkg, name), join(destination, name), constants.COPYFILE_EXCL);
    const manifest: unknown = JSON.parse(readMetadata(join(pkg, "package.json")));
    assert(manifest && typeof manifest === "object" && "semctxGnu217ProductPreview" in manifest);
    const product = gnu217ProductReceiptSchema.parse(manifest.semctxGnu217ProductPreview);
    if (product.v8) await copyGnuArmV8Assets(pkg, destination, product.v8);
    assert.equal(await measure(destination, expected), receipt, "published GNU 2.17 full product differs from its receipt");
  } catch (error) {
    rmSync(destination, { recursive: true, force: true });
    throw error;
  }
}

async function copyProduct(handoff: string, destination: string, expected: Source): Promise<void> {
  owned(handoff, true);
  assert.deepEqual(readdirSync(handoff).sort(), ["package", receiptName]);
  const receipt = readMetadata(join(handoff, receiptName));
  const pkg = join(handoff, "package");
  assert.equal(await measure(pkg, expected), receipt, "GNU 2.17 full product handoff receipt mismatch");
  assert.deepEqual(gnu217ProductSource(source, expected.head), expected);
  await publishPackage(pkg, destination, expected, receipt);
}

async function buildProduct(destination: string, expected: Source, v8Args: string[]): Promise<void> {
  const stage = mkdtempSync(join(dirname(destination), ".semctx-gnu217-product-"));
  try {
    const pkg = join(stage, "package");
    const result = Bun.spawnSync([process.execPath, join(import.meta.dir, "build-native-preview-package.ts"),
      ...v8Args, pkg, gnu217ProductPreviewFlag],
    { cwd: source, env: { ...process.env, SEMCTX_GNU217_PRODUCT_HEAD: expected.head },
      stdout: "inherit", stderr: "inherit", timeout: 1_800_000 });
    assert.equal(result.exitCode, 0, "GNU 2.17 full product build failed");
    const receipt = await measure(pkg, expected);
    assert.deepEqual(gnu217ProductSource(source, expected.head), expected);
    mkdirSync(destination, { mode: 0o700 });
    owned(destination, true);
    await publishPackage(pkg, join(destination, "package"), expected, receipt);
    writeFileSync(join(destination, receiptName), receipt, { flag: "wx" });
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const { args, v8Args } = splitGnuArmV8Args(process.argv.slice(2));
  const [mode, head, output, input, ...extra] = args;
  assert(mode === "build" || !v8Args.length, "private V8 inputs are admitted only when building");
  assert(head && /^[a-f0-9]{40}$/u.test(head) && output && extra.length === 0 &&
    ((mode === "build" && !input) || (mode === "copy" && input)),
  "expected build <head> <new-handoff> or copy <head> <new-package> <handoff>");
  requireProductPreviewHost(gnu217ProductTarget(), mode === "build" ? gnu217ProductPreviewFlag : undefined);
  const expected = gnu217ProductSource(source, head);
  const destination = resolve(output);
  owned(dirname(destination), true);
  assert(!lstatSync(destination, { throwIfNoEntry: false }), "GNU 2.17 handoff destination already exists");
  if (mode === "copy" && input) await copyProduct(resolve(input), destination, expected);
  else await buildProduct(destination, expected, v8Args);
}
