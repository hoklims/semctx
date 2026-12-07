import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { Readable } from "node:stream";
import { createGunzip } from "node:zlib";
import { z } from "../packages/core/node_modules/zod";
import { selectorName } from "./build-native-preview-selector";
import { nativePreviewPlatforms } from "./native-preview-selector.mjs";
import { darwinV8ProductReceiptSchema, gnu217ProductReceiptSchema, productReceiptSchema, windowsV8ProductReceiptSchema } from "./native-product-preview";
import { MCP_CONFIG_NAME } from "./semctx-mcp-config.mjs";

const args = process.argv.slice(2);
const productSidecarRehearsal = args[0] === "--product-sidecar-rehearsal";
const productHybridRehearsal = args[0] === "--product-hybrid-rehearsal";
const productRehearsal = productHybridRehearsal || productSidecarRehearsal || args[0] === "--product-rehearsal";
const sidecarHost = "linux-arm64";
const rehearsal = args[0] === "--public-rehearsal";
const receiptRoot = rehearsal || productRehearsal ? args[1] : undefined;
const [checkoutArg, head, ...rest] = args.slice(rehearsal || productRehearsal ? 2 : 0);
const [lockArg, expectedLockSha, outputArg, ...extra] = productRehearsal
  ? [undefined, undefined, ...rest] : rest;
assert(checkoutArg && head && /^[a-f0-9]{40}$/u.test(head) && outputArg
  && (productRehearsal ? receiptRoot : lockArg && expectedLockSha && /^[a-f0-9]{64}$/u.test(expectedLockSha))
  && (!rehearsal || receiptRoot) && extra.length === 0,
"usage: bun scripts/build-embedded-native-cli-preview.ts [--public-rehearsal <producer-receipt-parent>] <source-checkout> <payload-head> <selector-lock-dir> <expected-lock-sha256> <new-output-dir> | --product-rehearsal|--product-sidecar-rehearsal|--product-hybrid-rehearsal <product-receipt-parent> <source-checkout> <payload-head> <new-output-dir>");
assert(process.platform !== "win32", "assemble the tarball on POSIX");
assert.equal(Bun.version, "1.4.3");
const npm = Bun.which("npm");
const git = Bun.which("git");
assert(npm && git);

