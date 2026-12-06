import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { captureControlHandoffV2, indexRepository } from "@semantic-context/app-services";
import type { TaskFrame } from "@semantic-context/core";
import { initWorkspace, openStore } from "@semantic-context/repository-store";
import { newChangeContract, writeChangeFile, writeKindFile } from "@semantic-context/semantic-engine";
import { buildPlanningBundle } from "../../app-services/src/reconciliation-index";

const [era, scenario] = process.argv.slice(2);
const windows = process.platform === "win32";
const seedCapture = scenario === "seed-capture";
if (windows) assert(scenario === "current" || scenario === "capture" || seedCapture);
const binary = process.env.SEMCTX_CONTROL_RESUME_V2_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_RESUME_V2_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-control-resume-v2-")));
const root = join(scratch, "repository");
if (seedCapture) assert(fixed !== undefined, "a caller-owned fixture path is required");
for (const name of Object.keys(process.env)) {
  if (/^(?:GIT$|GIT_|GCM_)/iu.test(name)) delete process.env[name];
}
const gitConfig = join(scratch, "gitconfig");
writeFileSync(gitConfig, "");
process.env.GIT_CONFIG_GLOBAL = gitConfig;
process.env.GIT_CONFIG_NOSYSTEM = "1";
const path = "src/value.sql";
const tool = scenario === "capture" ? "semctx_control_handoff" : "semctx_control_resume";

function snapshot(directory: string): unknown[] {
  return readdirSync(directory).sort().flatMap((name): unknown[] => {
    const child = join(directory, name);
    if (name === ".git") return [[name, readFileSync(join(child, "index")).toString("base64")]];
    const stat = lstatSync(child);
    if (stat.isDirectory()) return [[name, snapshot(child)]];
    return [[name, stat.isFile() ? readFileSync(child).toString("base64") : stat.mode]];
  });
}

