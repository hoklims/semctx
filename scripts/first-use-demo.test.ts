import { afterAll, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import type { VerifyReport } from "@semantic-context/core";
import { buildCliPackage } from "./build-cli-package";
import { FIXTURE_CASES } from "./first-use-demo/fixture";
import { identifyPackagedCli, sha256Hex } from "./first-use-demo/identity";
import { runChild } from "./first-use-demo/process";
import { asVerifyReport, runFirstUseDemo, MANIFEST_FILENAME } from "./first-use-demo/runner";

const repoRoot = resolve(import.meta.dir, "..");
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-first-use-demo-test-")));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
let sequence = 0;
const fresh = (name: string) => join(scratch, `${++sequence}-${name}`);

function report(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    schemaVersion: 1, verdict: "PASS", base: null, head: "HEAD", mergeBase: null, range: null,
    changedFiles: FIXTURE_CASES.map(c => c.file.relPath), changedSymbols: [], impactedContracts: [],
    impactedInvariants: [], recommendedTests: [], contradictions: [], unknowns: [], findings: [],
    summary: { blockCount: 0, warnCount: 0 }, ...overrides,
  };
}

function expectedWarningReport(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  const symbol = { id: "sym:interface:src/cart.ts:Cart:1", name: "Cart", kind: "interface", file: "src/cart.ts" };
  return report({
    verdict: "WARN",
    changedSymbols: [symbol],
    findings: [{
      rule: "contract_changed_without_test", tier: "advisory", severity: "warn",
      message: "exported contract changed without a covering test", nodeIds: [symbol.id], locations: [],
    }],
    summary: { blockCount: 0, warnCount: 1 },
    ...overrides,
  });
}

function expectBlockedObservations(
  outcome: ReturnType<typeof runFirstUseDemo>,
  verdict: "PASS" | "WARN" | "BLOCK",
  unknown: string,
): void {
  if (
    outcome.verdict !== verdict
    || outcome.cases.length !== FIXTURE_CASES.length
    || !outcome.unknowns.includes(unknown)
    || outcome.workingDiffDigest === null
    || outcome.packageVersion === null
  ) {
    process.stderr.write("DEMO_BLOCKED_OBSERVATION_PRESERVATION_MISMATCH\n");
  }
  expect(outcome.verdict).toBe(verdict);
  expect(outcome.cases).toHaveLength(FIXTURE_CASES.length);
  expect(outcome.unknowns).toContain(unknown);
  expect(outcome.workingDiffDigest).toMatch(/^[a-f0-9]{64}$/);
  expect(outcome.packageVersion).toBe("0.0.0");
}

