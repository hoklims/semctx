import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { constants, copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { MCP_CONFIG_NAME, nativePreviewHost, nativePreviewTarget } from "./semctx-mcp-config.mjs";

const source = resolve(import.meta.dir, "..");
const members = ["LICENSE", "NOTICE", "package.json", "semctx", MCP_CONFIG_NAME, "semctx-mcp"].sort();
const receiptName = "producer.json";

function manifest(directory: string, head: string) {
  assert(process.platform === "linux" && (process.arch === "arm64" || process.arch === "x64"));
  assert.match(head, /^[a-f0-9]{40}$/u);
  assert(lstatSync(directory).isDirectory(), "expected an ordinary preview directory");
  assert.deepEqual(readdirSync(directory).sort(), members, "expected exactly the plain preview members");
  const files = Object.fromEntries(members.map((name) => {
    const file = join(directory, name);
    assert(lstatSync(file).isFile(), "expected an ordinary preview member: " + name);
    return [name, createHash("sha256").update(readFileSync(file)).digest("hex")];
  }));
  assert.equal(files.semctx, files["semctx-mcp"], "expected identical native aliases");
  return JSON.stringify({ head, platform: nativePreviewHost, target: nativePreviewTarget,
    profile: "cargo-release-locked-native-only", producerLibc: "glibc 2.17", files }, null, 2) + "\n";
}

export function copyGnu217Preview(handoff: string, destination: string, head: string) {
  assert(lstatSync(handoff).isDirectory(), "expected an ordinary handoff directory");
  assert.deepEqual(readdirSync(handoff).sort(), ["package", receiptName]);
  const directory = join(handoff, "package");
  const receipt = join(handoff, receiptName);
  assert(lstatSync(receipt).isFile(), "expected an ordinary producer receipt");
  const expected = readFileSync(receipt, "utf8");
  assert.equal(manifest(directory, head), expected, "GNU 2.17 producer receipt mismatch");
  mkdirSync(destination);
  for (const name of members) copyFileSync(join(directory, name), join(destination, name), constants.COPYFILE_EXCL);
  assert.equal(manifest(destination, head), expected, "GNU 2.17 copied preview mismatch");
}

if (import.meta.main) {
  const [output, ...extra] = process.argv.slice(2);
  assert(output && extra.length === 0, "usage: bun scripts/native-preview-gnu217-handoff.ts <new-handoff-directory>");
  function run(args: string[]) {
    const result = Bun.spawnSync(args, { cwd: source, stderr: "inherit" });
    assert.equal(result.exitCode, 0, args.join(" "));
    return result.stdout.toString().trimEnd();
  }
  function cleanHead() {
    assert.equal(run(["git", "--no-optional-locks", "-c", "core.fsmonitor=false",
      "status", "--porcelain=v1", "--untracked-files=normal"]), "", "GNU 2.17 producer requires a clean source checkout");
    return run(["git", "rev-parse", "--verify", "HEAD"]);
  }
  assert.equal(Bun.version, "1.4.3");
  assert.equal(run(["getconf", "GNU_LIBC_VERSION"]), "glibc 2.17");
  const rust = run(["rustc", "-Vv"]).split("\n");
  assert(rust.includes("release: 1.95.0") && rust.includes(`host: ${nativePreviewTarget}`));
  const head = cleanHead();
  const destination = resolve(output);
  const staging = mkdtempSync(join(dirname(destination), ".semctx-gnu217-"));
  try {
    const handoff = join(staging, "handoff");
    mkdirSync(handoff);
    const directory = join(handoff, "package");
    const result = Bun.spawnSync([process.execPath, join(import.meta.dir, "build-native-preview-package.ts"), directory],
      { cwd: source, stdout: "inherit", stderr: "inherit", timeout: 1_800_000 });
    assert.equal(result.exitCode, 0, "plain native package build");
    assert.equal(cleanHead(), head);
    writeFileSync(join(handoff, receiptName), manifest(directory, head), { flag: "wx" });
    mkdirSync(destination);
    try {
      renameSync(handoff, destination);
    } catch (error) {
      rmSync(destination);
      throw error;
    }
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}
