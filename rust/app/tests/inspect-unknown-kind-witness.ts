import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [nativeArgument, hybridArgument] = process.argv.slice(2);
assert(nativeArgument);
assert.equal(Bun.version, "1.4.3");
const native = resolve(nativeArgument);
const hybrid = hybridArgument && resolve(hybridArgument);
const git = Bun.which("git");
assert(git);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-inspect-unknown-")));
const root = join(scratch, "fixture repository");
const emptyPath = join(scratch, "no executables");
const gitConfig = join(scratch, "empty git config");
const environment = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|NO_COLOR$|FORCE_COLOR$)/iu.test(name)));
const path = Object.entries(environment).find(([name]) => name.toUpperCase() === "PATH")?.[1];
const base = Object.fromEntries(Object.entries(environment).filter(([name]) => name.toUpperCase() !== "PATH"));
function invoke(command: string[], childPath = path) {
  const result = Bun.spawnSync(command, {
    cwd: root, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 30_000,
    env: { ...base, PATH: childPath, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1",
      NO_COLOR: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" },
  });
  return { code: result.exitCode, stdout: result.stdout, stderr: result.stderr };
}

function requireSuccess(command: string[]) {
  const result = invoke(command);
  assert.equal(result.code, 0, result.stderr.toString());
}

function snapshot(directory: string): Array<[string, Buffer | null]> {
  return readdirSync(directory, { withFileTypes: true })
    .sort((left, right) => left.name.localeCompare(right.name))
    .flatMap((entry): Array<[string, Buffer | null]> => {
      const file = join(directory, entry.name);
      return entry.isDirectory() ? [[file, null], ...snapshot(file)] : [[file, readFileSync(file)]];
    });
}

try {
  mkdirSync(root);
  mkdirSync(emptyPath);
  writeFileSync(gitConfig, "");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "schema.sql"), "-- @semctx-table account\nCREATE TABLE account (id integer);\n");
  requireSuccess([git, "init", "-q"]);
  requireSuccess([git, "config", "core.autocrlf", "false"]);
  requireSuccess([git, "config", "maintenance.auto", "false"]);
  requireSuccess([git, "add", "-f", ".gitignore", "schema.sql"]);
  requireSuccess([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema"]);
  requireSuccess([process.execPath, cli, "init", "--json"]);
  requireSuccess([git, "add", "-f", "--", ".gitignore", ".semctx/config.json"]);
  requireSuccess([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "workspace"]);
  requireSuccess([process.execPath, cli, "index", "--record", "--json"]);

  const args = ["inspect", "unlisted", "schema"];
  const warning = 'WARN unknown inspect kind "unlisted", searching all kinds\n';
  for (const flags of [[], ["--json"], ["--json", "--root", root]]) {
    const before = snapshot(root);
    const original = invoke([process.execPath, cli, ...args, ...flags]);
    assert.deepEqual(snapshot(root), before);
    assert.equal(original.code, 0, original.stderr.toString());
    assert.equal(original.stderr.toString(), warning);
    if (flags.includes("--json")) {
      const report = JSON.parse(original.stdout.toString());
      assert.equal(report.kind, "any");
      assert.ok(report.matchedNodes.some((node: { name: string }) => node.name === "schema.sql"));
    }
    const candidate = invoke([native, ...args, ...flags], emptyPath);
    assert.deepEqual(candidate, original);
    assert.deepEqual(snapshot(root), before);
  }

  function expectDelegated(operands: string[], referenceCode: number) {
    const before = snapshot(root);
    const original = invoke([process.execPath, cli, ...operands]);
    assert.equal(original.code, referenceCode, original.stderr.toString());
    assert.equal(original.stderr.toString().split("\n")[0], warning.trimEnd());
    const declined = invoke([native, ...operands], emptyPath);
    assert.equal(declined.code, 2, declined.stderr.toString());
    assert.equal(declined.stdout.length, 0);
    assert.equal(declined.stderr.toString(), "semctx: command or repository outside native preview scope\n");
    if (hybrid) assert.deepEqual(invoke([hybrid, ...operands]), original);
    assert.deepEqual(snapshot(root), before);
  }

  expectDelegated([...args, "--json", "--unknown-option=ignored"], 0);
  rmSync(join(root, ".semctx/semctx.db"));
  expectDelegated([...args, "--json"], 1);

  rmSync(join(root, "schema.sql"));
  writeFileSync(join(root, "ledger.md"), "# Ledger policy\n");
  writeFileSync(join(root, "old.md"), "---\ntype: adr\nstatus: deprecated\ncontradicts: [ledger.md]\n---\n# Old ledger policy\n");
  requireSuccess([git, "add", "-f", "-A", "--", "schema.sql", "ledger.md", "old.md"]);
  requireSuccess([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "authored docs"]);
  requireSuccess([process.execPath, cli, "index", "--json"]);
  for (const flags of [[], ["--json"], ["--json", "--root", root]]) {
    const markdownArgs = ["inspect", "unlisted", "ledger", ...flags];
    const before = snapshot(root);
    const original = invoke([process.execPath, cli, ...markdownArgs]);
    assert.equal(original.code, 0, original.stderr.toString());
    assert.equal(original.stderr.toString(), warning);
    if (flags.includes("--json")) {
      const report = JSON.parse(original.stdout.toString());
      assert.equal(report.kind, "any");
      assert.ok(report.matchedNodes.some((node: { kind: string; filePath: string }) =>
        node.kind === "document" && node.filePath === "ledger.md"));
      assert.ok(report.relations.some((relation: { kind: string }) => relation.kind === "contradicts"));
    }
    assert.deepEqual(invoke([native, ...markdownArgs], emptyPath), original);
    assert.deepEqual(snapshot(root), before);
  }
  expectDelegated(["inspect", "unlisted", "ledger", "--json", "--unknown-option=ignored"], 0);
  rmSync(join(root, "ledger.md"));
  rmSync(join(root, "old.md"));
  mkdirSync(join(root, "src"));
  writeFileSync(join(root, "src/service.ts"), "export function current(): number { return 1; }\n");
  requireSuccess([git, "add", "-f", "-A", "--", "ledger.md", "old.md", "src/service.ts"]);
  requireSuccess([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "module"]);
  requireSuccess([process.execPath, cli, "index", "--json"]);
  const known = invoke([native, "inspect", "any", "current", "--json"], emptyPath);
  assert.equal(known.code, 0, known.stderr.toString());
  assert.equal(known.stderr.length, 0);
  assert.ok(JSON.parse(known.stdout.toString()).matchedNodes.some((node: { name: string }) => node.name === "current"));
  expectDelegated(["inspect", "unlisted", "current", "--json"], 0);
  console.log("ordinary SQL and Markdown inspect unknown-kind: exact text/JSON, one warning on successful dispatch or Bun fallback, zero on native decline, no writes");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
