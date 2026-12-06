import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createReadStream, lstatSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { z } from "../packages/core/node_modules/zod";

const manifestSchema = z.object({
  name: z.string(),
  version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/u),
  private: z.literal(true),
  license: z.string(),
  files: z.array(z.string()),
  bin: z.record(z.string()),
  os: z.array(z.string()).optional(),
  cpu: z.array(z.string()).optional(),
  libc: z.union([z.string(), z.array(z.string())]).optional(),
  dependencies: z.undefined(),
  devDependencies: z.undefined(),
  peerDependencies: z.undefined(),
  optionalDependencies: z.undefined(),
  bundledDependencies: z.undefined(),
  bundleDependencies: z.undefined(),
  scripts: z.undefined(),
});

const packReceipt = z.tuple([z.object({
  name: z.string(),
  version: z.string(),
  filename: z.string(),
  integrity: z.string(),
  files: z.array(z.object({ path: z.string() })),
})]);

const [kind, packageDirectory, consumerDirectory, ...extra] = process.argv.slice(2);
assert((kind === "native" || kind === "python" || kind === "legacy-typescript" || kind === "legacy-typescript-record" || kind === "legacy-typescript-v8-record" || kind === "rust-markdown" || kind === "rust-index-app") && packageDirectory && consumerDirectory && extra.length === 0,
  "usage: bun scripts/prepare-preview-consumer.ts <native|python|legacy-typescript|legacy-typescript-record|legacy-typescript-v8-record|rust-markdown|rust-index-app> <built-package> <consumer>");

const expectedName = {
  native: `semctx-native-preview-${process.platform}-${process.arch}`,
  python: "semctx-private-python-producer",
  "legacy-typescript": "semctx-private-legacy-typescript-status",
  "legacy-typescript-record": "semctx-private-legacy-typescript-record",
  "legacy-typescript-v8-record": "semctx-private-legacy-typescript-v8-record",
  "rust-markdown": "semctx-private-rust-markdown-observer",
  "rust-index-app": "semctx-private-rust-index-app",
}[kind];
const manifest = manifestSchema.parse(JSON.parse(readFileSync(join(packageDirectory, "package.json"), "utf8")));
const [receipt] = packReceipt.parse(JSON.parse(readFileSync(join(consumerDirectory, "npm-pack.json"), "utf8")));
assert.equal(manifest.name, expectedName);
assert.equal(receipt.name, expectedName);
assert.equal(receipt.version, manifest.version);
assert.equal(receipt.filename, `${expectedName}-${manifest.version}.tgz`);
assert(manifest.files.every((path) => path.split("/").every((part) =>
  part !== "." && part !== ".." && /^[0-9A-Za-z_.-]+$/u.test(part),
)), "expected explicit package member paths");
assert(Object.values(manifest.bin).every((path) => manifest.files.includes(path)), "expected packaged executable paths");
assert.deepEqual(receipt.files.map((file) => file.path).sort(), [...manifest.files, "package.json"].sort());
assert.deepEqual(readdirSync(consumerDirectory).sort(), ["npm-pack.json", receipt.filename].sort(),
  "expected a fresh consumer with only the local archive and its pack receipt");

const archive = join(consumerDirectory, receipt.filename);
assert(lstatSync(archive).isFile(), "expected a regular local tarball");
const hash = createHash("sha512");
for await (const chunk of createReadStream(archive)) {
  const bytes: unknown = chunk;
  assert(Buffer.isBuffer(bytes), "expected bytes in the local tarball");
  hash.update(bytes);
}
const integrity = `sha512-${hash.digest("base64")}`;
assert.equal(receipt.integrity, integrity, "local tarball does not match the npm pack receipt");

const localArchive = `file:${receipt.filename}`;
const consumer = {
  name: "semctx-preview-smoke-consumer",
  version: "0.0.0",
  private: true,
  dependencies: { [expectedName]: localArchive },
};
const lock = {
  name: consumer.name,
  version: consumer.version,
  lockfileVersion: 3,
  requires: true,
  packages: {
    "": { name: consumer.name, version: consumer.version, dependencies: consumer.dependencies },
    [`node_modules/${expectedName}`]: {
      version: manifest.version, resolved: localArchive, integrity, license: manifest.license, bin: manifest.bin,
      os: manifest.os, cpu: manifest.cpu, libc: manifest.libc,
    },
  },
};
for (const [file, value] of [["package.json", consumer], ["package-lock.json", lock]] as const) {
  writeFileSync(join(consumerDirectory, file), JSON.stringify(value, null, 2) + "\n", { flag: "wx" });
}
