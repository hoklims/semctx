param([switch]$AllowUnixAnalogue)

$ErrorActionPreference = 'Stop'
if (!$IsWindows -and !$AllowUnixAnalogue) { throw 'Windows is required for qualification' }
if ((& bun --version) -ne '1.4.3') { throw 'Pinned Bun 1.4.3 is required' }
$PSNativeCommandUseErrorActionPreference = $false
$fixture = @'
import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import {
  existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync,
  realpathSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";

const [era, scenario] = process.argv.slice(1);
const scenarios = {
  "same-root-alias": "ARTIFACT_MISSING",
  "different-root": "REPOSITORY_ROOT_MISMATCH",
  "live-directory-link": "ARTIFACT_INVALID",
  "dangling-directory-link": "ARTIFACT_MISSING",
  "live-file-link": "ARTIFACT_INVALID",
  "dangling-file-link": "ARTIFACT_MISSING",
  "exact-read-limit": "UNSUPPORTED_VERSION",
  "above-read-limit": "ARTIFACT_INVALID",
} as const;
assert.ok(era === "legacy" || era === "modern");
assert.ok(scenario && Object.hasOwn(scenarios, scenario));
const expected = scenarios[scenario as keyof typeof scenarios];
assert.equal(Bun.version, "1.4.3");
const windows = process.platform === "win32";
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-handoff-boundary-")));
const root = join(scratch, "repository");
const other = join(scratch, "other");
const directory = join(root, ".semctx/working/handoffs/v2");
const hash = "0".repeat(64);
const artifact = join(directory, hash + ".json");
const readLimit = 1024 * 1024;
const request = { schemaVersion: 1, capsuleHash: "sha256:" + hash };

function snapshot(path: string): unknown {
  const stat = lstatSync(path);
  if (stat.isSymbolicLink()) return { kind: "link", target: readlinkSync(path) };
  if (stat.isDirectory()) return readdirSync(path).sort().map((entry) => [entry, snapshot(join(path, entry))]);
  return { kind: "file", bytes: readFileSync(path).toString("base64") };
}

function verifyOutcome(
  response: { structuredContent?: unknown; content?: unknown; isError?: boolean },
  expectedCode: typeof expected,
): void {
  if (expectedCode === "REPOSITORY_ROOT_MISMATCH") {
    assert.equal(response.isError, true);
    assert.equal(response.structuredContent, undefined);
    assert.deepEqual(response.content, [{ type: "text", text: JSON.stringify({
      code: expectedCode, error: "repository root does not match the server-bound root",
    }) }]);
    return;
  }
  const refusal = {
    kind: "control_continuation_result", operation: "explain", reasonCode: expectedCode,
    report: null, schemaVersion: 1, status: "REFUSED",
  };
  assert.equal(response.isError, undefined);
  assert.deepEqual(response.structuredContent, refusal);
  assert.deepEqual(response.content, [{ type: "text", text: JSON.stringify(refusal) }]);
}

let phase = "fixture";

try {
  mkdirSync(root);
  mkdirSync(other);
  let requested = root;
  let testedLink: string | undefined;
  let size: number | undefined;
  if (scenario === "same-root-alias") {
    requested = join(scratch, "alias");
    symlinkSync(root, requested, windows ? "junction" : "dir");
    assert.equal(realpathSync.native(requested), root);
    testedLink = requested;
  }
  if (scenario.endsWith("directory-link")) {
    mkdirSync(join(root, ".semctx/working/handoffs"), { recursive: true });
    const outside = join(scratch, "directory-target");
    mkdirSync(outside);
    writeFileSync(join(outside, basename(artifact)), '{"schemaVersion":3}');
    symlinkSync(outside, directory, windows ? "junction" : "dir");
    testedLink = directory;
    if (scenario.startsWith("dangling")) rmSync(outside, { recursive: true });
  }
  if (scenario.endsWith("file-link")) {
    mkdirSync(directory, { recursive: true });
    const outside = join(scratch, "file-target.json");
    writeFileSync(outside, '{"schemaVersion":3}');
    symlinkSync(outside, artifact, "file");
    testedLink = artifact;
    if (scenario.startsWith("dangling")) rmSync(outside);
  }
  if (scenario === "exact-read-limit" || scenario === "above-read-limit") {
    mkdirSync(directory, { recursive: true });
    size = readLimit + (scenario === "above-read-limit" ? 1 : 0);
    const prefix = '{"schemaVersion":3,"padding":"';
    const suffix = '"}';
    writeFileSync(artifact, prefix + "x".repeat(size - prefix.length - suffix.length) + suffix);
    assert.equal(lstatSync(artifact).size, size);
  }
  const link = testedLink === undefined ? undefined : {
    lstatIsSymbolicLink: lstatSync(testedLink).isSymbolicLink(),
    targetExists: existsSync(testedLink),
  };
  if (link !== undefined) assert.equal(link.targetExists, !scenario.startsWith("dangling"));

  const before = snapshot(scratch);
  const env = Object.fromEntries(Object.entries(process.env)
    .filter((entry): entry is [string, string] => entry[1] !== undefined && entry[0].toUpperCase() !== "SEMCTX_ROOT"));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "handoff-artifact-boundary", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    phase = "connect";
    await client.connect(new StdioClientTransport({
      command: process.execPath, args: [join(process.cwd(), "src/index.ts")],
      cwd: scratch, stderr: "pipe", env,
    }), { timeout: 10_000 });
    phase = "first-call";
    const first = await client.callTool({
      name: "semctx_control_handoff_explain", arguments: { repositoryRoot: requested, request },
    }, { timeout: 10_000 });
    if (scenario === "different-root" || scenario === "same-root-alias") {
      verifyOutcome(first, "ARTIFACT_MISSING");
      phase = "second-call";
      const second = await client.callTool({
        name: "semctx_control_handoff_explain",
        arguments: { repositoryRoot: scenario === "different-root" ? other : root, request },
      }, { timeout: 10_000 });
      verifyOutcome(second, expected);
    } else {
      verifyOutcome(first, expected);
    }
  } finally { await client.close(); }
  phase = "effects";
  assert.deepEqual(snapshot(scratch), before);
  console.log(JSON.stringify({ platform: process.platform, architecture: process.arch,
    bun: Bun.version, era, scenario, size, link, observed: expected }));
  phase = "link-capability";
  if (link !== undefined) assert.equal(link.lstatIsSymbolicLink, true);
} catch (error) {
  const code = error instanceof Error && "code" in error ? error.code : undefined;
  const capability = code === "EPERM" || code === "EACCES" || code === "ENOTSUP" ? ` (${code})` : "";
  console.error(`Handoff boundary ${era}/${scenario} failed at ${phase}${capability}`);
  process.exitCode = 1;
} finally {
  try {
    rmSync(scratch, { recursive: true, force: true });
  } catch {
    console.error(`Handoff boundary ${era}/${scenario} could not clean up its fixture`);
    process.exitCode = 1;
  }
}
'@
$cases = @(
  'same-root-alias', 'different-root', 'live-directory-link', 'dangling-directory-link',
  'live-file-link', 'dangling-file-link', 'exact-read-limit', 'above-read-limit'
)
$failures = [System.Collections.Generic.List[string]]::new()
$repository = Split-Path -Parent $PSScriptRoot
Push-Location (Join-Path $repository 'packages/mcp-server')
try {
  foreach ($era in @('legacy', 'modern')) {
    foreach ($case in $cases) {
      & bun -e $fixture -- $era $case
      if ($LASTEXITCODE -ne 0) { $failures.Add("$era/$case ($LASTEXITCODE)") }
    }
  }
} finally {
  Pop-Location
}
if ($failures.Count -gt 0) { throw "Unproved cases: $($failures -join ', ')" }
