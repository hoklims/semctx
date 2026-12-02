import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const argument = process.argv[2];
assert.ok(argument, "expected the native-only preview executable");
const native = resolve(argument);
const git = Bun.which("git");
assert.ok(git, "Git is required for the fixture");
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-typescript-read-")));
const root = join(temporary, "fixture");
const workspace = join(root, ".semctx");
const nativePath = process.platform === "win32" ? dirname(git) : join(temporary, "bin");

function run(argv: string[], path?: string) {
  const env = path === undefined ? process.env : { ...process.env, PATH: path };
  const result = Bun.spawnSync(argv, { cwd: root, env, stdin: "ignore", stdout: "pipe", stderr: "pipe", timeout: 60_000 });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function succeeds(argv: string[], path?: string) {
  const output = run(argv, path);
  assert.equal(output.code, 0, `${argv.join(" ")}\n${output.stdout}\n${output.stderr}`);
  return output;
}

function manifest() {
  return Object.fromEntries(readdirSync(workspace, { withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => [entry.name, readFileSync(join(workspace, entry.name))]));
}

function compare(args: string[]) {
  const expected = succeeds([process.execPath, cli, ...args]);
  const before = manifest();
  const output = succeeds([native, ...args], nativePath);
  assert.deepEqual(output, expected);
  assert.deepEqual(manifest(), before);
  return JSON.parse(output.stdout);
}

try {
  if (process.platform !== "win32") {
    mkdirSync(nativePath);
    symlinkSync(git, join(nativePath, "git"));
  }
  assert.ok(Bun.which("git", { PATH: nativePath }));
  assert.equal(Bun.which("bun", { PATH: nativePath }), null);
  mkdirSync(join(root, "src"), { recursive: true });
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  const leaf = join(root, "src", "leaf.ts");
  writeFileSync(leaf, "export function leaf(): number { return 1; }\n");
  writeFileSync(join(root, "src", "entry.ts"), "import { leaf } from './leaf';\nexport function entry() { return leaf(); }\n");
  succeeds([git, "init", "-q"]);
  succeeds([git, "config", "core.autocrlf", "false"]);
  succeeds([git, "add", "."]);
  succeeds([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture"]);
  succeeds([process.execPath, cli, "init", "--json"]);
  assert.ok(existsSync(join(workspace, "config.json")));
  succeeds([git, "add", ".gitignore"]);
  succeeds([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "init"]);

  for (const dirty of [false, true]) {
    if (dirty) writeFileSync(leaf, "export function leaf(): number { return 2; }\n");
    succeeds([process.execPath, cli, "index", "--record", "--json"]);
    const report = compare(["inspect", "symbol", "leaf", "--json"]);
    assert.ok(report.matchedNodes.some((node: { kind: string; name: string }) => node.kind === "function" && node.name === "leaf"));
    assert.ok(report.relations.some((relation: { kind: string }) => relation.kind === "calls"));
  }
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