const checkout = resolve(checkoutArg);
const lockDirectory = lockArg ? resolve(lockArg) : undefined;
const output = resolve(outputArg);
const bin = "dist/index.js";
const nodeEngine = ">=22.12.0";
const sha256 = (bytes: NodeJS.ArrayBufferView) => createHash("sha256").update(bytes).digest("hex");
const integrity = (bytes: NodeJS.ArrayBufferView) => "sha512-" + createHash("sha512").update(bytes).digest("base64");
function run(command: string[], cwd: string) {
  const result = Bun.spawnSync(command, { cwd, stdout: "pipe", stderr: "pipe", stdin: "ignore", timeout: 60_000 });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout;
}
function ordinaryFile(path: string) {
  assert(lstatSync(path).isFile(), "expected an ordinary retained file");
  return readFileSync(path);
}
const productSource: unknown = JSON.parse(run([git, "show", `${head}:apps/cli/package.json`], checkout).toString());
const product = z.object({
  name: z.literal("semctx"), version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$/u),
  bin: z.object({ semctx: z.literal("./dist/index.js") }).strict(), license: z.string(),
}).parse(productSource);
const license = run([git, "show", `${head}:LICENSE`], checkout);
const notice = run([git, "show", `${head}:NOTICE`], checkout);
const launcher = ordinaryFile(join(import.meta.dir, "native-preview-selector.mjs"));
const publicMetadata = z.object({
  description: z.string(), author: z.string(), homepage: z.string(),
  repository: z.object({ type: z.string(), url: z.string(), directory: z.string() }).strict(),
  bugs: z.object({ url: z.string() }).strict(), keywords: z.array(z.string()),
});
const readme = rehearsal || productRehearsal ? Buffer.from([
  "# Semctx native package rehearsal",
  "",
  `This private npm archive rehearses Semctx ${product.version} package metadata at commit \`${head}\`.`,
  "Its CLI and MCP launchers require Node.js " + nodeEngine + " and run without Bun.",
  "Embedded targets: Linux glibc ARM64 and x64, macOS ARM64 and x64, and Windows x64.",
  "",
  "The binaries retain the bounded native preview command, repository and tool coverage.",
  "The archive is private and intended for offline installation tests.",
  ...(productSidecarRehearsal ? ["The Linux ARM64 leaf includes its measured private V8 worker and input files."] : []),
  ...(productHybridRehearsal ? ["The Darwin ARM64 and Windows x64 leaves include their measured private V8 workers and input files."] : []),
  "",
].join("\n")) : undefined;
if (rehearsal || productRehearsal) {
  assert.equal(run([git, "rev-parse", "--verify", "HEAD"], checkout).toString().trim(), head);
  assert.deepEqual(launcher, run([git, "show", `${head}:scripts/native-preview-selector.mjs`], checkout));
  assert.deepEqual(license, run([git, "show", `${head}:apps/cli/LICENSE`], checkout));
}
const lockSchema = z.object({ lockfileVersion: z.literal(3), packages: z.record(z.unknown()) });
function readLock(directory: string, expected: string) {
  const raw = ordinaryFile(join(directory, "package-lock.json"));
  assert.equal(sha256(raw), expected, "consumer lock SHA-256");
  return lockSchema.parse(JSON.parse(raw.toString())).packages;
}
const lock = lockDirectory && expectedLockSha ? readLock(lockDirectory, expectedLockSha) : undefined;
const version = product.version;
const names = nativePreviewPlatforms.map(host => "semctx-native-preview-" + host);
if (lock) assert.deepEqual(Object.keys(lock).sort(), ["", ...[selectorName, ...names].map(name => "node_modules/" + name)].sort());
const entry = z.object({
  version: z.literal(version), resolved: z.string(), integrity: z.string().regex(/^sha512-[A-Za-z0-9+/]{86}==$/u),
});

const memberLimit = 64 * 1024 * 1024;
const monoLimit = 320 * 1024 * 1024;

async function hybridFiles(bytes: Buffer) {
  const block = 512;
  const header = Buffer.alloc(block);
  const sizes = new Map<string, number>();
  let headerBytes = 0;
  let remaining = 0;
  let decoded = 0;
  let trailer = 0;
  const decodedLimit = monoLimit + 128 * 1024;
  const gunzip = Readable.from([bytes]).pipe(createGunzip());
  try {
    for await (const chunk of gunzip as AsyncIterable<Buffer>) {
      decoded += chunk.length;
      assert(decoded <= decodedLimit, "hybrid tar exceeds its decoded size limit");
      let offset = 0;
      while (offset < chunk.length) {
        if (remaining > 0) {
          const skip = Math.min(remaining, chunk.length - offset);
          remaining -= skip;
          offset += skip;
          continue;
        }
        const take = Math.min(block - headerBytes, chunk.length - offset);
        chunk.copy(header, headerBytes, offset, offset + take);
        offset += take;
        headerBytes += take;
        if (headerBytes !== block) continue;
        headerBytes = 0;
        if (header.every(byte => byte === 0)) {
          trailer++;
          continue;
        }
        assert.equal(trailer, 0, "data after hybrid tar trailer");
        assert.equal(header.subarray(257, 262).toString("ascii"), "ustar", "expected hybrid ustar header");
        assert(header[156] === 0 || header[156] === 48, "hybrid tar member must be a regular file");
        const field = (start: number, length: number) => header.subarray(start, start + length).toString("utf8").split("\0")[0];
        const prefix = field(345, 155);
        const name = (prefix ? prefix + "/" : "") + field(0, 100);
        assert(/^package\/(?:[A-Za-z0-9._-]+\/)*[A-Za-z0-9._-]+$/u.test(name)
          && !name.split("/").some(part => part === "." || part === ".."), "invalid hybrid tar member path");
        assert(!sizes.has(name), "duplicate hybrid tar member: " + name);
        const octal = field(124, 12)?.trim();
        assert(octal && /^[0-7]{1,11}$/u.test(octal), "invalid hybrid tar member size");
        const size = Number.parseInt(octal, 8);
        assert(size <= memberLimit, "hybrid tar member exceeds the size limit: " + name);
        assert(sizes.size < 128, "hybrid tar exceeds the member count limit");
        sizes.set(name, size);
        remaining = Math.ceil(size / block) * block;
      }
    }
  } finally {
    gunzip.destroy();
  }
  assert(headerBytes === 0 && remaining === 0 && trailer >= 2, "truncated hybrid tar");
  assert([...sizes.values()].reduce((sum, size) => sum + size, 0) <= monoLimit,
    "hybrid member bytes exceed the decoded limit");
  const files = await new Bun.Archive(bytes).files();
  assert.deepEqual([...files.keys()].sort(), [...sizes.keys()].sort(), "hybrid tar inventory differs");
  for (const [name, size] of sizes) assert.equal(files.get(name)?.size, size, "hybrid tar decoded length differs: " + name);
  return files;
}

