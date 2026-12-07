import assert from "node:assert/strict";
import { linkSync, lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { productPreviewFeatures, darwinV8ProductReceiptSchema } from "./native-product-preview";
import { windowsV8Feature, windowsV8InputSchema } from "./native-windows-v8-product";

const [consumer, output, head, ...extra] = process.argv.slice(2);
assert(process.platform === "darwin" && process.arch === "arm64" && consumer && output && head && !extra.length);
const value = (path: string): unknown => JSON.parse(readFileSync(path, "utf8"));
const hashes = (data: Uint8Array) => new Bun.CryptoHasher("sha256").update(data).digest("hex");
const digest = z.string().regex(/^[a-f0-9]{64}$/u);
const {npmLockSha256, npmIntegrity, ...raw} = z.object({
  npmLockSha256: digest, npmIntegrity: z.string(),
}).passthrough().parse(value(join(consumer, "product.json")));
const real = darwinV8ProductReceiptSchema.parse(raw);
assert.equal(real.head, head);
assert.equal(npmLockSha256, hashes(readFileSync(join(consumer, "package-lock.json"))));
const nameOf = (platform: string) => "semctx-native-preview-" + platform;
const realHost = "darwin-arm64";
const archiveName = readdirSync(consumer).filter(name => /^semctx-native-preview-darwin-arm64-[0-9][A-Za-z0-9.+-]*\.tgz$/u.test(name));
assert.equal(archiveName.length, 1);
const [archive] = archiveName;
assert(archive);
const version = archive.slice(nameOf(realHost).length + 1, -4);
const archivePath = join(consumer, archive);
assert(lstatSync(archivePath).isFile());
const installed = join(consumer, "node_modules", nameOf(realHost));
const license = readFileSync(join(installed, "LICENSE"));
const {license: packageLicense} = z.object({license: z.string()}).parse(value(join(installed, "package.json")));
mkdirSync(output);
mkdirSync(join(output, realHost));
for (const path of [archive, "package-lock.json", "product.json"]) {
  const file = join(consumer, path);
  assert(lstatSync(file).isFile());
  linkSync(file, join(output, realHost, path));
}

for (const [platform, target] of [
  ["darwin-x64", "x86_64-apple-darwin"], ["linux-x64", "x86_64-unknown-linux-gnu"],
  ["linux-arm64", "aarch64-unknown-linux-gnu"], ["win32-x64", "x86_64-pc-windows-msvc"],
] as const) {
  const directory = join(output, platform);
  mkdirSync(directory);
  const [os, cpu] = platform.split("-");
  const name = nameOf(platform);
  const executable = os === "win32" ? "semctx.exe" : "semctx";
  const alias = os === "win32" ? "semctx-mcp.exe" : "semctx-mcp";
  const placeholder = Buffer.from("Non-executable synthetic hybrid transport fixture " + platform + "\n");
  const files: Record<string, Uint8Array> = { [executable]: placeholder, [alias]: placeholder, LICENSE: license,
    NOTICE: placeholder, "semctx-mcp-config.mjs": placeholder };
  const measure = (data: Uint8Array) => ({size: data.length, sha256: hashes(data)});
  const sample = measure(placeholder);
  const reference = Object.fromEntries(["bun.stdout", "bun.stderr", "bun.exit", "verification-state.json", "sqlite-rows.json"]
    .map(path => [path, measure(Buffer.from(path))]));
  const windowsRuntime = os === "win32" ? Object.fromEntries(Object.keys(windowsV8InputSchema.innerType().shape.runtime.shape).map(path => {
    files[path] = placeholder;
    return [path, sample];
  })) : undefined;
  const v8 = windowsRuntime ? windowsV8InputSchema.parse({schemaVersion: 1, profile: "windows-x64-v8-prebuild", target,
    sourceHead: head, sourceTree: real.v8.sourceTree, noticeAuditSha256: sample.sha256, hostAssetManifestSha256: sample.sha256,
    runtime: windowsRuntime, reference}) : undefined;
  const build = {head, cargoLockSha256: real.cargoLockSha256, artifactSha256: sample.sha256, target,
    rustVersion: "release: 1.95.0\nhost: " + target,
    features: "native-only," + productPreviewFeatures(target) + (v8 ? "," + windowsV8Feature : ""),
    ...(v8 ? {v8} : {})};
  const manifest = {name, version, private: true, description: "Local Semctx native preview", license: packageLicense, os: [os], cpu: [cpu],
    ...(os === "linux" ? {libc: "glibc"} : {}), files: Object.keys(files), bin: {semctx: executable, "semctx-mcp": alias},
    [v8 ? "semctxWindowsV8ProductPreview" : "semctxProductPreview"]: build};
  files["package.json"] = Buffer.from(JSON.stringify(manifest) + "\n");
  const packedName = name + "-" + version + ".tgz";
  const packed = await new Bun.Archive(Object.fromEntries(Object.entries(files).map(([path, bytes]) => ["package/" + path, bytes])),
    {compress: "gzip"}).bytes();
  const integrity = "sha512-" + new Bun.CryptoHasher("sha512").update(packed).digest("base64");
  const lock = Buffer.from(JSON.stringify({lockfileVersion: 3, packages: {"": {},
    ["node_modules/" + name]: {version, resolved: "file:" + packedName, integrity}}}) + "\n");
  writeFileSync(join(directory, packedName), packed);
  writeFileSync(join(directory, "package-lock.json"), lock);
  writeFileSync(join(directory, "product.json"), JSON.stringify({...build, npmLockSha256: hashes(lock), npmIntegrity: integrity}) + "\n");
}