function fakeCli(options: {
  setup?: string; setupCode?: number; verify?: string; verifyCode?: number;
  drift?: boolean; headDrift?: boolean; rejectAmbientRepositoryEnv?: boolean;
  fixtureMutation?: "version-edit" | "setup-edit" | "index-edit" | "index-edit-verify-restore" | "index-staged" | "index-delete" | "index-rename" | "index-inject" | "verify-edit";
  writeSemctxMetadata?: boolean;
  semctxLinkTarget?: string;
} = {}): string {
  const folder = fresh("fake-runtime"); mkdirSync(folder);
  const path = join(folder, "index.js");
  writeFileSync(path, `import { execFileSync } from 'node:child_process';
import { appendFileSync, mkdirSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
const cmd = process.argv[2];
const mutation = ${JSON.stringify(options.fixtureMutation ?? null)};
const mutateFixture = (phase) => {
  if (mutation === phase + '-edit') appendFileSync('src/greeting.ts', '\\n// changed by selected CLI');
  if (mutation === 'index-edit-verify-restore' && phase === 'index') appendFileSync('src/greeting.ts', '\\n// changed by selected CLI');
  if (mutation === 'index-edit-verify-restore' && phase === 'verify') writeFileSync('src/greeting.ts', ${JSON.stringify(FIXTURE_CASES[0]!.file.changed)});
  if (mutation === phase + '-staged') { appendFileSync('src/cart.ts', '\\n// staged by selected CLI'); execFileSync('git', ['add', 'src/cart.ts'], { cwd: process.cwd() }); }
  if (mutation === phase + '-delete') rmSync('src/pricing.ts');
  if (mutation === phase + '-rename') renameSync('src/pricing.ts', 'src/renamed.ts');
  if (mutation === phase + '-inject') writeFileSync('src/injected.ts', 'export const injected = true;\\n');
};
const writeMetadata = (phase) => {
  if (${options.writeSemctxMetadata ?? false}) { mkdirSync('.semctx', { recursive: true }); appendFileSync('.semctx/fake-runtime.log', phase + '\\n'); }
};
const linkMetadata = () => {
  const target = ${JSON.stringify(options.semctxLinkTarget ?? null)};
  if (target !== null) symlinkSync(target, '.semctx', process.platform === 'win32' ? 'junction' : 'dir');
};
const controlledGit = new Set(['GIT_CONFIG_NOSYSTEM', 'GIT_CONFIG_GLOBAL']);
const forbidden = Object.keys(process.env).filter(key => (/^GIT_/i.test(key) && !controlledGit.has(key.toUpperCase())) || key.toUpperCase() === 'SEMCTX_ROOT');
const expectedGlobalConfig = process.platform === 'win32' ? 'NUL' : '/dev/null';
const controlledConfigMissing = process.env.GIT_CONFIG_NOSYSTEM !== '1' || process.env.GIT_CONFIG_GLOBAL !== expectedGlobalConfig;
if (${options.rejectAmbientRepositoryEnv ?? false} && (forbidden.length > 0 || controlledConfigMissing)) { console.error([...forbidden, 'controlled=' + !controlledConfigMissing].join(',')); process.exit(17); }
if (cmd === '--version') { mutateFixture('version'); console.log('0.0.0'); }
else if (cmd === 'setup') { mutateFixture('setup'); linkMetadata(); writeMetadata('setup'); console.log(${JSON.stringify(options.setup ?? '{"setupReady":true}')}); process.exit(${options.setupCode ?? 0}); }
else if (cmd === 'index') {
  mutateFixture('index'); writeMetadata('index');
  console.log('{}');
}
else if (cmd === 'verify') {
  mutateFixture('verify'); writeMetadata('verify');
  if (${options.drift ?? false}) appendFileSync(fileURLToPath(import.meta.url), '\\n// drift');
  if (${options.headDrift ?? false}) execFileSync('git', ['-c', 'user.name=Semctx Test', '-c', 'user.email=test@example.invalid', 'commit', '--allow-empty', '-q', '-m', 'unexpected head move'], { cwd: process.cwd() });
  console.log(${JSON.stringify(options.verify ?? JSON.stringify(report()))}); process.exit(${options.verifyCode ?? 0});
} else process.exit(9);
`);
  return path;
}

function gitRevParseWrapper(mode: "fail" | "malformed"): string {
  const folder = fresh(`git-${mode}`); mkdirSync(folder);
  const realGit = Bun.which("git");
  if (realGit === null) throw new Error("git is required for first-use demo tests");
  if (process.platform === "win32") {
    const wrapper = join(folder, "git.cmd");
    writeFileSync(wrapper, `@echo off\r\necho %* | %SystemRoot%\\System32\\findstr.exe /C:"rev-parse HEAD" >NUL\r\nif %ERRORLEVEL% EQU 0 (\r\n${mode === "fail" ? "  exit /b 1" : "  echo not-a-commit\r\n  exit /b 0"}\r\n)\r\n"${realGit}" %*\r\nexit /b %ERRORLEVEL%\r\n`, "utf8");
    return folder;
  }
  const wrapper = join(folder, "git");
  const quotedGit = realGit.replaceAll("'", "'\\''");
  writeFileSync(wrapper, `#!/bin/sh\ncase " $* " in\n  *" rev-parse HEAD "*) ${mode === "fail" ? "exit 1" : "printf '%s\\n' not-a-commit; exit 0"} ;;\nesac\nexec '${quotedGit}' "$@"\n`, "utf8");
  chmodSync(wrapper, 0o755);
  return folder;
}

let packageBuild: Promise<string> | undefined;
function packagedCli(): Promise<string> {
  packageBuild ??= buildCliPackage(repoRoot, fresh("golden-runtime"));
  return packageBuild;
}

