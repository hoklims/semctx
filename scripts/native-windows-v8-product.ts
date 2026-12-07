import { deepEqual, equal } from "node:assert/strict";
import { constants, copyFileSync, lstatSync, mkdirSync, realpathSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { z } from "../packages/core/node_modules/zod";

export const windowsV8Target = "x86_64-pc-windows-msvc";
export const windowsV8Feature = "typescript-v8-windows-direct-record-preview";
const windowsV8Flag = "--private-windows-v8-input";
export const workerPath = "libexec/semctx-v8-diagnostic.exe";
const noticeDirectory = "rust/legacy-typescript-preview/tests/native-v8-windows";
const noticeManifest = "libexec/v8-notice-sources.json";
const inputs = "libexec/v8-inputs/";
const host = "libexec/v8-host-assets/";
const hostNames = ["builtin-modules.json", "compiler.js", "crypto.js", "fs.js", "globals.js", "posix.js", "runtime-setup.js", "win32.js"] as const;
const notices = "libexec/v8-notices/";
const noticeNames = ["wrapper-LICENSE", "v8-LICENSE", "icu-LICENSE", "abseil-LICENSE", "fp16-LICENSE", "v8-inspector-LICENSE"] as const;
const sha256 = z.string().regex(/^[0-9a-f]{64}$/u);
const noticeAudit = z.object({
  scope: z.literal("partial-worker-source-notices"),
  files: z.array(z.object({
    file: z.enum(noticeNames), source: z.string().url(), sha256,
    transferEncoding: z.enum(["raw", "base64 decoded"]).optional(),
  }).strict()).length(noticeNames.length),
}).strict();
const gitHash = z.string().regex(/^[0-9a-f]{40}$/u);
const measured = (max: number) => z.object({size: z.number().int().positive().max(max), sha256}).strict();
const mib = 1024 * 1024;
const runtime = z.object({
  [workerPath]: measured(64 * mib),
  "libexec/v8-inputs/analyzer.js": measured(32 * mib),
  "libexec/v8-inputs/sdk.json": measured(32 * mib),
  "libexec/v8-inputs/typescript.js": measured(32 * mib),
  ...Object.fromEntries(hostNames.map(name => [host + name, measured(32 * mib)])) as Record<`${typeof host}${typeof hostNames[number]}`, ReturnType<typeof measured>>,
  [noticeManifest]: measured(64 * 1024),
  ...Object.fromEntries(noticeNames.map(name => [notices + name, measured(mib)])) as Record<`${typeof notices}${typeof noticeNames[number]}`, ReturnType<typeof measured>>,
}).strict();
const references = ["bun.stdout", "bun.stderr", "bun.exit", "verification-state.json", "sqlite-rows.json"] as const;
const referenceSchema = z.object({
  "bun.stdout": measured(32 * mib), "bun.stderr": z.object({size: z.number().int().min(0).max(32 * mib), sha256}).strict(),
  "bun.exit": measured(32), "verification-state.json": measured(32 * mib), "sqlite-rows.json": measured(32 * mib),
}).strict();
export const windowsV8InputSchema = z.object({
  schemaVersion: z.literal(1), profile: z.literal("windows-x64-v8-prebuild"),
  target: z.literal(windowsV8Target), sourceHead: gitHash, sourceTree: gitHash,
  hostAssetManifestSha256: sha256, noticeAuditSha256: sha256, runtime, reference: referenceSchema,
}).strict().refine(value => value.noticeAuditSha256 === value.runtime[noticeManifest].sha256, "V8 notice audit digest differs");
export type WindowsV8Input = z.infer<typeof windowsV8InputSchema>;

const digest = (data: Uint8Array) => new Bun.CryptoHasher("sha256").update(data).digest("hex");

function measuredFile(path: string, limit: number, allowEmpty = false) {
  const info = lstatSync(path);
  if (!info.isFile() || (!allowEmpty && info.size === 0) || info.size > limit) throw new Error("invalid V8 input file: " + path);
  const bytes = readFileSync(path);
  equal(bytes.length, info.size);
  return {size: bytes.length, sha256: digest(bytes)};
}

function requireWindowsPe(path: string) {
  const bytes = readFileSync(path);
  if (bytes.length < 64 || bytes.toString("ascii", 0, 2) !== "MZ") throw new Error("expected Windows PE worker");
  const header = bytes.readUInt32LE(60);
  if (header < 64 || header + 26 > bytes.length || bytes.readUInt32LE(header) !== 0x4550
    || bytes.readUInt16LE(header + 4) !== 0x8664 || bytes.readUInt16LE(header + 24) !== 0x20b) {
    throw new Error("expected Windows x64 PE32+ worker");
  }
}

function verifyReference(directory: string, input: WindowsV8Input): void {
  if (!lstatSync(directory).isDirectory()) throw new Error("expected ordinary Windows V8 reference directory");
  deepEqual(readdirSync(directory).sort(), [...references].sort());
  for (const name of references) {
    deepEqual(measuredFile(join(directory, name), input.reference[name].size, name === "bun.stderr"), input.reference[name],
      "Windows V8 Bun first-record reference differs: " + name);
  }
}

function gitCoordinates(root: string) {
  const git = Bun.which("git");
  if (!git) throw new Error("expected Git for Windows V8 source identity");
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !name.toUpperCase().startsWith("GIT_")));
  const read = (...args: string[]) => {
    const result = Bun.spawnSync([git, "--no-replace-objects", ...args],
      {cwd: root, env, stdout: "pipe", stderr: "pipe", timeout: 30_000});
    if (result.exitCode !== 0) throw new Error(result.stderr.toString() || "could not read Windows V8 source identity");
    return result.stdout;
  };
  equal(read("rev-parse", "--show-prefix").toString().trim(), "", "expected source checkout root");
  equal(read("status", "--porcelain=v1", "--untracked-files=all", "--ignore-submodules=none").length, 0,
    "expected clean Windows V8 source checkout");
  const tracked = read("ls-files", "-v", "-z").toString().split("\0");
  if (tracked.some(entry => entry !== "" && !entry.startsWith("H "))) {
    throw new Error("Windows V8 source checkout has hidden or unmerged paths");
  }
  return {
    sourceHead: gitHash.parse(read("rev-parse", "--verify", "HEAD").toString().trim()),
    sourceTree: gitHash.parse(read("rev-parse", "--verify", "HEAD^{tree}").toString().trim()),
    blob: (head: string, path: string) => read("show", `${head}:${path}`),
  };
}

