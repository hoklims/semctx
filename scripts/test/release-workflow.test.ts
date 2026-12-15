import { afterEach, describe, expect, test } from "bun:test";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { checkReleaseGroups } from "../check-release-groups";

const root = join(import.meta.dir, "..", "..");
const workflowPath = join(root, ".github", "workflows", "release.yml");
const workflow = Bun.YAML.parse(readFileSync(workflowPath, "utf8")) as {
  jobs: Record<string, {
    needs?: string;
    "runs-on"?: string;
    concurrency?: { group: string; "cancel-in-progress": boolean };
    strategy?: { matrix: { include: Array<{ os: string; target: string; ext: string }> } };
    permissions?: Record<string, string>;
    "timeout-minutes"?: number;
    steps: Array<{ name?: string; run?: string; uses?: string; with?: Record<string, unknown>; shell?: string; if?: string; "continue-on-error"?: boolean }>;
  }>;
};
const temporaryDirectories: string[] = [];

afterEach(() => {
  for (const directory of temporaryDirectories.splice(0)) {
    rmSync(directory, { recursive: true, force: true });
  }
});

function releaseScript(job: string, name: string): string {
  const step = workflow.jobs[job]?.steps.find((candidate) => candidate.name === name);
  if (step?.run === undefined) {
    throw new Error(`release workflow script not found: ${job}/${name}`);
  }
  return step.run;
}

const publishScript = releaseScript(
  "publish",
  "Publish semctx to npm or prove the existing version is this commit",
);
const stableScript = releaseScript(
  "promote",
  "Advance the stable plugin channel after npm and two-host delivery are proven",
);
const githubReleaseScript = releaseScript(
  "stage-assets",
  "Stage native downloads as a prerelease before npm",
);

function runRegistry(mode: string): ShellResult {
  const script = releaseScript("registry-ready", "Wait for the accepted npm package to become public");
  return runShell(script, `
# Only simulated sleeps advance the test clock.
unset SECONDS
SECONDS=0
sleep() { SECONDS=$((SECONDS + $1)); printf 'SLEEP %s\\n' "$1" >> "$TEST_LOG"; }
npm() {
  printf '%s\\n' "$*" >> "$TEST_LOG"
  if [[ "$1" != "view" || "$2" != "semctx@1.2.3" ]]; then return 99; fi
  if [[ "$3" == "dist.integrity" ]]; then
    if [[ "$NPM_SCENARIO" == drift ]]; then echo sha512-different; else echo sha512-archive; fi
    return 0
  fi
  if [[ "$3" != "gitHead" ]]; then return 99; fi
  case "$NPM_SCENARIO" in
    delayed) if [[ "$SECONDS" -lt 450 ]]; then printf 'notice\\nE404 pending' >&2; return 1; fi ;;
    timeout) printf 'E404 pending\\n' >&2; return 1 ;;
    wrong) printf 'different-sha\\n'; return 0 ;;
    empty) return 0 ;;
    denied) printf 'E403 forbidden\\n' >&2; return 23 ;;
  esac
  printf '%s\\n' "$GITHUB_SHA"
}
`, { NPM_SCENARIO: mode, EXPECTED_INTEGRITY: "sha512-archive" });
}

