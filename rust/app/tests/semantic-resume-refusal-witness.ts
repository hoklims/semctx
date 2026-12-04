import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [binary, ...extra] = process.argv.slice(2);
assert.ok(binary && extra.length === 0);
const native = realpathSync.native(binary);
const base = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-resume-refusal-")));
const root = join(base, "repository");
const cli = resolve("apps/cli/src/index.ts");
const working = join(root, ".semctx", "working");
const json = join(working, "handoff.json");
const md = join(working, "handoff.md");
const active = join(working, "active-change.sem");
const outside = join(base, "outside");
const nativePath = join(base, "empty-path");
const environment = { ...process.env, NO_COLOR: "1" };

function run(command: string[], cwd = root, nativeOnly = false) {
  const result = Bun.spawnSync(command, {
    cwd, env: nativeOnly ? { ...environment, PATH: nativePath } : environment,
  });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function snapshot(root: string): unknown[] {
  return readdirSync(root).sort().map((name) => {
    const path = join(root, name);
    const stat = lstatSync(path);
    const content = stat.isSymbolicLink() ? readlinkSync(path) : stat.isDirectory() ? snapshot(path) : readFileSync(path);
    return [name, stat.ino, stat.mtimeMs, content];
  });
}

function compare(args: string[], code: number, cwd = root) {
  const before = snapshot(base);
  const reference = run([process.execPath, cli, "semantic", "resume", ...args], cwd);
  const observed = run([native, "semantic", "resume", ...args], cwd, true);
  assert.equal(reference.code, code, reference.stderr);
  assert.deepEqual(observed, reference);
  assert.deepEqual(snapshot(base), before);
  return reference;
}

try {
  mkdirSync(root);
  mkdirSync(nativePath);
  assert.equal(Bun.which("bun", { PATH: nativePath }), null);
  writeFileSync(outside, "external sentinel");
  assert.equal(run([process.execPath, cli, "semantic", "init"]).code, 0);
  assert.equal(run([process.execPath, cli, "semantic", "handoff", "--note", "café", "--json"]).code, 0);
  const savedJson = readFileSync(json);
  compare([], 0);
  compare(["--json"], 0);
  rmSync(md);
  symlinkSync(outside, md);
  const linked = compare(["--json"], 1);
  assert.deepEqual(JSON.parse(linked.stdout), { path: md });
  assert.match(linked.stderr, /CONFIG_INVALID.*symlinks are unsupported/u);
  rmSync(json);
  mkdirSync(json);
  const absolute = compare(["--root", root, "--json"], 1);
  assert.deepEqual(JSON.parse(absolute.stdout), { path: json, expected: "file" });
  const relative = compare(["--root", "./repository/", "--json"], 1, base);
  assert.deepEqual(JSON.parse(relative.stdout), { path: "repository/.semctx/working/handoff.json", expected: "file" });
  const dot = compare(["--root", ".", "--json"], 1);
  assert.deepEqual(JSON.parse(dot.stdout), { path: ".semctx/working/handoff.json", expected: "file" });
  mkdirSync(active);
  const pointer = compare([], 1);
  assert.deepEqual(JSON.parse(pointer.stdout), { path: active, expected: "file" });
  rmSync(active, { recursive: true });
  rmSync(json, { recursive: true });
  writeFileSync(json, savedJson);
  rmSync(md);
  compare(["--json"], 0);
  rmSync(json);
  compare(["--root", ".", "--json"], 0);
  console.log(JSON.stringify({ persistedRead: true, structuralRefusals: 5, exactStreams: true, noWrites: true }));
} finally {
  rmSync(base, { recursive: true, force: true });
}
