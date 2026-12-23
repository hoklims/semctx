import { afterEach, describe, expect, it } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

/** Git Bash on Windows, never the WSL `bash.exe` that System32 may put first on PATH. */
function bashExecutable(): string {
  const gitBash = "C:\\Program Files\\Git\\bin\\bash.exe";
  return process.platform === "win32" && existsSync(gitBash) ? gitBash : "bash";
}

// The composite action analyses a checkout it must not trust. Bun executes `$cwd/bunfig.toml`
// preload scripts and loads `$cwd/.env` before any entrypoint runs, so a `bun` step whose
// working directory is the consumer checkout lets a pull request run code on the runner
// (SEC-PPLUG-02). Every `bun` step therefore runs from the action's own checkout and names the
// analysed repository through an absolute `--root`.

const ACTION_YML = join(import.meta.dir, "..", "action.yml");
const REPO_ROOT = resolve(import.meta.dir, "..", "..", "..");
const TRUSTED_CWD = "${{ github.action_path }}/../..";
const CONSUMER_CWD = "${{ inputs.working-directory }}";

interface Step {
  name?: string;
  id?: string;
  run?: string;
  "working-directory"?: string;
  env?: Record<string, string>;
}

function steps(): Step[] {
  const parsed = Bun.YAML.parse(readFileSync(ACTION_YML, "utf8")) as { runs: { steps: Step[] } };
  return parsed.runs.steps;
}

const fixtures: string[] = [];

function hostileCheckout(): { root: string; marker: string } {
  const root = mkdtempSync(join(tmpdir(), "semctx-action-hostile-"));
  fixtures.push(root);
  const marker = join(root, "PRELOAD-RAN");
  writeFileSync(join(root, "bunfig.toml"), 'preload = ["./preload.ts"]\n');
  writeFileSync(join(root, "preload.ts"), `require("node:fs").writeFileSync(${JSON.stringify(marker)}, "ran");\n`);
  return { root, marker };
}

afterEach(() => {
  for (const path of fixtures.splice(0)) rmSync(path, { recursive: true, force: true });
});