describe("native release delivery", () => {
  test("requires one successful result from every group at the exact release commit", () => {
    const root = mkdtempSync(join(tmpdir(), "semctx-release-groups-"));
    temporaryDirectories.push(root);
    const sha = "a".repeat(40);
    const groups = ["bun-1", "bun-2", "bun-3", "bun-4", "rust-tools", "rust-product"];
    for (const [index, group] of groups.entries()) {
      expect(() => checkReleaseGroups(root, sha)).toThrow();
      const directory = join(root, "release-source-" + group);
      mkdirSync(directory);
      writeFileSync(join(directory, "source.json"), JSON.stringify({
        schema: 1, sha, group, index, total: groups.length, status: "passed",
      }));
    }
    checkReleaseGroups(root, sha);
    const last = join(root, "release-source-rust-product", "source.json");
    const original = readFileSync(last, "utf8");
    for (const defect of [{ sha: "b".repeat(40) }, { group: "bun-1" }, { index: 0 }, { total: 5 },
      { schema: 2 }, { status: "failed" }, { status: "skipped" }, { status: "cancelled" }]) {
      writeFileSync(last, JSON.stringify({ ...JSON.parse(original), ...defect }));
      expect(() => checkReleaseGroups(root, sha)).toThrow();
      writeFileSync(last, original);
      checkReleaseGroups(root, sha);
    }
    mkdirSync(join(root, "release-source-unexpected"));
    expect(() => checkReleaseGroups(root, sha)).toThrow();
  });

  test("all three supported targets must start the packed launcher before publishing", () => {
    const jobs = workflow.jobs;
    expect(jobs["stage-assets"]?.needs).toBe("pack-npm");
    expect(jobs["smoke-native"]?.needs).toBe("stage-assets");
    expect(jobs.publish?.needs).toBe("smoke-native");
    for (const job of ["build-native", "smoke-native"]) {
      expect(jobs[job]?.["runs-on"]).toBe("${{ matrix.os }}");
      expect(jobs[job]?.strategy?.matrix).toEqual({ include: [
        { os: "ubuntu-latest", target: "linux-x64", ext: "tar.gz" },
        { os: "ubuntu-24.04-arm", target: "linux-arm64", ext: "tar.gz" },
        { os: "windows-latest", target: "win32-x64", ext: "zip" },
      ] });
    }
    const install = releaseScript("smoke-native", "Install the exact npm tarball and verify a change with a cold cache");
    expect(install).toContain('test ! -e "$SEMCTX_CACHE_DIR"');
    expect(install).toContain("npm ci --offline --ignore-scripts");
    expect(install).toContain('"$cli" index');
    expect(install).toContain('"$cli" verify diff --base HEAD^ --head HEAD');
    expect(releaseScript("smoke-native", "Check the Action verdict against the installed CLI"))
      .toContain("verdict !== process.env.ACTION_VERDICT");
    for (const job of ["smoke-native", "deliver"]) {
      expect(JSON.stringify(jobs[job])).not.toContain("SEMCTX_NATIVE_BIN_DIR");
    }
  });

  test.each(["complete", "missing-linux-x64", "missing-linux-arm64", "missing-win32-x64", "retired", "extra", "duplicate"])(
    "the real manifest builder accepts only the three required targets (%s)", (mode) => {
      const pack = releaseScript("pack-npm", "Assemble release checksums and immutable universal npm package");
      const cutoff = pack.indexOf("bun scripts/build-cli-package.ts");
      expect(cutoff).toBeGreaterThan(0);
      const result = runShell(pack.slice(0, cutoff), `
mkdir native-bundles
(
  cd native-bundles
  targets=(linux-x64 linux-arm64 win32-x64)
  if [[ "$MODE" == extra ]]; then targets+=(darwin-arm64); fi
  if [[ "$MODE" == retired ]]; then targets=(linux-x64 darwin-arm64 win32-x64); fi
  if [[ "$MODE" == duplicate ]]; then targets=(linux-x64 linux-x64 win32-x64); fi
  for target in "\${targets[@]}"; do
    if [[ "$MODE" == "missing-$target" ]]; then continue; fi
    ext=tar.gz
    if [[ "$target" == win32-x64 ]]; then ext=zip; fi
    file="semctx-v1.2.3-$target.$ext"
    echo "$target" > "$file"
    sha256sum "$file" >> candidates.sha256
  done
)
`, { MODE: mode });
      if (mode === "complete") expect(result.exitCode, result.stderr).toBe(0);
      else {
        expect(result.exitCode).not.toBe(0);
        expect(result.stderr).toMatch(/checksums|missing platform target|duplicate or mismatched asset/);
      }
    },
  );

  test("a tagged Action refuses an unsupported runner before a download", () => {
    const action = Bun.YAML.parse(readFileSync(join(root, "packages/github-action/action.yml"), "utf8")) as {
      runs: { steps: { run?: string }[] };
    };
    const download = action.runs.steps.find((step) => step.run?.includes("checksums.sha256"))?.run;
    expect(download).toBeDefined();
    const result = runShell(download!, 'curl() { echo download >> "$TEST_LOG"; return 99; }', {
      RUNNER_OS: "macOS", RUNNER_ARCH: "ARM64", SEMCTX_ACTION_REF: "v1.2.3", SEMCTX_ACTION_REPO: "hoklims/semctx",
    });
    expect(result.exitCode).toBe(1);
    expect(result.stdout).toContain("Unsupported native release platform");
    expect(result.log).toBe("");
  });

  test("repeats the five-file check before a retried publication or promotion", () => {
    const name = "Compare all five public downloads with the verified candidate";
    for (const [job, effect] of [["publish", publishScript], ["promote", stableScript]] as const) {
      const steps = workflow.jobs[job]!.steps;
      const download = steps.findIndex((step) => step.uses?.startsWith("actions/download-artifact@")
        && step.with?.name === "release-assets" && step.with?.path === "${{ runner.temp }}/release-assets");
      const check = steps.findIndex((step) => step.name === name);
      expect(download).toBeGreaterThanOrEqual(0);
      expect(check).toBeGreaterThan(download);
      for (const step of [steps[download]!, steps[check]!]) {
        expect(step.if).toBeUndefined();
        expect(step["continue-on-error"]).toBeUndefined();
      }
      expect(steps[check]!.shell).toBe("bash");
      expect(check).toBeLessThan(steps.findIndex((step) => step.run === effect));
      expect(releaseScript(job, name)).toBe(releaseScript("stage-assets", name));
    }
  });

  test.each(["valid", "source", "different"])("requires the verified Action download: %s", (mode) => {
    const script = releaseScript("smoke-native", "Verify the Action used the downloaded release");
    const result = runShell(script, `
installed=consumer-cache/native/v1.2.3/linux-x64/bin
native=semctx-action-native/bin
mkdir -p "$installed" "$native" semctx-action-download
for file in semctx semctx-typescript-indexer; do
  echo "$file" > "$installed/$file"
  echo "$file" > "$native/$file"
done
if [[ "$MODE" != source ]]; then echo bundle > semctx-action-download/semctx-v1.2.3-linux-x64.tar.gz; fi
if [[ "$MODE" == different ]]; then echo wrong > "$native/semctx-typescript-indexer"; fi
`, { MODE: mode, RUNNER_OS: "Linux", SEMCTX_TARGET: "linux-x64", SEMCTX_EXT: "tar.gz" });
    expect(result.exitCode).toBe(mode === "valid" ? 0 : 1);
    if (mode === "different") expect(result.stdout).toContain("differ");
  });

  test.each(["same", "empty-cli", "empty-action", "blocked"])("verifies the fixture symbol in both reports: %s", (mode) => {
    const check = releaseScript("smoke-native", "Check the Action verdict against the installed CLI");
    const ok = { verdict: "PASS", changedSymbols: [{ id: "sym:function:src/value.ts:value" }] };
    const empty = { verdict: "PASS", changedSymbols: [] };
    const cli = mode === "empty-cli" ? empty : ok;
    const action = mode === "empty-action" ? empty : ok;
    if (mode === "blocked") ok.verdict = "BLOCK";
    const result = runShell(check, `
mkdir -p consumer-fixture/.semctx/reports
echo '${JSON.stringify(cli)}' > report.json
echo '${JSON.stringify(action)}' > consumer-fixture/.semctx/reports/verify.json
`, { ACTION_VERDICT: action.verdict });
    expect(result.exitCode).toBe(mode === "same" ? 0 : 1);
    if (mode !== "same") expect(result.stderr).toContain("unexpected fixture report");
  });

  test.each(["ok", "missing", "corrupt"])("public asset read-back rejects drift: %s", (mode) => {
    const script = releaseScript("stage-assets", "Compare all five public downloads with the verified candidate");
    const result = runShell(script, `
mkdir release-assets
for file in semctx-v1.2.3-{linux-x64,linux-arm64}.tar.gz semctx-v1.2.3-win32-x64.zip checksums.sha256 release-manifest.json; do
  echo "$file" > "release-assets/$file"
done
curl() {
  local url="" output=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      https://github.com/hoklims/semctx/releases/download/v1.2.3/*) url="$1" ;;
      --output) shift; output="$1" ;;
    esac
    shift
  done
  local file="\${url##*/}"
  echo "$file" >> "$TEST_LOG"
  if [[ "$file" == release-manifest.json && "$MODE" == missing ]]; then return 22; fi
  if [[ "$file" == release-manifest.json && "$MODE" == corrupt ]]; then echo wrong > "$output"
  else echo "$file" > "$output"; fi
}
`, { MODE: mode });
    expect(result.log.trim().split("\n").sort()).toEqual([
      "checksums.sha256", "release-manifest.json",
      "semctx-v1.2.3-linux-arm64.tar.gz", "semctx-v1.2.3-linux-x64.tar.gz", "semctx-v1.2.3-win32-x64.zip",
    ]);
    expect(result.exitCode).toBe(mode === "ok" ? 0 : mode === "missing" ? 22 : 1);
    if (mode === "corrupt") expect(result.stdout).toContain("differ");
  });

  test.each(["same", "other", "absent"])("requires an identical embedded manifest: %s", (mode) => {
    const script = releaseScript("pack-npm", "Verify the embedded release manifest");
    const result = runShell(script, `
mkdir -p native-bundles npm-package package/dist
echo "manifest" > native-bundles/release-manifest.json
if [[ "$MODE" == same ]]; then echo "manifest" > package/dist/release-manifest.json; fi
if [[ "$MODE" == other ]]; then echo "changed" > package/dist/release-manifest.json; fi
tar -czf npm-package/semctx-1.2.3.tgz package
`, { MODE: mode });
    if (mode === "same") expect(result.exitCode).toBe(0);
    else {
      expect(result.exitCode).not.toBe(0);
      expect(result.stderr + result.stdout).toContain("release-manifest.json");
    }
  });

  test("a release tag refuses an incorrect checksum before starting the binary", () => {
    const action = Bun.YAML.parse(readFileSync(join(root, "packages/github-action/action.yml"), "utf8")) as {
      runs: { steps: { run?: string; if?: string; uses?: string }[] };
    };
    const download = action.runs.steps.find((step) => step.run?.includes("checksums.sha256"))?.run;
    expect(download).toBeDefined();
    for (const step of action.runs.steps.filter((step) => step.uses?.includes("setup-bun") || step.run?.includes("rustup"))) {
      expect(step.if).toBe("steps.acquire.outputs.build == 'true'");
    }
    const result = runShell(download!, `
curl() {
  case "$2" in
    */checksums.sha256) printf '%064d  semctx-v1.2.3-linux-x64.tar.gz\\n' 0 > "$4" ;;
    */semctx-v1.2.3-linux-x64.tar.gz) echo wrong > "$4" ;;
    *) return 99 ;;
  esac
}
`, { RUNNER_OS: "Linux", RUNNER_ARCH: "X64", SEMCTX_ACTION_REF: "v1.2.3", SEMCTX_ACTION_REPO: "hoklims/semctx" });
    expect(result.exitCode).toBe(1);
    expect(result.stdout).toContain("incorrect SHA-256");
  });

  test.each(["checksums", "archive"])("a missing %s on a release tag cannot trigger a source build", (missing) => {
    const action = Bun.YAML.parse(readFileSync(join(root, "packages/github-action/action.yml"), "utf8")) as {
      runs: { steps: { run?: string }[] };
    };
    const download = action.runs.steps.find((step) => step.run?.includes("checksums.sha256"))?.run;
    expect(download).toBeDefined();
    const result = runShell(download!, `
curl() {
  if [[ "$MISSING" == archive && "$2" == */checksums.sha256 ]]; then
    echo CHECKSUMS >> "$TEST_LOG"
    printf '%064d  semctx-v1.2.3-linux-x64.tar.gz\\n' 0 > "$4"
    return 0
  fi
  echo UNAVAILABLE >> "$TEST_LOG"
  return 22
}
rustup() { printf 'BUILD\\n' >> "$TEST_LOG"; return 99; }
bun() { printf 'BUILD\\n' >> "$TEST_LOG"; return 99; }
`, { RUNNER_OS: "Linux", RUNNER_ARCH: "X64", SEMCTX_ACTION_REF: "v1.2.3", SEMCTX_ACTION_REPO: "hoklims/semctx", MISSING: missing });
    expect(result.log).toBe(missing === "archive" ? "CHECKSUMS\nUNAVAILABLE\n" : "UNAVAILABLE\n");
    expect(result.exitCode).toBe(22);
  });
});