async function archiveMembers(directory: string, name: string, locked: z.infer<typeof entry>) {
  const filename = `${name}-${version}.tgz`;
  assert.equal(locked.resolved, "file:" + filename);
  const archive = join(directory, filename);
  if (productSidecarRehearsal || productHybridRehearsal) assert(lstatSync(archive).size <= 64 * 1024 * 1024, "platform tarball exceeds the existing rehearsal limit");
  const bytes = ordinaryFile(archive);
  assert.equal(integrity(bytes), locked.integrity, name + " archive integrity");
  return productHybridRehearsal ? hybridFiles(bytes) : new Bun.Archive(bytes).files();
}
async function member(files: Awaited<ReturnType<typeof archiveMembers>>, name: string, expectedSize?: number) {
  const found = files.get("package/" + name);
  assert(found, "missing package member " + name);
  if (expectedSize !== undefined) assert.equal(found.size, expectedSize, "worker sidecar size mismatch: " + name);
  return Buffer.from(await found.arrayBuffer());
}

if (lock && lockDirectory) {
  const optionalDependencies = Object.fromEntries(names.map(name => [name, version]));
  const selectorBin = { semctx: "cli.mjs", "semctx-mcp": "mcp.mjs" };
  const selector = entry.extend({ bin: z.record(z.string()), optionalDependencies: z.record(z.string()) })
    .strict().parse(lock["node_modules/" + selectorName]);
  assert.deepEqual(selector.bin, selectorBin);
  assert.deepEqual(selector.optionalDependencies, optionalDependencies);
  const selectorFiles = await archiveMembers(lockDirectory, selectorName, selector);
  assert.deepEqual([...selectorFiles.keys()].sort(), ["package/cli.mjs", "package/launch.mjs", "package/mcp.mjs", "package/package.json"]);
}

const hex = z.string().regex(/^[a-f0-9]{64}$/u);
const installedFields = z.object({ npmLockSha256: hex, npmIntegrity: entry.shape.integrity });
const cargoLock = productRehearsal ? sha256(run([git, "show", `${head}:rust/app/Cargo.lock`], checkout)) : undefined;

