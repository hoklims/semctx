import assert from "node:assert/strict";
import { spawnSync, version, which } from "bun";
import { Database } from "bun:sqlite";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve, win32 } from "node:path";
import { pathToFileURL } from "node:url";

const [binaryArg, compilerArg, configArg, observationArg, statusArg, ...extra] = process.argv.slice(2);
assert(binaryArg && compilerArg && configArg && extra.length === 0);
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(version, "1.4.3");
const binary = realpathSync.native(binaryArg);
const compiler = realpathSync.native(compilerArg);
const config = resolve(configArg);
const observation = observationArg && realpathSync.native(observationArg);
const status = statusArg && realpathSync.native(statusArg);
assert(!status || observation, "the status witness uses the same independently examined fixture");

const compilerPin = readFileSync(new URL("../producer-inputs", import.meta.url), "utf8")
  .split(/\r?\n/u).find(line => line.endsWith(" typescript.js"))?.split(" ")[0];
assert(compilerPin && /^[0-9a-f]{64}$/u.test(compilerPin));
assert.equal(createHash("sha256").update(readFileSync(compiler)).digest("hex"), compilerPin);
const { default: ts } = await import(pathToFileURL(compiler).href);
assert.equal(ts.version, "5.9.3");
const temp = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-capture-")));
const originalDirectory = process.cwd();
const git = which("git");
assert(git);
const gitPath = dirname(git);
assert.equal(which("bun", { PATH: gitPath }), null);
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
env.PATH = gitPath;
env.GIT_CONFIG_GLOBAL = join(temp, "empty.gitconfig");
env.GIT_CONFIG_NOSYSTEM = "1";
writeFileSync(env.GIT_CONFIG_GLOBAL, "");

function snapshot(root) {
  return readdirSync(root, { recursive: true }).sort().map(name => {
    const path = join(root, name);
    const stat = statSync(path, { bigint: true });
    const hash = stat.isFile() ? createHash("sha256").update(readFileSync(path)).digest("hex") : null;
    return [name, hash, stat.mtimeNs.toString()];
  });
}

function run(cmd, args, cwd) {
  const result = spawnSync([cmd, ...args], { cwd, env, timeout: 30_000 });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  assert.equal(result.stderr.toString(), "");
  return result.stdout.toString();
}

