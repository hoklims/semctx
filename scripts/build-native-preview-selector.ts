import assert from "node:assert/strict";
import { copyFileSync, lstatSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { z } from "../packages/core/node_modules/zod";
import { nativePreviewHost, nativePreviewPackageName } from "./semctx-mcp-config.mjs";

export const selectorName = "semctx-native-selector-preview";
const launchers = { semctx: "cli.mjs", "semctx-mcp": "mcp.mjs" } as const;
const previewManifest = z.object({
  name: z.string(),
  version: z.string().regex(/^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/u),
  private: z.literal(true),
  license: z.string(),
  os: z.tuple([z.string()]),
  cpu: z.tuple([z.string()]),
  libc: z.string().optional(),
  files: z.array(z.string()),
  bin: z.record(z.string()),
});

export function buildNativePreviewSelector(input: string, output: string, options: { previewHost?: "darwin-x64" | "win32-x64" } = {}) {
  const posix = ["darwin-arm64", "linux-arm64", "linux-x64"].includes(nativePreviewHost);
  const supported = options.previewHost === undefined ? posix : nativePreviewHost === options.previewHost;
  assert(supported, "selector preview supports macOS arm64, Linux arm64 or x64 glibc, and explicit macOS Intel or Windows x64 preview");
  const source = realpathSync(input);
  const original = previewManifest.parse(JSON.parse(readFileSync(join(source, "package.json"), "utf8")));
  assert.equal(original.name, nativePreviewPackageName);
  assert.deepEqual(original.os, [process.platform]);
  assert.deepEqual(original.cpu, [process.arch]);
  if (process.platform === "linux") assert.equal(original.libc, "glibc");
  const { bin, ...platformManifest } = original;
  for (const tool of Object.keys(launchers)) {
    const executable = tool + (options.previewHost === "win32-x64" ? ".exe" : "");
    assert.equal(bin[tool], executable);
    assert(original.files.includes(executable));
  }
  assert.equal(new Set(original.files).size, original.files.length);
  for (const file of original.files) {
    assert(file.split("/").every((part) => part !== "." && part !== ".." && /^[\w.-]+$/u.test(part)));
    assert(file !== "package.json");
    const path = join(source, file);
    assert(lstatSync(path).isFile() && realpathSync(path) === path, "expected ordinary packaged member: " + file);
  }
  const selectorManifest = {
    name: selectorName, version: original.version, private: true, license: original.license,
    files: ["launch.mjs", ...Object.values(launchers)], bin: launchers,
    optionalDependencies: { [original.name]: original.version },
  };
  mkdirSync(output);
  const selector = join(output, "selector");
  const platform = join(output, "platform");
  try {
    mkdirSync(selector);
    mkdirSync(platform);
    for (const file of original.files) {
      const target = join(platform, file);
      mkdirSync(dirname(target), { recursive: true });
      copyFileSync(join(source, file), target);
    }
    copyFileSync(join(import.meta.dir, "native-preview-selector.mjs"), join(selector, "launch.mjs"));
    for (const [tool, launcher] of Object.entries(launchers)) {
      writeFileSync(join(selector, launcher), `#!/usr/bin/env node\nimport { launch } from "./launch.mjs";\nlaunch(${JSON.stringify(tool)});\n`, { mode: 0o755 });
    }
    for (const [dir, manifest] of [[selector, selectorManifest], [platform, platformManifest]] as const) {
      writeFileSync(join(dir, "package.json"), JSON.stringify(manifest, null, 2) + "\n");
    }
  } catch (error) {
    rmSync(output, { recursive: true, force: true });
    throw error;
  }
  return { selector, platform, selectorManifest, platformManifest };
}

if (import.meta.main) {
  const [input, output, option, ...extra] = process.argv.slice(2);
  assert(input && output && extra.length === 0
    && (option === undefined || option === "--windows-x64-preview" || option === "--darwin-x64-preview"),
  "usage: bun scripts/build-native-preview-selector.ts <native-preview> <new-directory> [--windows-x64-preview | --darwin-x64-preview]");
  const previewHost = option === "--windows-x64-preview" ? "win32-x64" : option === "--darwin-x64-preview" ? "darwin-x64" : undefined;
  buildNativePreviewSelector(resolve(input), resolve(output), previewHost ? { previewHost } : {});
}