function productArchive(directory: string, name: string, os: string, cpu: string) {
  assert(lstatSync(directory).isDirectory(), "expected an ordinary product input directory");
  const raw: unknown = JSON.parse(ordinaryFile(join(directory, "product.json")).toString());
  const { npmLockSha256, npmIntegrity, ...buildReceipt } = installedFields.passthrough().parse(raw);
  const host = `${os}-${cpu}`;
  const schema = productHybridRehearsal && host === "darwin-arm64" ? darwinV8ProductReceiptSchema
    : productHybridRehearsal && host === "win32-x64" ? windowsV8ProductReceiptSchema
      : "producerLibc" in buildReceipt ? gnu217ProductReceiptSchema : productReceiptSchema;
  const receipt = schema.parse(buildReceipt);
  const receiptField = schema === darwinV8ProductReceiptSchema ? "semctxDarwinV8ProductPreview"
    : schema === windowsV8ProductReceiptSchema ? "semctxWindowsV8ProductPreview"
      : schema === gnu217ProductReceiptSchema ? "semctxGnu217ProductPreview" : "semctxProductPreview";
  if ("producerLibc" in receipt && receipt.producerLibc !== undefined) {
    assert.equal(`${os}-${cpu}`, "linux-arm64");
    assert.equal(receipt.tree, run([git!, "rev-parse", `${head}^{tree}`], checkout).toString().trim());
    assert.equal(receipt.bunLockSha256, sha256(run([git!, "show", `${head}:bun.lock`], checkout)));
  }
  if (receipt.v8 && "sourceHead" in receipt.v8) {
    assert.equal(receipt.v8.sourceTree, run([git!, "rev-parse", `${head}^{tree}`], checkout).toString().trim());
  }
  if (!(productHybridRehearsal && host === sidecarHost)) {
    assert.equal(receipt.v8 !== undefined,
      productSidecarRehearsal && host === sidecarHost || productHybridRehearsal && (host === "darwin-arm64" || host === "win32-x64"),
      "unexpected worker sidecar profile for " + host);
  }
  const arch = cpu === "arm64" ? "aarch64" : "x86_64";
  const family = os === "darwin" ? "apple-darwin" : os === "win32" ? "pc-windows-msvc" : "unknown-linux-gnu";
  assert.equal(receipt.target, arch + "-" + family);
  assert.equal(receipt.head, head);
  assert.equal(receipt.cargoLockSha256, cargoLock);
  const packages = readLock(directory, npmLockSha256);
  const coordinate = "node_modules/" + name;
  assert.deepEqual(Object.keys(packages).sort(), ["", coordinate]);
  const locked = entry.parse(packages[coordinate]);
  assert.equal(locked.integrity, npmIntegrity);
  return { locked, receipt, npmReceipt: { npmLockSha256, npmIntegrity }, receiptField, schema };
}