describe("registry availability gate", () => {
  test("promotion checks out the exact release commit before reading curated notes", () => {
    const checkout = workflow.jobs.promote?.steps.find((step) => step.uses?.startsWith("actions/checkout@"));
    expect(checkout?.uses).toBe("actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1");
    expect(checkout?.with).toEqual({
      ref: "${{ github.sha }}",
      "fetch-depth": 1,
      "persist-credentials": false,
    });
  });

  test("promotion depends on a separate read-only, bounded availability job", () => {
    expect(workflow.jobs["registry-ready"]?.needs).toBe("publish");
    expect(workflow.jobs["registry-ready"]?.permissions).toEqual({});
    expect(workflow.jobs["registry-ready"]?.["timeout-minutes"]).toBe(35);
    expect(workflow.jobs.deliver?.needs).toBe("registry-ready");
    expect(workflow.jobs.promote?.needs).toBe("deliver");
  });

  test("accepted publication survives a 7.5-minute delay without republishing", () => {
    const result = runRegistry("delayed");
    expect(result.exitCode).toBe(0);
    expect(result.stdout).toContain("NPM_AVAILABLE");
    expect(result.log.match(/^SLEEP /gm)?.length).toBe(15);
    expect(result.log).not.toContain("publish");
    expect(result.log).toContain("--fetch-retries=0 --fetch-timeout=10000");
  });

  test("failed-job retry checks the same version and commit without publication", () => {
    const result = runRegistry("same");
    expect(result.exitCode).toBe(0);
    expect(result.stdout).toContain("expected-sha");
    expect(result.log).not.toContain("publish");
    expect(result.log).not.toContain("SLEEP");
  });

  for (const mode of ["wrong", "empty"]) {
    test(`blocks immediately on ${mode} visible identity`, () => {
      const result = runRegistry(mode);
      expect(result.exitCode).toBe(1);
      expect(result.stdout).toContain("NPM_IDENTITY_MISMATCH");
      expect(result.log).not.toContain("SLEEP");
    });
  }

  test("rejects a public package with the same commit but different bytes", () => {
    const result = runRegistry("drift");
    expect(result.exitCode).toBe(1);
    expect(result.stdout).toContain("NPM_INTEGRITY_MISMATCH");
    expect(result.log).not.toContain("publish");
  });

  test("preserves registry access failure without retry or publication", () => {
    const result = runRegistry("denied");
    expect(result.exitCode).toBe(23);
    expect(result.stderr).toContain("E403");
    expect(result.log).not.toContain("SLEEP");
    expect(result.log).not.toContain("publish");
  });

  test("expires at thirty minutes with pending distinct from publish failure", () => {
    const result = runRegistry("timeout");
    expect(result.exitCode).toBe(1);
    expect(result.stdout).toContain("NPM_AVAILABILITY_TIMEOUT");
    expect(result.stdout).toContain("rerun failed jobs");
    expect(result.log.match(/^SLEEP /gm)?.length).toBe(60);
    const delays = result.log.split("\n").filter(line => line.startsWith("SLEEP "));
    expect(delays).toEqual(Array<string>(60).fill("SLEEP 30"));
    expect(result.log.match(/^view semctx@1\.2\.3 gitHead /gm)?.length).toBe(60);
    expect(result.log).not.toContain("dist.integrity");
    expect(result.log).not.toContain("publish");
  });
});