export function requireWindowsV8PrivateOutput(root: string, output: string): void {
  const checkout = realpathSync.native(root);
  const target = join(realpathSync.native(dirname(resolve(output))), basename(output));
  const path = relative(checkout, target);
  if (!isAbsolute(path) && path !== ".." && !path.startsWith(".." + sep)) {
    throw new Error("Windows V8 output must be outside the source checkout");
  }
}

export function splitWindowsV8Args(args: string[]) {
  if (args[0] !== windowsV8Flag) return { args, v8Args: [] };
  const [, directory, receipt, rawSha] = args;
  if (!directory || !receipt || !rawSha || !sha256.safeParse(rawSha).success) {
    throw new Error("expected --private-windows-v8-input <assets> <receipt> <sha256>");
  }
  return { args: args.slice(4), v8Args: args.slice(0, 4), coordinates: { directory, receipt, digest: rawSha } };
}

export function verifyWindowsV8ProductAssets(directory: string, input: WindowsV8Input, source?: string): void {
  for (const [prefix, names] of [
    ["libexec/", ["semctx-v8-diagnostic.exe", "v8-inputs", "v8-host-assets", "v8-notices", "v8-notice-sources.json"]],
    [host, hostNames],
    [inputs, Object.keys(runtime.shape).filter(name => name.startsWith(inputs)).map(name => basename(name))],
    [notices, Object.keys(runtime.shape).filter(name => name.startsWith(notices)).map(name => basename(name))],
  ] as const) {
    const path = join(directory, prefix);
    if (!lstatSync(path).isDirectory()) throw new Error("unexpected V8 runtime directory: " + path);
    deepEqual(readdirSync(path).sort(), [...names].sort(), "unexpected V8 runtime inventory: " + path);
  }
  for (const [name, value] of Object.entries(input.runtime)) {
    const path = join(directory, name);
    deepEqual(measuredFile(path, value.size), value, "Windows V8 member differs: " + name);
  }
  const audit = noticeAudit.parse(JSON.parse(readFileSync(join(directory, noticeManifest), "utf8")));
  deepEqual(audit.files.map(({ file }) => file).sort(), [...noticeNames].sort(), "Windows V8 notice inventory differs");
  for (const { file, sha256 } of audit.files) {
    equal(input.runtime[`${notices}${file}`].sha256, sha256, "Windows V8 notice source pin differs: " + file);
  }
  requireWindowsPe(join(directory, workerPath));
  const manifest = hostNames.map(name => input.runtime[`${host}${name}`].sha256 + " " + name + "\n").join("");
  equal(digest(Buffer.from(manifest)), input.hostAssetManifestSha256, "Windows V8 host asset inventory differs");
  if (source !== undefined) {
    const current = gitCoordinates(source);
    equal(input.sourceHead, current.sourceHead, "Windows V8 source HEAD differs");
    equal(input.sourceTree, current.sourceTree, "Windows V8 source tree differs");
    const portablePins = new Map(current.blob(input.sourceHead, "rust/legacy-typescript-preview/producer-inputs")
      .toString().trim().split(/\r?\n/u).map(line => {
        const [pin, file] = line.split(" ");
        return [file, pin] as const;
      }));
    for (const name of ["analyzer.js", "sdk.json", "typescript.js"] as const) {
      equal(input.runtime[`${inputs}${name}`].sha256, portablePins.get(name), "Windows V8 frozen producer pin differs: " + name);
    }
    equal(input.noticeAuditSha256, digest(current.blob(input.sourceHead, noticeDirectory + "/notice-sources.json")));
    for (const name of noticeNames) {
      equal(input.runtime[`${notices}${name}`].sha256, digest(current.blob(input.sourceHead, noticeDirectory + "/notices/" + name)));
    }
  }
}