function capsule() {
  const git = Bun.which("git");
  assert.ok(git);
  const run = (...args: string[]) => {
    const result = Bun.spawnSync([git, ...args], { cwd: root, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
    });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  };
  mkdirSync(join(root, "src"), { recursive: true });
  writeFileSync(join(root, path), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  run("init", "-q");
  initWorkspace(root);
  writeChangeFile(root, newChangeContract({
    id: "change.fixture", statement: "Adjust SQL identity", lifecycle: "draft",
  }));
  writeKindFile(root, "goal", [{
    id: "goal.fixture", kind: "goal", statement: "Keep account identity explicit",
    status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [],
    appliesAtLevel: 2,
  }]);
  run("add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic", "src");
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  indexRepository(root, "2026-03-04T05:06:07.000Z");
  const frame: TaskFrame = { id: "task.fixture", rawTask: "Adjust SQL identity", mode: "bugfix",
    capabilities: [], observedBehavior: [], expectedBehavior: [], boundedContexts: [], hardInvariants: [],
    softConstraints: [], acceptanceEvidence: [], nonGoals: [], riskSurfaces: [], hypotheses: [],
    createdAt: "2026-03-04T05:06:07.000Z" };
  const store = openStore(root);
  try { store.saveTaskFrame(frame); } finally { store.close(); }
  const planningBundle = buildPlanningBundle(root, {
    schemaVersion: 1, taskFrameId: frame.id, changeId: "change.fixture",
    rollbackDescription: "Restore the account definition",
    explicitDiscoveries: [{ coordinateId: `repo:mig:${path}`, repositoryPath: path,
      evidenceId: "discovery:account", evidenceProvenance: "test", scope: { kind: "file", path } }],
    semanticExpectations: [{ schemaVersion: 1, expectationId: "expectation.account",
      kind: "goal", level: 2, required: true, subjectId: "goal.fixture",
      statement: "Preserve account identity", acceptanceEvidenceIds: [] }],
    repositoryEditExpectations: [{ schemaVersion: 1, editId: "edit.account", kind: "modify", path,
      coordinateIds: [`repo:mig:${path}`], required: true, expectedLiftedExpectationIds: ["expectation.account"],
      acceptanceEvidenceIds: [] }],
  });
  const request = { schemaVersion: 2, planningBundle,
    progress: { state: "not_started", currentCoordinateId: "semantic:goal.fixture" } } as const;
  const result = captureControlHandoffV2(root, request);
  assert.equal(result.status, "CAPTURED", JSON.stringify(result));
  assert.ok(result.capsule);
  return { hash: result.capsule.capsuleHash, request };
}


try {
  const { hash, request: captureRequest } = capsule();
  const first = join(scratch, "first");
  mkdirSync(first);
  const target = () => join(root, ".semctx/working/handoffs/v2", hash.slice(7) + ".json");
  if (seedCapture) {
    rmSync(target());
    console.log(JSON.stringify({ root, request: captureRequest }));
    process.exit(0);
  }
  const captureBytes = scenario === "capture" ? readFileSync(target()) : undefined;
  if (captureBytes) rmSync(target());
  const source = join(root, path);
  const replacementHash = "sha256:" + "0".repeat(64);
  if (scenario === "dirty") writeFileSync(source, "CREATE TABLE account (id integer, label text);\n");
  if (scenario === "malformed-record") writeFileSync(target(), "{}");
  if (scenario === "wrong-address") {
    writeFileSync(join(root, ".semctx/working/handoffs/v2", replacementHash.slice(7) + ".json"), readFileSync(target()));
  }
  if (scenario === "legacy-only") writeFileSync(join(root, ".semctx/working/handoff.json"), "{}");
  if (scenario === "unready") mkdirSync(join(first, ".semctx/semantic"), { recursive: true });
  const lateSource = scenario === "late-source";
  const lateIndex = scenario === "late-index";
  const lateTarget = lateIndex ? join(root, ".semctx/semctx.db") : source;
  const lateOriginal = lateSource || lateIndex ? readFileSync(lateTarget) : undefined;
  const lateInput = join(scratch, "late-input");
  if (lateSource) writeFileSync(lateInput, "CREATE TABLE account (id integer, label text);\n");
  if (lateIndex && lateOriginal !== undefined) {
    indexRepository(root, "2026-03-05T05:06:07.000Z");
    writeFileSync(lateInput, readFileSync(lateTarget));
    assert.notDeepEqual(readFileSync(lateInput), lateOriginal);
    writeFileSync(lateTarget, lateOriginal);
  }
  const preload = join(scratch, "late-preload.ts");
  if ((lateSource || lateIndex) && binary === undefined) {
    writeFileSync(preload, `
      import { copyFileSync } from "node:fs";
      globalThis[Symbol.for("@semantic-context/app-services/control-handoff-test-hook")] = (stage) => {
        if (stage === "before_resume_state_validation") {
          copyFileSync(${JSON.stringify(lateInput)}, ${JSON.stringify(lateTarget)});
        }
      };
    `);
  }
  const snapshots = () => [snapshot(first), snapshot(root)];
  const before = snapshots();
  const request = scenario === "capture" ? captureRequest : {
    schemaVersion: 2,
    capsuleHash: ["missing", "legacy-only", "wrong-address"].includes(scenario ?? "") ? replacementHash : hash,
  };
  const git = Bun.which("git");
  assert.ok(git);
  const pathOnly = windows ? dirname(git) : join(scratch, "git-only");
  if (!windows) mkdirSync(pathOnly);
  const inherited = windows ? Object.fromEntries(Object.entries(process.env)
    .filter((entry): entry is [string, string] => entry[1] !== undefined
      && !["PATH", "SEMCTX_ROOT"].includes(entry[0].toUpperCase()))) : {};
  const environment: Record<string, string> = {
    ...inherited, PATH: pathOnly, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1",
  };
  if ((lateSource || lateIndex) && binary !== undefined) {
    environment.SEMCTX_RESUME_LATE_COUNTER = join(scratch, "capture-count");
    environment.SEMCTX_RESUME_LATE_INPUT = lateInput;
    environment.SEMCTX_RESUME_LATE_TARGET = lateTarget;
    environment.SEMCTX_RESUME_REAL_GIT = realpathSync.native(git);
    writeFileSync(join(pathOnly, "git"), `#!/bin/sh
case " $* " in
  *" --no-lazy-fetch "*" --no-optional-locks -c core.fsmonitor=false rev-parse --show-toplevel "*)
    count=0
    if test -f "$SEMCTX_RESUME_LATE_COUNTER"; then read -r count < "$SEMCTX_RESUME_LATE_COUNTER"; fi
    count=$((count + 1))
    printf '%s\n' "$count" > "$SEMCTX_RESUME_LATE_COUNTER"
    if test "$count" = 11; then
      /bin/cp "$SEMCTX_RESUME_LATE_INPUT" "$SEMCTX_RESUME_LATE_TARGET"
    fi
    ;;
esac
exec "$SEMCTX_RESUME_REAL_GIT" "$@"
`, { mode: 0o755 });
  } else if (!windows) {
    symlinkSync(realpathSync.native(git), join(pathOnly, "git"));
  }
  if (!windows) assert.deepEqual(readdirSync(pathOnly), ["git"]);
  assert.equal(Bun.which("bun", { PATH: pathOnly }), null);
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "resume-fixture", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined
        ? [...(lateSource || lateIndex ? ["--preload", preload] : []), join(import.meta.dir, "../src/index.ts")]
        : /^semctx-mcp(?:\.exe)?$/iu.test(basename(binary)) ? [] : ["--semctx-mcp-native-preview"],
      cwd: root, stderr: "pipe", env: environment,
    }));
    if (captureBytes) {
      const input = { name: tool, arguments: { repositoryRoot: root, request } };
      const result = await client.callTool(input);
      assert.equal(result.isError, undefined);
      assert.match(JSON.stringify(result), /"CAPTURED"/u);
      assert.deepEqual(readFileSync(target()), captureBytes);
      assert.deepEqual(readdirSync(dirname(target())), [basename(target())]);
      const published = lstatSync(target(), { bigint: true });
      assert.deepEqual(await client.callTool(input), result);
      const repeated = lstatSync(target(), { bigint: true });
      assert.equal(repeated.ino, published.ino);
      assert.equal(repeated.mtimeNs, published.mtimeNs);
      rmSync(target());
      assert.deepEqual(snapshots(), before);
      console.log(JSON.stringify(result));
    } else if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter((entry: { name: string }) => entry.name === tool)));
    } else {
      if (scenario === "invalid-before-root") {
        const invalid = await client.callTool({ name: tool, arguments: {
          repositoryRoot: first, request: { ...request, invalidMember: true },
        } });
        assert.match(JSON.stringify(invalid), /INVALID_ARGUMENTS/);
        console.log(JSON.stringify(invalid));
      }
      const result = await client.callTool({ name: tool, arguments: {
        repositoryRoot: scenario === "non-semctx" || scenario === "unready" ? first : root, request,
      } });
      assert.equal(result.isError, undefined);
      const reason = lateSource || lateIndex ? "CAPTURE_STATE_CHANGED"
        : scenario === "dirty" ? "HANDOFF_DIFF_STALE"
        : scenario === "missing" ? "HANDOFF_NOT_FOUND"
        : scenario === "legacy-only" ? "LEGACY_HANDOFF_ONLY"
        : scenario === "non-semctx" ? "NON_SEMCTX_REPOSITORY"
        : scenario === "unready" ? "SEMCTX_REPOSITORY_UNREADY"
        : scenario === "wrong-address" ? "HANDOFF_HASH_MISMATCH"
        : scenario === "malformed-record" ? "HANDOFF_RECORD_INVALID"
        : "RESUMED";
      const text = JSON.stringify(result);
      assert.match(text, new RegExp(reason));
      console.log(text);
    }
  } finally { await client.close(); }
  if (lateOriginal !== undefined) {
    assert.deepEqual(readFileSync(lateTarget), readFileSync(lateInput));
    writeFileSync(lateTarget, lateOriginal);
  }
  assert.deepEqual(snapshots(), before);
} finally { rmSync(scratch, { recursive: true, force: true }); }