test("three controlled changes produce the actual packaged warning and no fabricated per-file verdict", async () => {
  const cliPath = await packagedCli();
  const outDir = fresh("golden");
  const outcome = runFirstUseDemo({ cliPath, outDir });
  expect(outcome.status, outcome.detail ?? "").toBe("COMPLETED");
  expect(outcome.verdict).toBe("WARN");
  expect(outcome.commands.map(c => c.label)).toEqual(["version", "setup", "index", "verify-diff"]);
  expect(outcome.commands.every(c => c.code === 0)).toBe(true);
  expect(outcome.cases.map(c => c.observedRules)).toEqual([[], ["contract_changed_without_test"], []]);
  expect(outcome.cases.every(c => c.matchedExpectation)).toBe(true);
  expect(outcome.workingDiffDigest).toMatch(/^[a-f0-9]{64}$/);
  expect(outcome.fixtureHeadCommit).toMatch(/^[a-f0-9]{40}$/);
  expect(outcome.cli.runtimeFiles.some(f => f.path.includes("typescript-lib/"))).toBe(true);
  expect(outcome.cli.authenticatedSource).toBe("UNKNOWN");
  expect(outcome.packageVersion).toMatch(/^\d+\.\d+\.\d+/);
  const markdown = readFileSync(join(outDir, "report.md"), "utf8");
  expect(markdown).toContain("Global verdict for the combined diff");
  for (const unknown of outcome.unknowns) expect(markdown).toContain(unknown);
  expect(markdown).not.toContain("that PASS");
  expect(JSON.parse(readFileSync(join(outDir, MANIFEST_FILENAME), "utf8")).status).toBe("COMPLETED");
  for (const command of outcome.commands) expect(existsSync(join(outDir, command.stdoutFile))).toBe(true);
}, 120_000);

test("the packaged offline verifier replays the public request without a checkout or execution authority", async () => {
  const launcher = await packagedCli();
  const cli = join(dirname(launcher), "bin", process.platform === "win32" ? "semctx.exe" : "semctx");
  const fixtures = join(repoRoot, "packages/change-authorization-verifier/test/fixtures");
  const request = JSON.parse(readFileSync(join(fixtures, "frozen-request.json"), "utf8")) as Record<string, unknown>;
  const expected = readFileSync(join(fixtures, "frozen-report.jcs.txt"), "utf8").trimEnd();
  const cwd = fresh("offline-verification");
  mkdirSync(cwd);
  const check = (body: Record<string, unknown>, code: number): string => {
    const bytes = JSON.stringify(body);
    const file = join(cwd, "request.json");
    writeFileSync(file, bytes);
    const child = runChild([cli, "control", "verify-authorization", "request.json"], {
      cwd, env: { PATH: "", NO_COLOR: "1", SystemRoot: process.env.SystemRoot },
    });
    expect(child.code, child.stderr).toBe(code);
    expect(readFileSync(file, "utf8")).toBe(bytes);
    expect(readdirSync(cwd)).toEqual(["request.json"]);
    if (code === 1) expect(child.stderr).toContain("failed its public schema");
    else expect(child.stderr).toBe("");
    return child.stdout;
  };
  expect(check(request, 0)).toBe(expected + "\n");
  expect(JSON.parse(check({ ...request, expectedAuthorityDescriptorDigest: null }, 3))).toMatchObject({
    result: "REQUIRE_EVIDENCE", executionAuthority: "none", blockingEnabled: false,
  });
  expect(JSON.parse(check({ ...request, capsule: null }, 3))).toMatchObject({
    result: "FAILED", executionAuthority: "none", blockingEnabled: false,
  });
  expect(check({}, 1)).toBe("");
}, 120_000);

test("existing output is preserved even with forged ownership, or when empty", () => {
  const cli = fakeCli();
  for (const forged of [false, true]) {
    const outDir = fresh("existing"); mkdirSync(outDir);
    if (forged) writeFileSync(join(outDir, MANIFEST_FILENAME), JSON.stringify({ kind: "semctx-first-use-demo-manifest-v1" }));
    const sentinel = join(outDir, "sentinel"); writeFileSync(sentinel, "keep");
    expect(runFirstUseDemo({ cliPath: cli, outDir }).status).toBe("BLOCKED");
    expect(readFileSync(sentinel, "utf8")).toBe("keep");
  }
  const empty = fresh("empty"); mkdirSync(empty);
  expect(runFirstUseDemo({ cliPath: cli, outDir: empty }).status).toBe("BLOCKED");
});

