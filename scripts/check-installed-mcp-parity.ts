import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const [binaryPath, mode, ...extra] = process.argv.slice(2);
assert.ok(binaryPath && (mode === undefined || mode === "--handoff-explain") && extra.length === 0,
  "Pass the semctx binary path, optionally with --handoff-explain");
assert.ok(mode === undefined || process.platform !== "win32", "Handoff explanation preview requires Unix");
assert.equal(Bun.version, "1.4.3");
const binary = realpathSync.native(binaryPath);
const git = Bun.which("git");
assert.ok(git, "Git is required for the MCP parity fixtures");

const installedWitnesses = [
  ["control-traversal", "COVERAGE", "TRAVERSAL", ["fresh", "seal-mismatch-outside-hop"], ["coverage"]],
  ["control-architecture", "ARCHITECTURE", "ARCHITECTURE", ["authored-change"], []],
  ["control-impact", "IMPACT", "IMPACT", ["mixed"], []],
  ["control-explorer-native", "EXPLORER", "EXPLORER", ["edge-limit"], []],
  ["control-plan", "PLAN", "PLAN", ["fresh", "delta-without-target"], []],
  ["control-bind-scope", "BIND_SCOPE", "BIND_SCOPE",
    ["fresh", "unknown-coordinate", "catalogue", "padded-evidence-id", "authored-link-provenance",
      "malformed-discoveries-then-valid", "reserved-provenance-then-valid"], []],
  ["control-bind-scope", "BIND_SCOPE", "BIND_SCOPE",
    ["fresh", "unknown-coordinate", "catalogue", "empty-advisory", "invalid-advisory-then-valid"], ["frame"]],
  ["control-bind-scope", "BIND_SCOPE", "BIND_SCOPE",
    ["fresh", "missing-required-edit", "optional-edit-only", "malformed-edit-then-valid", "catalogue"], ["plan"]],
] as const;
const handoffWitnesses = [
  ["control-handoff-explain-preview", "HANDOFF_EXPLAIN", "HANDOFF_EXPLAIN",
    ["clean", "dirty", "missing", "invalid-before-root", "invalid-record", "catalogue", "in-flight-drift",
      "wrong-repository"], []],
] as const;
const witnesses = mode === "--handoff-explain" ? handoffWitnesses : installedWitnesses;
const envPrefix = mode === "--handoff-explain" ? "SEMCTX_" : "SEMCTX_CONTROL_";
const witnessDirectory = join(import.meta.dir, "../packages/mcp-server/test");
const controls = new Set(["PATH", "SEMCTX_CONTROL_TRAVERSAL_NATIVE"]);
for (const [, native, fixture] of witnesses) {
  controls.add(`${envPrefix}${native}_NATIVE`);
  controls.add(`${envPrefix}${fixture}_FIXTURE`);
}
const hostEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) =>
    !controls.has(key.toUpperCase()) && !/^(?:GIT$|GIT_|GCM_)/iu.test(key)),
);

const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-mcp-parity-")));
try {
  const path = process.platform === "win32" ? dirname(git) : join(scratch, "bin");
  if (process.platform !== "win32") {
    mkdirSync(path);
    symlinkSync(git, join(path, "git"));
  }
  assert.equal(Bun.which("bun", { PATH: path }), null, "The fixture PATH must exclude Bun");

  let passed = 0;
  for (const [witness, native, fixture, scenarios, extraArgs] of witnesses) {
    for (const scenario of scenarios) {
      for (const era of ["legacy", "modern"]) {
        const label = `${witness}/${scenario}/${era}`;
        const env = {
          ...hostEnv,
          GIT_CONFIG_GLOBAL: join(scratch, "gitconfig"),
          GIT_CONFIG_NOSYSTEM: "1",
          PATH: path,
          [`${envPrefix}${fixture}_FIXTURE`]: join(scratch, `c${passed}`),
        };
        const args = [join(witnessDirectory, `${witness}-witness.ts`), era, scenario, ...extraArgs];
        const run = (runtime: string, childEnv: typeof env) => {
          const result = spawnSync(process.execPath, args, { env: childEnv, timeout: 60_000 });
          assert.ifError(result.error);
          assert.equal(result.status, 0, `${label} (${runtime})\n${result.stderr.toString()}`);
          assert.ok(result.stdout.length > 0, `${label} (${runtime}) produced no output`);
          return result.stdout;
        };
        const reference = run("Bun", env);
        const candidate = run("native", { ...env, [`${envPrefix}${native}_NATIVE`]: binary });
        assert.ok(candidate.equals(reference), `${label}\nBun: ${reference.toString()}\nNative: ${candidate.toString()}`);
        passed++;
      }
    }
  }
  const subject = mode === "--handoff-explain" ? "Native MCP handoff explanation" : "Installed native MCP";
  console.log(`${subject} matched Bun ${Bun.version} in ${passed} cases`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