function bashExecutable(): string {
  const gitBash = "C:\\Program Files\\Git\\bin\\bash.exe";
  return process.platform === "win32" && existsSync(gitBash) ? gitBash : "bash";
}

function shellPath(path: string): string {
  return path.replaceAll("\\", "/");
}

interface ShellResult {
  exitCode: number;
  stdout: string;
  stderr: string;
  log: string;
}

function runShell(script: string, prelude: string, environment: Record<string, string>): ShellResult {
  const cwd = mkdtempSync(join(tmpdir(), "semctx-release-workflow-"));
  temporaryDirectories.push(cwd);
  const scriptPath = join(cwd, "step.sh");
  const logPath = join(cwd, "calls.log");
  writeFileSync(scriptPath, `${prelude}\n${script}\n`);
  const result = Bun.spawnSync(
    [bashExecutable(), "--noprofile", "--norc", "-e", "-o", "pipefail", shellPath(scriptPath)],
    {
      cwd,
      env: {
        ...process.env,
        GITHUB_REF_NAME: "v1.2.3",
        GITHUB_REPOSITORY: "hoklims/semctx",
        GITHUB_SHA: "expected-sha",
        RUNNER_TEMP: shellPath(cwd),
        TEST_LOG: shellPath(logPath),
        ...environment,
      },
      stdout: "pipe",
      stderr: "pipe",
    },
  );
  return {
    exitCode: result.exitCode,
    stdout: result.stdout.toString(),
    stderr: result.stderr.toString(),
    log: existsSync(logPath) ? readFileSync(logPath, "utf8") : "",
  };
}

