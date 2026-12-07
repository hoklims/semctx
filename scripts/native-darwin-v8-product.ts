import { deepEqual, equal } from "node:assert/strict";
import { constants, copyFileSync, linkSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";

export const darwinV8Target = "aarch64-apple-darwin";
export const darwinV8Feature = "typescript-v8-darwin-closed-ordinary-record-preview";
const darwinV8Flag = "--private-darwin-v8-input";
export const workerPath = "libexec/v8-overlay";
const noticeDirectory = "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/darwin-arm64-notices";
const noticeNames = [
  "wrapper-LICENSE",
  "v8-LICENSE",
  "icu-LICENSE",
  "FP16-LICENSE",
  "abseil-LICENSE",
  "diplomat-runtime-LICENSE-APACHE",
  "diplomat-runtime-LICENSE-MIT",
  "dragonbox-LICENSE-Apache2-LLVM",
  "dragonbox-LICENSE-Boost",
  "fast_float-LICENSE-APACHE",
  "fast_float-LICENSE-BOOST",
  "fast_float-LICENSE-MIT",
  "highway-LICENSE",
  "inspector-LICENSE",
  "num-traits-LICENSE-APACHE",
  "num-traits-LICENSE-MIT",
  "simdutf-LICENSE",
  "temporal-capi-LICENSE-APACHE",
  "temporal-capi-LICENSE-MIT",
  "temporal-192ea857d1bff2b87c174de36cbae5c173234726c6b8eceab9790a535d7dbc95.txt",
  "temporal-23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3.txt",
  "temporal-3823dda7cf046602f4b4e77ec8e227863dc4736037cc85bb33d9f19febe16bb7.txt",
  "temporal-5e05b024f653a5ce199e77cbbbd42fb5553562ec714b819421ed0c3e552a75d7.txt",
  "temporal-62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a.txt",
  "temporal-7576269ea71f767b99297934c0b2367532690f8c4badc695edf8e04ab6a1e545.txt",
  "temporal-9ebf8c4cc0b735ca13a766451f7b8097db3185975ceb2ba94b5abf439156a91f.txt",
  "temporal-f367c1b8e1aa262435251e442901da4607b4650e0e63a026f5044473ecfb90f2.txt",
] as const;
const temporalSupplement = "temporal-runtime-sources.json";
const noticeManifest = "libexec/v8-notice-sources.json";
const inputs = "libexec/v8-inputs/";
const notices = "libexec/v8-notices/";
const sha256 = z.string().regex(/^[0-9a-f]{64}$/u);
const gitHash = z.string().regex(/^[0-9a-f]{40}$/u);
const noticeFile = z.enum(noticeNames);
const noticeAudit = z.object({
  scope: z.literal("partial-worker-source-notices"),
  target: z.literal(darwinV8Target),
  rustyV8Release: z.object({version: z.string(), archive: z.string(), sha256}).strict(),
  externalIcuData: z.object({source: z.string().url(), sha256}).strict(),
  temporalSupplementSha256: sha256,
  files: z.array(z.object({ file: noticeFile, component: z.string(), source: z.string().url(), sha256,
    archiveMember: z.string().optional(), archiveSha256: sha256.optional() }).strict()).length(noticeNames.length),
}).strict();
const measured = (max: number) => z.object({size: z.number().int().positive().max(max), sha256}).strict();
const mib = 1024 * 1024;
const noticeMeasurements = Object.fromEntries(noticeNames.map(name => [notices + name, measured(mib)])) as Record<
  `${typeof notices}${typeof noticeNames[number]}`, ReturnType<typeof measured>
>;
const runtime = z.object({
  [workerPath]: measured(64 * mib),
  "libexec/v8-inputs/analyzer.js": measured(32 * mib),
  "libexec/v8-inputs/sdk.json": measured(32 * mib),
  "libexec/v8-inputs/typescript.js": measured(32 * mib),
  "libexec/v8-inputs/closed-claimless-proof.js": measured(32 * mib),
  "libexec/v8-inputs/closed-direct-types-proof.js": measured(32 * mib),
  [noticeManifest]: measured(64 * 1024),
  [`${notices}${temporalSupplement}`]: measured(64 * 1024),
  ...noticeMeasurements,
}).strict();
export const darwinV8InputSchema = z.object({
  schemaVersion: z.literal(1), profile: z.literal("darwin-arm64-v8-prebuild"),
  target: z.literal(darwinV8Target), sourceHead: gitHash, sourceTree: gitHash,
  workerCdHash: gitHash, noticeAuditSha256: sha256, runtime,
}).strict().refine(value => value.noticeAuditSha256 === value.runtime[noticeManifest].sha256, "V8 notice audit digest differs");
export type DarwinV8Input = z.infer<typeof darwinV8InputSchema>;

const digest = (data: Uint8Array) => new Bun.CryptoHasher("sha256").update(data).digest("hex");

function command(argv: string[], cwd?: string): Buffer {
  const result = Bun.spawnSync(argv, { cwd, stdout: "pipe", stderr: "pipe", timeout: 30_000 });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString() || "could not run " + argv[0]);
  return result.stdout;
}

