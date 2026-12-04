import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [candidate, ...extra] = process.argv.slice(2);
assert(candidate && extra.length === 0 && process.platform !== "win32");
assert.equal(Bun.version, "1.4.3");
const binary = resolve(candidate);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const git = Bun.which("git");
assert(git);
const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-reserved-report-")));
const root = join(temporary, "fixture repo");
const workspace = join(root, ".semctx");
const reports = join(workspace, "reports");
const report = join(reports, "verify.json");
const tools = join(temporary, "tools");
const user = join(temporary, "home");
const env = { PATH: tools, HOME: user, NO_COLOR: "1", GIT_OPTIONAL_LOCKS: "0", GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: "/dev/null", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0", SEMCTX_FIXTURE_GIT: git };
const launch = (executable: string, args: string[], lane: Record<string, string> = {}) =>
  Bun.spawnSync([executable, ...args], { cwd: temporary, env: { ...env, ...lane }, stdout: "pipe", stderr: "pipe", timeout: 30_000 });
const runGit = (...args: string[]) => {
  const result = launch(git, ["-C", root, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
    "-c", "maintenance.auto=false", ...args]);
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString().trim();
};
const mask = process.umask(0o027);
try {
  mkdirSync(root);
  mkdirSync(tools);
  mkdirSync(user);
  writeFileSync(join(tools, "git"), `#!/bin/sh
phase=
case "$SEMCTX_FIXTURE_ACTOR" in
    late-mkdir-include)
        if [ ! -e .semctx/reports ]; then phase=before-mkdir; fi
        ;;
    late-stage-include)
        for stage in .semctx/reports/.semctx-report-*.tmp; do
            if [ -f "$stage" ]; then phase=after-stage; break; fi
        done
        ;;
esac
if [ -n "$phase" ]; then
    for arg do
        if [ "$arg" = check-ignore ]; then
            if [ ! -f "$SEMCTX_FIXTURE_MARKER" ]; then printf '%s\\n' armed > "$SEMCTX_FIXTURE_MARKER"; fi
            break
        fi
        if [ "$arg" = --full-index ] && [ -f "$SEMCTX_FIXTURE_MARKER" ]; then
            read -r state < "$SEMCTX_FIXTURE_MARKER"
            if [ "$state" = armed ]; then
                "$SEMCTX_FIXTURE_GIT" "$@" || exit $?
                "$SEMCTX_FIXTURE_GIT" config --local --add include.path "$PWD/.semctx/reports/verify.json" || exit 95
                printf 'injected-%s\\n' "$phase" > "$SEMCTX_FIXTURE_MARKER"
                exit 0
            fi
            break
        fi
    done
fi
for arg do
    if [ "$arg" = check-ignore ]; then
        if [ "$SEMCTX_FIXTURE_ACTOR" = mkdir-actor ] && [ ! -e .semctx/reports ]; then
            /bin/mkdir -m 700 .semctx/reports || exit 93
            printf '%s\\n' 'actor before mkdir' > .semctx/reports/verify.json
        fi
        for stage in .semctx/reports/.semctx-report-*.tmp; do
            if [ -f "$stage" ]; then
                case "$SEMCTX_FIXTURE_ACTOR" in
                    include) "$SEMCTX_FIXTURE_GIT" config --local --add include.path "$PWD/.semctx/reports/verify.json" || exit 91 ;;
                    report) printf '%s\\n' 'foreign report' > .semctx/reports/verify.json ;;
                    substitute)
                        if [ -f .semctx/reports/replacement ]; then
                            /bin/mv -f .semctx/reports/replacement .semctx/reports/verify.json || exit 92
                        fi
                        ;;
                esac
                break
            fi
        done
        break
    fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
`, { mode: 0o755 });
  assert.equal(Bun.which("bun", { PATH: tools }), null);
  runGit("init", "-q");
  runGit("config", "core.autocrlf", "false");
  const init = launch(process.execPath, [cli, "init", "--root", root, "--json"]);
  assert.equal(init.exitCode, 0, init.stderr.toString());
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  const schema = join(root, "schema.sql");
  const sql = "CREATE TABLE account (id integer);\n";
  writeFileSync(schema, sql);
  runGit("add", "--force", ".gitignore", "schema.sql");
  runGit("commit", "-qm", "Base");
  const base = runGit("rev-parse", "HEAD");
  writeFileSync(schema, sql + "CREATE TABLE invoice (id integer);\n");
  runGit("commit", "-qam", "Head");
  const index = launch(binary, ["index", "--root", root, "--record", "--json"]);
  assert.equal(index.exitCode, 0, index.stderr.toString());
  const watched = [".git/index", ".semctx/config.json", ".semctx/semctx.db", ".semctx/verification-state.json", "schema.sql"];
  const snapshot = () => watched.map(path => readFileSync(join(root, path)));
  const before = snapshot();
  const args = ["verify", "diff", "--root", root, "--base", base, "--head", "HEAD", "--format", "json", "--output", report, "--fail-on", "none"];
  const featureOff = launch(binary, args);
  assert.equal(featureOff.exitCode, 2, featureOff.stderr.toString());
  assert.equal(existsSync(reports), false);
  assert.deepEqual(snapshot(), before);

  const bun = launch(process.execPath, [cli, ...args]);
  assert.equal(bun.exitCode, 0, bun.stderr.toString());
  assert.deepEqual(readFileSync(report), bun.stdout);
  assert.equal(statSync(report).mode & 0o777, 0o640);
  assert.deepEqual(snapshot(), before);
  assert.equal(statSync(reports).mode & 0o777, 0o750);
  rmSync(reports, { recursive: true });

  const provision = { SEMCTX_RESERVED_REPORT_MKDIR_PREVIEW: "1" };
  const declaredAlias = join(temporary, "reserved alias");
  symlinkSync(reports, declaredAlias);
  for (const configured of [report, join(declaredAlias, "verify.json")]) {
    runGit("config", "--local", "--add", "include.path", configured);
    const refused = launch(binary, args, provision);
    assert.equal(refused.exitCode, 1, refused.stderr.toString());
    assert.match(refused.stderr.toString(), /verification report would change a Git input/u);
    assert.equal(refused.stdout.toString(), "");
    assert.equal(existsSync(reports), false);
    assert.deepEqual(snapshot(), before);
    runGit("config", "--local", "--unset-all", "include.path");
  }
  rmSync(declaredAlias);

  const refuseLateGitInput = (phase: "before-mkdir" | "after-stage", actor: string) => {
    const marker = join(temporary, phase);
    const lateInclude = launch(binary, args, {
      ...provision, SEMCTX_FIXTURE_ACTOR: actor, SEMCTX_FIXTURE_MARKER: marker,
    });
    assert.equal(readFileSync(marker, "utf8"), `injected-${phase}\n`);
    assert.equal(lateInclude.exitCode, 1, `late Git input ${phase}: ${lateInclude.stderr.toString()}`);
    assert.equal(lateInclude.stdout.toString(), "");
    assert.match(lateInclude.stderr.toString(), /verification report would change a Git input/u);
    assert.equal(existsSync(report), false, "late Git input must not be published");
    if (phase === "before-mkdir") assert.equal(existsSync(reports), false, "late Git input must be refused before mkdir");
    else assert.deepEqual(readdirSync(reports), []);
    assert.equal(runGit("config", "--no-includes", "--file", join(root, ".git", "config"), "--get", "include.path"), report);
    assert.deepEqual(snapshot(), before);
    runGit("config", "--local", "--unset-all", "include.path");
  };
  refuseLateGitInput("before-mkdir", "late-mkdir-include");
  mkdirSync(reports);
  refuseLateGitInput("after-stage", "late-stage-include");
  rmSync(reports, { recursive: true });

  const contested = launch(binary, args, { ...provision, SEMCTX_FIXTURE_ACTOR: "mkdir-actor" });
  assert.equal(contested.exitCode, 1, contested.stderr.toString());
  assert.equal(contested.stdout.toString(), "");
  assert.match(contested.stderr.toString(), /verification inputs changed before report publication/u);
  assert.equal(readFileSync(report, "utf8"), "actor before mkdir\n");
  assert.equal(statSync(reports).mode & 0o777, 0o700);
  assert.deepEqual(snapshot(), before);
  rmSync(reports, { recursive: true });

  const stagedActor = launch(binary, args, { ...provision, SEMCTX_FIXTURE_ACTOR: "report" });
  assert.equal(stagedActor.exitCode, 1, stagedActor.stderr.toString());
  assert.equal(stagedActor.stdout.toString(), "");
  assert.match(stagedActor.stderr.toString(), /report destination changed before publication/u);
  assert.deepEqual(readdirSync(reports), ["verify.json"]);
  assert.equal(readFileSync(report, "utf8"), "foreign report\n");
  assert.equal(statSync(reports).mode & 0o777, 0o750);
  assert.deepEqual(snapshot(), before);
  rmSync(reports, { recursive: true });

  const provisioned = launch(binary, args, provision);
  assert.equal(provisioned.exitCode, bun.exitCode, provisioned.stderr.toString());
  assert.deepEqual(provisioned.stdout, bun.stdout);
  assert.deepEqual(provisioned.stderr, bun.stderr);
  assert.deepEqual(readFileSync(report), provisioned.stdout);
  assert.equal(statSync(reports).mode & 0o777, 0o750);
  assert.equal(statSync(report).mode & 0o777, 0o640);
  assert.deepEqual(snapshot(), before);
  assert.equal(runGit("status", "--porcelain"), "");
  rmSync(report);
  const native = launch(binary, args);
  assert.equal(native.exitCode, bun.exitCode, native.stderr.toString());
  assert.deepEqual(native.stdout, bun.stdout);
  assert.deepEqual(native.stderr, bun.stderr);
  assert.deepEqual(readFileSync(report), native.stdout);
  assert.equal(statSync(report).mode & 0o777, 0o640);
  assert.deepEqual(snapshot(), before);
  assert.equal(runGit("status", "--porcelain"), "");
  rmSync(report);

  for (const [command, wrappers] of [[process.execPath, [cli]], [binary, []]] as const) {
    writeFileSync(report, Buffer.from([0x00, 0x41, 0xff]), { flag: "wx", mode: 0o600 });
    const displaced = statSync(report, { bigint: true });
    const replaced = launch(command, [...wrappers, ...args]);
    assert.equal(replaced.exitCode, bun.exitCode, replaced.stderr.toString());
    assert.deepEqual(replaced.stdout, bun.stdout);
    assert.deepEqual(replaced.stderr, bun.stderr);
    assert.deepEqual(readFileSync(report), bun.stdout);
    const current = statSync(report, { bigint: true });
    assert.notEqual(current.ino, displaced.ino);
    assert.equal(current.mode & 0o777n, 0o640n);
    assert.deepEqual(snapshot(), before);
    assert.equal(runGit("status", "--porcelain"), "");
    rmSync(report);
    assert.deepEqual(readdirSync(reports), []);
  }

  const refuse = (diagnostic: RegExp, actor = "", request = args, expected = before) => {
    const result = launch(binary, request, { SEMCTX_FIXTURE_ACTOR: actor });
    assert.equal(result.exitCode, 1, result.stderr.toString());
    assert.equal(result.stdout.toString(), "");
    assert.match(result.stderr.toString(), diagnostic, actor || diagnostic.source);
    assert.deepEqual(snapshot(), expected);
  };
  runGit("config", "--local", "--add", "include.path", report);
  refuse(/verification report would change a Git input/u);
  assert.deepEqual(readdirSync(reports), []);
  runGit("config", "--local", "--unset-all", "include.path");
  refuse(/verification report would change a Git input/u, "include");
  assert.equal(runGit("config", "--local", "--get", "include.path"), report);
  assert.deepEqual(readdirSync(reports), []);
  runGit("config", "--local", "--unset-all", "include.path");
  refuse(/report destination changed before publication/u, "report");
  assert.deepEqual(readdirSync(reports), ["verify.json"]);
  assert.equal(readFileSync(report, "utf8"), "foreign report\n");
  writeFileSync(join(reports, "replacement"), "competing replacement\n");
  const competitor = statSync(join(reports, "replacement"), { bigint: true });
  refuse(/report destination changed before publication/u, "substitute");
  assert.deepEqual(readdirSync(reports), ["verify.json"]);
  assert.equal(readFileSync(report, "utf8"), "competing replacement\n");
  assert.equal(statSync(report, { bigint: true }).ino, competitor.ino);

  runGit("add", "--force", ".semctx/reports/verify.json");
  runGit("commit", "-qm", "Track incumbent despite ignore");
  const trackedBase = runGit("rev-parse", "HEAD");
  writeFileSync(schema, sql + "CREATE TABLE invoice (id integer);\nCREATE TABLE audit (id integer);\n");
  runGit("commit", "-qam", "Add audit table");
  const reindexed = launch(process.execPath, [cli, "index", "--root", root, "--record", "--json"]);
  assert.equal(reindexed.exitCode, 0, reindexed.stderr.toString());
  const trackedArgs = args.map(value => value === base ? trackedBase : value);
  refuse(/reserved verification report requires an ignored, untracked namespace/u, "", trackedArgs, snapshot());
  assert.equal(readFileSync(report, "utf8"), "competing replacement\n");
  assert.equal(runGit("status", "--porcelain"), "");
  console.log("Reserved reports with absent, existing, and incumbent destinations match Bun. Git inputs, tracked incumbents and late incumbent substitution refused.");
} finally {
  process.umask(mask);
  rmSync(temporary, { recursive: true, force: true });
}