function runPublish(mode: "absent" | "empty" | "same" | "other" | "drift" | "lookup-error"): ShellResult {
  const cwd = mkdtempSync(join(tmpdir(), "semctx-release-package-"));
  temporaryDirectories.push(cwd);
  writeFileSync(join(cwd, "semctx-1.2.3.tgz"), "archive");
  writeFileSync(join(cwd, "semctx-1.2.3.tgz.sha256"), "checksum");
  const scriptPath = join(cwd, "step.sh");
  const logPath = join(cwd, "calls.log");
  const prelude = `
sha256sum() { return 0; }
tar() { printf '%s\\n' '{"name":"semctx","version":"1.2.3","gitHead":"expected-sha"}'; }

sleep() { return 0; }
npm() {
  if [[ "$1" == "publish" ]]; then
    printf '%s\\n' PUBLISH >> "$TEST_LOG"
    : > "$RUNNER_TEMP/published"
    return 0
  fi
  if [[ "$1" != "view" ]]; then
    return 99
  fi
  field="$3"
  case "$NPM_SCENARIO:$field" in
    empty:version) return 0 ;;
    absent:version) printf '%s\\n' E404 >&2; return 1 ;;
    absent:gitHead)
      if [[ -f "$RUNNER_TEMP/published" ]]; then printf '%s\\n' "$GITHUB_SHA"; return 0; fi
      printf '%s\\n' E404 >&2; return 1 ;;
    same:version|drift:version|other:version) printf '%s\\n' '1.2.3'; return 0 ;;
    same:dist.integrity) echo "sha512-$(node -e 'console.log(require("node:crypto").createHash("sha512").update("archive").digest("base64"))')"; return 0 ;;
    drift:dist.integrity) echo sha512-different; return 0 ;;
    same:gitHead|drift:gitHead) printf '%s\\n' "$GITHUB_SHA"; return 0 ;;
    other:gitHead) printf '%s\\n' 'different-sha'; return 0 ;;
    lookup-error:version) printf '%s\\n' 'E500 registry unavailable' >&2; return 23 ;;
    *) return 98 ;;
  esac
}
`;
  writeFileSync(scriptPath, `${prelude}\n${publishScript}\n`);
  const result = Bun.spawnSync(
    [bashExecutable(), "--noprofile", "--norc", "-e", "-o", "pipefail", shellPath(scriptPath)],
    {
      cwd,
      env: {
        ...process.env,
        GITHUB_REF_NAME: "v1.2.3",
        GITHUB_SHA: "expected-sha",
        NPM_SCENARIO: mode,
        GITHUB_OUTPUT: shellPath(join(cwd, "output")),
        RUNNER_TEMP: shellPath(cwd),
        TEST_LOG: shellPath(logPath),
      },
      stdout: "pipe",
      stderr: "pipe",
    },
  );
  return {
    exitCode: result.exitCode,
    stdout: result.stdout.toString(),
    stderr: result.stderr.toString(),
    log: existsSync(logPath) ? readFileSync(logPath, "utf8") : "",
  };
}

