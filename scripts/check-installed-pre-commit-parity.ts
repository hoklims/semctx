import assert from "node:assert/strict";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";

const [installedCli, ...extra] = process.argv.slice(2);
assert(installedCli && isAbsolute(installedCli) && extra.length === 0, "Pass the absolute installed CLI path");
assert.equal(Bun.version, "1.4.3");
assert.notEqual(process.platform, "win32", "The installed hook witness exercises a POSIX shell");
const git = Bun.which("git");
const node = Bun.which("node");
assert(git && node, "The project-managed Claude guard needs Node and Git");

const source = resolve(import.meta.dir, "..");
const plugin = join(source, "plugins", "claude-code");
const binary = realpathSync(installedCli);
const reference = [process.execPath, join(plugin, "dist", "semctx.js")];
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-installed-pre-commit-")));
const noBunPath = join(scratch, "bin");
const environment = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_|CLAUDE_)/iu.test(key)));
environment["NO_COLOR"] = "1";
environment["XDG_CONFIG_HOME"] = join(scratch, "config");
environment["GIT_AUTHOR_DATE"] = "2026-01-01T00:00:00.000Z";
environment["GIT_COMMITTER_DATE"] = "2026-01-01T00:00:00.000Z";
const sql = "migrations/001.sql";
const other = "staged-only.txt";
const stagedSql = "CREATE TABLE account (id integer NOT NULL);\n";
const stagedOther = "covered staging\n";
const quote = (arg: string) => "'" + arg.replaceAll("'", "'\\''") + "'";

try {
  mkdirSync(noBunPath);
  symlinkSync(git, join(noBunPath, "git"));
  assert.equal(Bun.which("bun", { PATH: noBunPath }), null);

  function exercise(name: "native" | "bun", cli: string[], path: string) {
    const root = join(scratch, name);
    const workspace = join(root, ".semctx");
    const hooks = join(workspace, "hooks");
    mkdirSync(hooks, { recursive: true });
    mkdirSync(dirname(join(root, sql)), { recursive: true });
    copyFileSync(join(source, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), join(workspace, "config.json"));
    writeFileSync(join(workspace, "guard.json"), '{"enabled":true,"hooks":"project-managed"}\n');
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    writeFileSync(join(root, sql), "CREATE TABLE account (id integer);\n");
    writeFileSync(join(root, other), "original\n");
    const env = { ...environment, PATH: path, SEMCTX_GUARD: "on", CLAUDE_PLUGIN_ROOT: plugin };
    function observe(argv: string[], code = 0, payload?: Uint8Array) {
      const result = Bun.spawnSync(argv, { cwd: root, env, stdin: payload ?? "ignore", stdout: "pipe", stderr: "pipe", timeout: 30_000 });
      const output = { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
      assert.equal(output.code, code, JSON.stringify({ argv, output }));
      return output;
    }
    const gitCommand = (...args: string[]) => observe([git!, ...args]).stdout.trimEnd();
    gitCommand("init", "-qb", "main");
    for (const [key, value] of [
      ["core.autocrlf", "false"], ["core.hooksPath", ".semctx/hooks"], ["user.name", "Fixture"],
      ["user.email", "fixture@example.invalid"], ["commit.gpgsign", "false"],
    ] as const) gitCommand("config", key, value);
    gitCommand("add", "-f", "--", ".gitignore", sql, other);
    gitCommand("commit", "-qm", "base");
    writeFileSync(join(root, sql), stagedSql);
    writeFileSync(join(root, other), stagedOther);
    gitCommand("add", "-f", "--", sql, other);
    gitCommand("commit", "-qm", "covered tree");
    observe([...cli, "index", "--record", "--json"]);
    const statePath = join(workspace, "verification-state.json");
    const databasePath = join(workspace, "semctx.db");
    const before = [readFileSync(statePath), readFileSync(databasePath)];
    const state: unknown = JSON.parse(readFileSync(statePath, "utf8"));
    assert(state && typeof state === "object" && "recordedAt" in state && typeof state.recordedAt === "string");
    const recordedAt = state.recordedAt;
    gitCommand("reset", "--soft", "HEAD^");
    const head = gitCommand("rev-parse", "HEAD");
    const staged = gitCommand("diff", "--cached", "--raw");
    const hook = [...cli, "verify", "hook", "pre-commit"];
    writeFileSync(join(hooks, "pre-commit"), "#!/bin/sh\nexec " + hook.map(quote).join(" ") + "\n", { mode: 0o755 });
    const commit = [git!, "commit", "-qm", "exercise hook"];
    const normalize = (output: ReturnType<typeof observe>) => ({
      ...output, stdout: output.stdout.replace(recordedAt, "<recordedAt>"), stderr: output.stderr.replace(recordedAt, "<recordedAt>"),
    });

    writeFileSync(join(root, other), stagedOther + "not staged\n");
    const partialDirect = observe(hook, 1);
    assert.deepEqual(observe([...hook, "--json"], 1), partialDirect);
    const partialCommit = observe(commit, 1);
    assert.equal(gitCommand("rev-parse", "HEAD"), head);
    assert.equal(gitCommand("diff", "--cached", "--raw"), staged);
    assert.deepEqual([readFileSync(statePath), readFileSync(databasePath)], before);

    writeFileSync(join(root, other), stagedOther);
    const direct = normalize(observe(hook));
    assert.deepEqual(normalize(observe([...hook, "--json"])), direct);
    const guard = observe([node!, join(plugin, "hooks", "semctx-guard.mjs")], 0, Buffer.from(JSON.stringify({
      cwd: root, tool_name: "Bash", tool_input: { command: "git commit -m 'exercise hook'" },
    })));
    const committed = normalize(observe(commit));
    assert.equal(gitCommand("diff", "--cached", "--raw"), "");
    assert.equal(gitCommand("show", "HEAD:" + sql), stagedSql.trimEnd());
    assert.equal(gitCommand("show", "HEAD:" + other), stagedOther.trimEnd());
    assert.deepEqual([readFileSync(statePath), readFileSync(databasePath)], before);
    return { direct, guard, committed, partialDirect, partialCommit, head: gitCommand("rev-parse", "HEAD") };
  }

  const original = exercise("bun", reference, [dirname(process.execPath), noBunPath].join(":"));
  assert.match(original.partialDirect.stderr, /^ERROR pre-commit: \[PARTIAL_INDEX\]/u);
  const native = exercise("native", [binary], noBunPath);
  assert.deepEqual(native, original);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