export function readWindowsV8Input(coordinates: { directory: string; receipt: string; digest: string }, target: string | undefined, root: string) {
  equal(target, windowsV8Target, "private Windows V8 input requires the x64 product target");
  const { directory, receipt } = coordinates;
  equal(measuredFile(receipt, 64 * 1024).sha256, coordinates.digest, "Windows V8 receipt digest differs");
  const raw = readFileSync(receipt);
  equal(digest(raw), coordinates.digest);
  const input = windowsV8InputSchema.parse(JSON.parse(raw.toString()));
  if (!lstatSync(directory).isDirectory()) throw new Error("expected ordinary Windows V8 input directory");
  deepEqual(readdirSync(directory), ["libexec"]);
  verifyWindowsV8ProductAssets(directory, input, root);
  verifyReference(join(dirname(receipt), "reference"), input);
  return { directory: resolve(directory), receipt: input };
}

export function copyWindowsV8ProductAssets(source: string, destination: string, input: WindowsV8Input): void {
  verifyWindowsV8ProductAssets(source, input);
  for (const member of Object.keys(input.runtime)) {
    const path = join(destination, member);
    mkdirSync(dirname(path), {recursive: true});
    copyFileSync(join(source, member), path, constants.COPYFILE_EXCL);
  }
  verifyWindowsV8ProductAssets(destination, input);
}

