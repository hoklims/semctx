import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, realpathSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { registerProvider } from "@oh-my-pi/pi-coding-agent/capability";
import expected from "./expected-fixture.json";

export default function registerFixturePayload() {
  assert.equal(process.platform, "win32");
  assert.equal(process.arch, "x64");
  const source = fileURLToPath(import.meta.url);
  const cacheRoot = realpathSync.native(resolve(source, "../.."));
  const executable = resolve(cacheRoot, "semctx-mcp.exe");
  const cli = resolve(cacheRoot, "skills", "semctx-locator-fixture", "scripts", "semctx.exe");
  function check(path, digest) {
    assert.equal(realpathSync.native(path), path);
    assert.equal(createHash("sha256").update(readFileSync(path)).digest("hex"), digest);
  }
  check(executable, expected.mcp);
  check(cli, expected.cli);
  const provider = "semctx-windows-smoke-fixture";
  registerProvider("mcps", {
    id: provider,
    displayName: "Semctx Windows smoke fixture",
    description: "Disposable fixture only",
    priority: 100,
    async load(context) {
      if (realpathSync.native(context.cwd) !== expected.project) return { items: [] };
      check(executable, expected.mcp);
      check(cli, expected.cli);
      return { items: [{
        name: "semctx:semctx",
        command: executable,
        transport: "stdio",
        _source: { provider, providerName: "Semctx Windows smoke fixture", path: executable, level: "project", origin: "omp" },
      }] };
    },
  });
  console.error(`SEMCTX_OMP_INSTALLED_ENTRY ${JSON.stringify({
    url: import.meta.url, source, physicalSource: realpathSync.native(source), cacheRoot,
    physicalCwd: realpathSync.native(resolve(process.cwd())),
  })}`);
}
