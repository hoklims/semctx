import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import cli from "../apps/cli/package.json";
import { selectorName } from "./build-native-preview-selector";
import { MCP_CONFIG_NAME } from "./semctx-mcp-config.mjs";

const targets = ["darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64"] as const;
const launchers = { semctx: "cli.mjs", "semctx-mcp": "mcp.mjs" } as const;
const [head, input, output, ...extra] = process.argv.slice(2);
assert(head && /^[a-f0-9]{40}$/u.test(head) && input && output && extra.length === 0,
  "usage: bun scripts/prepare-native-preview-selector-matrix.ts <head> <receipt-parent> <new-consumer>");
assert(process.platform !== "win32", "assemble the private lock on POSIX");
const npm = Bun.which("npm");
const tar = Bun.which("tar");
const git = Bun.which("git");
assert(npm && tar && git, "selector matrix assembler needs npm, tar and Git");
const source = resolve(import.meta.dir, "..");
const parent = resolve(input);
const destination = resolve(output);
assert(!existsSync(destination), "consumer directory already exists");

function run(args: string[], cwd: string) {
  const operation = Bun.spawnSync(args, { cwd, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 30_000 });
  assert.equal(operation.exitCode, 0, operation.stderr.toString());
  return operation.stdout.toString();
}
function checkSource() {
  assert.equal(run([git!, "rev-parse", "--verify", "HEAD"], source).trim(), head, "selector source head");
  assert.equal(run([git!, "--no-optional-locks", "-c", "core.fsmonitor=false",
    "status", "--porcelain=v1", "--untracked-files=normal"], source), "",
    "matrix selector requires a clean source checkout");
}
checkSource();

const receiptDigest = z.object({ version: z.literal(cli.version), integrity: z.string() });
const packReceipt = z.tuple([z.object({
  name: z.string(), version: z.string(), filename: z.string(), integrity: z.string(),
  files: z.array(z.object({ path: z.string() })),
})]);
function integrity(path: string) {
  return "sha512-" + createHash("sha512").update(readFileSync(path)).digest("base64");
}

const scratch = mkdtempSync(join(tmpdir(), "semctx-matrix-"));
try {
  const consumer = join(scratch, "consumer");
  mkdirSync(consumer);
  const optionalDependencies = Object.fromEntries(targets.map((target) => [`semctx-native-preview-${target}`, cli.version]));
  const platformEntries = targets.map((target) => {
    const directory = join(parent, target);
    const name = `semctx-native-preview-${target}`;
    const filename = `${name}-${cli.version}.tgz`;
    const archive = join(directory, filename);
    const receipt = join(directory, "receipt.json");
    assert(lstatSync(directory).isDirectory(), "expected an ordinary receipt directory");
    assert(lstatSync(archive).isFile(), "expected an ordinary platform archive");
    assert(lstatSync(receipt).isFile(), "expected an ordinary receipt file");
    const staged = join(scratch, target);
    mkdirSync(staged);
    const copied = join(staged, filename);
    const copiedReceipt = join(staged, "receipt.json");
    copyFileSync(archive, copied, constants.COPYFILE_EXCL);
    copyFileSync(receipt, copiedReceipt, constants.COPYFILE_EXCL);
    run([process.execPath, join(import.meta.dir, "check-installed-native-preview-selector.ts"), "--verify-receipt", staged, head, target], source);
    const { integrity: expected } = receiptDigest.parse(JSON.parse(readFileSync(copiedReceipt, "utf8")));
    const [os, cpu] = target.split("-");
    const suffix = os === "win32" ? ".exe" : "";
    const manifest = z.object({
      name: z.literal(name), version: z.literal(cli.version), private: z.literal(true), license: z.literal(cli.license),
      os: z.tuple([z.literal(os)]), cpu: z.tuple([z.literal(cpu)]),
      libc: os === "linux" ? z.literal("glibc") : z.undefined(),
      files: z.array(z.string()),
    }).strict().parse(JSON.parse(run([tar, "-xOf", copied, "package/package.json"], scratch)));
    const files = [`semctx${suffix}`, `semctx-mcp${suffix}`, MCP_CONFIG_NAME, "LICENSE", "NOTICE"];
    assert.deepEqual([...manifest.files].sort(), [...files].sort(), "plain platform member inventory");
    assert.deepEqual(run([tar, "-tf", copied], scratch).trimEnd().split("\n").sort(),
      ["package.json", ...files].map((file) => "package/" + file).sort(), "packed platform member inventory");
    const finalArchive = join(consumer, filename);
    copyFileSync(copied, finalArchive, constants.COPYFILE_EXCL);
    assert.equal(integrity(finalArchive), expected, "copied platform archive integrity");
    return [`node_modules/${name}`, {
      version: cli.version, resolved: "file:" + filename, integrity: expected, optional: true,
      os: manifest.os, cpu: manifest.cpu, libc: manifest.libc,
    }] as const;
  });

  const manifest = {
    name: selectorName, version: cli.version, private: true, license: cli.license,
    files: ["launch.mjs", ...Object.values(launchers)], bin: launchers, optionalDependencies,
  };
  copyFileSync(join(import.meta.dir, "native-preview-selector.mjs"), join(scratch, "launch.mjs"));
  for (const [tool, launcher] of Object.entries(launchers)) {
    writeFileSync(join(scratch, launcher), `#!/usr/bin/env node\nimport { launch } from "./launch.mjs";\nlaunch(${JSON.stringify(tool)});\n`, { mode: 0o755 });
  }
  writeFileSync(join(scratch, "package.json"), JSON.stringify(manifest) + "\n");
  const [packed] = packReceipt.parse(JSON.parse(run([npm, "pack", "--offline", "--ignore-scripts", "--json", "--pack-destination", consumer, scratch], source)));
  assert.equal(packed.name, selectorName);
  assert.equal(packed.version, manifest.version);
  assert.equal(packed.filename, `${selectorName}-${manifest.version}.tgz`);
  assert.equal(integrity(join(consumer, packed.filename)), packed.integrity);
  assert.deepEqual(packed.files.map(({ path }) => path).sort(), ["package.json", ...manifest.files].sort());

  const root = { name: "private-selector-matrix", version: "0.0.0", private: true, dependencies: { [selectorName]: "file:" + packed.filename } };
  const lock = {
    name: root.name, version: root.version, lockfileVersion: 3, requires: true,
    packages: {
      "": root,
      [`node_modules/${selectorName}`]: {
        version: manifest.version, resolved: root.dependencies[selectorName], integrity: packed.integrity, bin: launchers, optionalDependencies,
      },
      ...Object.fromEntries(platformEntries),
    },
  };
  writeFileSync(join(consumer, "package.json"), JSON.stringify(root, null, 2) + "\n");
  checkSource();
  mkdirSync(destination);
  for (const file of readdirSync(consumer)) {
    copyFileSync(join(consumer, file), join(destination, file), constants.COPYFILE_EXCL);
  }
  writeFileSync(join(destination, "package-lock.json"), JSON.stringify(lock, null, 2) + "\n", { flag: "wx" });
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