const expectedIndex = '#!/usr/bin/env node\nimport { launchEmbeddedCli } from "./launch.mjs";\nlaunchEmbeddedCli();\n';
const mcpBin = "dist/mcp.js";
const mcpEntry = '#!/usr/bin/env node\nimport { launchEmbeddedMcp } from "./launch.mjs";\nlaunchEmbeddedMcp();\n';
const scratch = mkdtempSync(join(dirname(output), ".semctx-embedded-"));
try {
  const staged = join(scratch, "package-source");
  const archives = join(scratch, "artifacts");
  mkdirSync(join(staged, "dist"), { recursive: true });
  mkdirSync(archives);
  const manifest = {
    name: product.name, version, private: true, type: "module", license: product.license,
    ...(rehearsal || productRehearsal ? { ...publicMetadata.parse(productSource), gitHead: head } : {}),
    engines: { node: nodeEngine }, bin: { ...product.bin, "semctx-mcp": "./" + mcpBin }, files: ["dist", "LICENSE", "NOTICE", ...(readme ? ["README.md"] : [])],
  };
  let payloadBytes = 0;
  function writePayload(path: string, data: string | Buffer, options?: { mode: number }): void {
    if (productHybridRehearsal) {
      payloadBytes += typeof data === "string" ? Buffer.byteLength(data) : data.length;
      assert(payloadBytes <= monoLimit, "staged hybrid payload exceeds the aggregate size limit");
    }
    writeFileSync(path, data, options);
  }
  writePayload(join(staged, "package.json"), JSON.stringify(manifest) + "\n");
  writePayload(join(staged, "LICENSE"), license);
  writePayload(join(staged, "NOTICE"), notice);
  if (readme) writePayload(join(staged, "README.md"), readme);
  writePayload(join(staged, bin), expectedIndex, { mode: 0o755 });
  writePayload(join(staged, mcpBin), mcpEntry, { mode: 0o755 });
  writePayload(join(staged, "dist", "launch.mjs"), launcher);
  const payloads = [];
  const productInputs = [];
  const sidecarMembers = new Map<string, { size: number; sha256: string }>();
  for (const host of nativePreviewPlatforms) {
    const [os, cpu] = host.split("-");
    assert(os && cpu);
    const name = "semctx-native-preview-" + host;
    const libc = os === "linux" ? z.literal("glibc") : z.undefined();
    const productDirectory = productRehearsal && receiptRoot ? resolve(receiptRoot, host) : undefined;
    const productInput = productDirectory ? productArchive(productDirectory, name, os, cpu) : undefined;
    const locked = productInput?.locked ?? entry.extend({
      optional: z.literal(true), os: z.tuple([z.literal(os)]), cpu: z.tuple([z.literal(cpu)]), libc,
    }).strict().parse(lock?.["node_modules/" + name]);
    if (rehearsal && receiptRoot) {
      const producer = resolve(receiptRoot, host);
      run([process.execPath, join(checkout, "scripts/check-installed-native-preview-selector.ts"),
        "--verify-receipt", producer, head, host], checkout);
      const receipt = z.object({ version: z.literal(version), integrity: z.literal(locked.integrity) });
      receipt.parse(JSON.parse(ordinaryFile(join(producer, "receipt.json")).toString()));
    }
    const archiveDirectory = productDirectory ?? lockDirectory;
    assert(archiveDirectory);
    const files = await archiveMembers(archiveDirectory, name, locked);
    const executable = "semctx" + (os === "win32" ? ".exe" : "");
    const alias = "semctx-mcp" + (os === "win32" ? ".exe" : "");
    const runtime = Object.entries(productInput?.receipt.v8?.runtime ?? {});
    const manifestFiles = [executable, alias, MCP_CONFIG_NAME, "LICENSE", "NOTICE", ...runtime.map(([name]) => name)];
    assert.deepEqual([...files.keys()].sort(), [...manifestFiles, "package.json"].map(file => "package/" + file).sort());
    const platform = z.object({
      name: z.literal(name), version: z.literal(version), private: z.literal(true), license: z.literal(product.license),
      os: z.tuple([z.literal(os)]), cpu: z.tuple([z.literal(cpu)]), libc, files: z.array(z.string()),
      ...(productInput ? {
        description: z.literal("Local Semctx native preview"),
        bin: z.object({ semctx: z.literal(executable), "semctx-mcp": z.literal(alias) }).strict(),
        [productInput.receiptField]: productInput.schema,
      } : {}),
    }).strict().parse(JSON.parse((await member(files, "package.json")).toString()));
    assert.deepEqual([...platform.files].sort(), [...manifestFiles].sort());
    assert.deepEqual(await member(files, "LICENSE"), license);
    const suppliedNotice = await member(files, "NOTICE");
    if (productInput) {
      assert.deepEqual(Reflect.get(platform, productInput.receiptField), productInput.receipt);
      const noticePath = "dist/native/" + host + "/NOTICE";
      mkdirSync(dirname(join(staged, noticePath)), { recursive: true });
      writePayload(join(staged, noticePath), suppliedNotice);
      productInputs.push({ host, ...productInput.receipt, ...productInput.npmReceipt, noticePath, noticeSha256: sha256(suppliedNotice) });
    } else {
      assert.deepEqual(suppliedNotice, notice);
    }
    const bytes = await member(files, executable);
    assert(bytes.length > 0);
    if (productInput) assert.equal(sha256(bytes), productInput.receipt.artifactSha256);
    assert.deepEqual(await member(files, alias), bytes);
    const pathname = `dist/native/${host}/${executable}`;
    mkdirSync(dirname(join(staged, pathname)), { recursive: true });
    writePayload(join(staged, pathname), bytes, { mode: 0o755 });
    for (const [name, measured] of runtime) {
      const data = await member(files, name, measured.size);
      assert.equal(sha256(data), measured.sha256, "worker sidecar digest mismatch: " + name);
      const path = `dist/native/${host}/${name}`;
      mkdirSync(dirname(join(staged, path)), { recursive: true });
      writePayload(join(staged, path), data, { mode: name === "libexec/v8-overlay" || name === "libexec/semctx-v8-diagnostic.exe" ? 0o755 : 0o644 });
      sidecarMembers.set(path, measured);
    }
    payloads.push({ host, path: pathname, sha256: sha256(bytes), platformArchiveIntegrity: locked.integrity });
  }
  const filename = `${product.name}-${version}.tgz`;
  const packedSchema = z.tuple([z.object({ filename: z.literal(filename), integrity: z.string(), name: z.literal(product.name), version: z.literal(version) })]);
  const [packed] = packedSchema.parse(JSON.parse(run([
    npm, "pack", "--offline", "--ignore-scripts", "--json", "--pack-destination", archives, staged,
  ], scratch).toString()));
  const packedPath = join(archives, filename);
  if (productSidecarRehearsal || productHybridRehearsal) assert(lstatSync(packedPath).size <= 320 * 1024 * 1024, "mono-tar exceeds the existing rehearsal limit");
  const tarball = ordinaryFile(packedPath);
  assert.equal(integrity(tarball), packed.integrity);
  const contents = await (productHybridRehearsal ? hybridFiles(tarball) : new Bun.Archive(tarball).files());
  assert.deepEqual([...contents.keys()].sort(), [
    "package.json", "LICENSE", "NOTICE", ...(readme ? ["README.md"] : []), bin, mcpBin, "dist/launch.mjs", ...payloads.map(payload => payload.path),
    ...productInputs.map(input => input.noticePath), ...sidecarMembers.keys(),
  ].map(path => "package/" + path).sort());
  assert.deepEqual(JSON.parse((await member(contents, "package.json")).toString()) as unknown, manifest);
  for (const payload of payloads) assert.equal(sha256(await member(contents, payload.path)), payload.sha256);
  for (const input of productInputs) assert.equal(sha256(await member(contents, input.noticePath)), input.noticeSha256);
  for (const [path, measured] of sidecarMembers) {
    const data = await member(contents, path);
    assert.equal(data.length, measured.size, path);
    assert.equal(sha256(data), measured.sha256, path);
  }
  assert.deepEqual(await member(contents, "LICENSE"), license);
  assert.deepEqual(await member(contents, "NOTICE"), notice);
  if (readme) assert.deepEqual(await member(contents, "README.md"), readme);
  assert.deepEqual(await member(contents, "dist/launch.mjs"), launcher);
  assert.equal((await member(contents, bin)).toString(), expectedIndex);
  assert.equal((await member(contents, mcpBin)).toString(), mcpEntry);
  const receiptFilename = productHybridRehearsal ? "hybrid-product-receipt.json" : productSidecarRehearsal ? "sidecar-receipt.json" : productRehearsal ? "product-receipt.json" : "receipt.json";
  const inputs = productHybridRehearsal ? { hybridProductInputs: productInputs }
    : productSidecarRehearsal ? { sidecarProductInputs: productInputs }
    : productRehearsal ? { productInputs } : { selectorLockSha256: expectedLockSha };
  writeFileSync(join(archives, receiptFilename), JSON.stringify({
    payloadHead: head, ...inputs,
    launcherSha256: sha256(launcher), archiveSha256: sha256(tarball),
    integrity: packed.integrity, payloads, licenseSha256: sha256(license), noticeSha256: sha256(notice),
  }, null, 2) + "\n");
  mkdirSync(output);
  try {
    renameSync(archives, output);
  } catch (error) {
    rmdirSync(output);
    throw error;
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
