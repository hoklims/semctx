import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import defaults from "../../../packages/core/src/config-defaults-v1.json";
import { z } from "../../../packages/core/node_modules/zod";

const [observerPath, upstreamPath, proofPath, ...extra] = process.argv.slice(2);
assert(observerPath && upstreamPath && proofPath && extra.length === 0,
  "expected observer binary, sort-array-objects checkout and Python proof witness binary");
assert.equal(Bun.version, "1.4.3");
const observer = resolve(observerPath);
const proof = resolve(proofPath);
const upstream = resolve(upstreamPath);
const base = resolve(import.meta.dir, "../../..");
const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-python-observe-")));
const repository = join(temporary, "sort-array-objects");
const workspace = join(repository, ".semctx");
const configuration = join(workspace, "config.json");
const index = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const gitOnly = join(temporary, "bin");
const git = Bun.which("git");
const timestamp = "2024-06-02T10:00:00.000Z";
assert(git);
mkdirSync(gitOnly);
symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
const env = { PATH: gitOnly, NO_COLOR: "1", LC_ALL: "C", GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1",
  GIT_OPTIONAL_LOCKS: "0", GIT_AUTHOR_DATE: timestamp, GIT_COMMITTER_DATE: timestamp, BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" };
assert.equal(Bun.which("bun", { PATH: gitOnly }), null);

function run(argv: string[], cwd = repository, extra = {}, input?: string) {
  const result = Bun.spawnSync(argv, { cwd, env: { ...env, ...extra },
    stdin: input === undefined ? undefined : Buffer.from(input), stdout: "pipe", stderr: "pipe", timeout: 60_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function gitOutput(...args: string[]) {
  const result = run([git!, "-c", "maintenance.auto=false", ...args]);
  assert.equal(result.code, 0, result.err);
  return result.out.trim();
}

function inventory() {
  return readdirSync(repository, { recursive: true }).map(String).sort().map(path => {
    const target = join(repository, path);
    const stat = lstatSync(target, { bigint: true });
    const data = stat.isFile() ? readFileSync(target).toString("base64") : null;
    return [path, stat.mode, stat.ino, stat.mtimeNs, stat.ctimeNs, data];
  });
}

const config = {
  ...defaults, version: 2, selectionMode: "globs-v1", docsDirs: [],
  include: ["src/*.ts", "**/*.py"],
  languages: { typescript: "on", python: "on", markdown: "off", sql: "off" },
};

try {
  assert.equal(run([git, "clone", "-q", "--template=", "--local", "--no-hardlinks", "--no-tags",
    "--no-checkout", "--", upstream, repository], temporary).code, 0);
  gitOutput("checkout", "-q", "--detach", "03eb2100fc59b8f6e57c7e8f205a19a0634a3708");
  assert.equal(gitOutput("rev-parse", "HEAD^{tree}"), "0d6294653ea793f5d1e047f56ed0e62ded0e80a5");
  mkdirSync(join(repository, ".git/info"), { recursive: true });

  writeFileSync(join(repository, ".git/info/exclude"), ".semctx/\n");
  mkdirSync(workspace);
  const python = join(repository, "helpers");
  mkdirSync(python);
  const pythonPath = "helpers/increment.py";
  const source = join(repository, pythonPath);
  const sourceBytes = "def step(value: int) -> int:\n    return value + 1\n";
  writeFileSync(source, sourceBytes);
  gitOutput("add", "-f", "--", pythonPath);
  gitOutput("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "One nested Python source");
  writeFileSync(configuration, JSON.stringify(config));

  const reference = run([process.execPath, "--preload", join(base, "rust/rust-extract/sealed-reader/tests/clock.mjs"),
    join(base, "apps/cli/src/index.ts"), "index", "--record", "--json"], repository, { SEMCTX_FIXTURE_CAPTURED_AT: timestamp });
  assert.equal(reference.code, 0, reference.err);
  const metadata = (() => {
    using sqlite = new Database(index, { readonly: true });
    const rows = sqlite.query<{ key: string; value: string }, []>("select key, value from meta order by key").all();
    return z.object({
      plane_a_index_snapshot_v1: z.string(),
      plane_a_unresolved_reference_index_v1: z.string(),
      control_index_snapshot_v1: z.string(),
    }).parse(Object.fromEntries(rows.map(row => [row.key, row.value])));
  })();
  rmSync(index);
  rmSync(state);

  const before = inventory();
  const observed = run([observer, "--typescript-python-v2-observation", repository, timestamp]);
  assert.equal(observed.code, 0, observed.err);
  const hashes = { repositoryGraphHash: z.string(), analysisInputHash: z.string() };
  const decoded = z.object({
    ...hashes, snapshot: z.unknown(), references: z.unknown(), claimVerdict: z.string(),
    discovery: z.object({ files: z.array(z.object({ relPath: z.string(), language: z.string() })) }),
  }).parse(JSON.parse(observed.out));
  assert.deepEqual(decoded.snapshot, JSON.parse(metadata.plane_a_index_snapshot_v1));
  assert.deepEqual(decoded.references, JSON.parse(metadata.plane_a_unresolved_reference_index_v1));
  const binding = z.object(hashes).parse(JSON.parse(metadata.control_index_snapshot_v1));
  assert.equal(decoded.repositoryGraphHash, binding.repositoryGraphHash);
  assert.equal(decoded.analysisInputHash, binding.analysisInputHash);
  assert.equal(decoded.claimVerdict, "direct-types");
  assert.deepEqual(decoded.discovery.files.map(file => [file.relPath, file.language]), [
    [pythonPath, "python"], ["src/index.ts", "typescript"],
  ]);
  const independent = run([proof, repository, pythonPath], repository, {}, observed.out);
  assert.equal(independent.code, 0, independent.err);
  assert.deepEqual(inventory(), before);
  assert(!existsSync(index) && !existsSync(state));

  const pythonBlob = gitOutput("rev-parse", `HEAD:${pythonPath}`);
  const gitEntry = join(gitOnly, "git");
  const shellQuote = (value: string) => "'" + value.replaceAll("'", "'\\''") + "'";
  for (const [target, leaf] of [
    [configuration, "config.json"], [join(repository, "tsconfig.json"), "tsconfig.json"],
    [source, "increment.py"], [join(repository, "src/index.ts"), "index.ts"],
  ] as const) {
    const marker = join(temporary, "mixed-retained-swap");
    const replacement = join(temporary, "mixed-retained-replacement");
    const bytes = readFileSync(target);
    const beforeSwap = inventory();
    rmSync(gitEntry);
    writeFileSync(gitEntry, `#!/bin/sh
case " $* " in
  *" cat-file blob ${pythonBlob} "*)
    if ! test -f ${shellQuote(marker)}; then
      /bin/cp ${shellQuote(target)} ${shellQuote(replacement)} || exit 78
      /bin/mv ${shellQuote(replacement)} ${shellQuote(target)} || exit 79
      printf %s replaced > ${shellQuote(marker)}
    fi
    ;;
esac
exec ${shellQuote(realpathSync.native(git))} "$@"
`, { mode: 0o755 });
    const replaced = run([observer, "--typescript-python-v2-observation", repository, timestamp]);
    rmSync(gitEntry);
    symlinkSync(realpathSync.native(git), gitEntry);
    assert.equal(readFileSync(marker, "utf8"), "replaced");
    rmSync(marker);
    assert.notEqual(replaced.code, 0, replaced.out);
    assert.equal(replaced.out, "");
    assert(replaced.err.includes(`retained mixed v2 input changed: ${leaf}`), replaced.err);
    assert.deepEqual(readFileSync(target), bytes);
    const parentDir = target.slice(0, target.lastIndexOf("/"));
    const unaffected = (rows: ReturnType<typeof inventory>) => rows.filter(([path]) => {
      const absolute = join(repository, String(path));
      return absolute !== target && absolute !== parentDir;
    });
    assert.deepEqual(unaffected(inventory()), unaffected(beforeSwap));
    assert(!existsSync(index) && !existsSync(state));
  }
  const afterSwaps = inventory();

  const legacy = run([observer, repository, timestamp]);
  assert.notEqual(legacy.code, 0);
  assert.match(legacy.err, /repository paths or modes outside bounded TypeScript scope/u);
  assert.deepEqual(inventory(), afterSwaps);

  writeFileSync(configuration, JSON.stringify({ ...config, include: ["src/*.ts", "helpers/**/increment.py"] }));
  const unsupported = inventory();
  const refused = run([observer, "--typescript-python-v2-observation", repository, timestamp]);
  assert.notEqual(refused.code, 0);
  assert.match(refused.err, /config outside the observed TypeScript and Python v2 profile/u);
  assert.deepEqual(inventory(), unsupported);

  writeFileSync(configuration, JSON.stringify(config));
  writeFileSync(source, sourceBytes + "\n");
  const dirty = inventory();
  const refusedDirty = run([observer, "--typescript-python-v2-observation", repository, timestamp]);
  assert.notEqual(refusedDirty.code, 0);
  assert.match(refusedDirty.err, /worktree bytes differ from Git blob: helpers\/increment\.py/u);
  assert.deepEqual(inventory(), dirty);
  console.log("TypeScript and Python v2 observation matches Bun and independently proves Python source facts");
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