test("linked output and linked ancestor cannot write through outside", () => {
  const outside = fresh("outside"); mkdirSync(outside);
  const link = fresh("link"); symlinkSync(outside, link, process.platform === "win32" ? "junction" : "dir");
  const cli = fakeCli();
  for (const outDir of [link, join(link, "new-output")]) expect(runFirstUseDemo({ cliPath: cli, outDir }).reason).toBe("INVALID_OUTPUT_PATH");
  expect(existsSync(join(outside, "new-output"))).toBe(false);
});

test("missing and mismatched frozen artifacts write no output", () => {
  const outDir = fresh("missing");
  expect(runFirstUseDemo({ cliPath: fresh("absent.js"), outDir }).reason).toBe("CLI_ARTIFACT_MISSING");
  expect(existsSync(outDir)).toBe(false);
  expect(runFirstUseDemo({ cliPath: fakeCli(), outDir, expectedArtifactDigest: "0".repeat(64) }).reason).toBe("ARTIFACT_DRIFT");
  expect(existsSync(outDir)).toBe(false);
});

test("support libraries are part of runtime identity", () => {
  const cli = fakeCli(); const lib = join(dirname(cli), "typescript-lib"); mkdirSync(lib);
  const before = identifyPackagedCli(cli).runtimeDigest;
  writeFileSync(join(lib, "lib.d.ts"), "declare const x: number;");
  expect(identifyPackagedCli(cli).runtimeDigest).not.toBe(before);
});

test.each([
  ["malformed setup", { setup: "bad json" }, "SETUP_OUTPUT_MALFORMED"],
  ["setup failure", { setupCode: 1 }, "SETUP_CHILD_FAILED"],
  ["not ready", { setup: '{"setupReady":false}' }, "SETUP_NOT_READY"],
  ["empty verify", { verify: "{}" }, "VERIFY_OUTPUT_INCOMPLETE"],
  ["malformed verify", { verify: "bad json" }, "VERIFY_OUTPUT_MALFORMED"],
  ["missing case", { verify: JSON.stringify(report({ changedFiles: ["src/greeting.ts"] })) }, "FIXTURE_DRIFT"],
  ["extra case", { verify: JSON.stringify(report({ changedFiles: [...FIXTURE_CASES.map(c => c.file.relPath), "foreign.ts"] })) }, "FIXTURE_DRIFT"],
  ["unexpected exit", { verifyCode: 2 }, "VERIFY_CHILD_UNEXPECTED_EXIT"],
  ["artifact mutation", { drift: true }, "ARTIFACT_DRIFT"],
] as const)("rejects %s from a real child and persists the blocked outcome", (_name, options, reason) => {
  const outDir = fresh("negative");
  const outcome = runFirstUseDemo({ cliPath: fakeCli(options), outDir });
  expect(outcome.reason).toBe(reason);
  expect(outcome.status).toBe("BLOCKED");
  expect(JSON.parse(readFileSync(join(outDir, MANIFEST_FILENAME), "utf8")).reason).toBe(reason);
}, 30_000);

test("a no-op substitute cannot complete the frozen demonstration", () => {
  const outDir = fresh("no-op");
  const unknown = "PASS report still has an unsupported product observation";
  const outcome = runFirstUseDemo({ cliPath: fakeCli({ verify: JSON.stringify(report({ unknowns: [unknown] })) }), outDir });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("UNEXPECTED_ANALYSIS");
  expectBlockedObservations(outcome, "PASS", unknown);
  expect(outcome.cases.map(item => item.matchedExpectation)).toEqual([true, false, true]);
  expect(readFileSync(join(outDir, "raw", "verify-diff.stdout.txt"), "utf8")).toContain('"verdict":"PASS"');
  const manifest = JSON.parse(readFileSync(join(outDir, MANIFEST_FILENAME), "utf8"));
  expect(manifest.status).toBe("BLOCKED");
  expect(manifest.verdict).toBe("PASS");
  expect(manifest.unknowns).toContain(unknown);
  expect(readFileSync(join(outDir, "report.md"), "utf8")).toContain(unknown);
});

