import { afterEach, describe, expect, test } from "bun:test";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import {
  PLUGIN_BUILD_BUN_VERSION,
  PLUGIN_RUNTIME_ARTIFACT_PATHS,
  assertPluginBuildBunVersion,
  assertPluginRuntimeArtifactsExact,
} from "../scripts/build-plugin-runtime";

const repoRoot = resolve(import.meta.dir, "..");
const generatorEntrypoint = resolve(repoRoot, "scripts/build-plugin-runtime.ts");
const committedDist = resolve(repoRoot, "plugins/claude-code/dist");
const temporary: string[] = [];
let builtArtifacts: Promise<Map<string, Uint8Array>> | undefined;

async function verifiedArtifacts(): Promise<Map<string, Uint8Array>> {
  const child = Bun.spawn([process.execPath, generatorEntrypoint, "--check"], {
    cwd: repoRoot,
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  if (exitCode !== 0) {
    throw new Error(
      `plugin artifact check subprocess exited with code ${exitCode}\nstdout:\n${stdout}\nstderr:\n${stderr}`,
    );
  }

  const built = new Map<string, Uint8Array>();
  for (const artifactPath of PLUGIN_RUNTIME_ARTIFACT_PATHS) {
    built.set(artifactPath, new Uint8Array(readFileSync(resolve(committedDist, artifactPath))));
  }
  return built;
}

function artifacts(): Promise<Map<string, Uint8Array>> {
  builtArtifacts ??= verifiedArtifacts();
  return builtArtifacts;
}

function materialize(built: Map<string, Uint8Array>): string {
  const dist = mkdtempSync(join(tmpdir(), "semctx-plugin-artifacts-"));
  temporary.push(dist);
  for (const [relativePath, bytes] of built) {
    const output = resolve(dist, relativePath);
    mkdirSync(dirname(output), { recursive: true });
    writeFileSync(output, bytes);
  }
  return dist;
}

afterEach(() => {
  for (const path of temporary.splice(0)) {
    rmSync(path, { recursive: true, force: true });
  }
});

describe("native plugin launcher build", () => {
  test("emits only the pure-Node CLI and MCP launchers", async () => {
    const built = await artifacts();
    const paths = [...built.keys()].sort();

    expect(paths).toEqual([...PLUGIN_RUNTIME_ARTIFACT_PATHS].sort());
    for (const [relativePath, bytes] of built) {
      const body = new TextDecoder().decode(bytes);
      expect(body.startsWith("#!/usr/bin/env node\n"), relativePath).toBe(true);
      expect(body).not.toContain(JSON.stringify(repoRoot).slice(1, -1));
      expect(body).not.toContain("typescript-lib");
      expect(body).not.toContain("semctx-shared.js");
    }
  }, 30_000);

  test("diagnoses an unsupported Bun generator version", () => {
    expect(Bun.version).toBe(PLUGIN_BUILD_BUN_VERSION);
    expect(() => assertPluginBuildBunVersion("0.0.0-test")).toThrow(
      new RegExp(`requires Bun ${PLUGIN_BUILD_BUN_VERSION}`),
    );
  });
});

describe("exact plugin runtime artifact set", () => {
  test("accepts the complete generated set", async () => {
    const built = await artifacts();
    const dist = materialize(built);

    expect(() => assertPluginRuntimeArtifactsExact(dist, built)).not.toThrow();
  }, 30_000);

  test("rejects a missing launcher", async () => {
    const built = await artifacts();
    const dist = materialize(built);
    rmSync(resolve(dist, "semctx.js"));

    expect(() => assertPluginRuntimeArtifactsExact(dist, built)).toThrow(/artifact set/);
  }, 30_000);

  test("rejects stale launcher bytes", async () => {
    const built = await artifacts();
    const dist = materialize(built);
    writeFileSync(resolve(dist, "semctx-mcp.js"), "stale");

    expect(() => assertPluginRuntimeArtifactsExact(dist, built)).toThrow(/stale generated plugin artifact/);
  }, 30_000);

  test("rejects an extra generated file", async () => {
    const built = await artifacts();
    const dist = materialize(built);
    const extra = resolve(dist, "stale-extra.js");
    mkdirSync(dirname(extra), { recursive: true });
    writeFileSync(extra, "extra");

    expect(() => assertPluginRuntimeArtifactsExact(dist, built)).toThrow(/artifact set/);
  }, 30_000);
});
