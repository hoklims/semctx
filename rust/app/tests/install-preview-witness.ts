import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, isAbsolute, join } from "node:path";
import { z } from "../../../packages/core/node_modules/zod";

const [candidate, ...extra] = process.argv.slice(2);
assert(candidate && isAbsolute(candidate) && extra.length === 0, "Pass the absolute native Semctx executable");
assert.equal(Bun.version, "1.4.3");
assert(process.platform === "darwin" || process.platform === "linux");
const git = Bun.which("git");
assert(git);
const reference = [process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts")];
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-install-preview-")));
const repository = join(scratch, "repository");
const nonRepository = join(scratch, "ordinary directory");
const conflicted = join(scratch, "conflicted");
const gitOnly = join(scratch, "git-only");
const emptyPath = join(scratch, "no-executables");
const present = join(scratch, "ordinary host sentinel");
const alias = join(scratch, "unadmitted-path-alias");
const home = join(scratch, "home");
const gitConfig = join(scratch, "gitconfig");
const title = "install";
const request = [title, "--dry-run", "--json"];
const observe = (argv: string[], cwd: string, path: string) => {
  const result = Bun.spawnSync(argv, {
    cwd, env: {
      PATH: path, HOME: home, NO_COLOR: "1", LANG: "C", LC_ALL: "C",
      CODEX_HOME: join(home, "codex"), CLAUDE_CONFIG_DIR: join(home, "claude"),
      GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1",
      BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0",
    },
    stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 30_000,
  });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
};
function snapshot(root: string): unknown[] {
  return readdirSync(root).sort().map((entry) => {
    const path = join(root, entry);
    const metadata = lstatSync(path);
    if (metadata.isSymbolicLink()) return [entry, "link", readlinkSync(path)];
    if (metadata.isDirectory()) return [entry, "directory", snapshot(path)];
    assert(metadata.isFile());
    return [entry, "file", createHash("sha256").update(readFileSync(path)).digest("hex")];
  });
}

try {
  for (const dir of [repository, nonRepository, conflicted, gitOnly, emptyPath, present, home]) mkdirSync(dir);
  writeFileSync(gitConfig, "");
  symlinkSync(git, join(gitOnly, "git"));
  symlinkSync(gitOnly, alias);
  writeFileSync(join(present, "codex"), '#!/bin/sh\nprintf "called\\n" > "$HOME/unexpected-host-call"\nexit 91\n', { mode: 0o755 });
  mkdirSync(join(repository, "migrations"));
  writeFileSync(join(repository, "migrations", "001.sql"), "CREATE TABLE account (id integer primary key);\n");
  for (const cwd of [repository, conflicted]) {
    const fixture = (...args: string[]) => {
      const result = observe([git, "-c", "maintenance.auto=false", "-c", `core.hooksPath=${emptyPath}`, ...args], cwd, gitOnly);
      assert.equal(result.code, 0, result.stderr);
    };
    fixture("init", "-qb", "main");
    fixture("config", "core.autocrlf", "false");
    if (cwd === repository) fixture("add", "-f", "--", "migrations/001.sql");
    fixture("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false",
      "commit", "--allow-empty", "-qm", "fixture");
  }
  writeFileSync(join(conflicted, ".semctx"), "workspace entry conflict\n");
  const presentPath = [gitOnly, present].join(delimiter);
  for (const host of ["codex", "claude"]) {
    assert.equal(Bun.which(host, { PATH: "/bin", cwd: repository }), null,
      "This witness must not query an installed host from the system PATH");
  }
  const snapshots = snapshot(scratch);
  const cases: Array<[string, string, string, string[]]> = [
    ["git-auto", repository, gitOnly, []],
    ["git-absent", repository, emptyPath, []],
    ["nonrepository", nonRepository, gitOnly, []],
    ["system-bin", repository, "/bin", []],
    ["explicit-root", nonRepository, gitOnly, ["--root", repository]],
    ["all", repository, gitOnly, ["--host", "all"]],
    ["codex", repository, gitOnly, ["--host", "codex"]],
    ["claude", repository, gitOnly, ["--host", "claude"]],
    ["skip-setup", repository, gitOnly, ["--skip-setup"]],
    ["skip-setup-codex", repository, gitOnly, ["--skip-setup", "--host", "codex"]],
    ["invalid-host", repository, gitOnly, ["--host", "bogus"]],
    ["bare-host", repository, gitOnly, ["--host"]],
    ["preflight-conflict-before-host-read", conflicted, presentPath, ["--host", "all"]],
  ];
  for (const [label, cwd, path, options] of cases) {
    const original = observe([...reference, ...request, ...options], cwd, path);
    assert.equal(original.code, 1, label);
    assert.equal(original.stderr, "", label);
    assert.deepEqual(observe([candidate, ...request, ...options], cwd, path), original, label);
    assert.deepEqual(snapshot(scratch), snapshots, label);
  }
  const realRequest = [title, "--json", "--skip-setup"];
  for (const [label, cwd, path, extra] of [
    ["skip-auto", repository, gitOnly, []],
    ["skip-all", nonRepository, emptyPath, ["--host=all"]],
    ["skip-codex", conflicted, emptyPath, ["--host=codex"]],
    ["skip-claude", nonRepository, presentPath, ["--host=claude", "--root", repository]],
    ["explicit-false", repository, gitOnly, ["--dry-run=false"]],
    ["bare-host", repository, gitOnly, ["--host"]],
    ["invalid-host", repository, gitOnly, ["--host=omp"]],
  ] as const) {
    for (const host of (label === "skip-claude" ? ["claude"] : ["codex", "claude"])) {
      const probe = observe([process.execPath, "-p", `Bun.which(${JSON.stringify(host)})`], cwd, path);
      assert.deepEqual(probe, { code: 0, stdout: "null\n", stderr: "" }, label);
    }
    const args = [...realRequest, ...extra];
    const original = observe([...reference, ...args], cwd, path);
    assert.equal(original.code, 1, label);
    assert.equal(original.stderr, "", label);
    const report = JSON.parse(original.stdout);
    if (label === "bare-host" || label === "invalid-host") {
      assert.equal(report.error.code, "INVALID_TASK_INPUT", label);
    } else {
      assert.equal(report.dryRun, false, label);
      assert.equal(report.workspace.status, "skipped", label);
      assert(!report.next.includes("re-run without --dry-run to apply this plan"), label);
    }
    assert.deepEqual(snapshot(scratch), snapshots, label);
    assert.deepEqual(observe([candidate, ...args], cwd, path), original, label);
    assert.deepEqual(snapshot(scratch), snapshots, label);
  }
  const setupRequest = [title, "--json"];
  const sentinel = observe([process.execPath, "-p", 'Bun.which("codex")'], conflicted, presentPath);
  assert.deepEqual(sentinel, { code: 0, stdout: join(present, "codex") + "\n", stderr: "" });
  for (const [label, cwd, path, extra, status] of [
    ["real-setup-auto", repository, gitOnly, [], "planned"],
    ["real-setup-explicit-false", repository, gitOnly, ["--dry-run=false"], "planned"],
    ["real-setup-all", repository, gitOnly, ["--host=all"], "planned"],
    ["real-setup-nonrepository", nonRepository, emptyPath, [], "not-a-repository"],
    ["real-setup-conflict-before-host-read", conflicted, presentPath, ["--host=all"], "failed"],
    ["real-setup-invalid-omp", repository, gitOnly, ["--host=omp"], null],
  ] as const) {
    const args = [...setupRequest, ...extra];
    const original = observe([...reference, ...args], cwd, path);
    assert.equal(original.code, 1, label);
    assert.equal(original.stderr, "", label);
    const report = JSON.parse(original.stdout);
    if (status === null) {
      assert.equal(report.error.code, "INVALID_TASK_INPUT", label);
    } else {
      assert.equal(report.dryRun, false, label);
      assert.equal(report.workspace.status, status, label);
      assert(!report.next.includes("re-run without --dry-run to apply this plan"), label);
    }
    assert.deepEqual(snapshot(scratch), snapshots, label);
    assert.deepEqual(observe([candidate, ...args], cwd, path), original, label);
    assert.deepEqual(snapshot(scratch), snapshots, label);
  }
  for (const [label, cwd, path, extra] of [
    ["stock-text", repository, gitOnly, []],
    ["text-all", repository, gitOnly, ["--host=all"]],
    ["text-dry-run", repository, gitOnly, ["--dry-run"]],
    ["text-skip-setup", repository, gitOnly, ["--skip-setup"]],
    ["text-nonrepository", nonRepository, emptyPath, []],
    ["text-conflict-before-host-read", conflicted, presentPath, ["--host=all"]],
  ] as const) {
    const args = [title, ...extra];
    const original = observe([...reference, ...args], cwd, path);
    assert.equal(original.code, 1, label);
    assert.equal(original.stderr, "ERROR installation is incomplete (see the recovery step below)\n", label);
    assert.deepEqual(snapshot(scratch), snapshots, label);
    assert.deepEqual(observe([candidate, ...args], cwd, path), original, label);
    assert.deepEqual(snapshot(scratch), snapshots, label);
  }
  const ordinaryPresent = observe([...reference, ...request, "--skip-setup"], repository, presentPath);
  assert(ordinaryPresent.code === 0 || ordinaryPresent.code === 1);
  z.object({ hosts: z.object({ codex: z.object({
    detected: z.literal(true), status: z.enum(["planned", "failed", "conflict"]),
  }) }) }).parse(JSON.parse(ordinaryPresent.stdout));
  const heldAlias = observe([...reference, ...request], repository, alias);
  assert.equal(heldAlias.code, 1);
  z.object({ workspace: z.object({ status: z.literal("planned") }) }).parse(JSON.parse(heldAlias.stdout));
  for (const [label, path, args] of [
    ["present-host", presentPath, [...request, "--skip-setup"]],
    ["arbitrary PATH alias", alias, request],
    ["real-install-with-setup-present-host", presentPath, setupRequest],
    ["text-with-present-host", presentPath, [title]],
    ["text-invalid-host", gitOnly, [title, "--host=omp"]],
    ["real-install-present-host", presentPath, realRequest],
  ] as const) {
    const refusal = observe([candidate, ...args], repository, path);
    assert.equal(refusal.code, 2, label);
    assert.equal(refusal.stdout, "", label);
    assert.match(refusal.stderr, /outside native preview scope/u, label);
    assert.deepEqual(snapshot(scratch), snapshots, label);
  }
  console.log(`Install dry-run and absent-host apply parity passed on ${process.platform}/${process.arch}`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
