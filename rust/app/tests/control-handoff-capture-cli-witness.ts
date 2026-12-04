import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { indexRepository } from "../../../packages/app-services/src/index";
import { buildPlanningBundle, reconcileWorkingTreeDetailed } from "../../../packages/app-services/src/reconciliation-index";
import { kindFilePath } from "../../../packages/semantic-engine/src/paths";
import type { TaskFrame } from "../../../packages/core/src/index";
import { initWorkspace, openStore } from "../../../packages/repository-store/src/index";
import { newChangeContract, writeChangeFile, writeKindFile } from "../../../packages/semantic-engine/src/index";

const [binary, ...extra] = process.argv.slice(2);
assert(binary && extra.length === 0, "expected the installed Unix semctx capture preview alias");
assert(process.platform === "darwin" || process.platform === "linux");
assert.equal(Bun.version, "1.4.3");
const git = Bun.which("git");
assert(git);
const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-handoff-capture-cli-")));
const repository = join(temporary, "repository");
const gitOnly = join(temporary, "bin");
const reference = [process.execPath, resolve(import.meta.dir, "../../../apps/cli/src/index.ts")];
const candidate = [resolve(binary)];
const working = join(repository, ".semctx/working");
const handoffs = join(working, "handoffs/v2");
const fixedTime = "2026-03-04T05:06:07.000Z";
const input = join(temporary, "request.json");

function output(command: string[], root: string, json = true) {
  const result = Bun.spawnSync([...command, "control", "handoff", input, "--root", root, ...(json ? ["--json"] : [])],
    {
      cwd: temporary, env: { ...process.env, PATH: gitOnly, NO_COLOR: "1" },
      stdout: "pipe", stderr: "pipe", timeout: 30_000,
    });
  assert.equal(result.signalCode, undefined, "capture command terminated by a signal");
  return { exit: result.exitCode, stdout: result.stdout, stderr: result.stderr };
}

function expectStatus(result: ReturnType<typeof output>, exit: number, status: string, reasons: string[] = []) {
  assert.equal(result.exit, exit, result.stderr.toString());
  assert.equal(result.stderr.toString(), "");
  const report = JSON.parse(result.stdout.toString());
  assert.equal(report.operation, "capture");
  assert.equal(report.status, status);
  assert.deepEqual(report.reasonCodes, reasons);
  return report;
}

function seed(editOnly = false) {
  const sql = "src/value.sql";
  const run = (...args: string[]) => {
    const result = Bun.spawnSync([git!, "-c", "core.hooksPath=/dev/null", ...args], {
      cwd: repository, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, GIT_AUTHOR_DATE: fixedTime, GIT_COMMITTER_DATE: fixedTime },
    });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  };
  mkdirSync(join(repository, "src"), { recursive: true });
  writeFileSync(join(repository, sql), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(repository, ".gitignore"), "/.semctx/\n");
  run("init", "--template=", "-q");
  run("config", "core.autocrlf", "false");
  initWorkspace(repository);
  writeChangeFile(repository, newChangeContract({
    id: "change.fixture", statement: "Adjust SQL identity", lifecycle: "draft",
  }));
  writeKindFile(repository, "goal", [{
    id: "goal.fixture", kind: "goal", statement: "Keep account identity explicit",
    status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [],
    appliesAtLevel: 2,
  }]);
  run("add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic", "src");
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  indexRepository(repository, fixedTime);
  const frame: TaskFrame = {
    id: "task.fixture", rawTask: "Adjust SQL identity", mode: "bugfix", capabilities: [],
    observedBehavior: [], expectedBehavior: [], boundedContexts: [], hardInvariants: [],
    softConstraints: [], acceptanceEvidence: [], nonGoals: [], riskSurfaces: [], hypotheses: [],
    createdAt: fixedTime,
  };
  const store = openStore(repository);
  try { store.saveTaskFrame(frame); } finally { store.close(); }
  const coordinateId = `repo:mig:${sql}`;
  return {
    schemaVersion: 2,
    planningBundle: buildPlanningBundle(repository, {
      schemaVersion: 1, taskFrameId: frame.id, changeId: "change.fixture",
      rollbackDescription: "Restore the account definition",
      explicitDiscoveries: [{
        coordinateId, repositoryPath: sql, evidenceId: "discovery:account",
        evidenceProvenance: "test", scope: { kind: "file", path: sql },
      }],
      semanticExpectations: editOnly ? [] : [{
        schemaVersion: 1, expectationId: "expectation.account", kind: "goal", level: 2,
        required: true, subjectId: "goal.fixture", statement: "Preserve account identity", acceptanceEvidenceIds: [],
      }],
      repositoryEditExpectations: [{
        schemaVersion: 1, editId: "edit.account", kind: "modify", path: sql, coordinateIds: [coordinateId],
        required: true, expectedLiftedExpectationIds: editOnly ? [] : ["expectation.account"], acceptanceEvidenceIds: [],
      }],
    }),
    progress: { state: "not_started", currentCoordinateId: "semantic:goal.fixture" },
  };
}