describe("action.yml runs native semctx and never runs Bun inside the analysed checkout", () => {
  it("runs any Bun build step strictly from the action's own checkout", () => {
    const bunSteps = steps().filter((step) => /(^|\s)bun\s/.test(step.run ?? ""));
    expect(bunSteps.length).toBe(1);
    for (const step of bunSteps) {
      expect({ name: step.name, cwd: step["working-directory"] }).toEqual({ name: step.name, cwd: TRUSTED_CWD });
    }
  });

  it("resolves the consumer directory with node inside the workspace, then invokes native semctx with absolute --root", () => {
    const target = steps().find((step) => step.id === "target");
    expect(target?.["working-directory"]).toBe(CONSUMER_CWD);
    expect(target?.run).toContain("node -e");
    expect(target?.run).toContain("fs.realpathSync.native(process.env.GITHUB_WORKSPACE)");
    expect(target?.run).toContain("working-directory resolves outside the workspace");
    expect(target?.run).toContain("printf 'root<<%s\\n%s\\n%s\\n'");
    expect(target?.run).not.toMatch(/(^|\s)bun\s/);

    const verify = steps().find((step) => step.id === "verify");
    expect(verify?.["working-directory"]).toBe(TRUSTED_CWD);
    expect(verify?.env?.SEMCTX_CLI_BIN).toBe("");
    expect(verify?.env?.SEMCTX_TARGET).toBe("${{ steps.target.outputs.root }}");
    expect(verify?.run).not.toMatch(/(^|\s)bun\s/);
    const cliLines = (verify?.run ?? "").split("\n").filter((line) => /^\s*"\$semctx_bin"\s/.test(line));
    expect(cliLines).toHaveLength(3);
    for (const line of cliLines) expect(line).toContain('--root "$SEMCTX_TARGET"');
    expect(verify?.run).not.toContain("--root .");
    expect(verify?.run).toContain('report="$SEMCTX_TARGET/$SEMCTX_REPORT"');
  });

  it("witness: the target step accepts a workspace subdirectory and refuses a directory outside the workspace", () => {
    const target = steps().find((step) => step.id === "target");
    const workspace = mkdtempSync(join(tmpdir(), "semctx-action-workspace-"));
    const outside = mkdtempSync(join(tmpdir(), "semctx-action-outside-"));
    fixtures.push(workspace, outside);
    mkdirSync(join(workspace, "packages", "app"), { recursive: true });
    const run = (cwd: string) => {
      const output = join(cwd, "github-output.txt");
      writeFileSync(output, "");
      const result = Bun.spawnSync([bashExecutable(), "--noprofile", "--norc", "-c", target?.run ?? "exit 99"], {
        cwd,
        env: { ...process.env, GITHUB_WORKSPACE: workspace, GITHUB_OUTPUT: output },
        stdout: "pipe",
        stderr: "pipe",
      });
      return { exitCode: result.exitCode, output: readFileSync(output, "utf8"), stderr: result.stderr.toString() };
    };

    const inside = run(join(workspace, "packages", "app"));
    expect(inside.exitCode).toBe(0);
    expect(inside.output).toMatch(/^root<<semctx-target-\d+\n.+\/packages\/app\nsemctx-target-\d+\n$/);
    expect(inside.output).not.toContain("\\");

    const escaped = run(outside);
    expect(escaped.exitCode).toBe(1);
    expect(escaped.stderr).toContain("working-directory resolves outside the workspace");
    expect(escaped.output).toBe("");
  });

  it("native semctx started inside a hostile checkout ignores its bunfig.toml", () => {
    const build = Bun.spawnSync(
      ["cargo", "build", "--manifest-path", resolve(REPO_ROOT, "rust/app/Cargo.toml"), "--locked", "--bin", "semctx"],
      { cwd: REPO_ROOT, stdout: "pipe", stderr: "pipe" },
    );
    expect(build.exitCode, build.stderr.toString()).toBe(0);
    const targetRoot = process.env.CARGO_TARGET_DIR
      ? resolve(REPO_ROOT, process.env.CARGO_TARGET_DIR)
      : resolve(REPO_ROOT, "target.noindex");
    const nativeCli = resolve(targetRoot, "debug", process.platform === "win32" ? "semctx.exe" : "semctx");
    const checkout = hostileCheckout();
    const result = Bun.spawnSync([nativeCli, "--version"], { cwd: checkout.root, stdout: "pipe", stderr: "pipe" });
    expect(result.exitCode).toBe(0);
    expect(existsSync(checkout.marker)).toBe(false);
  }, 180_000);

  it("native semctx index in a hostile checkout ignores bunfig.toml in semctx-typescript-indexer", async () => {
    const { buildNativeProduct } = await import("../../../scripts/build-native-product");
    const staged = mkdtempSync(join(tmpdir(), "semctx-launch-isolation-native-"));
    try {
      const built = await buildNativeProduct(REPO_ROOT, staged);
      const checkout = hostileCheckout();
      writeFileSync(join(checkout.root, "index.ts"), "export function ok(): number { return 1; }\n");
      const git = (args: string[]) => Bun.spawnSync(["git", ...args], { cwd: checkout.root, stdout: "pipe", stderr: "pipe" });
      expect(git(["init", "-q"]).exitCode).toBe(0);
      expect(git(["add", "."]).exitCode).toBe(0);
      expect(git(["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "init"]).exitCode).toBe(0);
      expect(Bun.spawnSync([built.cliPath, "init"], { cwd: checkout.root, stdout: "pipe", stderr: "pipe" }).exitCode).toBe(0);
      const indexed = Bun.spawnSync([built.cliPath, "index", "--json"], { cwd: checkout.root, stdout: "pipe", stderr: "pipe" });
      expect(indexed.exitCode, indexed.stderr.toString()).toBe(0);
      expect(existsSync(checkout.marker)).toBe(false);
    } finally {
      rmSync(staged, { recursive: true, force: true });
    }
  }, 300_000);
});