test.each(["src/greeting.ts", "src/pricing.ts"])(
  "a location-only warning on %s cannot hide behind the expected contract warning",
  (relPath) => {
    const expected = expectedWarningReport();
    const contractFinding = (expected.findings as Record<string, unknown>[])[0]!;
    const outcome = runFirstUseDemo({
      cliPath: fakeCli({
        verify: JSON.stringify(expectedWarningReport({
          findings: [
            contractFinding,
            {
              rule: "unexpected_location_only_warning", tier: "advisory", severity: "warn",
              message: "unexpected warning anchored to a frozen case", nodeIds: [], locations: [{ file: relPath, line: 1 }],
            },
          ],
          summary: { blockCount: 0, warnCount: 2 },
        })),
      }),
      outDir: fresh(`location-only-${relPath.replaceAll("/", "-")}`),
    });
    expect(outcome.status).toBe("BLOCKED");
    expect(outcome.reason).toBe("UNEXPECTED_ANALYSIS");
  },
);

test("a location-only contract warning is attributed to its frozen case", () => {
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({
      verify: JSON.stringify(expectedWarningReport({
        changedSymbols: [],
        findings: [{
          rule: "contract_changed_without_test", tier: "advisory", severity: "warn",
          message: "exported contract changed without a covering test", nodeIds: [], locations: [{ file: "src/cart.ts", line: 1 }],
        }],
      })),
    }),
    outDir: fresh("location-only-contract"),
  });
  if (outcome.status !== "COMPLETED") process.stderr.write("DEMO_LOCATION_ATTRIBUTION_MISMATCH\n");
  expect(outcome.status, outcome.detail ?? "").toBe("COMPLETED");
  expect(outcome.cases.map(c => c.observedRules)).toEqual([[], ["contract_changed_without_test"], []]);
});

test("a finding without a case anchor cannot silently disappear", () => {
  const expected = expectedWarningReport();
  const contractFinding = (expected.findings as Record<string, unknown>[])[0]!;
  const unknown = "WARN report retained despite an unassigned finding";
  const unassignedFinding = {
    rule: "unassigned_warning", tier: "advisory" as const, severity: "warn" as const,
    message: "warning without a frozen-case anchor", nodeIds: [], locations: [],
  };
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({
      verify: JSON.stringify(expectedWarningReport({
        unknowns: [unknown],
        findings: [
          contractFinding,
          unassignedFinding,
        ],
        summary: { blockCount: 0, warnCount: 2 },
      })),
    }),
    outDir: fresh("unassigned-finding"),
  });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("UNEXPECTED_ANALYSIS");
  expect(outcome.detail).toContain("unassigned_warning");
  expectBlockedObservations(outcome, "WARN", unknown);
  expect(outcome.cases[1]?.observedRules).toEqual(["contract_changed_without_test"]);
  if (JSON.stringify(outcome.unassignedFindings) !== JSON.stringify([unassignedFinding])) {
    process.stderr.write("DEMO_BLOCKED_FINDING_PRESERVATION_MISMATCH\n");
  }
  expect(outcome.unassignedFindings).toEqual([unassignedFinding]);
  const manifest = JSON.parse(readFileSync(join(outcome.outDir, MANIFEST_FILENAME), "utf8"));
  expect(manifest.unassignedFindings).toEqual([unassignedFinding]);
  const markdown = readFileSync(join(outcome.outDir, "report.md"), "utf8");
  expect(markdown).toContain("Unassigned product findings");
  expect(markdown).toContain("warning without a frozen-case anchor");
  expect(markdown).toContain("Product anchor(s): none reported");
});

