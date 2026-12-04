import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFileSync, linkSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { spawnSync, which } from "bun";
import { analyzePlaneARuntime } from "../../../packages/app-services/src/plane-a-runtime.ts";
import { CONTROL_FRESHNESS_TOOL_VERSION, fingerprintAnalysisInputs, fingerprintRepositoryFacts } from "../../../packages/app-services/src/freshness.ts";
import { createPlaneAIndexSnapshot } from "../../../packages/app-services/src/index-health.ts";
import { createUnresolvedReferenceIndex } from "../../../packages/app-services/src/unresolved-references.ts";
import { buildClaims, GraphIndex } from "../../../packages/context-engine/src/index.ts";
import { loadConfig } from "../../../packages/repository-store/src/workspace.ts";
import { discoverRepository } from "../../../packages/ts-analyzer/src/index.ts";

const [observerPath, checkout, compilerPath, ...extra] = process.argv.slice(2);
assert(observerPath && checkout && compilerPath && extra.length === 0);
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(process.versions.bun, "1.4.3");
const observer = realpathSync.native(observerPath);
const upstream = realpathSync.native(checkout);
const compiler = realpathSync.native(compilerPath);
const compilerDigest = createHash("sha256").update(readFileSync(compiler)).digest("hex");
assert(readFileSync(new URL("../producer-inputs", import.meta.url), "utf8").split(/\r?\n/u)
  .includes(compilerDigest + " typescript.js"));
const { default: ts } = await import(pathToFileURL(compiler).href);
assert.equal(ts.version, "5.9.3");
const git = which("git");
assert(git);
const gitPath = dirname(git);
for (const runtime of ["bun", "node"]) assert.equal(which(runtime, { PATH: gitPath }), null);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-pinned-package-")));
const fixture = join(scratch, "sort-array-objects");
const workspace = join(fixture, ".semctx");
const timestamp = "2026-03-19T13:00:00.000Z";
const head = "03eb2100fc59b8f6e57c7e8f205a19a0634a3708";
const tree = "0d6294653ea793f5d1e047f56ed0e62ded0e80a5";
const paths = [".gitignore", ".npmignore", "LICENSE", "README.md", "package-lock.json", "package.json", "src/index.ts", "tsconfig.json"];
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(name)));
Object.assign(env, { PATH: gitPath, GIT_CONFIG_GLOBAL: join(scratch, "empty.gitconfig"), GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });

function invoke(command, args, cwd = fixture) {
  const result = spawnSync([command, ...args], { cwd, env, timeout: 45_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function invokeGit(cwd, ...args) {
  const result = invoke(git, ["-c", "core.autocrlf=false", "-c", "maintenance.auto=false", ...args], cwd);
  assert.equal(result.code, 0, `fixture git ${args.slice(0, 2).join(" ")}: ${result.err || result.out || "no output"}`);
  return result.out;
}

function contents(directory = fixture) {
  return readdirSync(directory).sort().flatMap(name => {
    const path = join(directory, name);
    const stat = lstatSync(path, { bigint: true });
    const kind = stat.isSymbolicLink() ? "link" : stat.isFile() ? "file" : "directory";
    const entry = [relative(fixture, path), kind, stat.mtimeNs.toString(), stat.nlink.toString(), stat.ino.toString(),
      kind === "file" ? createHash("sha256").update(readFileSync(path)).digest("hex") : null];
    return kind === "directory" ? [entry, ...contents(path)] : [entry];
  });
}

function observe(mode = "rows", root = fixture) {
  const before = contents();
  const result = invoke(observer, [root, timestamp, mode]);
  assert.deepEqual(contents(), before, "the native observation changed the checkout");
  return result;
}

function success(mode) {
  const result = observe(mode);
  assert.equal(result.code, 0, result.err);
  assert.equal(result.err, "");
  return JSON.parse(result.out);
}

function refusal(reason, root) {
  const result = observe("rows", root);
  assert.equal(result.code, 1, result.err);
  assert.equal(result.out, "");
  assert.match(result.err, reason);
}

const oldCwd = process.cwd();
try {
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  assert.equal(invokeGit(upstream, "rev-parse", "HEAD").trim(), head);
  assert.equal(invokeGit(upstream, "rev-parse", "HEAD^{tree}").trim(), tree);
  assert.equal(invokeGit(upstream, "rev-parse", "--is-shallow-repository").trim(), "false");
  const bundle = join(scratch, "pinned-typescript.bundle");
  invokeGit(upstream, "bundle", "create", bundle, "HEAD");
  invokeGit(scratch, "init", "--quiet", "--template=", fixture);
  assert.equal(invokeGit(fixture, "bundle", "list-heads", bundle).trim(), `${head} HEAD`);
  invokeGit(fixture, "bundle", "verify", bundle);
  invokeGit(fixture, "bundle", "unbundle", bundle);
  invokeGit(fixture, "checkout", "--detach", head);
  invokeGit(fixture, "fsck", "--connectivity-only");
  assert.equal(invokeGit(fixture, "rev-parse", "HEAD").trim(), head);
  assert.equal(invokeGit(fixture, "rev-parse", "HEAD^{tree}").trim(), tree);
  assert.equal(invokeGit(fixture, "rev-parse", "--is-shallow-repository").trim(), "false");
  assert.deepEqual(invokeGit(fixture, "ls-files", "-z").split("\0").filter(Boolean), paths);
  mkdirSync(join(fixture, ".git", "info"), { recursive: true });
  writeFileSync(join(fixture, ".git", "info", "exclude"), "/.semctx/\n");
  mkdirSync(workspace);
  copyFileSync(resolve(import.meta.dir, "../../../packages/core/src/config-defaults-v1.json"), join(workspace, "config.json"));
  assert.equal(invokeGit(fixture, "status", "--porcelain", "--untracked-files=all"), "");

  const before = contents();
  process.chdir(fixture);
  const config = loadConfig(fixture);
  const discovery = discoverRepository(config);
  const indexed = analyzePlaneARuntime(config, discovery);
  const { graph, evidence } = indexed.analysis;
  const claims = buildClaims(new GraphIndex(graph));
  const repositoryGraphHash = fingerprintRepositoryFacts({ ...indexed.analysis, claims });
  const references = createUnresolvedReferenceIndex(indexed.analysis.unresolvedReferences);
  const snapshot = createPlaneAIndexSnapshot({
    capturedAt: timestamp, repositoryGraphHash, unresolvedReferenceIndexHash: references.indexHash,
    sidecar: indexed.sidecar, workspace: indexed.workspaceProjection,
  });
  assert.deepEqual(discovery.files.map(file => [file.relPath, file.role]), [["README.md", "document"], ["src/index.ts", "source"]]);
  assert.equal(claims.length, 1);
  assert.deepEqual(claims[0].subjectNodeIds, ["sym:type:src/index.ts:SortOrder"]);
  assert.deepEqual(claims[0].evidenceIds, ["ev:code:src/index.ts:1:1"]);
  assert.deepEqual(references.references, []);
  assert.deepEqual(contents(), before);
  assert.deepEqual(success("rows"), {
    snapshot, references, analysisInputHash: fingerprintAnalysisInputs(config, discovery.files),
    toolVersion: CONTROL_FRESHNESS_TOOL_VERSION, repositoryGraphHash, discovery,
    claimVerdict: "direct-types", rows: { graph, evidence, claims },
  });

  const src = join(fixture, "src");
  const parsed = ts.getParsedCommandLineOfConfigFile(join(fixture, "tsconfig.json"), {}, {
    ...ts.sys,
    onUnRecoverableConfigFileDiagnostic: diagnostic => { throw new Error(String(diagnostic.code)); },
  });
  assert(parsed);
  const readDir = (root, extensions, includes, depth) => ts.sys.readDirectory(root, extensions, ["private/**"], includes, depth);
  const directories = path => ts.sys.getDirectories(path).sort();
  const oracle = {
    caseSensitive: ts.sys.useCaseSensitiveFileNames,
    rootDirectories: directories(fixture),
    srcDirectories: directories(src),
    nestedTsOnly: readDir(src, [".ts"], ["**/*"]),
    nestedMixed: readDir(src, [".ts", ".tsx"], ["**/*"]),
    shallow: readDir(src, [".ts", ".tsx"], ["**/*"], 1),
    orderedIncludes: readDir(src, [".ts", ".tsx"], ["features/deep/*.ts", "**/*"]),
    relativeIncludes: readDir("src", [".ts", ".tsx"], ["features/**/*.ts"]),
    config: { fileNames: parsed.fileNames, options: parsed.options, errors: parsed.errors.map(diagnostic => diagnostic.code) },
  };
  assert.deepEqual(parsed.fileNames.map(path => relative(fixture, path)), ["src\\index.ts"]);
  assert.deepEqual(contents(), before);
  const actual = success("compiler");
  actual.rootDirectories.sort();
  actual.srcDirectories.sort();
  assert.deepEqual(actual, oracle);
  process.chdir(oldCwd);

  const rootLink = join(scratch, "root-junction");
  symlinkSync(fixture, rootLink, "junction");
  try { refusal(/ordinary|reparse/u, rootLink); } finally { rmSync(rootLink); }
  const realSrc = join(scratch, "real-src");
  renameSync(src, realSrc);
  symlinkSync(realSrc, src, "junction");
  try {
    const target = contents(realSrc);
    refusal(/ordinary|reparse/u);
    assert.deepEqual(contents(realSrc), target);
  } finally { rmSync(src); renameSync(realSrc, src); }

  for (const relativePath of [".semctx/config.json", "README.md", "src/index.ts"]) {
    const alias = join(scratch, "alias");
    linkSync(join(fixture, relativePath), alias);
    try { refusal(/must have one link/u); } finally { rmSync(alias); }
  }
  for (const path of ["extra.ts", "src/extra.ts", ".semctx/semctx.db"]) {
    const extraInput = join(fixture, path);
    writeFileSync(extraInput, "incumbent\n");
    try { refusal(/physical inventory differs/u); } finally { rmSync(extraInput); }
  }
  const emitted = join(fixture, "lib");
  mkdirSync(emitted);
  writeFileSync(join(emitted, "index.js"), "export {};\n");
  try { refusal(/physical inventory differs/u); } finally { rmSync(emitted, { recursive: true }); }

  for (const [path, edit] of [
    ["README.md", () => "# Alternate decision\n\n## Decision\n\nChange the sort order.\n"],
    ["package.json", original => JSON.stringify({ ...JSON.parse(original), dependencies: { alternate: "1.0.0" } })],
    ["src/index.ts", original => original + "\nexport type Extra = string;\n"],
  ]) {
    const input = join(fixture, path);
    const original = readFileSync(input);
    writeFileSync(input, edit(original.toString("utf8")));
    try { refusal(/worktree bytes differ from Git blob/u); } finally { writeFileSync(input, original); }
  }
  const readme = join(fixture, "README.md");
  writeFileSync(readme, "# Alternate committed README\n");
  invokeGit(fixture, "add", "--", "README.md");
  refusal(/staged paths differ/u);
  invokeGit(fixture, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "Alternate fixture");
  refusal(/Git inventory differs/u);
  console.log("Windows x64: pinned TypeScript package agrees with Bun on compiler paths, discovery and claims; observation and refusals preserve files");
} finally {
  process.chdir(oldCwd);
  rmSync(scratch, { recursive: true, force: true });
}
