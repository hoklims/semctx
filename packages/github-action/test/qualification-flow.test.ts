import { afterAll, beforeAll, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { createDefaultConfig, createGlobSelectionConfig } from "@semantic-context/core";
import { initWorkspace, toDiskConfig } from "@semantic-context/repository-store";
import { indexRepository, runVerify } from "@semantic-context/app-services";
import { replaceLocalReportFile } from "../../../apps/cli/src/report-output";
import { buildNativeProduct } from "../../../scripts/build-native-product";

const REPO_ROOT = resolve(import.meta.dir, "../../..");
let nativeStaging = "";
let nativeCli = "";

function nodeOnlyEnv(): Record<string, string | undefined> {
  const bunExe = process.platform === "win32" ? "bun.exe" : "bun";
  const path = (process.env.PATH ?? "")
    .split(delimiter)
    .filter((entry) => entry.length > 0 && !existsSync(join(entry, bunExe)))
    .join(delimiter);
  return { ...process.env, PATH: path };
}

beforeAll(async () => {
  nativeStaging = mkdtempSync(join(tmpdir(), "semctx-action-native-"));
  const built = await buildNativeProduct(REPO_ROOT, nativeStaging);
  nativeCli = built.cliPath.replaceAll("\\", "/");
}, 600_000);

afterAll(() => {
  if (nativeStaging) {
    rmSync(nativeStaging, { recursive: true, force: true });
  }
});

test("Action default report remains outside qualified inputs and reaches the adapter", () => {
  const parsed = Bun.YAML.parse(readFileSync(join(import.meta.dir, "../action.yml"), "utf8")) as { inputs: { "report-path": { default: string } }; runs: { steps: { id?: string; env?: Record<string, string>; run?: string }[] } };
  expect(parsed.inputs["report-path"].default).toBe(".semctx/reports/verify.json");
  expect(parsed.runs.steps.find(step => step.id === "verify")?.env?.SEMCTX_REPORT).toBe("${{ inputs.report-path }}");
  expect(parsed.runs.steps.find(step => step.id === "adapter")?.env?.INPUT_REPORT_PATH).toBe("${{ inputs.report-path }}");
});

test("ordinary Action default report is created and reaches the real adapter", () => {
  const root = mkdtempSync(join(tmpdir(), "semctx-action-ordinary-"));
  try {
    mkdirSync(join(root, "src")); writeFileSync(join(root, ".gitignore"), ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n");
    writeFileSync(join(root, "src/main.ts"), "export function main(){return 1;}\n");
    const git = (...args: string[]) => {
      const child = Bun.spawnSync(["git", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
      expect(child.exitCode, new TextDecoder().decode(child.stderr)).toBe(0);
    };
    git("init", "-q"); git("add", "."); git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base");
    writeFileSync(join(root, "src/main.ts"), "export function main(){return 2;}\n");
    git("add", "."); git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "change");
    const parsed = Bun.YAML.parse(readFileSync(join(import.meta.dir, "../action.yml"), "utf8")) as { inputs: { "report-path": { default: string } }; runs: { steps: { id?: string; run?: string }[] } };
    const script = parsed.runs.steps.find(step => step.id === "verify")!.run!;
    const report = join(root, parsed.inputs["report-path"].default);
    expect(existsSync(join(root, ".semctx/reports"))).toBe(false);
    const bash = process.platform === "win32" && existsSync("C:/Program Files/Git/bin/bash.exe") ? "C:/Program Files/Git/bin/bash.exe" : "bash";
    for (const reportPath of [parsed.inputs["report-path"].default, report.replaceAll("\\", "/")]) {
    const step = Bun.spawnSync([bash, "--noprofile", "--norc", "-c", script], {
      cwd: REPO_ROOT, stdout: "pipe", stderr: "pipe", env: {
        ...nodeOnlyEnv(), SEMCTX_CLI_BIN: nativeCli,
        SEMCTX_TARGET: root.replaceAll("\\", "/"), SEMCTX_CONFIG: "", SEMCTX_REPORT: reportPath,
        SEMCTX_BASE: "HEAD^", SEMCTX_HEAD: "HEAD", GITHUB_ACTION_PATH: join(import.meta.dir, "..").replaceAll("\\", "/"),
      },
    });
    console.info(JSON.stringify({ exitCode: step.exitCode, stderr: new TextDecoder().decode(step.stderr) }));
    expect(step.exitCode, step.stderr.toString()).toBe(0);
    const content = JSON.parse(readFileSync(report, "utf8")) as { analysisAdmission?: unknown; verdict: string };
    expect(content.analysisAdmission).toBeUndefined();
    const outputs = join(root, "outputs"); const summary = join(root, "summary");
    const adapter = Bun.spawnSync(["node", join(import.meta.dir, "../src/adapter.mjs"), report], { stdout: "pipe", stderr: "pipe", env: { ...process.env, INPUT_FAIL_ON: "none", GITHUB_OUTPUT: outputs, GITHUB_STEP_SUMMARY: summary } });
    expect(adapter.exitCode).toBe(0);
    expect(readFileSync(outputs, "utf8")).toContain(`verdict=${content.verdict}`);
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
}, 60_000);

test("trusted Action qualification requirement rejects a repository-owned config downgrade", () => {
  const root = mkdtempSync(join(tmpdir(), "semctx-action-downgrade-"));
  try {
    mkdirSync(join(root,"src"));writeFileSync(join(root,".gitignore"),".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n");
    writeFileSync(join(root,"src/main.ts"),"export function main(){return 1;}\n");
    const policy = join(root,"ci-policy.json");
    writeFileSync(policy,JSON.stringify(toDiskConfig({...createGlobSelectionConfig(root),selectionMode:"qualified-static-v1",analysisProfile:"public-monorepo-static-v1",include:["src/**/*"]})));
    const git = (...args: string[]) => { const result=Bun.spawnSync(["git",...args],{cwd:root,stdout:"pipe",stderr:"pipe"});expect(result.exitCode).toBe(0); };
    git("init","-q");git("add",".");git("-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","-qm","qualified policy");
    writeFileSync(policy,JSON.stringify(toDiskConfig(createDefaultConfig(root))));
    git("add","ci-policy.json");git("-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","-qm","downgraded policy");
    const parsed=Bun.YAML.parse(readFileSync(join(import.meta.dir,"../action.yml"),"utf8")) as {runs:{steps:{id?:string;run?:string}[]}};
    const script=parsed.runs.steps.find(step=>step.id==="verify")!.run!;
    const bash=process.platform==="win32"&&existsSync("C:/Program Files/Git/bin/bash.exe")?"C:/Program Files/Git/bin/bash.exe":"bash";
    const step=Bun.spawnSync([bash,"--noprofile","--norc","-c",script],{cwd:REPO_ROOT,stdout:"pipe",stderr:"pipe",env:{...nodeOnlyEnv(),SEMCTX_CLI_BIN:nativeCli,SEMCTX_TARGET:root.replaceAll("\\","/"),SEMCTX_CONFIG:"ci-policy.json",SEMCTX_REPORT:".semctx/reports/verify.json",SEMCTX_BASE:"HEAD^",SEMCTX_HEAD:"HEAD",GITHUB_ACTION_PATH:join(import.meta.dir,"..").replaceAll("\\","/")}});
    expect(step.exitCode, step.stderr.toString()).toBe(0);
    const report=join(root,".semctx/reports/verify.json");const value=JSON.parse(readFileSync(report,"utf8")) as {analysisAdmission?:unknown;verdict:string};
    expect(value.analysisAdmission).toBeUndefined();
    const adapter=Bun.spawnSync(["node",join(import.meta.dir,"../src/adapter.mjs"),report],{stdout:"pipe",stderr:"pipe",env:{...process.env,INPUT_FAIL_ON:"none",INPUT_REQUIRE_QUALIFIED:"true"}});
    console.info(JSON.stringify({stepExit:step.exitCode,reportVerdict:value.verdict,admission:value.analysisAdmission??null,adapterExit:adapter.exitCode}));
    expect(adapter.exitCode).toBe(1);
    const ordinary=Bun.spawnSync(["node",join(import.meta.dir,"../src/adapter.mjs"),report],{stdout:"pipe",stderr:"pipe",env:{...process.env,INPUT_FAIL_ON:"none",INPUT_REQUIRE_QUALIFIED:"false"}});
    expect(ordinary.exitCode).toBe(0);
    expect(JSON.parse(readFileSync(report,"utf8")).analysisAdmission).toBeUndefined();
  } finally {rmSync(root,{recursive:true,force:true});}
},60_000);

test("Action delegates a fresh qualified rejection to the adapter and preserves operational errors", () => {
  const root = mkdtempSync(join(tmpdir(), "semctx-action-qualified-"));
  try {
    mkdirSync(join(root, "src")); writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    writeFileSync(join(root, "src/main.ts"), "export function main() { return 1; }\n");
    writeFileSync(join(root, "hidden.mjs"), "export default () => 1;\n");
    for (const args of [["init", "-q"], ["add", "."], ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture"]]) expect(Bun.spawnSync(["git", ...args], { cwd: root }).exitCode).toBe(0);
    initWorkspace(root, { ...createGlobSelectionConfig(root), selectionMode: "qualified-static-v1", analysisProfile: "public-monorepo-static-v1", include: ["src/**/*"], languages: { typescript: "on", javascript: "on" } });
    writeFileSync(join(root, "src/main.ts"), "export function main() { return 2; }\n");
    indexRepository(root, "2026-10-10T10:00:00.000Z");
    const report = runVerify(root, { kind: "working-tree" }).report;
    expect(report.analysisAdmission?.status).toBe("rejected");
    const fixture = join(root, "fixture.json"); writeFileSync(fixture, JSON.stringify(report));
    const parsed = Bun.YAML.parse(readFileSync(join(import.meta.dir, "../action.yml"), "utf8")) as { runs: { steps: { id?: string; run?: string }[] } };
    const script = parsed.runs.steps.find(step => step.id === "verify")!.run!;
    const bash = process.platform === "win32" && existsSync("C:/Program Files/Git/bin/bash.exe") ? "C:/Program Files/Git/bin/bash.exe" : "bash";
    const output = join(root, ".semctx/reports/verify.json");
    mkdirSync(join(root, ".semctx/reports"));
    const stubPath = join(root, "fixture-cli.sh");
    writeFileSync(stubPath, [
      "#!/usr/bin/env bash",
      'if [ "$1" = "verify" ]; then',
      '  case "$FIXTURE_MODE" in',
      '    valid) cp "$FIXTURE_REPORT" "$FIXTURE_OUT.new"; mv -f -- "$FIXTURE_OUT.new" "$FIXTURE_OUT" ;;',
      '    invalid) printf "{}" > "$FIXTURE_OUT.new"; mv -f -- "$FIXTURE_OUT.new" "$FIXTURE_OUT" ;;',
      "  esac",
      '  exit "$FIXTURE_CODE"',
      "fi",
      "exit 0",
      "",
    ].join("\n"));
    chmodSync(stubPath, 0o755);
    for (const [code, mode, expected] of [[3, "valid", 0], [1, "valid", 1], [2, "valid", 2], [3, "invalid", 3], [3, "missing", 3]] as const) {
      writeFileSync(output, JSON.stringify(report));
      const result = Bun.spawnSync([bash, "--noprofile", "--norc", "-c", script], { cwd: root, stdout: "pipe", stderr: "pipe", env: { ...process.env, SEMCTX_CLI_BIN: stubPath.replaceAll("\\", "/"), SEMCTX_TARGET: root.replaceAll("\\", "/"), SEMCTX_CONFIG: "", SEMCTX_REPORT: ".semctx/reports/verify.json", SEMCTX_BASE: "HEAD^", SEMCTX_HEAD: "HEAD", GITHUB_ACTION_PATH: join(import.meta.dir, "..").replaceAll("\\", "/"), FIXTURE_REPORT: fixture.replaceAll("\\", "/"), FIXTURE_OUT: output.replaceAll("\\", "/"), FIXTURE_CODE: String(code), FIXTURE_MODE: mode } });
      expect(result.exitCode).toBe(expected);
      if (expected === 0) {
        const outputs = join(root, "outputs"); const summary = join(root, "summary");
        const adapter = Bun.spawnSync(["node", join(import.meta.dir, "../src/adapter.mjs"), output], { stdout: "pipe", stderr: "pipe", env: { ...process.env, INPUT_FAIL_ON: "none", GITHUB_OUTPUT: outputs, GITHUB_STEP_SUMMARY: summary } });
        expect(adapter.exitCode).toBe(1);
        expect(readFileSync(outputs, "utf8")).toContain("verdict=BLOCK");
        expect(readFileSync(summary, "utf8")).toContain("BLOCK");
      }
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
}, 60_000);

test("Action preserves an outside report behind a consumer-owned linked parent on verification failure", () => {
  const root = mkdtempSync(join(tmpdir(), "semctx-action-link-"));
  const outside = mkdtempSync(join(tmpdir(), "semctx-action-outside-"));
  const linked = join(root, "reports"); const target = join(outside, "report.json");
  try {
    writeFileSync(target, "outside sentinel"); symlinkSync(outside, linked, "junction");
    const parsed = Bun.YAML.parse(readFileSync(join(import.meta.dir, "../action.yml"), "utf8")) as { runs: { steps: { id?: string; run?: string }[] } };
    const script = parsed.runs.steps.find(step => step.id === "verify")!.run!;
    const bash = process.platform === "win32" && existsSync("C:/Program Files/Git/bin/bash.exe") ? "C:/Program Files/Git/bin/bash.exe" : "bash";
    const stubPath = join(root, "fixture-fail.sh");
    writeFileSync(stubPath, '#!/usr/bin/env bash\nif [ "$1" = "verify" ]; then exit 1; fi\nexit 0\n');
    chmodSync(stubPath, 0o755);
    const result = Bun.spawnSync([bash, "--noprofile", "--norc", "-c", script], { cwd: root, stdout: "pipe", stderr: "pipe", env: { ...process.env, SEMCTX_CLI_BIN: stubPath.replaceAll("\\", "/"), SEMCTX_TARGET: root.replaceAll("\\", "/"), SEMCTX_CONFIG: "", SEMCTX_REPORT: "reports/report.json", SEMCTX_BASE: "HEAD^", SEMCTX_HEAD: "HEAD" } });
    expect(result.exitCode).toBe(1);
    expect(existsSync(target)).toBe(true);
    expect(() => replaceLocalReportFile(join(root, "reports/report.json"), "new report", root)).toThrow("existing symlink");
    expect(readFileSync(target, "utf8")).toBe("outside sentinel");
  } finally { if (existsSync(linked)) unlinkSync(linked); rmSync(root, { recursive: true, force: true }); rmSync(outside, { recursive: true, force: true }); }
});