test("a range mismatch cannot erase an unassigned finding from a valid product report", () => {
  const unassignedFinding = {
    rule: "unassigned_range_warning", tier: "advisory" as const, severity: "warn" as const,
    message: "unassigned warning retained across range rejection", nodeIds: [], locations: [],
  };
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({
      verify: JSON.stringify(expectedWarningReport({
        range: "HEAD~1..HEAD",
        findings: [
          ...(expectedWarningReport().findings as Record<string, unknown>[]),
          unassignedFinding,
        ],
        summary: { blockCount: 0, warnCount: 2 },
      })),
    }),
    outDir: fresh("range-with-unassigned-finding"),
  });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("FIXTURE_DRIFT");
  expect(outcome.detail).toContain("changed-file or range identity");
  expect(outcome.detail).toContain("missing case files: none");
  if (JSON.stringify(outcome.unassignedFindings) !== JSON.stringify([unassignedFinding])) {
    process.stderr.write("DEMO_BLOCKED_FINDING_PRESERVATION_MISMATCH\n");
  }
  expect(outcome.unassignedFindings).toEqual([unassignedFinding]);
  expect(JSON.parse(readFileSync(join(outcome.outDir, MANIFEST_FILENAME), "utf8")).unassignedFindings).toEqual([unassignedFinding]);
  expect(readFileSync(join(outcome.outDir, "report.md"), "utf8")).toContain("unassigned warning retained across range rejection");
});

test.each([
  [
    "blocking rule",
    {
      rule: "security_surface_without_verification", tier: "strict", severity: "block",
      message: "blocking finding on the exported contract", nodeIds: [], locations: [{ file: "src/cart.ts", line: 1 }],
    },
    "BLOCK",
    3,
    { blockCount: 1, warnCount: 1 },
  ],
  [
    "duplicate advisory rule",
    {
      rule: "contract_changed_without_test", tier: "advisory", severity: "warn",
      message: "duplicate warning on the exported contract", nodeIds: [], locations: [{ file: "src/cart.ts", line: 1 }],
    },
    "WARN",
    0,
    { blockCount: 0, warnCount: 2 },
  ],
] as const)("an additional %s cannot satisfy the exact frozen WARN expectation", (_name, extraFinding, verdict, verifyCode, summary) => {
  const expected = expectedWarningReport();
  const contractFinding = (expected.findings as Record<string, unknown>[])[0]!;
  const unknown = `${verdict} report retained after frozen expectation mismatch`;
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({
      verifyCode,
      verify: JSON.stringify(expectedWarningReport({
        verdict,
        unknowns: [unknown],
        findings: [contractFinding, extraFinding],
        summary,
      })),
    }),
    outDir: fresh(`additional-${_name.replaceAll(" ", "-")}`),
  });
  if (outcome.status !== "BLOCKED") {
    process.stderr.write("DEMO_EXACT_FROZEN_WARN_MISMATCH\n");
  }
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("UNEXPECTED_ANALYSIS");
  expect(outcome.detail).toContain("exported-contract-risk");
  if (verdict === "BLOCK") expect(outcome.detail).toContain("expected global WARN");
  expectBlockedObservations(outcome, verdict, unknown);
  expect(outcome.cases[1]?.observedRules).toContain(extraFinding.rule);
});

test.each([
  ["tier", "strict", "warn", "WARN", 0, { blockCount: 0, warnCount: 1 }],
  ["severity", "advisory", "block", "BLOCK", 3, { blockCount: 1, warnCount: 0 }],
] as const)("a same-rule finding with the wrong %s remains visible without satisfying the frozen case", (_dimension, tier, severity, verdict, verifyCode, summary) => {
  const expected = expectedWarningReport();
  const baseFinding = (expected.findings as Record<string, unknown>[])[0]! as unknown as VerifyReport["findings"][number];
  const finding: VerifyReport["findings"][number] = {
    ...baseFinding,
    tier,
    severity,
  };
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({
      verifyCode,
      verify: JSON.stringify(expectedWarningReport({ verdict, findings: [finding], summary })),
    }),
    outDir: fresh(`wrong-${_dimension}`),
  });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("UNEXPECTED_ANALYSIS");
  expect(outcome.cases[1]?.matchedExpectation).toBe(false);
  expect(outcome.cases[1]?.observedRules).toEqual(["contract_changed_without_test"]);
  if (JSON.stringify(outcome.cases[1]?.observedFindings) !== JSON.stringify([finding])) {
    process.stderr.write("DEMO_BLOCKED_FINDING_PRESERVATION_MISMATCH\n");
  }
  expect(outcome.cases[1]?.observedFindings).toEqual([finding]);
  const markdown = readFileSync(join(outcome.outDir, "report.md"), "utf8");
  expect(markdown).toContain(`contract_changed_without_test\` is ${tier}/${severity}`);
});

