import { verifyWindowsV8ProductAssets } from "./native-windows-v8-product";
import assert from "node:assert/strict";
import { lstatSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

import { darwinIntelV8ProductReceiptSchema, darwinV8ProductReceiptSchema, fileDigest, gnu217ProductReceiptSchema, gnu217ProductSource, productPreviewPlatform, productReceiptSchema, productSource, requireProductPreviewHost, verifyGnuArmV8Assets, windowsPythonMarkdownFirstRecordEnabled, windowsPythonMarkdownFirstRecordFeature, windowsProductControlFeatures, windowsV8ProductReceiptSchema } from "./native-product-preview";
import { verifyDarwinV8ProductAssets } from "./native-darwin-v8-product";
import { z } from "../packages/core/node_modules/zod";

const [builtPath, consumerPath, checkoutPath, featureOffPath, ...extra] = process.argv.slice(2);
const platform = productPreviewPlatform();
const windows = platform === "win32-x64";
assert(builtPath && consumerPath && checkoutPath && extra.length === 0 && (windows ? featureOffPath : !featureOffPath),
  "expected <built native product preview directory> <offline npm consumer> <pinned TypeScript checkout> [Windows feature-off binary]");
const root = resolve(import.meta.dir, "..");
const built = realpathSync(builtPath);
const consumer = realpathSync(consumerPath);
const checkout = realpathSync(checkoutPath);

const manifestSchema = z.object({
  name: z.literal("semctx-native-preview-" + platform),
  version: z.string().regex(/^[0-9A-Za-z.+-]+$/u),
});
const lockSchema = z.object({lockfileVersion: z.literal(3), packages: z.record(z.object({
  version: z.string(), resolved: z.string().optional(), integrity: z.string().optional(),
}))});
const packSchema = z.tuple([z.object({filename: z.string(), name: z.string(), version: z.string(), integrity: z.string()})]);
const json = (path: string): unknown => JSON.parse(readFileSync(path, "utf8"));
const builtManifest = readFileSync(join(built, "package.json"));
const rawManifest: unknown = JSON.parse(builtManifest.toString());
const {name, version} = manifestSchema.parse(rawManifest);
const manifestCoordinate = manifestSchema.extend({
  semctxWindowsV8ProductPreview: z.unknown(),
  semctxDarwinV8ProductPreview: z.unknown(),
  semctxDarwinIntelV8ProductPreview: z.unknown(),
  semctxGnu217ProductPreview: z.unknown(),
  semctxProductPreview: z.unknown(),
}).parse(rawManifest);
const hasGnu217 = manifestCoordinate.semctxGnu217ProductPreview !== undefined;
const hasDarwin = manifestCoordinate.semctxDarwinV8ProductPreview !== undefined;
const hasIntelDarwin = manifestCoordinate.semctxDarwinIntelV8ProductPreview !== undefined;
const hasWindowsV8 = manifestCoordinate.semctxWindowsV8ProductPreview !== undefined;
assert.equal(Number(hasWindowsV8) + Number(hasGnu217) + Number(hasDarwin) + Number(hasIntelDarwin) + Number(manifestCoordinate.semctxProductPreview !== undefined), 1);
const receipt = hasWindowsV8 ? windowsV8ProductReceiptSchema.parse(manifestCoordinate.semctxWindowsV8ProductPreview)
  : hasIntelDarwin ? darwinIntelV8ProductReceiptSchema.parse(manifestCoordinate.semctxDarwinIntelV8ProductPreview)
  : hasDarwin ? darwinV8ProductReceiptSchema.parse(manifestCoordinate.semctxDarwinV8ProductPreview)
  : hasGnu217 ? gnu217ProductReceiptSchema.parse(manifestCoordinate.semctxGnu217ProductPreview)
    : productReceiptSchema.parse(manifestCoordinate.semctxProductPreview);
if (hasGnu217) assert.equal(platform, "linux-arm64");
requireProductPreviewHost(receipt.target);
const readSource = () => hasGnu217 ? gnu217ProductSource(root, receipt.head) : productSource(root);
const source = readSource();
for (const [field, expected] of Object.entries(source)) {
  assert.equal(Reflect.get(receipt, field), expected, "product preview source differs: " + field);
}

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

const packedManifest = Bun.spawnSync(["tar", "-xOf", pack.filename, "package/package.json"], {cwd: consumer});
assert.equal(packedManifest.exitCode, 0, packedManifest.stderr.toString());
assert.deepEqual(packedManifest.stdout, builtManifest);
const pkg = join(consumer, coordinate);
assert.deepEqual(readFileSync(join(pkg, "package.json")), builtManifest);
const bin = join(consumer, "node_modules", ".bin");
const suffix = windows ? ".exe" : "";
const memberPath = (name: string) => join(windows ? pkg : bin, name + suffix);
const semctx = memberPath("semctx");
const mcp = memberPath("semctx-mcp");
async function archivedDigest(name: string) {
  const relative = "package/" + name;
  const tar = Bun.spawn(["tar", "-xOf", pack.filename, relative], {cwd: consumer, stdout: "pipe", stderr: "inherit"});
  const archived = new Bun.CryptoHasher("sha256");
  for await (const chunk of tar.stdout) archived.update(chunk);
  assert.equal(await tar.exited, 0, relative);
  return archived.digest("hex");
}

const v8 = "v8" in receipt ? receipt.v8 : undefined;
if (v8) {
  if (v8.profile === "darwin-arm64-v8-prebuild" || v8.profile === "darwin-x64-v8-prebuild") {
    verifyDarwinV8ProductAssets(built, v8, root);
    verifyDarwinV8ProductAssets(pkg, v8, root);
  } else if (v8.profile === "windows-x64-v8-prebuild") {
    verifyWindowsV8ProductAssets(built, v8, root);
    verifyWindowsV8ProductAssets(pkg, v8, root);
  } else {
    await verifyGnuArmV8Assets(built, v8);
    await verifyGnuArmV8Assets(pkg, v8);
  }
  for (const [member, measurement] of Object.entries(v8.runtime)) {
    assert.equal(await archivedDigest(member), measurement.sha256, member);
  }
}
for (const name of ["semctx", "semctx-mcp"]) {
  assert.equal(await archivedDigest(name + suffix), receipt.artifactSha256, name);
  assert.equal(await fileDigest(join(built, name + suffix), "sha256", "hex"), receipt.artifactSha256, name);
  if (windows) {
    assert(lstatSync(memberPath(name)).isFile());
    assert(lstatSync(join(bin, name + ".cmd")).isFile());
  } else {
    assert.equal(realpathSync(memberPath(name)), join(pkg, name));
  }
  assert.equal(await fileDigest(memberPath(name), "sha256", "hex"), receipt.artifactSha256, name);
}

function witness(path: string, args: string[], env = process.env): void {
  const result = Bun.spawnSync([process.execPath, join(root, path), ...args],
    { cwd: root, env, stdout: "inherit", stderr: "inherit" });
  assert.equal(result.exitCode, 0, path + " " + args.join(" "));
}

function compareProductMcp(cases: { witness: string; prefix: string; scenarios: string[]; args: string[] }[]): void {
  const scratch = mkdtempSync(join(tmpdir(), "semctx-product-mcp-"));
  try {
    for (const { witness, prefix, scenarios, args } of cases) {
      const fixture = prefix + "_FIXTURE";
      const native = prefix + "_NATIVE";
      const environment = Object.fromEntries(Object.entries(process.env)
        .filter(([key]) => ![fixture, native].includes(key.toUpperCase())));
      const execute = (era: string, scenario: string, installed?: string) => {
        const label = `${witness} ${era}/${scenario} (${installed ? "npm" : "Bun"})`;
        const result = Bun.spawnSync([process.execPath, join(root, "packages/mcp-server/test", witness),
          era, scenario, ...args], {
          cwd: root, env: { ...environment, [fixture]: join(scratch, "fixture"),
            ...(installed ? { [native]: installed } : {}) },
          stdout: "pipe", stderr: "pipe", timeout: 60_000,
        });
        assert.equal(result.exitCode, 0, `${label}: ${result.stderr.toString().slice(-4096)}`);
        assert(result.stdout.length > 0, label);
        return result.stdout;
      };
      for (const era of ["legacy", "modern"]) {
        for (const scenario of scenarios) {
          const expected = execute(era, scenario);
          assert.deepEqual(execute(era, scenario, mcp), expected, `${witness} ${era}/${scenario}`);
        }
      }
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

function compareWindowsAliases(): void {
  const node = Bun.which("node");
  const git = Bun.which("git");
  const systemRoot = process.env.SystemRoot;
  assert(node && git && systemRoot, "Windows alias check requires resolved Node, Git, and SystemRoot");
  const cmd = join(systemRoot, "System32", "cmd.exe");
  assert(lstatSync(cmd).isFile());
  const path = dirname(git);
  assert.equal(Bun.which("bun", { PATH: path }), null);
  assert.equal(Bun.which("node", { PATH: path }), null);
  const env = {
    ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(?:PATH|SEMCTX_ROOT)$/iu.test(key))),
    PATH: path,
  };
  const helper = join(import.meta.dir, "check-native-selector-windows-alias.mjs");
  const initialize = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {
    protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "installed-product-alias", version: "1" },
  } }) + "\n";
  const observe = (command: string[], stdin?: string) => {
    const result = Bun.spawnSync(command, { cwd: checkout, env, stdin: stdin === undefined ? "ignore" : Buffer.from(stdin), timeout: 10_000 });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  };
  const version = observe([semctx, "--version"]);
  assert.equal(version.stderr, "");
  assert.match(version.stdout, /\d+\.\d+\.\d+/u);
  assert.deepEqual(observe([node, helper, cmd, join(bin, "semctx.cmd"), "--version"]), version);
  const mcpReply = observe([mcp], initialize);
  assert.equal(mcpReply.stderr, "semctx MCP server ready (root: pin-on-first-request)\n");
  assert.deepEqual(observe([node, helper, cmd, join(bin, "semctx-mcp.cmd")], initialize), mcpReply);
  z.object({result: z.object({protocolVersion: z.literal("2025-11-25")})}).parse(JSON.parse(mcpReply.stdout));
}

