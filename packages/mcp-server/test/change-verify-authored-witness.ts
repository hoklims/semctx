import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [era, scenario, surface] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_AUTHORED_VERIFY_NATIVE ?? process.env.SEMCTX_AUTHORED_VERIFY_NATIVE;
const fixture = process.env.SEMCTX_CONTROL_AUTHORED_VERIFY_FIXTURE;
if (fixture !== undefined) mkdirSync(fixture);
const directory = realpathSync.native(fixture ?? mkdtempSync(join(tmpdir(), "semctx-change-verify-")));
const repositoryRoot = join(directory, "repository");
const basic = surface === "basic";
const tool = basic ? "semctx_verify_change" : "semctx_change_verify";
const cli = join(import.meta.dir, "../../../apps/cli/src/index.ts");
const git = Bun.which("git");
assert.ok(git);
const environment = Object.fromEntries(Object.entries(process.env).filter(
  (entry): entry is [string, string] => entry[1] !== undefined,
));
function run(command: string, ...args: string[]) {
  const result = Bun.spawnSync([command, ...args], { cwd: repositoryRoot, stdout: "pipe", stderr: "pipe",
    env: { ...environment, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" } });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout;
}
function commit(message: string) {
  assert.ok(git);
  run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", message);
}
function snapshot(root: string): Array<[string, string | undefined]> {
  return readdirSync(root).sort().flatMap((name): Array<[string, string | undefined]> => {
    if (name === ".git") return [];
    const path = join(root, name);
    if (statSync(path).isDirectory()) return [[path, undefined], ...snapshot(path)];
    return [[path, readFileSync(path).toString("base64")]];
  });
}
try {
  mkdirSync(join(repositoryRoot, "migrations"), { recursive: true });
  const sql = join(repositoryRoot, "migrations/fixture.sql");
  writeFileSync(sql, "CREATE TABLE account (id integer);\n");
  writeFileSync(join(repositoryRoot, ".gitignore"), ".semctx/\n");
  run(git, "init", "-q");
  run(git, "config", "core.autocrlf", "false");
  run(git, "add", "-f", ".gitignore", "migrations/fixture.sql");
  commit("schema");
  if (scenario !== "missing" && scenario !== "catalogue") {
    run(process.execPath, cli, "setup", "--json");
    const authoredPaths = basic ? [] : [".semctx/semantic/changes/change.fixture.sem", ".semctx/semantic/evidence.sem"];
    if (!basic) {
      writeFileSync(join(repositoryRoot, ".semctx/semantic/evidence.sem"), [
        "evidence evidence.fixture.account", "  statement: Fixture verifies account integrity",
        `  status: ${scenario === "partial" || scenario === "provided-blank-partial" ? "proposed" : "tested"}`, "",
      ].join("\n"));
      run(process.execPath, cli, "change", "open", "fixture", "--statement", "Account schema", "--json",
        "--requires", "evidence.fixture.account",
        ...(scenario === "dangling" ? ["--preserves", "invariant.fixture.required"] : []));
    }
    if (scenario === "untracked-authorship") {
      writeFileSync(join(repositoryRoot, ".git/info/exclude"), authoredPaths.join("\n") + "\n");
    }
    const scaffold = readdirSync(join(repositoryRoot, ".semctx/semantic"))
      .filter((name) => name.endsWith(".sem") && (basic || name !== "evidence.sem"))
      .map((name) => ".semctx/semantic/" + name);
    run(git, "add", "-f", ".gitignore", ".semctx/config.json", ...scaffold,
      ...(scenario === "untracked-authorship" ? [] : authoredPaths));

    commit("repository semantic inputs");
    for (const local of basic ? [".semctx/semctx.db"] : [".semctx/working/active-change.sem", ".semctx/semctx.db"]) {
      run(git, "check-ignore", "--", local);
    }
    for (const authoredPath of authoredPaths) {
      const match: ReturnType<typeof Bun.spawnSync> = Bun.spawnSync([git, "cat-file", "blob", `HEAD:${authoredPath}`], {
        cwd: repositoryRoot, stdout: "pipe", stderr: "pipe",
      });
      if (scenario === "untracked-authorship") assert.notEqual(match.exitCode, 0);
      else {
        assert.equal(match.exitCode, 0, match.stderr?.toString() ?? "Git blob unavailable");
        assert.deepEqual(match.stdout, readFileSync(join(repositoryRoot, authoredPath)));
      }
    }
    assert.equal(run(git, "status", "--porcelain", "--untracked-files=all").length, 0);
    run(process.execPath, cli, "index", "--json");
    if (scenario === "tampered-index") {
      const writable = new Database(join(repositoryRoot, ".semctx/semctx.db"));
      try { assert.ok(writable.run("DELETE FROM evidence").changes > 0); }
      finally { writable.close(); }
    }
    if (scenario === "overlay-drift") {
      const active = join(repositoryRoot, ".semctx/working/active-change.sem");
      writeFileSync(active, readFileSync(active, "utf8").replace("Account schema", "Different local objective"));
    }
    if (scenario === "evidence-drift") {
      const evidence = join(repositoryRoot, ".semctx/semantic/evidence.sem");
      writeFileSync(evidence, readFileSync(evidence, "utf8").replace("tested", "proposed"));
    }
    if (scenario === "stale" || scenario === "provided") {
      writeFileSync(sql, "CREATE TABLE account (id integer, label text);\n");
      if (scenario === "stale") {
        run(git, "add", "migrations/fixture.sql");
        commit("modified schema");
      }
    }
  }
  let hypothetical: string | undefined;
  if (scenario === "provided-clean" || scenario === "provided-clean-preimage-mismatch") {
    const original = readFileSync(sql);
    writeFileSync(sql, "CREATE TABLE account (id integer, label text);\n");
    hypothetical = run(git, "diff", "--no-ext-diff", "--no-color", "HEAD", "--").toString();
    writeFileSync(sql, original);
    assert.equal(run(git, "status", "--porcelain", "--untracked-files=all").length, 0);
    if (scenario === "provided-clean-preimage-mismatch") {
      hypothetical = hypothetical.replace("-CREATE TABLE account", "-CREATE TABLE another_account");
    }
  }
  const before = snapshot(repositoryRoot);
  const index = readFileSync(join(repositoryRoot, ".git/index"));
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "semctx-change-verify-authority-witness", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({ command: binary ?? process.execPath,
      args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"], cwd: directory, stderr: "pipe",
      env: { ...environment, SEMCTX_ROOT: repositoryRoot },
    }));
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter(({ name }) => name === tool)));
    } else {
      const blank = scenario === "provided-blank" || scenario === "provided-whitespace"
        || scenario === "provided-blank-partial";
      const provided = hypothetical ? { gitDiff: hypothetical }
        : scenario === "provided" ? {
          gitDiff: "diff --git a/migrations/fixture.sql b/migrations/fixture.sql\n--- a/migrations/fixture.sql\n+++ b/migrations/fixture.sql\n@@ -1 +1 @@\n-CREATE TABLE account (id integer);\n+CREATE TABLE account (id integer, label text);\n",
        } : blank ? { gitDiff: scenario === "provided-whitespace" ? "\u00a0\n\ufeff\u2002" : "" } : {};
      const response = await client.callTool({ name: tool, arguments: { repositoryRoot, ...(basic ? {} : { changeId: "fixture" }), ...provided } });
      if (basic) {
        assert.equal(response.isError, undefined);
        const verification = response.structuredContent as {
          verdict: string; head: string; changedFiles: string[]; unknowns: string[];
        };
        assert.equal(verification.verdict, hypothetical ? "BLOCK" : "PASS");
        assert.equal(verification.head, hypothetical ? "(provided)" : "HEAD");
        assert.deepEqual(verification.changedFiles, hypothetical ? ["migrations/fixture.sql"] : []);
        if (hypothetical) assert.match(verification.unknowns[0] ?? "", /SOURCE_IDENTITY_ABSENT/u);
      } else if (blank || hypothetical) {
        assert.equal(response.isError, undefined);
        const report = response.structuredContent as {
          verdict: string; findings: { kind: string }[];
          underlying: { verdict: string; head: string; changedFiles: string[]; unknowns: string[] };
        };
        assert.equal(report.verdict, "BLOCKED");
        assert.equal(report.underlying.verdict, "BLOCK");
        assert.equal(report.underlying.head, "(provided)");
        assert.deepEqual(report.underlying.changedFiles, hypothetical ? ["migrations/fixture.sql"] : []);
        if (blank) assert.equal(report.underlying.unknowns[0], "No changes detected in the diff.");
        assert.match(report.underlying.unknowns[blank ? 1 : 0] ?? "", /SOURCE_IDENTITY_ABSENT/u);
        assert.deepEqual(report.findings.map(({ kind }) => kind), scenario === "provided-blank-partial"
          ? ["underlying_block", "required_evidence_pending"] : ["underlying_block"]);
      }
      if (binary !== undefined && ["dangling", "evidence-drift", "overlay-drift", "provided", "stale", "tampered-index", "untracked-authorship"].includes(scenario ?? "")) {
        assert.equal(response.isError, true);
        assert.equal(response.structuredContent, undefined);
        assert.deepEqual(response.content, [{ type: "text", text: JSON.stringify({ code: "UNSUPPORTED", error: "Operation is unsupported" }) }]);
      }
      console.log(JSON.stringify(response).replaceAll(repositoryRoot, "<fixture-root>"));
    }
  } finally { await client.close(); }
  assert.deepEqual(snapshot(repositoryRoot), before);
  assert.deepEqual(readFileSync(join(repositoryRoot, ".git/index")), index);
} finally { rmSync(directory, { recursive: true, force: true }); }