test("child and manifest records preserve measured duration and termination signal", () => {
  const child = runChild(
    [process.execPath, "--eval", "Bun.sleepSync(40)"],
    { cwd: repoRoot },
  );
  const terminated = runChild(
    [process.execPath, "--eval", "Bun.sleepSync(1000)"],
    { cwd: repoRoot, timeoutMs: 20 },
  );
  if (child.durationMs < 20 || terminated.durationMs < 10) {
    process.stderr.write("DEMO_PROCESS_DURATION_CAPTURE_MISMATCH\n");
  }
  if (child.signal !== null || terminated.signal !== "SIGKILL") {
    process.stderr.write("DEMO_PROCESS_SIGNAL_CAPTURE_MISMATCH\n");
  }
  expect(child.code).toBe(0);
  expect(child.signal).toBeNull();
  expect(child.durationMs).toBeGreaterThanOrEqual(20);
  expect(terminated.code).toBeNull();
  expect(terminated.signal).toBe("SIGKILL");
  expect(terminated.durationMs).toBeGreaterThanOrEqual(10);

  const outDir = fresh("process-status");
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport()) }),
    outDir,
  });
  expect(outcome.status, outcome.detail ?? "").toBe("COMPLETED");
  const manifest = JSON.parse(readFileSync(join(outDir, MANIFEST_FILENAME), "utf8")) as {
    commands: Array<{ durationMs?: unknown; signal?: unknown }>;
  };
  expect(manifest.commands).toHaveLength(4);
  for (const command of manifest.commands) {
    if (typeof command.durationMs !== "number") throw new Error("manifest command durationMs must be numeric");
    expect(Number.isFinite(command.durationMs)).toBe(true);
    expect(command.durationMs).toBeGreaterThanOrEqual(0);
    expect(command.signal).toBeNull();
  }
  const markdown = readFileSync(join(outDir, "report.md"), "utf8");
  expect(markdown).toContain("signal `none`");
  expect(markdown).toContain("Artifact download: not performed or measured");
});

test("recorded command digests bind the exact saved stdout and stderr bytes", () => {
  const outDir = fresh("raw-digests");
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport()) }),
    outDir,
  });
  expect(outcome.status, outcome.detail ?? "").toBe("COMPLETED");
  const manifest = JSON.parse(readFileSync(join(outDir, MANIFEST_FILENAME), "utf8")) as {
    commands: Array<{ stdoutFile: string; stdoutDigest: string; stderrFile: string; stderrDigest: string }>;
  };
  expect(manifest.commands).toHaveLength(outcome.commands.length);
  for (const command of manifest.commands) {
    const stdoutBytes = readFileSync(join(outDir, command.stdoutFile));
    const stderrBytes = readFileSync(join(outDir, command.stderrFile));
    const stdoutDigest = sha256Hex(stdoutBytes);
    const stderrDigest = sha256Hex(stderrBytes);
    if (command.stdoutDigest !== stdoutDigest || command.stderrDigest !== stderrDigest) {
      process.stderr.write("DEMO_RAW_CAPTURE_DIGEST_MISMATCH\n");
    }
    expect(command.stdoutDigest).toBe(stdoutDigest);
    expect(command.stderrDigest).toBe(stderrDigest);
  }
  const first = manifest.commands[0]!;
  const firstStdoutPath = join(outDir, first.stdoutFile);
  writeFileSync(firstStdoutPath, Buffer.concat([readFileSync(firstStdoutPath), Buffer.from("altered")]));
  expect(sha256Hex(readFileSync(firstStdoutPath))).not.toBe(first.stdoutDigest);
});