const app = "rust/app/tests/";
if (windows) {
  assert(featureOffPath);
  const featureOff = realpathSync.native(featureOffPath);
  compareWindowsAliases();
  witness(app + "sql-v2-first-record-witness.ts", [semctx, "--windows-ordinary-repeat-proof"]);
  witness(app + "index-record-witness.ts", [semctx, "--windows-verify-output"]);
  witness(app + "python-workspace-first-preview-witness.ts", [realpathSync(semctx)], {
    ...process.env,
    SEMCTX_WITNESS_PYTHON_UNFLAGGED: "1",
    SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS: "0",
    SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD: "0",
  });
  assert(receipt.features.includes("," + windowsProductControlFeatures), "installed Windows product lacks control architecture and plan");
  const controlScratch = mkdtempSync(join(tmpdir(), "semctx-product-control-"));
  try {
    witness("packages/mcp-server/test/control-architecture-witness.ts", ["legacy", "authored-change", "cli"], {
      ...process.env, SEMCTX_CONTROL_ARCHITECTURE_NATIVE: semctx,
      SEMCTX_CONTROL_ARCHITECTURE_FIXTURE: join(controlScratch, "architecture"),
    });
    for (const scenario of ["missing-target", "blocked", "stale", "recorded"]) {
      witness("packages/mcp-server/test/control-plan-witness.ts", ["legacy", scenario, "cli"], {
        ...process.env, SEMCTX_CONTROL_PLAN_NATIVE: semctx,
        SEMCTX_CONTROL_PLAN_FIXTURE: join(controlScratch, scenario),
      });
    }
  } finally {
    rmSync(controlScratch, { recursive: true, force: true });
  }
  const mixedPythonMarkdownFirst = receipt.features.split(",").includes(windowsPythonMarkdownFirstRecordFeature);
  assert.equal(mixedPythonMarkdownFirst, windowsPythonMarkdownFirstRecordEnabled,
    "installed Windows Python and Markdown first-record feature must match the selected proof");
  witness(app + "windows-python-markdown-index-read-witness.ts",
    mixedPythonMarkdownFirst ? [semctx, featureOff, "--first-record"] : [semctx, featureOff]);
  witness("rust/legacy-typescript-preview/tests/windows-pinned-first-record-witness.mjs",
    [semctx, checkout, "--ordinary-product", featureOff,
      new Bun.CryptoHasher("sha256").update(builtManifest).digest("hex")]);
  const rust = "rust/rust-extract/sealed-reader/tests/windows-private-reader-witness.ts";
  witness(rust, [semctx, "--ordinary-record-app", "--rust-only"]);
  witness(rust, [semctx, "--ordinary-record-app"]);
  witness(app + "support-windows-preview-witness.ts", [semctx]);
  witness(app + "feedback-remove-windows-witness.ts", [join(root, "apps/cli/src/index.ts"), semctx]);
  witness(app + "feedback-update-windows-witness.ts", [join(root, "apps/cli/src/index.ts"), semctx]);
  witness(app + "feedback-export-witness.ts", [semctx, "--windows-stdout", "--windows-external"]);
  witness(app + "setup-text-dry-run-witness.ts", [semctx]);
  witness("packages/mcp-server/test/continuation-catalogue-witness.ts", [mcp, "--product"]);
  compareInstalledSemanticPublications();
  witness("scripts/check-installed-authorization-wire.ts", [mcp]);
  compareProductMcp([
    { witness: "control-resume-v2-witness.ts", prefix: "SEMCTX_CONTROL_RESUME_V2",
      scenarios: ["current", "capture"], args: [] },
    { witness: "change-open-witness.ts", prefix: "SEMCTX_CHANGE_OPEN",
      scenarios: ["active", "draft", "invalid", "cancelled", "after"], args: ["windows-product"] },
  ]);
  for (const scenario of [[], ["--step"], ["--deletion"]]) {
    witness("packages/mcp-server/test/transition-authorization-native-witness.ts", [mcp, "--windows-product-transition", ...scenario]);
  }
  witness("scripts/check-installed-mcp-parity.ts", [mcp]);
  witness("scripts/check-installed-mcp-parity.ts", [mcp, "--handoff-explain"]);
  witness("scripts/check-installed-mcp-parity.ts", [mcp, "--windows-target-propose"]);
  const reconcile = Bun.spawnSync(["pwsh", "-NoProfile", "-NonInteractive", "-File",
    join(root, "scripts/prove-windows-control-reconcile.ps1"), "-Binary", mcp],
  { cwd: root, stdout: "inherit", stderr: "inherit" });
  assert.equal(reconcile.exitCode, 0, "installed Windows MCP reconcile parity");
} else {
  verifyUnixProduct();
}

