import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const launcher = process.argv[2];
const modeArg = process.argv[3];
assert(modeArg === undefined || modeArg === "--staged");
const staged = modeArg === "--staged";
assert(typeof launcher === "string");
const native = resolve(launcher);
const cli = resolve("apps/cli/src/index.ts");
const server = resolve("packages/mcp-server/src/index.ts");
const gitBinary = Bun.which("git");
assert(gitBinary);
const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-mcp-python-provided-")));
const root = join(temporary, "fixture");
const gitPath = join(temporary, "git-bin");
const workspace = join(root, ".semctx");
const python = join(root, "service.py");
const ignore = join(root, ".gitignore");
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name))
    .filter((entry): entry is [string, string] => entry[1] !== undefined)),
  GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
  NO_COLOR: "1", SEMCTX_ROOT: root,
};
const original = "def service(value):\n    return value\n";
const replacement = original.replace("return value", "return value + 1");

function run(...args: string[]) {
  const result = Bun.spawnSync(args, { cwd: root, env, timeout: 30_000 });
  assert.equal(result.exitCode, 0, result.stderr.toString() + result.stdout.toString());
  return result.stdout.toString();
}
function git(...args: string[]) {
  return run("git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args);
}
function fields(value: unknown): Record<string, unknown> {
  assert(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}
function retained() {
  return {
    bytes: Object.fromEntries([
      join(workspace, "semctx.db"), join(workspace, "verification-state.json"),
      join(root, ".git", "index"), python, ignore,
    ].map(path => [path, createHash("sha256").update(readFileSync(path)).digest("hex")])),
    entries: readdirSync(workspace).sort(),
  };
}

try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(gitPath);
  symlinkSync(gitBinary, join(gitPath, "git"));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  writeFileSync(ignore, ".semctx/\n# Initial configuration\n");
  writeFileSync(python, original.replace("return value", "return value * 7"));
  git("add", "-f", ".gitignore", "service.py");
  git("commit", "-qm", "initial");
  writeFileSync(ignore, ".semctx/\n");
  writeFileSync(python, original);
  git("add", ".gitignore", "service.py");
  git("commit", "-qm", "simplify service");
  run(process.execPath, cli, "index", "--record", "--json");
  writeFileSync(python, replacement);
  if (staged) git("add", "service.py");
  run(process.execPath, cli, "index", "--record", "--json");

  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    const makeClient = () => new Client({ name: "semctx-mcp-provided-python", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    const [reference, preview] = [makeClient(), makeClient()];
    const start = (command: string, args: string[], path?: string) => new StdioClientTransport({
      command, args, cwd: root, stderr: "pipe",
      env: { ...env, ...(path === undefined ? {} : { PATH: path }) },
    });
    try {
      await reference.connect(start(process.execPath, [server]));
      await preview.connect(start(native, ["--semctx-mcp-native-preview"], gitPath));
      const call = (client: Client, gitDiff?: string) => client.callTool({
        name: "semctx_verify_change",
        arguments: { repositoryRoot: root, ...(gitDiff === undefined ? {} : { gitDiff }) },
      });
      const patch = git("diff", "--relative", "--unified=0", "--no-color", "--no-ext-diff", "--no-textconv", "HEAD", "--");
      const known = retained();
      for (const gitDiff of [undefined, "", "\u00a0\n\ufeff\u2002", patch]) {
        const expected = await call(reference, gitDiff);
        assert.deepEqual(retained(), known, `reference changed retained files: ${gitDiff === undefined ? "default" : gitDiff === patch ? "exact" : "blank"}`);
        const report = fields(expected.structuredContent);
        assert.equal(report["head"], gitDiff === patch ? "(provided)" : "HEAD");
        assert.equal(report["verdict"], gitDiff === patch ? "BLOCK" : "WARN");
        if (gitDiff === patch) {
          assert.equal(report["coChangedFiles"], undefined);
          assert.match(JSON.stringify(expected), /SOURCE_IDENTITY_ABSENT/u);
        } else {
          assert.deepEqual(report["coChangedFiles"], [
            { file: "service.py", coChanged: [{ file: ".gitignore", commits: 2 }] },
          ]);
        }
        assert.deepEqual(await call(preview, gitDiff), expected);
        assert.deepEqual(retained(), known);
      }
      for (const gitDiff of [patch.trimEnd(), patch + "\n", patch.replaceAll("\n", "\r\n"), patch.replace("+ 1", "+ 2")]) {
        const referenceResult = await call(reference, gitDiff);
        assert.equal(fields(referenceResult.structuredContent)["verdict"], "BLOCK");
        const refused = await call(preview, gitDiff);
        assert.equal(refused.isError, true);
        assert.equal(refused.structuredContent, undefined);
        assert.match(JSON.stringify(refused), /UNSUPPORTED/u);
        assert.deepEqual(retained(), known);
      }

      writeFileSync(python, replacement.replace("+ 1", "+ 2"));
      const stale = retained();
      const different = git("diff", "--relative", "--unified=0", "--no-color", "--no-ext-diff", "--no-textconv", "HEAD", "--");
      assert.notEqual(different, patch);
      const refused = await call(preview, different);
      assert.equal(refused.isError, true);
      assert.match(JSON.stringify(refused), /UNSUPPORTED/u);
      assert.deepEqual(retained(), stale);
      writeFileSync(python, replacement);
      if (staged) git("add", "service.py");
    } finally { await Promise.all([reference.close(), preview.close()]); }
  }
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
