import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve, win32 } from "node:path";
import { z } from "../../../../packages/core/node_modules/zod";
import { createGlobSelectionConfig } from "../../../../packages/core/src/index";
import { initWorkspace } from "../../../../packages/repository-store/src/index";

const [candidate, ...extra] = process.argv.slice(2);
assert(candidate && extra.length === 0, "Pass the private observer .exe");
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(Bun.version, "1.4.3");
const binary = realpathSync.native(candidate);
assert.equal(basename(binary), "semctx-rust-markdown-observe.exe");
const git = Bun.which("git");
assert(git);
const gitPath = dirname(git);
assert.equal(Bun.which("bun", { PATH: gitPath }), null);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-rust-mdx-windows-")));
const root = join(scratch, "fixture");
const cli = resolve(import.meta.dir, "../../../../apps/cli/src/index.ts");
const clock = resolve(import.meta.dir, "clock.mjs");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
env.PATH = gitPath;
env.NO_COLOR = "1";
env.GIT_CONFIG_GLOBAL = join(scratch, "gitconfig");
env.GIT_CONFIG_NOSYSTEM = "1";
env.GIT_AUTHOR_DATE = "2026-01-03T04:05:06Z";
env.GIT_COMMITTER_DATE = "2026-01-03T04:05:06Z";

function run(command: string, args: string[], exit: number, environment = env) {
  const result = Bun.spawnSync([command, ...args], { cwd: root, env: environment, timeout: 45_000, stdout: "pipe", stderr: "pipe" });
  const output = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
  assert.equal(result.exitCode, exit, output.stderr + output.stdout);
  return output;
}

function tree(directory: string): Array<[string, string, string]> {
  return readdirSync(directory).sort().flatMap(name => {
    const path = join(directory, name);
    const stat = lstatSync(path, { bigint: true });
    const mtime = stat.mtimeNs.toString();
    if (stat.isDirectory()) return [[path, mtime, "directory"], ...tree(path)];
    assert(stat.isFile());
    return [[path, mtime, createHash("sha256").update(readFileSync(path)).digest("hex")]];
  });
}

try {
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  mkdirSync(join(root, "src"), { recursive: true });
  mkdirSync(join(root, "docs"));
  writeFileSync(join(root, ".gitignore"), ".semctx/\ntarget/\n");
  writeFileSync(join(root, "Cargo.toml"), '[package]\nname = "ledger"\nversion = "0.1.0"\nedition = "2024"\n');
  writeFileSync(join(root, "src", "lib.rs"), "// café 🐙\npub struct Ledger(pub u64);\npub fn amount() -> u64 { 1 }\n");
  writeFileSync(join(root, "docs", "use.mdx"), "# Use\n\n## Balance\n<Badge />\n");
  writeFileSync(join(root, "docs", "policy.md"), "# Policy\n");
  const invokeGit = (...args: string[]) => run(git, ["-c", `core.hooksPath=${scratch}`, ...args], 0);
  invokeGit("init", "-q", "-b", "main");
  invokeGit("config", "core.autocrlf", "false");
  invokeGit("add", "-f", ".gitignore", "Cargo.toml", "docs", "src");
  invokeGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "commit.gpgsign=false", "commit", "-qm", "single crate");
  assert.equal(invokeGit("status", "--porcelain").stdout, "");
  initWorkspace(root, {
    ...createGlobSelectionConfig(root),
    include: ["src/**/*.rs", "docs/**/*.md", "docs/**/*.mdx"],
    exclude: ["**/target/**"],
    languages: { rust: "on", markdown: "on" },
  });
  const indexedAt = "2026-03-04T05:06:07.000Z";
  const fixedClock = { ...env, SEMCTX_FIXTURE_CAPTURED_AT: indexedAt };
  const state = join(root, ".semctx", "verification-state.json");
  const recordedState = z.object({
    version: z.literal(3), recordedAt: z.literal(indexedAt), verdict: z.literal("PASS"),
  });
  const status = () => z.object({
    verdict: z.literal("FRESH"),
    freshnessSeal: z.object({ repositoryRoot: z.string(), indexedAt: z.literal(indexedAt) }).passthrough(),
  }).parse(JSON.parse(run(process.execPath, [cli, "status", "--json"], 0).stdout)).freshnessSeal;
  const compareRead = () => {
    const expected = status();
    assert(win32.isAbsolute(expected.repositoryRoot));
    assert.equal(realpathSync.native(expected.repositoryRoot), realpathSync.native(root));
    const before = tree(root);
    const observed = run(binary, [root], 0);
    assert.equal(observed.stderr, "");
    assert.deepEqual(JSON.parse(observed.stdout), expected);
    assert.deepEqual(tree(root), before);
  };
  const checkRefusal = (args: string[], expected: RegExp) => {
    const before = tree(root);
    const refused = run(binary, args, 1);
    assert.equal(refused.stdout, "");
    assert.match(refused.stderr, expected);
    assert.deepEqual(tree(root), before);
  };
  run(process.execPath, ["--preload", clock, cli, "index", "--json"], 0, fixedClock);
  compareRead();
  checkRefusal(["--index-first", root], /expected <repository>/);
  checkRefusal(["--record", root], /expected <repository>/);
  run(process.execPath, ["--preload", clock, cli, "index", "--record", "--json"], 0, fixedClock);
  const bytes = readFileSync(state);
  recordedState.parse(JSON.parse(bytes.toString()));
  compareRead();
  writeFileSync(state, "{");
  checkRefusal([root], /invalid|expected|EOF/i);
  writeFileSync(state, bytes);
  run(process.execPath, ["--preload", clock, cli, "verify", "diff", "--record", "--json"], 0,
    { ...env, SEMCTX_FIXTURE_CAPTURED_AT: "2026-03-04T05:06:08.000Z" });
  checkRefusal([root], /differs from independently verified generation/);
  writeFileSync(state, bytes);
  const changed = join(root, "docs", "use.mdx");
  writeFileSync(changed, "# Changed\n");
  const dirty = tree(root);
  const refused = run(binary, [root], 1);
  assert.equal(refused.stdout, "");
  assert.deepEqual(tree(root), dirty);
  console.log("Windows x64: exact absent and v3 Rust/MDX seals, recorded-state and changed-source refusals, no effects");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