function record(path: string) {
  const state = lstatSync(path, { bigint: true });
  assert(state.isFile());
  assert.equal(state.mode & 0o777n, 0o600n);
  assert.equal(state.nlink, 1n);
  assert.deepEqual(readdirSync(handoffs), [basename(path)]);
  return { bytes: readFileSync(path), inode: state.ino, modified: state.mtimeNs };
}

function exerciseFinalGitMutation(
  captured: ReturnType<typeof output>, target: string, original: Buffer, pending: string,
) {
  const wrapper = join(gitOnly, "git");
  const actualGit = realpathSync.native(git!);
  const trace = join(temporary, "git-at-staged-record");
  const quoted = (text: string) => "'" + text.replaceAll("'", "'\\''") + "'";
  const names = [trace, target, pending].map(quoted);
  rmSync(wrapper);
  try {
    writeFileSync(wrapper, `#!/bin/sh
${quoted(actualGit)} "$@"
result=$?
for stage in .semctx/working/handoffs/v2/*.tmp; do
    if [ -f "$stage" ]; then
        count=0
        while IFS= read -r line; do count=$((count+1)); done < ${names[0]}
        count=$((count+1))
        printf '%s\\n' "$*" >> ${names[0]}
        if [ "$count" = "${"$SEMCTX_TEST_CHANGE_DURING_GIT"}" ]; then
            /bin/cp ${names[2]} ${names[1]} || exit 98
        fi
        break
    fi
done
exit "$result"
`, { mode: 0o700 });
    writeFileSync(trace, "");
    assert.deepEqual(output(candidate, repository), captured);
    const stagedGit = readFileSync(trace, "utf8").trimEnd().split("\n");
    assert(stagedGit.length > 1);
    assert.match(stagedGit.at(-1)!, /diff .*--no-renames HEAD -- \.$/u);
    rmSync(working, { recursive: true });
    writeFileSync(trace, "");
    process.env.SEMCTX_TEST_CHANGE_DURING_GIT = String(stagedGit.length);
    const changed = output(candidate, repository);
    assert.deepEqual(readFileSync(trace, "utf8").trimEnd().split("\n"), stagedGit);
    assert.deepEqual(readFileSync(target), readFileSync(pending));
    assert.equal(expectStatus(changed, 3, "REFUSED", ["CAPTURE_STATE_CHANGED"]).capsule, null);
    assert.deepEqual(readdirSync(handoffs), []);
  } finally {
    delete process.env.SEMCTX_TEST_CHANGE_DURING_GIT;
    writeFileSync(target, original);
    rmSync(wrapper, { force: true });
    symlinkSync(actualGit, wrapper);
  }
}