function compareInstalledSemanticPublications(): void {
  const publications = Bun.spawnSync([process.execPath, "test", "--test-name-pattern",
    "^(installed legacy handoff |native change (update|close|supersede) )",
    join(root, "packages/mcp-server/test/mcp-semantic-publication-cancel.test.ts")], {
    cwd: root, env: { ...process.env, SEMCTX_INSTALLED_LEGACY_HANDOFF: mcp,
      SEMCTX_NATIVE_CHANGE_UPDATE: mcp, SEMCTX_NATIVE_CHANGE_CLOSE: mcp },
    stdout: "inherit", stderr: "inherit", timeout: 360_000,
  });
  assert.equal(publications.exitCode, 0, "installed MCP semantic publication parity");
}

function verifyUnixProduct(): void {
  const scratch = mkdtempSync(join(tmpdir(), "semctx-product-preview-"));
  try {
    witness(app + "index-record-witness.ts", [semctx, "--sql-first-only"]);
    witness(app + "sql-v2-first-record-witness.ts", [semctx, "--ordinary-preview"]);
    witness(app + "sql-staged-verify-witness.ts", [semctx]);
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
      SEMCTX_WITNESS_MCP_ALIAS: mcp,
      SEMCTX_WITNESS_PYTHON_UNFLAGGED: "1",
      SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS: "1",
      SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD: "1",
    });
    witness(app + "python-workspace-first-preview-witness.ts", [join(pkg, "semctx"), "--local-exclude"], {
      ...process.env,
      SEMCTX_WITNESS_PYTHON_UNFLAGGED: "1",
      SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS: "1",
      SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD: "1",
    });
    witness(app + "sql-python-first-record-witness.ts", [semctx, "--ordinary-preview"]);
    witness(app + "control-handoff-capture-cli-witness.ts", [semctx]);
    witness(app + "init-preset-dry-run-witness.ts", [semctx]);
    witness(app + "setup-text-dry-run-witness.ts", [semctx]);
    witness(app + "feedback-first-record-witness.ts", [semctx]);
    witness(app + "reserved-verify-output-witness.ts", [semctx]);
    for (const variant of ["rust-only", "direct"]) {
      witness("rust/rust-extract/sealed-reader/tests/record-composition.ts", [variant, semctx, "--ordinary"], {
        ...process.env, SEMCTX_ORIGINAL_CHECKOUT: root, SEMCTX_WITNESS_FIXTURE_ROOT: scratch,
        SEMCTX_WITNESS_MCP_ALIAS: mcp,
      });
    }
    witness("scripts/smoke-native-preview.ts", [pkg, "--npm-installed"]);
    const mcpWitness = "packages/mcp-server/test/";
    witness(mcpWitness + "continuation-catalogue-witness.ts", [mcp, "--product"]);
    witness(mcpWitness + "mcp-indexed-witness.ts", [mcp]);
    compareInstalledSemanticPublications();
    compareProductMcp([
      { witness: "control-resume-v2-witness.ts", prefix: "SEMCTX_CONTROL_RESUME_V2",
        scenarios: ["capture"], args: [] },
      { witness: "control-graph-witness.ts", prefix: "SEMCTX_CONTROL_GRAPH",
        scenarios: ["sql-v2-stale-recorded"], args: [] },
    ]);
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
}

assert.deepEqual(readSource(), source);
assert.deepEqual(readFileSync(join(consumer, "package-lock.json")), lockBytes);
assert.equal("sha512-" + await fileDigest(archive, "sha512", "base64"), integrity);
for (const binary of [semctx, mcp]) assert.equal(await fileDigest(binary, "sha256", "hex"), receipt.artifactSha256);
if (v8?.profile === "darwin-arm64-v8-prebuild" || v8?.profile === "darwin-x64-v8-prebuild") {
  verifyDarwinV8ProductAssets(pkg, v8, root);
}
else if (v8?.profile === "windows-x64-v8-prebuild") verifyWindowsV8ProductAssets(pkg, v8, root);
else if (v8) await verifyGnuArmV8Assets(pkg, v8);
console.log(JSON.stringify({
  ...receipt, npmIntegrity: integrity, npmLockSha256: new Bun.CryptoHasher("sha256").update(lockBytes).digest("hex"),
}));
