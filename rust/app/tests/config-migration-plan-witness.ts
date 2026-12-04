import assert from "node:assert/strict";
import {
  cpSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const launcher = process.argv[2];
assert(typeof launcher === "string");
const native = resolve(launcher);
const cli = resolve("apps/cli/src/index.ts");
const temporary = mkdtempSync(join(tmpdir(), "semctx-config-migration-plan-"));
const root = join(temporary, "repository");
const workspace = join(root, ".semctx");
const proposal = join(root, "proposal.json");
const policy = {
  docsDirs: [], migrationsDirs: [], testGlobs: [], semanticProvider: "none", blockingRules: [],
};
const current = { ...policy, version: 1, include: [], exclude: [] };
const proposed = {
  ...policy, version: 2, selectionMode: "globs-v1", languages: { sql: "on" },
  include: ["*.sql"], exclude: [],
};

function snapshot(directory: string): unknown {
  return readdirSync(directory).sort().map(name => {
    const path = join(directory, name);
    const stat = lstatSync(path);
    const contents = stat.isSymbolicLink() ? readlinkSync(path)
      : stat.isDirectory() ? snapshot(path) : readFileSync(path);
    return [name, stat.ino, stat.mode, stat.mtimeMs, contents];
  });
}

function run(binary: string[], args: string[], barePath = false) {
  const result = Bun.spawnSync([...binary, "migrate", "config", ...args], {
    cwd: root,
    env: { ...process.env, NO_COLOR: "1", ...(barePath ? { PATH: temporary } : {}) },
    timeout: 30_000,
  });
  return { code: result.exitCode, stdout: result.stdout, stderr: result.stderr };
}

function compare(args: string[], expectedCode: number) {
  const before = snapshot(temporary);
  const reference = run([process.execPath, cli], args);
  assert.equal(reference.code, expectedCode, reference.stderr.toString());
  assert.deepEqual(snapshot(temporary), before);
  assert.deepEqual(run([native], args, true), reference);
  assert.deepEqual(snapshot(temporary), before);
  return reference.stdout.toString();
}

function writeProposal(value: unknown) {
  writeFileSync(proposal, JSON.stringify(value));
}

const ordinary = ["--proposal", "proposal.json", "--format", "json"];
try {
  assert.equal(Bun.which("bun", { PATH: temporary }), null);
  mkdirSync(join(workspace, "semantic"), { recursive: true });
  writeFileSync(join(workspace, "config.json"), JSON.stringify(current));
  writeFileSync(join(workspace, "semantic", "domain.sem"), "// authored\n");
  writeFileSync(join(workspace, "verification-state.json"), "retained state bytes\n");
  writeFileSync(join(workspace, "semctx.db"), "unopened database bytes\n");
  writeFileSync(join(root, "service.sql"), "create table service (id int);\n");
  writeFileSync(join(root, ".hidden.sql"), "create table archived (id int);\n");
  writeProposal(proposed);
  const plan = compare(ordinary, 0);
  assert.match(plan, /"status": "PLANNED"/u);
  assert.match(plan, /"relPath": ".hidden.sql"/u);
  compare([...ordinary, "--root", "."], 0);
  const alias = join(temporary, "repository-alias");
  symlinkSync(root, alias);
  compare([...ordinary, "--root", alias], 0);
  const literalBackslashRoot = join(temporary, "repository\\physical");
  cpSync(root, literalBackslashRoot, { recursive: true });
  const backslashAlias = join(temporary, "backslash-alias");
  symlinkSync(literalBackslashRoot, backslashAlias);
  const backslashPlan = compare([...ordinary, "--root", backslashAlias], 0);
  assert.match(backslashPlan, /repository\/physical/u);
  mkdirSync(join(root, "inputs"));
  cpSync(proposal, join(root, "inputs", "proposal.json"));
  compare(["--proposal", "\\inputs\\proposal.json", "--format", "json"], 0);
  compare(["--proposal", "/inputs/proposal.json", "--format", "json"], 1);
  compare(["--format", "json"], 2);
  compare([...ordinary, "--dry-run=false"], 2);
  writeProposal({ ...proposed, semanticProvider: "cocoindex" });
  assert.match(compare(ordinary, 1), /"POLICY_CHANGE_REJECTED"/u);
  writeProposal({ ...proposed, unknownPolicy: true });
  assert.match(compare(ordinary, 1), /"POLICY_CHANGE_REJECTED"/u);
  rmSync(proposal);
  assert.match(compare(ordinary, 1), /"INVALID_INPUT"/u);
  const detached = join(temporary, "proposal.json");
  writeFileSync(detached, JSON.stringify(proposed));
  symlinkSync(detached, proposal);
  assert.match(compare(ordinary, 1), /"INVALID_INPUT"/u);
  rmSync(proposal);
  writeProposal(proposed);
  const retained = snapshot(temporary);
  assert.equal(run([native], [...ordinary, "--root", literalBackslashRoot], true).code, 2);
  assert.deepEqual(snapshot(temporary), retained);
  for (const flags of [["--apply"], ["--restore", "ordinary-run"]]) {
    const result = run([native], [...ordinary, ...flags], true);
    assert.equal(result.code, 2);
    assert.deepEqual(snapshot(temporary), retained);
  }
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