function measuredFile(path: string, limit: number) {
  const info = lstatSync(path);
  if (!info.isFile() || info.size === 0 || info.size > limit) throw new Error("invalid V8 input file: " + path);
  const bytes = readFileSync(path);
  equal(bytes.length, info.size);
  return {size: bytes.length, sha256: digest(bytes)};
}

function signedWorker(path: string) {
  if (process.platform !== "darwin" || process.arch !== "arm64") throw new Error("expected native Darwin ARM64");
  equal(command(["/usr/bin/lipo", "-archs", path]).toString().trim(), "arm64");
  command(["/usr/bin/codesign", "--verify", "--strict", path]);
  const result = Bun.spawnSync(["/usr/bin/codesign", "-d", "--verbose=4", path], { timeout: 30_000 });
  equal(result.exitCode, 0);
  const matches = [...result.stderr.toString().matchAll(/^CDHash=([a-f0-9]{40})$/gmu)];
  equal(matches.length, 1, "expected one Darwin V8 CDHash");
  return gitHash.parse(matches[0]?.[1]);
}

function gitCoordinates(root: string) {
  const git = Bun.which("git");
  if (!git) throw new Error("expected Git for Darwin V8 source identity");
  const read = (...args: string[]) => command([git, "--no-replace-objects", ...args], root);
  equal(read("rev-parse", "--show-prefix").toString().trim(), "", "expected source checkout root");
  return {
    sourceHead: gitHash.parse(read("rev-parse", "--verify", "HEAD").toString().trim()),
    sourceTree: gitHash.parse(read("rev-parse", "--verify", "HEAD^{tree}").toString().trim()),
    blob: (head: string, path: string) => read("show", `${head}:${path}`),
  };
}

export function splitDarwinV8Args(args: string[]) {
  if (args[0] !== darwinV8Flag) return { args, v8Args: [] };
  const [, directory, receipt, rawSha] = args;
  if (!directory || !receipt || !rawSha || !sha256.safeParse(rawSha).success) {
    throw new Error("expected --private-darwin-v8-input <assets> <receipt> <sha256>");
  }
  return { args: args.slice(4), v8Args: args.slice(0, 4), coordinates: { directory, receipt, digest: rawSha } };
}

export function verifyDarwinV8ProductAssets(directory: string, input: DarwinV8Input, source?: string): void {
  for (const [prefix, names] of [
    ["libexec/", ["v8-overlay", "v8-inputs", "v8-notices", "v8-notice-sources.json"]],
    [inputs, Object.keys(runtime.shape).filter(name => name.startsWith(inputs)).map(name => basename(name))],
    [notices, Object.keys(runtime.shape).filter(name => name.startsWith(notices)).map(name => basename(name))],
  ] as const) {
    const path = join(directory, prefix);
    if (!lstatSync(path).isDirectory()) throw new Error("unexpected V8 runtime directory: " + path);
    deepEqual(readdirSync(path).sort(), [...names].sort(), "unexpected V8 runtime inventory: " + path);
  }
  for (const [name, value] of Object.entries(input.runtime)) {
    const path = join(directory, name);
    deepEqual(measuredFile(path, value.size), value, "Darwin V8 member differs: " + name);
    if (name === workerPath && !(lstatSync(path).mode & 0o100)) throw new Error("expected executable Darwin worker");
  }
  equal(signedWorker(join(directory, workerPath)), input.workerCdHash, "Darwin worker CDHash differs");
  if (source !== undefined) {
    const current = gitCoordinates(source);
    equal(input.sourceHead, current.sourceHead, "Darwin V8 source HEAD differs");
    equal(input.sourceTree, current.sourceTree, "Darwin V8 source tree differs");
    const portablePins = new Map(current.blob(input.sourceHead, "rust/legacy-typescript-preview/producer-inputs")
      .toString().trim().split(/\r?\n/u).map(line => {
        const [pin, file] = line.split(" ");
        return [file, pin] as const;
      }));
    for (const name of ["analyzer.js", "sdk.json", "typescript.js"] as const) {
      equal(input.runtime[`${inputs}${name}`].sha256, portablePins.get(name), "Darwin V8 frozen producer pin differs: " + name);
    }
    for (const name of ["closed-claimless-proof", "closed-direct-types-proof"] as const) {
      equal(input.runtime[`${inputs}${name}.js`].sha256, current.blob(input.sourceHead,
        "rust/legacy-typescript-preview/tests/native-v8-musl-arm64/driver/" + name + ".sha256").toString().trim());
    }
    const rawAudit = current.blob(input.sourceHead, noticeDirectory + "/notice-sources.json");
    equal(input.noticeAuditSha256, digest(rawAudit));
    const audit = noticeAudit.parse(JSON.parse(rawAudit.toString()));
    equal(audit.temporalSupplementSha256,
      digest(current.blob(input.sourceHead, noticeDirectory + "/notices/" + temporalSupplement)),
      "Darwin Temporal supplement source pin differs");
    equal(input.runtime[`${notices}${temporalSupplement}`].sha256, audit.temporalSupplementSha256,
      "Darwin packaged Temporal supplement differs");
    deepEqual(audit.files.map(({ file }) => file).sort(), [...noticeNames].sort());
    for (const {file, sha256} of audit.files) {
      equal(sha256, digest(current.blob(input.sourceHead, noticeDirectory + "/notices/" + file)), "Darwin notice source pin differs: " + file);
      equal(input.runtime[`${notices}${file}`].sha256, sha256, "Darwin packaged notice differs: " + file);
    }
  }
}

