import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { indexRepository, loadControlState, proposeTargetArchitecture, recoverIndexEvidence, setupRepository } from "@semantic-context/app-services";
import { serializeControlReport } from "@semantic-context/control-model";
import { initWorkspace } from "@semantic-context/repository-store";

const [era, requestedScenario] = process.argv.slice(2);
const recordingVariants = [
  "recorded", "recorded-clock", "recorded-warn", "recorded-analysis-digest",
  "recorded-content-hash", "recorded-repository-hash",
];
const recorded = recordingVariants.includes(requestedScenario ?? "");
const mismatchedBaseline = requestedScenario === "recorded-content-hash" ||
  requestedScenario === "recorded-repository-hash";
const afterSetup = recorded || requestedScenario?.endsWith("-post-setup") === true;
const scenario = requestedScenario?.replace(/-post-setup$/u, "");
const windows = process.platform === "win32";
const fixed = process.env.SEMCTX_TARGET_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-target-proposal-")));
const root = join(scratch, "repository");
assert.equal(Bun.version, "1.4.3");
assert.ok(["legacy", "modern"].includes(era ?? ""));
assert.ok([...recordingVariants, "zero-elements", "one-element", "invalid-id", "stale", "collision", "malformed-unknown", "malformed-relation", "malformed-unsafe-revision"].includes(scenario ?? ""));
for (const name of Object.keys(process.env)) {
  if (/^(?:GIT$|GIT_|GCM_)/iu.test(name)) delete process.env[name];
}
const gitConfig = join(scratch, "gitconfig");
writeFileSync(gitConfig, "");
Object.assign(process.env, { GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });
const commitAsFixture = ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"];
const indexedAt = "2026-03-04T05:06:07.000Z";
const malformed = scenario?.startsWith("malformed-") === true;
const stale = scenario === "stale" || malformed;
const proposal = (elements: Parameters<typeof proposeTargetArchitecture>[1]["elements"]): Parameters<typeof proposeTargetArchitecture>[1] => ({
  schemaVersion: 1, targetId: "target.account", revision: 1, statement: "  Preserve account identity  ",
  elements, relations: [], preservedInvariantIds: [],
});
const artifactPath = ".semctx/semantic/targets/target.account/r1.target.json";
function seed() {
  const git = Bun.which("git");
  assert.ok(git);
  const run = (...args: string[]) => {
    const result = Bun.spawnSync([git, ...args], { cwd: root, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
    });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  };
  mkdirSync(join(root, "src"), { recursive: true });
  writeFileSync(join(root, "src/schema.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n/.semctx/semantic/targets/\n");
  run("init", "-qb", "main");
  run("config", "core.autocrlf", "false");
  run("config", "core.excludesFile", gitConfig);
  initWorkspace(root);
  run("add", "-f", ".gitignore", ".semctx/config.json", "src");
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  if (afterSetup) {
    assert.equal(setupRepository(root, { now: indexedAt }).kind, "setup");
    assert.equal(loadControlState(root).freshnessStatus.verdict, "DIRTY_KNOWN");
    run("add", "-f", ".gitignore", ".semctx/semantic");
    run(...commitAsFixture, "commit", "-qm", "record setup scaffold");
    assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
    const baseline = join(root, ".semctx", "verification-state.json");
    if (recorded) {
      assert.equal(recoverIndexEvidence(root, indexedAt).verification.report.verdict, "PASS");
      const state = JSON.parse(readFileSync(baseline, "utf8"));
      assert.equal(state.recordedAt, indexedAt);
      assert.equal(state.headCommit, run("rev-parse", "HEAD").trim());
      const digest = "sha256:" + "0".repeat(64);
      if (scenario === "recorded-clock") state.recordedAt = "2000-01-01T00:00:00.000Z";
      if (scenario === "recorded-warn") state.verdict = "WARN";
      if (scenario === "recorded-analysis-digest") state.analyzedSourceHash = digest;
      if (scenario === "recorded-content-hash") state.contentStateHash = digest;
      if (scenario === "recorded-repository-hash") state.repositoryStateHash = digest;
      if (scenario !== "recorded") writeFileSync(baseline, JSON.stringify(state, null, 2) + "\n");
    } else {
      assert.equal(setupRepository(root, { now: indexedAt }).kind, "setup");
      assert.equal(existsSync(baseline), false);
    }
    assert.deepEqual(readdirSync(join(root, ".semctx/working")), []);
    assert.deepEqual(readdirSync(join(root, ".semctx/semantic/changes")), []);
    assert.equal(existsSync(join(root, ".semctx/semantic/targets")), false);
  } else indexRepository(root, indexedAt);
  if (scenario === "collision") {
    const initial = proposeTargetArchitecture(root, proposal([]));
    assert.equal(initial.relativePath, artifactPath);
    run("add", "-f", "--", artifactPath);
    run(...commitAsFixture, "commit", "-qm", "record original proposed target");
    assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
    indexRepository(root, indexedAt);
  }
  if (stale) run(...commitAsFixture, "commit", "--allow-empty", "-qm", "move head");
  return run;
}

function contents(directory = root, prefix = ""): Map<string, string> {
  const values = new Map<string, string>();
  for (const entry of readdirSync(directory, { withFileTypes: true }).sort((a, b) => a.name < b.name ? -1 : a.name === b.name ? 0 : 1)) {
    const path = prefix + entry.name;
    if (path === ".git") continue;
    const location = join(directory, entry.name);
    if (entry.isDirectory()) {
      values.set(path + "/", "directory");
      for (const [nested, bytes] of contents(location, path + "/")) values.set(nested, bytes);
    } else {
      assert.ok(entry.isFile());
      values.set(path, readFileSync(location).toString("base64"));
    }
  }
  return values;
}
try {
  const git = seed();
  const element = { id: "semantic:goal.account", level: 2, category: "goal", fingerprint: "account identity" } as const;
  const command = proposal(scenario === "one-element" ? [element] : []);
  if (scenario === "invalid-id") command.targetId = "Bad target";
  const request: Record<string, unknown> = { ...command };
  if (scenario === "malformed-unknown") request.extra = true;
  if (scenario === "malformed-relation") request.relations = [
    { from: "repo:account", to: "repo:account", relation: "preserves", fingerprint: "edge", extra: true },
  ];
  if (scenario === "malformed-unsafe-revision") request.revision = Number.MAX_SAFE_INTEGER + 1;
  if (scenario === "collision") command.statement = "Do not replace an existing proposal";
  const statusCommand = mismatchedBaseline ? Bun.spawnSync([
    process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts"), "status", "--json",
  ], { cwd: root, env: process.env, timeout: 15_000 }) : undefined;
  if (statusCommand) {
    assert.equal(statusCommand.exitCode, 3, statusCommand.stderr.toString());
    assert.deepEqual(JSON.parse(statusCommand.stdout.toString()).reasons, ["SEMANTIC_LIFECYCLE_INVALID"]);
  }
  const freshness = statusCommand
    ? JSON.parse(statusCommand.stdout.toString()).verdict : loadControlState(root).freshnessStatus.verdict;
  assert.equal(freshness, mismatchedBaseline ? "UNSEALED" : stale ? "STALE" : "FRESH");
  const before = contents();
  const index = readFileSync(join(root, ".git/index"));
  const head = git("rev-parse", "HEAD").trim();
  assert.equal(git("status", "--porcelain", "--untracked-files=all"), "");
  if (scenario === "collision") {
    assert.throws(() => proposeTargetArchitecture(root, command), /target artifact revision already exists/);
    assert.deepEqual(contents(), before);
  }
  const ignoreBefore = git("status", "--porcelain", "--ignored", "--untracked-files=all");
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "target-fixture", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    const candidate = process.env["SEMCTX_TARGET_NATIVE"];
    const env = Object.fromEntries(Object.entries(process.env)
      .filter((entry): entry is [string, string] => typeof entry[1] === "string"));
    env.SEMCTX_ROOT = malformed ? "" : root;
    const malformedRoot = join(scratch, "malformed-root");
    if (malformed) mkdirSync(malformedRoot);
    if (candidate !== undefined) {
      const gitExecutable = Bun.which("git");
      assert.ok(gitExecutable);
      const gitOnly = windows ? dirname(realpathSync.native(gitExecutable)) : join(scratch, "git-only");
      if (!windows) {
        mkdirSync(gitOnly);
        symlinkSync(realpathSync.native(gitExecutable), join(gitOnly, "git"));
      }
      assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
      env.PATH = gitOnly;
    }
    if (windows && candidate !== undefined) env.SEMCTX_WINDOWS_TARGET_TRACE = "1";
    const transport = new StdioClientTransport({
      command: candidate ?? process.execPath,
      args: candidate === undefined ? [join(import.meta.dir, "../src/index.ts")]
        : basename(candidate) === (windows ? "semctx-mcp.exe" : "semctx-mcp") ? [] : ["--semctx-mcp-native-preview"],
      cwd: root, stderr: "pipe", env,
    });
    let diagnostics = "";
    transport.stderr?.on("data", (chunk: Buffer) => {
      diagnostics = (diagnostics + chunk.toString()).slice(-4096);
    });
    await client.connect(transport);
    const response = await client.callTool({ name: "semctx_control_target_propose",
      arguments: { repositoryRoot: malformed ? malformedRoot : root, command: request } },
      { timeout: 15_000 });
    const firstValid = malformed ? await client.callTool({ name: "semctx_control_target_propose",
      arguments: { repositoryRoot: root, command: proposal([]) } }, { timeout: 15_000 }) : undefined;
    if (firstValid !== undefined) {
      assert.equal(firstValid.isError, true);
      assert.equal(firstValid.content[0]?.type, "text");
      assert.equal(JSON.parse(firstValid.content[0].text).code, "CONTROL_INPUTS_UNSAFE");
      assert.deepEqual(readdirSync(malformedRoot), []);
    }
    const catalogue = (await client.listTools(undefined, { timeout: 15_000 })).tools;
    const descriptor = catalogue.find(tool => tool.name === "semctx_control_target_propose");
    assert.ok(descriptor);
    const first = response.content[0];
    assert.equal(first?.type, "text");
    assert.ok(first?.text);
    const report = JSON.parse(first.text);
    const after = contents();
    const status = git("status", "--porcelain", "--untracked-files=all");
    const ignored = git("status", "--porcelain", "--ignored", "--untracked-files=all");
    const addedGitEntries = ignored.split("\n").filter((line) => line && !ignoreBefore.split("\n").includes(line));
    assert.equal(git("rev-parse", "HEAD").trim(), head);
    assert.deepEqual(readFileSync(join(root, ".git/index")), index);
    if (scenario === "invalid-id" || stale || scenario === "collision" || mismatchedBaseline) {
      assert.equal(response.isError, true);
      assert.equal(report.code, mismatchedBaseline ? "CONFIG_INVALID"
        : scenario === "invalid-id" || malformed ? "INVALID_ARGUMENTS" : "CONTROL_INPUTS_UNSAFE");
      assert.deepEqual(after, before);
      assert.equal(status, "");
      assert.deepEqual(addedGitEntries, []);
      if (scenario === "collision") assert.ok(before.get(artifactPath));
      console.log(serializeControlReport({ response, descriptor, firstValid, freshness, status, addedGitEntries, unchanged: true, ...(scenario === "collision" ? { artifactBytes: before.get(artifactPath) } : {}) }));
    } else {
      const code = typeof report.code === "string" && /^[A-Z_]{1,48}$/u.test(report.code) ? report.code : "unavailable";
      const phases = [...diagnostics.matchAll(/^semctx-windows-target-refusal: ([a-z-]{1,48})\r?$/gmu)]
        .map((match) => match[1]).join(", ");
      assert.equal(response.isError, undefined, `Proposal refused (${code}); diagnostic phases: ${phases || "none"}`);
      assert.equal(report.relativePath, artifactPath);
      assert.equal(report.artifact.normativeStatus, "proposed");
      assert.equal(report.certifying, false);
      assert.equal(report.executionAuthority, "none");
      const bytes = readFileSync(join(root, artifactPath), "utf8");
      assert.deepEqual(JSON.parse(bytes), report.artifact);
      assert.equal(bytes, JSON.stringify(JSON.parse(bytes), null, 2) + "\n");
      const additions = [...after.keys()].filter(path => !before.has(path));
      assert.deepEqual(additions.filter(path => !path.endsWith("/")), [artifactPath]);
      assert.deepEqual(new Map([...after].filter(([path]) => before.has(path))), before);
      assert.equal(status, afterSetup ? `?? ${artifactPath}\n` : "");
      assert.deepEqual(addedGitEntries, [`${afterSetup ? "??" : "!!"} ${artifactPath}`]);
      const modes = windows ? undefined : additions.map((path) => lstatSync(join(root, path)).mode & 0o777);
      console.log(serializeControlReport({ response, descriptor, freshness, status, addedGitEntries, additions, modes, artifactBytes: after.get(artifactPath) }));
    }
  } finally { await client.close(); }
} finally { rmSync(scratch, { recursive: true, force: true }); }