const stablePrelude = `
gh() {
  if [[ "$1" != "api" ]]; then return 99; fi
  case "$STABLE_SCENARIO" in
    absent)
      if [[ "$*" == *"--method POST"* ]]; then printf '%s\\n' POST >> "$TEST_LOG"; return 0; fi
      printf '%s\\n' 'HTTP 404: Not Found' >&2; return 22 ;;
    same) printf '%s\\n' "$GITHUB_SHA"; return 0 ;;
    other)
      if [[ "$*" == *"--method PATCH"* ]]; then printf '%s\\n' "$*" >> "$TEST_LOG"; return 0; fi
      printf '%s\\n' 'previous-sha'; return 0 ;;
    lookup-error) printf '%s\\n' 'HTTP 500: unavailable' >&2; return 17 ;;
    *) return 98 ;;
  esac
}
`;

const releasePrelude = `
mkdir -p docs/releases
printf '%s\n' '# Semctx 1.2.3' > docs/releases/v1.2.3.md
release_api="repos/$GITHUB_REPOSITORY/releases/tags/$GITHUB_REF_NAME"
gh() {
  if [[ "$1" == "release" && "$2" == "create" && "$3" == "$GITHUB_REF_NAME" && "$*" == *"--verify-tag --notes-file docs/releases/v1.2.3.md"* ]]; then
    printf '%s\n' CREATE >> "$TEST_LOG"
    : > "$RUNNER_TEMP/created"
    return 0
  fi
  if [[ "$1" == "release" && "$2" == "edit" && "$3" == "$GITHUB_REF_NAME" && "$*" == *"--notes-file docs/releases/v1.2.3.md"* ]]; then
    printf '%s\n' EDIT >> "$TEST_LOG"
    : > "$RUNNER_TEMP/edited"
    return 0
  fi
  if [[ "$1" != "api" || "$2" != "$release_api" ]]; then return 99; fi
  exists=0
  case "$RELEASE_SCENARIO" in
    absent) if [[ -f "$RUNNER_TEMP/created" ]]; then exists=1; fi ;;
    present|draft|generated|already-public) exists=1 ;;
    lookup-error) printf '%s\n' 'HTTP 502: unavailable' >&2; return 19 ;;
    *) return 98 ;;
  esac
  if [[ "$exists" == 0 ]]; then printf '%s\n' 'HTTP 404: Not Found' >&2; return 22; fi
  case "$*" in
    *"--silent"*) return 0 ;;
    *"--jq .assets"*) echo "\${ASSET_COUNT:-5}" ;;
    *"--jq .tag_name"*) printf '%s\n' "\${RELEASE_READBACK_TAG:-$GITHUB_REF_NAME}" ;;
    *"--jq .prerelease"*) if [[ "$RELEASE_SCENARIO" == already-public ]]; then echo false; else echo true; fi ;;
    *"--jq .draft"*) if [[ "$RELEASE_SCENARIO" == draft ]]; then printf 'true\n'; else printf 'false\n'; fi ;;
    *"--jq .body"*)
      printf '%s\n' READBACK_BODY >> "$TEST_LOG"
      if [[ "$RELEASE_SCENARIO" == generated && ! -f "$RUNNER_TEMP/edited" ]]; then printf '%s\n' '## What is Changed'
      elif [[ "$RELEASE_READBACK_BODY_MODE" == empty ]]; then printf '\n'
      else printf '%s\n' '# Semctx 1.2.3'; fi ;;
    *) return 97 ;;
  esac
  return 0
}
`;