function exerciseCompletedSqlEdit() {
  rmSync(repository, { recursive: true });
  const request = seed(true);
  const completed = request.planningBundle.semanticChangeSet.refinementSteps
    .find((step) => step.repositoryEditIds.length > 0);
  assert(completed);
  const descriptive = request.planningBundle.semanticChangeSet.refinementSteps[0];
  assert(descriptive);
  const sql = join(repository, "src/value.sql");
  for (const content of [
    "CREATE TABLE account (id integer, label text);\n",
    "CREATE TABLE customers (id integer);\n",
  ]) {
    writeFileSync(sql, content);
    const snapshot = reconcileWorkingTreeDetailed(repository, {
      schemaVersion: 1, planningBundle: request.planningBundle,
    });
    assert.equal(snapshot.report.terminalStatus, "REALIZED");
    const [hunkId] = snapshot.report.observedHunkIds;
    assert(hunkId);
    const refusedProgress: readonly (readonly [string, string, string])[] = [
      ["semantic:goal.missing", "step.missing", "PROGRESS_COORDINATE_UNKNOWN"],
      ["repo:mig:src/value.sql", "step.missing", "PROGRESS_COORDINATE_UNMAPPED"],
      [hunkId, "step.missing", "PROGRESS_STEP_UNKNOWN"],
      [hunkId, descriptive.stepId, "PROGRESS_STEP_NOT_COMPLETE"],
      ["semantic:goal.fixture", completed.stepId, "PROGRESS_COORDINATE_MISMATCH"],
    ];
    for (const [currentCoordinateId, completedRefinementStepId, reason] of refusedProgress) {
      writeFileSync(input, JSON.stringify({
        ...request, progress: { state: "step_completed", currentCoordinateId, completedRefinementStepId },
      }));
      const refusal = output(reference, repository);
      assert.equal(expectStatus(refusal, 3, "REFUSED", [reason]).capsule, null);
      assert.deepEqual(output(candidate, repository), refusal);
      assert(!existsSync(working));
    }
    writeFileSync(input, JSON.stringify({
      ...request, progress: {
        state: "step_completed", currentCoordinateId: hunkId, completedRefinementStepId: completed.stepId,
      },
    }));
    const captured = output(reference, repository);
    const capsule = expectStatus(captured, 0, "CAPTURED").capsule;
    assert.equal(capsule.executionAuthority, "none");
    assert.equal(capsule.reconciliationTerminalStatus, "REALIZED");
    assert.equal(capsule.seals.reconciliationReportHash, snapshot.report.reportHash);
    const path = join(handoffs, `${capsule.capsuleHash.slice("sha256:".length)}.json`);
    const original = record(path);
    rmSync(working, { recursive: true });
    assert.deepEqual(output(candidate, repository), captured);
    const replay = record(path);
    assert.deepEqual(replay.bytes, original.bytes);
    assert.deepEqual(output(candidate, repository), captured);
    assert.deepEqual(record(path), replay);
    rmSync(working, { recursive: true });
    if (content.startsWith("CREATE TABLE customers")) {
      const database = join(repository, ".semctx/semctx.db");
      const originalDatabase = readFileSync(database);
      const pendingDatabase = join(temporary, "pending-database.sqlite");
      writeFileSync(pendingDatabase, originalDatabase);
      const mutate = new Database(pendingDatabase, { strict: true });
      try {
        assert.equal(mutate.query("UPDATE meta SET value = ? WHERE key = 'indexed_at'").run("2026-03-05T05:06:07.000Z").changes, 1);
      } finally {
        mutate.close();
      }
      assert.notDeepEqual(readFileSync(pendingDatabase), originalDatabase);
      exerciseFinalGitMutation(captured, database, originalDatabase, pendingDatabase);
      rmSync(working, { recursive: true });

      const model = kindFilePath(repository, "goal");
      const originalModel = readFileSync(model);
      const altered = originalModel.toString().replace("Keep account identity explicit", "Change goal during final Git observation");
      assert.notEqual(altered, originalModel.toString());
      const pendingModel = join(temporary, "pending-model");
      writeFileSync(pendingModel, altered);
      exerciseFinalGitMutation(captured, model, originalModel, pendingModel);
      rmSync(working, { recursive: true });
    }
  }
}