test.each(["fail", "malformed"] as const)("a %s result from fixture HEAD lookup cannot complete", (mode) => {
  const previousPath = process.env.PATH;
  process.env.PATH = `${gitRevParseWrapper(mode)}${delimiter}${previousPath ?? ""}`;
  try {
    const outcome = runFirstUseDemo({
      cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport()) }),
      outDir: fresh(`head-${mode}`),
    });
    expect(outcome.status).toBe("BLOCKED");
    expect(outcome.reason).toBe("FIXTURE_GIT_IDENTITY_FAILED");
  } finally {
    if (previousPath === undefined) delete process.env.PATH;
    else process.env.PATH = previousPath;
  }
});

test("children receive controlled Git config without ambient repository-routing variables", () => {
  const keys = [
    "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_EXTERNAL_DIFF",
    "GIT_CONFIG_COUNT", "GIT_CONFIG_NOSYSTEM", "GIT_CONFIG_GLOBAL", "SEMCTX_ROOT",
  ];
  const previous = new Map(keys.map(key => [key, process.env[key]]));
  for (const key of keys) process.env[key] = fresh(`hostile-${key}`);
  try {
    const outcome = runFirstUseDemo({
      cliPath: fakeCli({
        verify: JSON.stringify(expectedWarningReport()),
        rejectAmbientRepositoryEnv: true,
      }),
      outDir: fresh("sanitized-environment"),
    });
    expect(outcome.status, outcome.detail ?? "").toBe("COMPLETED");
  } finally {
    for (const [key, value] of previous) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
});

test("a CLI that moves fixture HEAD cannot complete with an unchanged working diff", () => {
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport()), headDrift: true }),
    outDir: fresh("head-drift"),
  });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("FIXTURE_DRIFT");
});

test.each([
  "version-edit",
  "setup-edit",
  "index-edit",
  "index-edit-verify-restore",
  "index-staged",
  "index-delete",
  "index-rename",
  "index-inject",
  "verify-edit",
] as const)("a CLI %s mutation cannot establish or change the accepted fixture snapshot", (fixtureMutation) => {
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport()), fixtureMutation }),
    outDir: fresh(`fixture-mutation-${fixtureMutation}`),
  });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("FIXTURE_DRIFT");
});

test("Semctx metadata may change while frozen source and Git state remain exact", () => {
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport()), writeSemctxMetadata: true }),
    outDir: fresh("semctx-metadata"),
  });
  expect(outcome.status, outcome.detail ?? "").toBe("COMPLETED");
  expect(outcome.workingDiffDigest).toMatch(/^[a-f0-9]{64}$/);
});

test("linked Semctx metadata cannot escape the disposable fixture", () => {
  const outside = fresh("semctx-link-target");
  mkdirSync(outside);
  const outcome = runFirstUseDemo({
    cliPath: fakeCli({ semctxLinkTarget: outside }),
    outDir: fresh("semctx-link"),
  });
  expect(outcome.status).toBe("BLOCKED");
  expect(outcome.reason).toBe("FIXTURE_DRIFT");
});

test("rejects inconsistent versions, verdicts, counts, findings and exit codes", () => {
  for (const invalid of [{ schemaVersion: 2 }, { verdict: "GREEN" }, { verdict: "BLOCK" }, { unknowns: [8] }, { summary: { warnCount: 1, blockCount: 0 } }, { findings: [{}] }, { changedSymbols: [{}] }]) expect(asVerifyReport(report(invalid), 0)).toBeNull();
  expect(asVerifyReport(report(), 3)).toBeNull();
});

test("renders product uncertainty and rejects removed force flag", () => {
  const outDir = fresh("unknown");
  const outcome = runFirstUseDemo({ cliPath: fakeCli({ verify: JSON.stringify(expectedWarningReport({ unknowns: ["STALE: test uncertainty"] })) }), outDir });
  expect(outcome.status).toBe("COMPLETED");
  expect(readFileSync(join(outDir, "report.md"), "utf8")).toContain("STALE: test uncertainty");
  const child = Bun.spawnSync([process.execPath, "scripts/first-use-demo.ts", "--force"], { cwd: repoRoot, stdout: "pipe", stderr: "pipe" });
  expect(child.exitCode).toBe(1);
  expect(new TextDecoder().decode(child.stderr)).toContain("Unknown or incomplete argument");
}, 30_000);