try {
  const root = join(temp, "repository");
  mkdirSync(join(root, ".semctx"), { recursive: true });
  const fixtures = new Map([
    [".gitignore", ".semctx/\n"],
    ["tsconfig.json", JSON.stringify({ compilerOptions: { moduleResolution: "bundler", baseUrl: ".", paths: { "@domain/*": ["src/*"] } }, include: ["src/**/*.ts", "src/**/*.tsx"], exclude: ["src/private/**"] })],
    ["src/math.ts", "export function total(): number { return 42; }\n"],
    ["src/features/card.tsx", "export const Card = 'card';\n"],
    ["src/features/deep/leaf.ts", "export const leaf = 1;\n"],
    ["src/private/excluded.ts", "export const excluded = 1;\n"],
  ]);
  if (observation) {
    fixtures.set("src/cart.ts", 'import { total } from "@domain/math";\nexport function cartTotal(): number { return total(); }\n');
  }
  for (const [name, contents] of fixtures) {
    const path = join(root, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, contents);
  }
  copyFileSync(config, join(root, ".semctx", "config.json"));
  const invokeGit = (...args) => run(git, ["-c", `core.hooksPath=${temp}`, ...args], root);
  invokeGit("init", "--quiet", "-b", "main");
  invokeGit("config", "core.autocrlf", "false");
  invokeGit("add", "-f", "--", ...fixtures.keys());
  invokeGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture");

  const before = snapshot(root);
  const captured = JSON.parse(run(binary, [root], root));
  assert.equal(captured.root, realpathSync.native(root));
  const gitNames = invokeGit("ls-files", "-z").split("\0").filter(Boolean).sort();
  const coordinates = [...gitNames, ".semctx/config.json"].map(path => join(root, path)).sort();
  assert.deepEqual(captured.repositoryInventory.sort(), coordinates);
  const retained = new Map([...captured.files.map(row => [row.absPath, row.content]), ...Object.entries(captured.fixtureReads)]);
  assert.deepEqual([...retained.keys()].sort(), coordinates);
  for (const path of coordinates) assert.equal(retained.get(path), readFileSync(path, "utf8"));
  assert.equal(captured.sdk, join(win32.parse(root).root, "__semctx_sdk", "typescript", "lib"));

  globalThis.fixtureInput = captured;
  globalThis.traceHost = () => {};
  globalThis.refuseHost = operation => { throw new Error("Unobserved host operation: " + operation); };
  const frozen = await import("../assets/fs.js");
  const lexical = await import("../assets/win32.js");
  for (const name of gitNames) {
    const absolute = win32.resolve(root, name);
    assert.equal(lexical.resolve(root, name), absolute);
    assert.equal(lexical.relative(root, absolute), win32.relative(root, absolute));
  }

  process.chdir(root);
  assert.equal(ts.sys.useCaseSensitiveFileNames, false);
  const directoryEntries = path => frozen.compilerDirectoryEntries(path);
  const realpath = path => {
    try { return frozen.realpathSync(path); }
    catch (error) { if (error.code === "ENOENT") return path; throw error; }
  };
  const frozenSystem = {
    ...ts.sys,
    readFile: frozen.readCompiler,
    fileExists: frozen.compilerFileExists,
    directoryExists: frozen.compilerDirectoryExists,
    realpath,
    getDirectories: path => directoryEntries(path).directories,
    readDirectory: (path, extensions, excludes, includes, depth) =>
      ts.matchFiles(path, extensions, excludes, includes, false, root, depth, directoryEntries, realpath),
  };
  const observe = system => {
    const src = join(root, "src");
    const parsed = ts.getParsedCommandLineOfConfigFile(join(root, "tsconfig.json"), {}, {
      ...system,
      onUnRecoverableConfigFileDiagnostic: diagnostic => { throw new Error(String(diagnostic.code)); },
    });
    assert(parsed);
    return {
      directories: system.getDirectories(src),
      files: system.readDirectory(src, [".ts", ".tsx"], ["private/**"], ["**/*"]),
      shallow: system.readDirectory(src, [".ts", ".tsx"], ["private/**"], ["**/*"], 1),
      config: { fileNames: parsed.fileNames, options: parsed.options, errors: parsed.errors.map(diagnostic => diagnostic.code) },
    };
  };
  const expected = observe(ts.sys);
  assert(expected.files.some(path => relative(root, path) === "src\\features\\card.tsx"));
  assert(!expected.files.some(path => path.includes("excluded.ts")));
  assert.deepEqual(observe(frozenSystem), expected);
  assert.deepEqual(snapshot(root), before);
  console.log("Windows x64: exact retained Git inventory and TypeScript System observations");
  if (observation) {
    assert.equal(which("node", { PATH: gitPath }), null);
    const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
    const compareStatus = verdict => {
      const before = snapshot(root);
      const expected = spawnSync([process.execPath, cli, "status", "--json"], { cwd: root, env, timeout: 30_000 });
      assert.deepEqual(snapshot(root), before);
      const actual = spawnSync([status, "status", "--json", "--legacy-typescript-index-preview"], { cwd: root, env, timeout: 30_000 });
      assert.equal(actual.exitCode, expected.exitCode, actual.stderr.toString());
      assert.equal(actual.stdout.toString(), expected.stdout.toString());
      assert.equal(actual.stderr.toString(), expected.stderr.toString());
      const report = JSON.parse(actual.stdout.toString());
      assert.equal(report.verdict, verdict);
      assert.equal(report.canRunHighRiskControl, verdict === "FRESH");
      assert.deepEqual(snapshot(root), before);
      assert(!readdirSync(join(root, ".semctx")).includes("verification-state.json"));
      console.log("Windows legacy TypeScript status --json: exact Bun " + verdict + " report without native writes");
    };
    if (status) {
      compareStatus("UNSEALED");
      const before = snapshot(root);
      const refusedIndex = spawnSync([status, "index", "--json", "--legacy-typescript-index-preview"], { cwd: root, env, timeout: 30_000 });
      assert.equal(refusedIndex.exitCode, 2, refusedIndex.stderr.toString());
      assert.deepEqual(snapshot(root), before);
    }
    run(process.execPath, [cli, "index", "--json"], root);
    if (status) {
      compareStatus("FRESH");
      const before = snapshot(root);
      const statusFlags = ["status", "--json", "--legacy-typescript-index-preview"];
      const explicit = spawnSync([status, ...statusFlags, "--root", root], { cwd: temp, env, timeout: 30_000 });
      const reference = spawnSync([process.execPath, cli, "status", "--json"], { cwd: root, env, timeout: 30_000 });
      assert.equal(explicit.exitCode, 0, explicit.stderr.toString());
      assert.equal(explicit.stdout.toString(), reference.stdout.toString());
      assert.equal(explicit.stderr.toString(), reference.stderr.toString());
      assert.deepEqual(snapshot(root), before);
      const shell = process.env.ComSpec ?? process.env.COMSPEC;
      assert(shell);
      const aliasParent = mkdtempSync(join(tmpdir(), "semctx-ts-alias-"));
      try {
        for (const [name, target, suffix] of [["repository junction", root, ""], ["ancestor junction", temp, "repository"]]) {
          const alias = join(aliasParent, name);
          run(shell, ["/d", "/c", "mklink", "/J", alias, target], temp);
          try {
            const refused = spawnSync([status, ...statusFlags, "--root", join(alias, suffix)], { cwd: temp, env, timeout: 30_000 });
            assert.equal(refused.exitCode, 2, refused.stderr.toString());
            assert.equal(refused.stdout.toString(), "");
            assert.deepEqual(snapshot(root), before);
          } finally {
            run(shell, ["/d", "/c", "rmdir", alias], temp);
          }
        }
      } finally {
        rmSync(aliasParent, { recursive: true, force: true });
      }
      const relativeRoot = spawnSync([status, ...statusFlags, "--root", "repository"], { cwd: temp, env, timeout: 30_000 });
      assert.equal(relativeRoot.exitCode, 2, relativeRoot.stderr.toString());
      assert.equal(relativeRoot.stdout.toString(), "");
      assert.deepEqual(snapshot(root), before);
      for (const flags of [["status", "--json"], ["status", "--legacy-typescript-index-preview"], ["index-health", "--json", "--legacy-typescript-index-preview"]]) {
        const refused = spawnSync([status, ...flags], { cwd: root, env, timeout: 30_000 });
        assert.equal(typeof refused.exitCode, "number", refused.stderr.toString());
        assert.notEqual(refused.exitCode, 0);
        assert.doesNotMatch(refused.stdout.toString(), /"canRunHighRiskControl":\s*true/u);
        assert.deepEqual(snapshot(root), before);
      }
    }
    const database = new Database(join(root, ".semctx", "semctx.db"), { readonly: true });
    let meta;
    try {
      meta = Object.fromEntries(database.query("SELECT key, value FROM meta").all().map(row => [row.key, row.value]));
    } finally {
      database.close();
    }
    const timestamp = JSON.parse(meta.plane_a_index_snapshot_v1).capturedAt;
    const beforeObservation = snapshot(root);
    const actual = JSON.parse(run(observation, [root, timestamp], root));
    assert.equal(JSON.stringify(actual.snapshot), meta.plane_a_index_snapshot_v1);
    assert.equal(JSON.stringify(actual.references), meta.plane_a_unresolved_reference_index_v1);
    const control = JSON.parse(meta.control_index_snapshot_v1);
    for (const key of ["analysisInputHash", "toolVersion", "repositoryGraphHash"]) {
      assert.equal(actual[key], control[key]);
    }
    assert(actual.snapshot.sidecar.factBatches.flatMap(batch => batch.facts).some(fact =>
      fact.kind === "calls" && fact.from === "sym:function:src/cart.ts:cartTotal" && fact.to === "sym:function:src/math.ts:total"));
    assert.deepEqual(snapshot(root), beforeObservation);
    writeFileSync(join(root, "src", "math.ts"), "export function total(): number { return 73; }\n");
    const beforeRefusal = snapshot(root);
    const refused = spawnSync([observation, root, timestamp], { cwd: root, env, timeout: 30_000 });
    assert.equal(refused.exitCode, 1);
    assert.equal(refused.stdout.toString(), "");
    assert.match(refused.stderr.toString(), /worktree bytes differ from Git blob: src\/math\.ts/u);
    assert.deepEqual(snapshot(root), beforeRefusal);
    if (status) {
      const dirty = spawnSync([status, "status", "--json", "--legacy-typescript-index-preview"], { cwd: root, env, timeout: 30_000 });
      assert.equal(dirty.exitCode, 2, dirty.stderr.toString());
      assert.doesNotMatch(dirty.stdout.toString(), /"canRunHighRiskControl":\s*true/u);
      assert.deepEqual(snapshot(root), beforeRefusal);
      writeFileSync(join(root, "src", "math.ts"), fixtures.get("src/math.ts"));
      run(process.execPath, [cli, "index", "--record", "--json"], root);
      const baselinePath = join(root, ".semctx", "verification-state.json");
      assert.equal(JSON.parse(readFileSync(baselinePath, "utf8")).version, 3);
      const beforePrior = snapshot(root);
      const prior = spawnSync([status, "status", "--json", "--legacy-typescript-index-preview"], { cwd: root, env, timeout: 30_000 });
      assert.equal(prior.exitCode, 2, prior.stderr.toString());
      assert.equal(prior.stdout.toString(), "");
      assert.deepEqual(snapshot(root), beforePrior);
      console.log("Windows legacy TypeScript status --json: root junction and genuine Bun v3 refused without effects");
    }
    console.log("Windows legacy TypeScript: exact snapshot, references, control coordinates and dirty-source refusal; no native writes");
  }
} finally {
  process.chdir(originalDirectory);
  rmSync(temp, { recursive: true, force: true });
}