try {
  for (const name of Object.keys(process.env)) {
    if (/^(?:GIT$|GIT_|GCM_|SEMCTX_)/iu.test(name)) delete process.env[name];
  }
  const gitConfig = join(temporary, "gitconfig");
  writeFileSync(gitConfig, "");
  Object.assign(process.env, {
    GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0",
  });
  mkdirSync(gitOnly);
  symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  const request = seed();
  writeFileSync(input, JSON.stringify(request));

  const empty = join(temporary, "empty");
  mkdirSync(empty);
  const noOp = output(reference, empty);
  assert.equal(expectStatus(noOp, 0, "NO_OP", ["NON_SEMCTX_REPOSITORY"]).capsule, null);
  assert.deepEqual(readdirSync(empty), []);
  assert.deepEqual(output(candidate, empty), noOp);
  assert.deepEqual(readdirSync(empty), []);

  writeFileSync(input, JSON.stringify({
    ...request, progress: { ...request.progress, currentCoordinateId: "semantic:goal.missing" },
  }));
  const unknown = output(reference, repository);
  assert.equal(expectStatus(unknown, 3, "REFUSED", ["PROGRESS_COORDINATE_UNKNOWN"]).capsule, null);
  assert(!existsSync(working));
  assert.deepEqual(output(candidate, repository), unknown);
  assert(!existsSync(working));

  const step = request.planningBundle.semanticChangeSet.refinementSteps
    .find((step) => step.repositoryEditIds.length > 0);
  assert(step);
  const knownCoordinate = request.progress.currentCoordinateId;
  const unknownCoordinate = "semantic:goal.missing";
  const unknownStep = "step.missing";
  for (const [currentCoordinateId, completedRefinementStepId, reason] of [
    [knownCoordinate, step.stepId, "PROGRESS_STEP_NOT_COMPLETE"],
    [knownCoordinate, unknownStep, "PROGRESS_STEP_UNKNOWN"],
    [unknownCoordinate, step.stepId, "PROGRESS_COORDINATE_UNKNOWN"],
    [unknownCoordinate, unknownStep, "PROGRESS_COORDINATE_UNKNOWN"],
  ] as const) {
    writeFileSync(input, JSON.stringify({
      ...request, progress: { state: "step_completed", currentCoordinateId, completedRefinementStepId },
    }));
    const refusal = output(reference, repository);
    assert.equal(expectStatus(refusal, 3, "REFUSED", [reason]).capsule, null);
    assert(!existsSync(working));
    assert.deepEqual(output(candidate, repository), refusal);
    assert(!existsSync(working));
  }

  writeFileSync(input, JSON.stringify(request));
  const captured = output(reference, repository);
  const capsule = expectStatus(captured, 0, "CAPTURED").capsule;
  assert.equal(capsule.executionAuthority, "none");
  assert.match(capsule.capsuleHash, /^sha256:[0-9a-f]{64}$/u);
  const path = join(handoffs, `${capsule.capsuleHash.slice("sha256:".length)}.json`);
  const original = record(path);
  assert.deepEqual(output(reference, repository, false), captured);
  assert.deepEqual(record(path), original);

  rmSync(working, { recursive: true });
  assert.deepEqual(output(candidate, repository), captured);
  const native = record(path);
  assert.deepEqual(native.bytes, original.bytes);
  assert.deepEqual(output(candidate, repository, false), captured);
  assert.deepEqual(record(path), native);

  writeFileSync(path, "{}");
  const invalid = record(path);
  const incumbent = output(reference, repository);
  assert.equal(expectStatus(incumbent, 3, "REFUSED", ["HANDOFF_RECORD_INVALID"]).capsule, null);
  assert.deepEqual(record(path), invalid);
  assert.deepEqual(output(candidate, repository), incumbent);
  assert.deepEqual(record(path), invalid);
  exerciseCompletedSqlEdit();
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