if (import.meta.main) {
  const [mode, root, worker, hostAssets, frozen, reference, destination, expectedHead, observedSize, observedSha, observedHostSha, observedReferenceSha, ...extra] =
    process.argv.slice(2);
  if (mode !== "--prepare" || !root || !worker || !hostAssets || !reference || !frozen || !destination || !expectedHead
    || !observedSize || !/^[1-9][0-9]*$/u.test(observedSize) || extra.length) {
    throw new Error("expected --prepare <checkout> <PE-worker> <host-assets> <frozen-inputs> <reference> <new-output> <expected-head> <worker-bytes> <worker-sha256> <host-assets-sha256> <reference-sha256>");
  }
  const current = gitCoordinates(resolve(root));
  equal(current.sourceHead, expectedHead);
  requireWindowsV8PrivateOutput(root, destination);
  const observedWorker = measured(64 * mib).parse({size: Number(observedSize), sha256: observedSha});
  const hostAssetManifestSha256 = sha256.parse(observedHostSha);
  const referenceCoordinate = sha256.parse(observedReferenceSha);
  const assets = join(destination, "assets");
  if (!lstatSync(reference).isDirectory() || !lstatSync(hostAssets).isDirectory() || !lstatSync(frozen).isDirectory()) {
    throw new Error("expected ordinary Windows V8 producer directories");
  }
  deepEqual(readdirSync(hostAssets).sort(), [...hostNames], "unexpected Windows V8 host asset inventory");
  mkdirSync(destination);
  try {
    const measurements: Record<string, {size: number; sha256: string}> = {};
    for (const name of Object.keys(runtime.shape)) {
      const file = join(assets, name);
      mkdirSync(dirname(file), {recursive: true});
      if (name === workerPath || name.startsWith(inputs) || name.startsWith(host)) {
        const input = name === workerPath ? worker : join(name.startsWith(host) ? hostAssets : frozen, basename(name));
        measuredFile(input, name === workerPath ? 64 * mib : 32 * mib);
        copyFileSync(input, file, constants.COPYFILE_EXCL);
      } else {
        const path = noticeDirectory + (name === noticeManifest ? "/notice-sources.json" : "/notices/" + basename(name));
        writeFileSync(file, current.blob(current.sourceHead, path), {flag: "wx"});
      }
      measurements[name] = measuredFile(file, name === workerPath ? 64 * mib : 32 * mib);
    }
    deepEqual(measurements[workerPath], observedWorker, "Windows V8 worker differs from the observed bytes");
    const referenceDirectory = join(destination, "reference");
    mkdirSync(referenceDirectory);
    const referenceMeasurements = Object.fromEntries(references.map(name => {
      const source = join(reference, name);
      const measured = measuredFile(source, 32 * mib, name === "bun.stderr");
      copyFileSync(source, join(referenceDirectory, name), constants.COPYFILE_EXCL);
      return [name, measured];
    }));
    const referenceManifest = references.map(name => referenceMeasurements[name]?.sha256 + " " + name + "\n").join("");
    equal(digest(Buffer.from(referenceManifest)), referenceCoordinate, "Windows V8 first-record reference inventory differs");
    const input = windowsV8InputSchema.parse({
      schemaVersion: 1, profile: "windows-x64-v8-prebuild", target: windowsV8Target,
      sourceHead: current.sourceHead, sourceTree: current.sourceTree, hostAssetManifestSha256, reference: referenceMeasurements,
      noticeAuditSha256: measurements[noticeManifest]?.sha256, runtime: measurements,
    });
    verifyWindowsV8ProductAssets(assets, input, resolve(root));
    verifyReference(referenceDirectory, input);
    const raw = Buffer.from(JSON.stringify(input) + "\n");
    writeFileSync(join(destination, "receipt.json"), raw, {flag: "wx"});
    console.log(digest(raw));
  } catch (error) {
    rmSync(destination, {recursive: true, force: true});
    throw error;
  }
}
