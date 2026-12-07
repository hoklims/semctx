import { expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { lockedCompilerCheckout } from "../native-typescript-assets";
import { windowsV8InputSchema, windowsV8ProductFeature, windowsV8Target } from "../native-windows-v8-product";

test("Windows V8 flat product receipts require the paired proof and exact fixture", () => {
  const sha256 = "a".repeat(64);
  const member = {size: 1, sha256};
  const runtime = Object.fromEntries(Object.keys(windowsV8InputSchema.innerType().shape.runtime.shape).map(name => [name, member]));
  const direct = {
    schemaVersion: 1, profile: "windows-x64-v8-prebuild", target: windowsV8Target,
    sourceHead: "a".repeat(40), sourceTree: "b".repeat(40), hostAssetManifestSha256: sha256, noticeAuditSha256: sha256,
    runtime, reference: Object.fromEntries(["bun.stdout", "bun.stderr", "bun.exit", "verification-state.json", "sqlite-rows.json"].map(name => [name, member])),
  };
  const proof = "libexec/v8-inputs/flat-test-coverage.js";
  const ledger = "libexec/v8-inputs/physical-inventory.json";
  const flat = {
    ...direct,
    physicalFlatTest: {
      fixtureHead: "3ad702542b620506aef816470dda55973d222e3d", fixtureTree: "1d429160f9c58b1244eb61dad794358ce83c7c51", coverage: member,
    },
    runtime: {
      ...runtime, [proof]: member, [ledger]: {size: 111214, sha256: "a2d475bcbd42fb2aadd831ebdaffccc4c565eac5c75a4cea19a3b78b3e33d4ff"},
    },
  };
  expect(windowsV8ProductFeature(windowsV8InputSchema.parse(direct))).toBe("typescript-v8-windows-direct-record-preview");
  expect(windowsV8ProductFeature(windowsV8InputSchema.parse(flat))).toBe("typescript-v8-windows-flat-test-read-preview");
  for (const required of [proof, ledger]) {
    const incomplete = Object.fromEntries(Object.entries(flat.runtime).filter(([name]) => name !== required));
    expect(windowsV8InputSchema.safeParse({...flat, runtime: incomplete}).success).toBe(false);
  }
  for (const value of [
    {...direct, runtime: flat.runtime},
    {...flat, runtime: {...flat.runtime, [ledger]: member}},
    {...flat, runtime: {...flat.runtime, "libexec/v8-inputs/extra.js": member}},
    {...flat, physicalFlatTest: {...flat.physicalFlatTest, fixtureHead: direct.sourceHead}},
    {...flat, physicalFlatTest: {...flat.physicalFlatTest, fixtureTree: direct.sourceTree}},
  ]) {
    expect(windowsV8InputSchema.safeParse(value).success).toBe(false);
  }
});

test("native preview target selection refuses a filesystem path before building", () => {
  const directory = mkdtempSync(join(tmpdir(), "semctx-native-package-target-"));
  const script = resolve(import.meta.dir, "../build-native-mcp-preview.ts");
  const output = join(directory, "package");
  try {
    const result = Bun.spawnSync([process.execPath, script, "--native", output, "--target", "../outside.json"], {
      stdout: "pipe", stderr: "pipe",
    });
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain("usage:");
    expect(existsSync(output)).toBe(false);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("MCP registration refuses a malformed or foreign package and a nonfile executable", () => {
  const directory = mkdtempSync(join(tmpdir(), "semctx-native-package-control-"));
  const script = resolve(import.meta.dir, "../build-native-preview-package.ts");
  const invoke = () => Bun.spawnSync([process.execPath, script, "--mcp-config", "claude", directory], {
    stdout: "pipe", stderr: "pipe",
  });
  try {
    const manifest = join(directory, "package.json");
    writeFileSync(manifest, "not json");
    expect(invoke().exitCode).not.toBe(0);
    writeFileSync(manifest, JSON.stringify({ name: "foreign-package", private: true }));
    expect(invoke().stderr.toString()).toContain("expected an installed semctx-native-preview-");
    writeFileSync(manifest, JSON.stringify({
      name: `semctx-native-preview-${process.platform}-${process.arch}`, private: true,
    }));
    mkdirSync(join(directory, process.platform === "win32" ? "semctx-mcp.exe" : "semctx-mcp"));
    const nonfile = invoke();
    expect(nonfile.exitCode).not.toBe(0);
    expect(nonfile.stdout.toString()).toBe("");
    expect(nonfile.stderr.toString()).toContain("expected a regular packaged MCP executable");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("TypeScript packaging refuses an altered or absent SDK before building", () => {
  const directory = mkdtempSync(join(tmpdir(), "semctx-native-package-sdk-"));
  const script = resolve(import.meta.dir, "../build-native-preview-package.ts");
  const output = join(directory, "package");
  const sdk = join(directory, "sdk-input.json");
  const invoke = () => Bun.spawnSync([process.execPath, script, output, "--typescript-sdk", sdk], {
    stdout: "pipe", stderr: "pipe",
  });
  try {
    const absent = invoke();
    expect(absent.exitCode).not.toBe(0);
    expect(absent.stderr.toString()).toContain("unable to read the TypeScript SDK descriptor");
    writeFileSync(sdk, "{}");
    const altered = invoke();
    expect(altered.exitCode).not.toBe(0);
    expect(altered.stderr.toString()).toContain("TypeScript SDK descriptor digest mismatch");
    expect(existsSync(output)).toBe(false);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("compiler notices resolve only from a single locked ts-rust Git source", () => {
  const checkout = join(tmpdir(), "compiler-fixture");
  const revision = "a".repeat(40);
  const compiler = {
    name: "ts_goport",
    source: `git+https://github.com/hoklims/ts-rust.git?rev=${revision}#${revision}`,
    manifest_path: join(checkout, "crates", "ts_goport", "Cargo.toml"),
  };
  const resolveCompiler = (...packages: (typeof compiler)[]) => lockedCompilerCheckout(JSON.stringify({ packages }));
  expect(resolveCompiler(compiler)).toEqual({ checkout, revision });
  expect(() => resolveCompiler()).toThrow("expected one locked ts-rust compiler checkout");
  expect(() => resolveCompiler(compiler, compiler)).toThrow("expected one locked ts-rust compiler checkout");
  expect(() => resolveCompiler({ ...compiler, source: compiler.source.replace(/#.+$/, "#" + "b".repeat(40)) }))
    .toThrow("expected one locked ts-rust compiler checkout");
  expect(() => resolveCompiler({ ...compiler, manifest_path: join(checkout, "Cargo.toml") }))
    .toThrow("expected a ts_goport manifest inside the compiler checkout");
});
