import assert from "node:assert/strict";
import { lstatSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { fileDigest, productPreviewPlatform, productReceiptSchema, productSource, requireProductPreviewHost } from "./native-product-preview";
import { z } from "../packages/core/node_modules/zod";

const [builtPath, consumerPath, checkoutPath, ...extra] = process.argv.slice(2);
assert(builtPath && consumerPath && checkoutPath && extra.length === 0,
  "expected <built native product preview directory> <offline npm consumer> <pinned sort-array-objects checkout>");
const platform = productPreviewPlatform();
const root = resolve(import.meta.dir, "..");
const built = realpathSync(builtPath);
const consumer = realpathSync(consumerPath);
const checkout = realpathSync(checkoutPath);

const manifestSchema = z.object({
  name: z.literal("semctx-native-preview-" + platform),
  version: z.string().regex(/^[0-9A-Za-z.+-]+$/u),
  semctxProductPreview: productReceiptSchema,
});
const lockSchema = z.object({lockfileVersion: z.literal(3), packages: z.record(z.object({
  version: z.string(), resolved: z.string().optional(), integrity: z.string().optional(),
}))});
const packSchema = z.tuple([z.object({filename: z.string(), name: z.string(), version: z.string(), integrity: z.string()})]);
const json = (path: string): unknown => JSON.parse(readFileSync(path, "utf8"));
const builtManifest = readFileSync(join(built, "package.json"));
const {name, version, semctxProductPreview: receipt} = manifestSchema.parse(JSON.parse(builtManifest.toString()));
requireProductPreviewHost(receipt.target);
const source = productSource(root);
assert.equal(receipt.head, source.head);
assert.equal(receipt.cargoLockSha256, source.cargoLockSha256);

const [pack] = packSchema.parse(json(join(consumer, "npm-pack.json")));
assert.equal(pack.name, name);
assert.equal(pack.version, version);
assert.equal(pack.filename, `${name}-${version}.tgz`);
const archive = join(consumer, pack.filename);
assert(lstatSync(archive).isFile());
const integrity = "sha512-" + await fileDigest(archive, "sha512", "base64");
assert.equal(pack.integrity, integrity);
const lockBytes = readFileSync(join(consumer, "package-lock.json"));
const lock = lockSchema.parse(JSON.parse(lockBytes.toString()));
const coordinate = `node_modules/${name}`;
assert.deepEqual(Object.keys(lock.packages).sort(), ["", coordinate]);
assert.deepEqual(lock.packages[coordinate], {version, resolved: "file:" + pack.filename, integrity});

const packedManifest = Bun.spawnSync(["tar", "-xOf", archive, "package/package.json"]);
assert.equal(packedManifest.exitCode, 0, packedManifest.stderr.toString());
assert.deepEqual(packedManifest.stdout, builtManifest);
const pkg = join(consumer, coordinate);
assert.deepEqual(readFileSync(join(pkg, "package.json")), builtManifest);
const bin = join(consumer, "node_modules", ".bin");
const semctx = join(bin, "semctx");
const mcp = join(bin, "semctx-mcp");
for (const name of ["semctx", "semctx-mcp"]) {
  const relative = "package/" + name;
  const tar = Bun.spawn(["tar", "-xOf", archive, relative], {stdout: "pipe", stderr: "inherit"});
  const archived = new Bun.CryptoHasher("sha256");
  for await (const chunk of tar.stdout) archived.update(chunk);
  assert.equal(await tar.exited, 0, relative);
  assert.equal(archived.digest("hex"), receipt.artifactSha256, relative);
  assert.equal(realpathSync(join(bin, name)), join(pkg, name));
  assert.equal(await fileDigest(join(bin, name), "sha256", "hex"), receipt.artifactSha256, name);
}

function witness(path: string, args: string[], env = process.env): void {
  const result = Bun.spawnSync([process.execPath, join(root, path), ...args],
    { cwd: root, env, stdout: "inherit", stderr: "inherit" });
  assert.equal(result.exitCode, 0, path + " " + args.join(" "));
}

const app = "rust/app/tests/";
const scratch = mkdtempSync(join(tmpdir(), "semctx-product-preview-"));
try {
  witness(app + "index-record-witness.ts", [semctx, "--sql-first-only"]);
  witness(app + "index-record-witness.ts", [semctx, "--markdown-only"]);
  const previousMask = process.umask(0);
  try {
    witness(app + "typescript-public-first-index-witness.mjs", [semctx, checkout, "--ordinary-record"]);
  } finally {
    process.umask(previousMask);
  }
  witness(app + "typescript-python-first-record-witness.ts", [semctx, checkout]);
  witness(app + "python-workspace-first-preview-witness.ts", [join(pkg, "semctx")], {
    ...process.env,
    SEMCTX_WITNESS_PYTHON_UNFLAGGED: "1",
    SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS: "1",
    SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD: "1",
  });
  witness(app + "sql-python-first-record-witness.ts", [semctx, "--ordinary-preview"]);
  for (const variant of ["rust-only", "direct"]) {
    witness("rust/rust-extract/sealed-reader/tests/record-composition.ts", [variant, semctx, "--ordinary"], {
      ...process.env, SEMCTX_ORIGINAL_CHECKOUT: root, SEMCTX_WITNESS_FIXTURE_ROOT: scratch,
    });
  }
  witness("scripts/smoke-native-preview.ts", [pkg, "--npm-installed"]);
  const mcpWitness = "packages/mcp-server/test/";
  witness(mcpWitness + "continuation-catalogue-witness.ts", [mcp, "--product"]);
  witness("scripts/check-installed-authorization-wire.ts", [mcp]);
  for (const scenario of [[], ["--deletion"], ["--step"]]) {
    witness(mcpWitness + "transition-authorization-native-witness.ts", [mcp, "--product", ...scenario]);
  }
  witness("scripts/check-installed-mcp-parity.ts", [mcp]);
  for (const mode of ["--handoff-explain", "--reconcile-diff", "--resume-v2", "--product-change-open", "--target-propose"]) {
    witness("scripts/check-installed-mcp-parity.ts", [mcp, mode]);
  }
  for (const era of ["legacy", "modern"]) {
    witness(mcpWitness + "target-proposal-cancellation-witness.ts", [era, "during"], {
      ...process.env, SEMCTX_TARGET_NATIVE: mcp,
    });
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}

assert.deepEqual(productSource(root), source);
assert.deepEqual(readFileSync(join(consumer, "package-lock.json")), lockBytes);
assert.equal("sha512-" + await fileDigest(archive, "sha512", "base64"), integrity);
for (const binary of [semctx, mcp]) assert.equal(await fileDigest(binary, "sha256", "hex"), receipt.artifactSha256);
console.log(JSON.stringify({
  ...receipt, npmIntegrity: integrity, npmLockSha256: new Bun.CryptoHasher("sha256").update(lockBytes).digest("hex"),
}));