export function readDarwinV8Input(coordinates: { directory: string; receipt: string; digest: string }, target: string | undefined, root: string) {
  equal(target, darwinV8Target, "private Darwin V8 input requires the ARM64 product target");
  const { directory, receipt } = coordinates;
  equal(measuredFile(receipt, 64 * 1024).sha256, coordinates.digest, "Darwin V8 receipt digest differs");
  const raw = readFileSync(receipt);
  equal(digest(raw), coordinates.digest);
  const input = darwinV8InputSchema.parse(JSON.parse(raw.toString()));
  if (!lstatSync(directory).isDirectory()) throw new Error("expected ordinary Darwin V8 input directory");
  deepEqual(readdirSync(directory), ["libexec"]);
  verifyDarwinV8ProductAssets(directory, input, root);
  return { directory: resolve(directory), receipt: input };
}

export function copyDarwinV8ProductAssets(source: string, destination: string, input: DarwinV8Input): void {
  verifyDarwinV8ProductAssets(source, input);
  for (const member of Object.keys(input.runtime)) {
    const path = join(destination, member);
    mkdirSync(dirname(path), {recursive: true});
    copyFileSync(join(source, member), path, constants.COPYFILE_EXCL);
  }
  verifyDarwinV8ProductAssets(destination, input);
}

if (import.meta.main) {
  const [mode, root, worker, frozen, destination, expectedHead, observedSize, observedSha, observedCdHash, ...extra] =
    process.argv.slice(2);
  if (mode !== "--prepare" || !root || !worker || !frozen || !destination || !expectedHead
    || !observedSize || !/^[1-9][0-9]*$/u.test(observedSize) || extra.length) {
    throw new Error("expected --prepare <checkout> <signed-worker> <frozen-inputs> <new-output> <expected-head> <worker-bytes> <worker-sha256> <worker-cdhash>");
  }
  const current = gitCoordinates(resolve(root));
  equal(current.sourceHead, expectedHead);
  const observedWorker = measured(64 * mib).parse({size: Number(observedSize), sha256: observedSha});
  const workerCdHash = gitHash.parse(observedCdHash);
  const assets = join(destination, "assets");
  mkdirSync(destination);
  try {
    const measurements: Record<string, {size: number; sha256: string}> = {};
    for (const name of Object.keys(runtime.shape)) {
      const file = join(assets, name);
      mkdirSync(dirname(file), {recursive: true});
      if (name === workerPath || name.startsWith(inputs)) {
        const input = name === workerPath ? worker : join(frozen, basename(name));
        measuredFile(input, name === workerPath ? 64 * mib : 32 * mib);
        linkSync(input, file);
      } else {
        const path = noticeDirectory + (name === noticeManifest ? "/notice-sources.json" : "/notices/" + basename(name));
        writeFileSync(file, current.blob(current.sourceHead, path), {flag: "wx"});
      }
      measurements[name] = measuredFile(file, name === workerPath ? 64 * mib : 32 * mib);
    }
    deepEqual(measurements[workerPath], observedWorker, "Darwin V8 worker differs from the observed bytes");
    const input = darwinV8InputSchema.parse({
      schemaVersion: 1, profile: "darwin-arm64-v8-prebuild", target: darwinV8Target,
      sourceHead: current.sourceHead, sourceTree: current.sourceTree, workerCdHash,
      noticeAuditSha256: measurements[noticeManifest]?.sha256, runtime: measurements,
    });
    verifyDarwinV8ProductAssets(assets, input, resolve(root));
    const raw = Buffer.from(JSON.stringify(input) + "\n");
    writeFileSync(join(destination, "receipt.json"), raw, {flag: "wx"});
    console.log(digest(raw));
  } catch (error) {
    rmSync(destination, {recursive: true, force: true});
    throw error;
  }
}
