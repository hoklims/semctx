import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";

const [binaryPath, mode, ...extra] = process.argv.slice(2);

const unixTraversalCases = process.platform === "win32" ? [] : [
  "same-level-lower", "same-level-lift", "same-level-low", "wrong-direction", "wrong-direction-range",
];

const installedWitnesses = [
  ["inspect-markdown", "INSPECT_MARKDOWN", "INSPECT_MARKDOWN",
    process.platform === "win32" ? [] : ["relation", "unknown", "unindexed"], []],
  ["control-traversal", "COVERAGE", "TRAVERSAL", ["fresh", "seal-mismatch-outside-hop", ...unixTraversalCases], ["coverage"]],
  ["control-traversal", "TRAVERSAL", "TRAVERSAL", unixTraversalCases, []],
  ["control-traversal", "TRAVERSAL", "TRAVERSAL", process.platform === "win32" ? [] :
    ["lower", "lift", "bounded", "stale", "same-level-lower", "wrong-direction"], ["trace"]],
  ...["graph", "resume"].map(surface =>
    ["control-traversal", "TRAVERSAL", "TRAVERSAL", process.platform === "win32" ? [] : ["fresh", "stale", "catalogue"], [surface]] as const),
  ["control-traversal", "TRAVERSAL", "TRAVERSAL", process.platform === "win32" ? [] : ["fresh", "unknown", "stale"], ["explain"]],
  ["change-verify-authored", "AUTHORED_VERIFY", "AUTHORED_VERIFY",
    process.platform === "win32" ? [] : ["provided-blank", "provided-whitespace", "provided-blank-partial", "provided-clean", "provided-clean-preimage-mismatch"], []],
  ["change-verify-authored", "AUTHORED_VERIFY", "AUTHORED_VERIFY",
    process.platform === "win32" ? [] : ["provided-clean", "provided-clean-preimage-mismatch", "provided-whitespace"], ["basic"]],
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
const reconcileWitnesses = [
  ["control-reconcile-diff", "RECONCILE_DIFF", "RECONCILE_DIFF",
    ["reconcile-clean", "unknown-profile", "missing-scope", "bad-step", "wrong-binding",
      "valid-add", "valid-delete", "valid-references", "missing-workspace", "reconcile-catalogue",
      ...(process.platform === "win32" ? [] : ["dirty", "dirty-staged"])], []],
] as const;
const resumeWitnesses = [
  ["control-resume-v2", "RESUME_V2", "RESUME_V2",
    ["current", "dirty", "missing", "malformed-record", "invalid-before-root", "catalogue",
      "wrong-address", "legacy-only", "non-semctx", "unready", "late-source", "late-index"], []],
] as const;
const targetWitnesses = [
  ["target-proposal-native", "TARGET", "TARGET",
    ["zero-elements", "one-element", "invalid-id", "stale", "collision",
      "malformed-unknown", "malformed-relation", "malformed-unsafe-revision"], []],
  ["target-proposal-cancellation", "TARGET", "TARGET", ["before", "after"], []],
] as const;
const windowsTargetWitnesses = [
  ["target-proposal-native", "TARGET", "TARGET",
    ["zero-elements", "one-element", "invalid-id", "stale", "zero-elements-post-setup", "one-element-post-setup",
      "recorded", "recorded-clock", "recorded-warn", "recorded-analysis-digest", "recorded-content-hash",
      "recorded-repository-hash"], []],
] as const;
const changeOpenWitnesses = [
  ["change-open", "CHANGE_OPEN", "CHANGE_OPEN", ["active", "draft", "invalid", "cancelled"], []],
] as const;
const continuationChangeOpenWitnesses = changeOpenWitnesses.map(([witness, native, fixture, cases]) =>
  [witness, native, fixture, cases, ["continuation"]] as const
);
const productChangeOpenWitnesses = changeOpenWitnesses.map(([witness, native, fixture, cases]) =>
  [witness, native, fixture, cases, ["product"]] as const
);
const modes = {
  installed: { witnesses: installedWitnesses, envPrefix: "SEMCTX_CONTROL_", subject: "Installed native MCP" },
  "--handoff-explain": { witnesses: handoffWitnesses, envPrefix: "SEMCTX_", subject: "Native MCP handoff explanation" },
  "--reconcile-diff": { witnesses: reconcileWitnesses, envPrefix: "SEMCTX_CONTROL_", subject: "Native MCP diff reconciliation" },
  "--resume-v2": { witnesses: resumeWitnesses, envPrefix: "SEMCTX_CONTROL_", subject: "Native MCP v2 resume" },
  "--continuation-change-open": { witnesses: continuationChangeOpenWitnesses, envPrefix: "SEMCTX_", subject: "Native continuation MCP change open" },
  "--product-change-open": { witnesses: productChangeOpenWitnesses, envPrefix: "SEMCTX_", subject: "Native product MCP change open" },
  "--change-open": { witnesses: changeOpenWitnesses, envPrefix: "SEMCTX_", subject: "Native MCP change open" },
  "--target-propose": { witnesses: targetWitnesses, envPrefix: "SEMCTX_", subject: "Native MCP target proposals" },
  "--windows-target-propose": { witnesses: windowsTargetWitnesses, envPrefix: "SEMCTX_", subject: "Installed Windows MCP first target proposal" },
};
const selected = mode ?? "installed";
assert.ok(binaryPath && extra.length === 0 && (mode === undefined || mode.startsWith("--"))
  && Object.hasOwn(modes, selected),
"Pass the semctx binary path, optionally with --handoff-explain, --reconcile-diff, --resume-v2, --change-open, --continuation-change-open, --product-change-open, --target-propose or --windows-target-propose");
assert.ok(mode === undefined || mode === "--handoff-explain" || mode === "--windows-target-propose" || process.platform !== "win32",
  "This MCP parity mode is unsupported on Windows");
if (mode === "--windows-target-propose") {
  assert.equal(`${process.platform}/${process.arch}`, "win32/x64");
  assert.equal(basename(realpathSync.native(binaryPath)).toLowerCase(), "semctx-mcp.exe");
}
assert.equal(Bun.version, "1.4.3");
const binary = realpathSync.native(binaryPath);
const git = Bun.which("git");
assert.ok(git, "Git is required for the MCP parity fixtures");
const { witnesses, envPrefix, subject } = modes[selected as keyof typeof modes];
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
      if (process.platform === "win32" && selected === "--handoff-explain" && scenario === "in-flight-drift") {
        continue;
      }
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
  console.log(`${subject} passed ${passed} cases against Bun ${Bun.version}`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