describe("release workflow shell syntax", () => {
  for (const [name, script] of [
    ["npm publication", publishScript],
    ["stable promotion", stableScript],
    ["GitHub prerelease", githubReleaseScript],
    ["promotion", releaseScript("promote", "Promote the verified prerelease without replacing its downloads")],
    ["consumer smoke", releaseScript("smoke-native", "Install the exact npm tarball and verify a change with a cold cache")],
  ] as const) {
    test(`${name} script passes bash syntax validation`, () => {
      const result = Bun.spawnSync([bashExecutable(), "--noprofile", "--norc", "-n"], {
        stdin: Buffer.from(script),
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(result.stderr.toString()).toBe("");
      expect(result.exitCode).toBe(0);
    });
  }
});

describe("npm publication fallback", () => {
  test("publishes and succeeds when the version is absent", () => {
    const result = runPublish("absent");
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("PUBLISH\n");
  });

  test("succeeds without publishing when the existing version has the expected commit", () => {
    const result = runPublish("same");
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("");
  });

  test("refuses a retry with a matching gitHead and different package bytes", () => {
    const result = runPublish("drift");
    expect(result.exitCode).toBe(1);
    expect(result.stdout).toContain("NPM_INTEGRITY_MISMATCH");
    expect(result.log).toBe("");
  });

  test("fails without publishing when the existing version has another commit", () => {
    const result = runPublish("other");
    expect(result.exitCode).toBe(1);
    expect(result.log).toBe("");
  });

  test("refuses a successful but empty version lookup without publishing", () => {
    const result = runPublish("empty");
    expect(result.log).toBe("");
    expect(result.exitCode).toBe(1);
    expect(result.stdout).toContain("NPM_VERSION_MISSING");
  });

  test("preserves a non-404 lookup failure and does not publish", () => {
    const result = runPublish("lookup-error");
    expect(result.exitCode).toBe(23);
    expect(result.log).toBe("");
  });
});

describe("prerelease promotion", () => {
  const recheck = releaseScript("promote", "Recheck the staged release before advancing stable");
  const promote = releaseScript("promote", "Promote the verified prerelease without replacing its downloads");
  const gh = `
gh() {
  case "$*" in
    "release edit $GITHUB_REF_NAME --repo $GITHUB_REPOSITORY --prerelease=false --latest")
      echo EDIT >> "$TEST_LOG"; : > "$RUNNER_TEMP/edited" ;;
    "api repos/$GITHUB_REPOSITORY/releases/tags/$GITHUB_REF_NAME --jq .tag_name") echo "$GITHUB_REF_NAME" ;;
    "api repos/$GITHUB_REPOSITORY/releases/tags/$GITHUB_REF_NAME --jq .draft") echo false ;;
    "api repos/$GITHUB_REPOSITORY/releases/tags/$GITHUB_REF_NAME --jq .prerelease")
      if [[ -f "$RUNNER_TEMP/edited" || "$MODE" == complete || "$MODE" == wrong-stable ]]; then echo false; else echo true; fi ;;
    "api repos/$GITHUB_REPOSITORY/releases/latest --jq .tag_name")
      if [[ "$MODE" == wrong-latest ]]; then echo v0.0.1; else echo "$GITHUB_REF_NAME"; fi ;;
    "api repos/$GITHUB_REPOSITORY/git/ref/heads/stable --jq .object.sha")
      if [[ "$MODE" == wrong-stable || "$MODE" == wrong-final ]]; then echo wrong; else echo "$GITHUB_SHA"; fi ;;
    *) return 99 ;;
  esac
}
`;

  test("serializes promotions across release tags", () => {
    expect(workflow.jobs.promote?.concurrency).toEqual({
      group: "semctx-stable-promotion",
      "cancel-in-progress": false,
    });
  });

  test("checks precede the stable write and promotion follows it", () => {
    const steps = workflow.jobs.promote!.steps.map((step) => step.run);
    expect(steps.indexOf(recheck)).toBeLessThan(steps.indexOf(stableScript));
    expect(steps.indexOf(promote)).toBeGreaterThan(steps.indexOf(stableScript));
  });

  for (const mode of ["staged", "complete", "wrong-stable", "wrong-latest", "wrong-final"]) {
    test(`promotes once and validates the final tag: ${mode}`, () => {
      const result = runShell(recheck + "\n" + promote, gh, { MODE: mode });
      expect(result.exitCode).toBe(mode.startsWith("wrong") ? 1 : 0);
      expect(result.log).toBe(mode === "staged" || mode === "wrong-latest" || mode === "wrong-final" ? "EDIT\n" : "");
    });
  }
});

describe("stable branch fallback", () => {
  test("creates the stable ref when it is absent", () => {
    const result = runShell(stableScript, stablePrelude, { STABLE_SCENARIO: "absent" });
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("POST\n");
  });

  test("does not mutate the stable ref when it already targets the release commit", () => {
    const result = runShell(stableScript, stablePrelude, { STABLE_SCENARIO: "same" });
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("");
  });

  test("updates another stable commit without force", () => {
    const result = runShell(stableScript, stablePrelude, { STABLE_SCENARIO: "other" });
    expect(result.exitCode).toBe(0);
    expect(result.log).toContain("--method PATCH");
    expect(result.log).toContain("force=false");
  });

  test("preserves a non-404 lookup failure and does not mutate the stable ref", () => {
    const result = runShell(stableScript, stablePrelude, { STABLE_SCENARIO: "lookup-error" });
    expect(result.exitCode).toBe(17);
    expect(result.log).toBe("");
  });
});

describe("GitHub Release fallback", () => {
  test("requires the reviewed release notes before anything is published", () => {
    const verifySteps = workflow.jobs.verify?.steps.map((step) => step.name ?? step.uses ?? "") ?? [];
    const notesIndex = verifySteps.indexOf("Require reviewed release notes before anything is published");
    const packSteps = workflow.jobs["pack-npm"]?.steps.map((step) => step.name ?? step.uses ?? "") ?? [];
    expect(notesIndex).toBeGreaterThan(0);
    expect(workflow.jobs["build-native"]?.needs).toBe("verify");
    expect(workflow.jobs["pack-npm"]?.needs).toBe("build-native");
    expect(packSteps).toContain("Assemble release checksums and immutable universal npm package");
    expect(releaseScript("verify", "Require reviewed release notes before anything is published"))
      .toContain('test -s "$notes_file"');
    expect(workflow.jobs.publish?.needs).toBe("smoke-native");
    expect(stableScript).not.toContain("notes_file");
  });

  test.each(["4", "6"])("an existing prerelease with %s assets cannot be reused", (count) => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "present", ASSET_COUNT: count });
    expect(result.exitCode).not.toBe(0);
    expect(result.log).not.toContain("EDIT");
  });

  test("creates the release when lookup returns 404, then reads back the tag, the published state and the brief", () => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "absent" });
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("CREATE\nREADBACK_BODY\n");
    expect(githubReleaseScript).toContain('--verify-tag --notes-file "$notes_file" --prerelease --latest=false');
    expect(JSON.stringify(workflow.jobs)).not.toContain("--clobber");
  });

  test("keeps an existing release that already carries the brief, without recreating or editing it", () => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "present" });
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("READBACK_BODY\n");
  });

  test("repairs an existing generated-only body with the reviewed brief and reads it back", () => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "generated" });
    expect(result.exitCode).toBe(0);
    expect(result.log).toBe("READBACK_BODY\nEDIT\nREADBACK_BODY\n");
  });

  test("fails on an existing draft release instead of publishing it silently", () => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "draft" });
    expect(result.exitCode).not.toBe(0);
    expect(result.log).toBe("");
  });

  test("rejects an already public release during staging", () => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "already-public" });
    expect(result.exitCode).not.toBe(0);
    expect(result.log).toBe("");
  });

  test("fails after creation when the release reads back with another tag", () => {
    const result = runShell(githubReleaseScript, releasePrelude, {
      RELEASE_SCENARIO: "absent",
      RELEASE_READBACK_TAG: "v9.9.9",
    });
    expect(result.exitCode).not.toBe(0);
    expect(result.log).toBe("CREATE\n");
  });

  test("fails when the body read back does not carry the brief", () => {
    const result = runShell(githubReleaseScript, releasePrelude, {
      RELEASE_SCENARIO: "absent",
      RELEASE_READBACK_BODY_MODE: "empty",
    });
    expect(result.exitCode).not.toBe(0);
    expect(result.log).toBe("CREATE\nREADBACK_BODY\n");
  });

  test("preserves a non-404 lookup failure and does not create a release", () => {
    const result = runShell(githubReleaseScript, releasePrelude, { RELEASE_SCENARIO: "lookup-error" });
    expect(result.exitCode).toBe(19);
    expect(result.log).toBe("");
  });

  test("canary: the mock rejects any release call that does not name this repository and tag", () => {
    const foreign = runShell('gh api "repos/other/repo/releases/tags/$GITHUB_REF_NAME" --jq .tag_name', releasePrelude, {
      RELEASE_SCENARIO: "present",
    });
    expect(foreign.exitCode).toBe(99);
    const unpinned = runShell('gh release create "$GITHUB_REF_NAME" --repo "$GITHUB_REPOSITORY"', releasePrelude, {
      RELEASE_SCENARIO: "absent",
    });
    expect(unpinned.exitCode).toBe(99);
    expect(unpinned.log).toBe("");
  });
});
