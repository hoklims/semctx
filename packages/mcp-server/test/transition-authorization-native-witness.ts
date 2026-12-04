import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { CONTROL_ATTESTATION_INDEX_META_KEY, indexRepository, loadControlState, planControlMigration } from "@semantic-context/app-services";
import { ControlQueryEnvelopeV1Schema, computeAttestationSetHash, computeCanonicalProofAttestationDigest } from "@semantic-context/control-model";
import { initWorkspace, openReader, openStore } from "@semantic-context/repository-store";

const [binary, featureOff, proofMode] = process.argv.slice(2);
const seedOnly = binary === "--seed-step";
const product = featureOff === "--product";
const windowsProduct = featureOff === "--windows-product-transition";
const windowsStep = featureOff === "--windows-step";
const windowsDeletion = featureOff === "--windows-deletion" || (windowsProduct && proofMode === "--deletion");
const windowsAuthorization = featureOff === "--windows-transition" || windowsProduct || windowsStep || windowsDeletion;
const referenceOnly = binary === "--bun-transition-reference";
if (windowsAuthorization) assert((windowsProduct || !proofMode) && (referenceOnly || process.platform === "win32"));
assert(!referenceOnly || windowsAuthorization);
assert(binary && featureOff && (proofMode === undefined || proofMode === "--deletion" || proofMode === "--step"));
assert(!seedOnly || (proofMode === undefined && readdirSync(featureOff).length === 0));
assert.equal(Bun.version, "1.4.3");
const deletion = proofMode === "--deletion" || windowsDeletion;
const stepMode = seedOnly || proofMode === "--step" || windowsStep;
const alias = deletion ? "control_authorize_deletion" : stepMode ? "control_authorize_step" : "control_authorize_transition";
const binaryPath = resolve(binary);
const installedAlias = basename(binaryPath) === "semctx-mcp";
if (installedAlias) {
  const bin = dirname(binaryPath);
  assert.equal(basename(bin), ".bin");
  const member = join(dirname(bin), `semctx-native-preview-${process.platform}-${process.arch}`, "semctx-mcp");
  assert(lstatSync(binaryPath).isSymbolicLink());
  assert.equal(resolve(bin, readlinkSync(binaryPath)), member);
  assert(lstatSync(member).isFile());
}
assert(!product || installedAlias);
if (windowsProduct) {
  assert.equal(process.platform + "/" + process.arch, "win32/x64");
  assert.equal(basename(binaryPath), "semctx-mcp.exe");
  assert.equal(basename(dirname(binaryPath)), "semctx-native-preview-win32-x64");
  assert(lstatSync(binaryPath).isFile());
}
const binaryArgs = installedAlias || windowsProduct ? [] : ["--semctx-mcp-native-preview"];
const obligation = deletion ? "replacement_present" : "baseline_captured";
const transitionFields = deletion || stepMode ? {} : {
  fromState: "OBSERVED", toState: "MODELED", risk: "R0",
  proofObligations: [obligation], changesL4Invariant: false,
};
const source = resolve(import.meta.dir, "../src/index.ts");
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const git = Bun.which("git");
assert(git);
const path = dirname(git);
assert.equal(Bun.which("bun", { PATH: path }), null);
const scratch = realpathSync.native(seedOnly ? featureOff : mkdtempSync(join(tmpdir(), "semctx-control-authorization-mcp-")));
const gitConfig = join(scratch, "empty git config");
writeFileSync(gitConfig, "", { flag: "wx" });
const env = { PATH: path, NO_COLOR: "1", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: gitConfig,
  GIT_OPTIONAL_LOCKS: "0", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" };

function checkedGit(root: string, ...args: string[]) {
  const result = Bun.spawnSync([git!, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args],
    { cwd: root, env, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString().trim();
}

function checkedCli(root: string, ...args: string[]) {
  const result = Bun.spawnSync([process.execPath, cli, ...args], { cwd: root, env, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

function fixture(name: string, evidenceObligation: typeof obligation = obligation) {
  const root = join(scratch, name);
  mkdirSync(root);
  writeFileSync(join(root, "schema.sql"), "-- @semctx-table account\nCREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  checkedGit(root, "init", "-q");
  checkedGit(root, "config", "core.autocrlf", "false");
  checkedGit(root, "config", "maintenance.auto", "false");
  if (stepMode) {
    checkedGit(root, "add", "-f", ".gitignore", "schema.sql");
    checkedGit(root, "commit", "-qm", "Synthetic SQL");
    checkedCli(root, "setup", "--json");
    writeFileSync(join(root, ".semctx/semantic/evidence.sem"),
      "evidence evidence.synthetic.account\n  statement: Fixture verifies identity\n  status: tested\n");
    checkedCli(root, "change", "open", "synthetic", "--statement", "Account identity",
      "--requires", "evidence.synthetic.account", "--json");
    checkedGit(root, "add", "-f", ".semctx/semantic");
  } else {
    initWorkspace(root);
  }
  checkedGit(root, "add", "-f", ".gitignore", ".semctx/config.json", "schema.sql");
  checkedGit(root, "commit", "-qm", "Synthetic control inputs");
  const commit = "git:" + checkedGit(root, "rev-parse", "HEAD");
  const indexedAt = "2026-07-19T00:00:00.000Z";
  indexRepository(root, indexedAt);
  const target = stepMode ? {
    ...loadControlState(root).snapshot, id: "target:synthetic", capturedAt: "2026-07-23T12:00:00.000Z",
  } : undefined;
  const getPlan = () => target && planControlMigration(root, { changeId: "change.synthetic", target }).plan;
  const plan = getPlan();
  if (stepMode) {
    assert.equal(plan?.status, "READY");
    assert.equal(plan?.steps.length, 8);
  }
  const reader = openReader(root);
  const evidence = reader.loadEvidence().find(entry => entry.sourceKind === "code");
  reader.close();
  assert(evidence);
  const proof = {
    schemaVersion: 1, id: "attestation.synthetic-code", obligation: evidenceObligation,
    subject: "change.synthetic", epistemicStatus: "statically_observed",
    references: [{ kind: "static_analysis", uri: evidence.id, nonLlm: true }],
    commit, observedAt: "2026-07-23T00:00:00.000Z", expiresAt: "2026-07-24T00:00:00.000Z",
  } as const;
  const entry = { ...proof, attestationDigest: computeCanonicalProofAttestationDigest(proof) };
  const writer = openStore(root);
  writer.setMeta(CONTROL_ATTESTATION_INDEX_META_KEY, JSON.stringify({
    schemaVersion: 1, entries: [entry], attestationSetHash: computeAttestationSetHash([entry.attestationDigest]),
  }));
  writer.close();
  indexRepository(root, indexedAt);
  assert.deepEqual(getPlan(), plan);
  return { root, commit, attestationRef: proof.id, plan };
}

function snapshot(root: string): Array<[string, string]> {
  return readdirSync(root, { withFileTypes: true }).flatMap((entry): Array<[string, string]> => {
    const file = join(root, entry.name);
    return entry.isDirectory() ? snapshot(file) : [[file, createHash("sha256").update(readFileSync(file)).digest("hex")]];
  }).sort();
}

function rewriteFixtureBinding(root: string, variant: "legacy" | "mismatched") {
  const store = new Database(join(root, ".semctx/semctx.db"));
  try {
    const key = "control_index_snapshot_v1";
    const row = store.query<{ value: string }, [string]>("SELECT value FROM meta WHERE key = ?").get(key);
    assert(row);
    const value = JSON.parse(row.value);
    if (variant === "legacy") {
      value.schemaVersion = 1;
      delete value.attestationSetHash;
      delete value.observedHunkIndexHash;
    } else {
      value.attestationSetHash = "sha256:" + "a".repeat(64);
    }
    store.run("UPDATE meta SET value = ? WHERE key = ?", [JSON.stringify(value), key]);
  } finally { store.close(); }
}

if (seedOnly) {
  fixture("bound v2 index");
  process.exit(0);
}

try {
  const fresh = fixture("bound v2 index");
  if (windowsAuthorization) {
    for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
      const inspect = async (command: string, args: string[]) => {
        const client = new Client({ name: "semctx-control-authorization-proof", version: "1" },
          { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
        try {
          await client.connect(new StdioClientTransport({
            command, args, stderr: "pipe", env: { ...env, SEMCTX_ROOT: fresh.root },
          }));
          const tool = (await client.listTools()).tools.find(tool => tool.name === alias);
          assert(tool);
          const evaluatedAt = "2026-07-23T12:00:00.000Z";
          const request = fresh.plan ? {
            repositoryRoot: fresh.root, evaluatedAt, plan: fresh.plan, step: fresh.plan.steps[0],
            executionState: { schemaVersion: 1, planId: fresh.plan.id, planningCommit: fresh.plan.planningCommit,
              currentState: "OBSERVED", recordedAt: evaluatedAt, completedSteps: [] },
          } : {
            repositoryRoot: fresh.root, ...transitionFields, subject: "change.synthetic",
            planningCommit: fresh.commit, evaluatedAt,
          };
          const replies = [];
          for (const attestationRequests of [[{ schemaVersion: 1, attestationRef: fresh.attestationRef }], []]) {
            const reply = await client.callTool({ name: alias, arguments: { ...request, attestationRequests } },
              { timeout: 20_000 });
            assert.equal(reply.isError, undefined);
            const report = ControlQueryEnvelopeV1Schema.parse(reply.structuredContent);
            assert(report.payload && "decision" in report.payload);
            assert.equal(report.payload.decision, !windowsDeletion && attestationRequests.length ? "ALLOW" : "DENY");
            if (windowsDeletion) {
              assert.equal(report.kind, "authorize_deletion");
              assert.match(JSON.stringify(reply), /human_approval_missing/u);
              assert.deepEqual(report.payload.acceptedAttestations.map(entry => entry.id),
                attestationRequests.length ? [fresh.attestationRef] : []);
              assert.deepEqual(report.payload.proofEvaluations.filter(entry => entry.satisfied).map(entry => entry.obligation),
                attestationRequests.length ? ["replacement_present"] : []);
            }
            if (!attestationRequests.length) assert.match(JSON.stringify(reply), /proof_missing/u);
            replies.push(reply);
          }
          return { tool, replies };
        } finally { await client.close(); }
      };
      const before = snapshot(scratch);
      const expected = await inspect(process.execPath, [source]);
      assert.deepEqual(snapshot(scratch), before);
      if (!referenceOnly) {
        assert.deepEqual(await inspect(binaryPath, binaryArgs), expected);
        assert.deepEqual(snapshot(scratch), before);
      }
      console.log(JSON.stringify(expected));
    }
    process.exitCode = 0;
  } else {
  const legacy = fixture("legacy snapshot variant");
  const mismatched = fixture("different attestation set");
  const stale = fixture("older index");
  const unsupportedProof = deletion ? fixture("wrong proof profile", "baseline_captured") : undefined;
  rewriteFixtureBinding(legacy.root, "legacy");
  rewriteFixtureBinding(mismatched.root, "mismatched");
  checkedGit(stale.root, "commit", "--allow-empty", "-qm", "New HEAD");
  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    async function connect(command: string, args: string[], root: string) {
      const client = new Client({ name: "semctx-control-authorization-proof", version: "1" },
        { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
      await client.connect(new StdioClientTransport({
        command, args, stderr: "pipe", env: { ...env, SEMCTX_ROOT: root },
      }));
      return client;
    }
    for (const [fixtureInputs, variants] of [
      [fresh, [
        [{}, deletion ? "DENY" : "ALLOW"],
        [{ evaluatedAt: "2026-07-25T00:00:00.000Z" }, "proof_stale"],
        [{ subject: "change.another" }, "proof_subject_mismatch"],
        [{ attestationRequests: [] }, "proof_missing"],
        [{ planningCommit: "git:duplicate" }, "PLANNING_COMMIT_MISMATCH"],
        [{ repositoryRoot: 17 }, "INVALID_ARGUMENTS"],
        [{ repositoryRoot: "not-absolute" }, "INVALID_ARGUMENTS"],
        [{ repositoryRoot: mismatched.root }, "REPOSITORY_ROOT_MISMATCH"],
        [{ attestationRequests: 17 }, "INVALID_ARGUMENTS"],
        [{ evaluatedAt: "2026-07-23T12:00:60.000Z" }, "INVALID_ARGUMENTS"],
      ]],
      [legacy, [[{}, "INDEX_STALE"]]],
      [mismatched, [[{}, "ATTESTATION_UNBOUND"]]],
      [stale, [[{}, "INDEX_STALE"]]],
    ] as const) {
      const { root, commit, attestationRef, plan } = fixtureInputs;
      const before = snapshot(scratch);
      const bun = await connect(process.execPath, [source], root);
      const native = await connect(binaryPath, binaryArgs, root);
      try {
        if (fixtureInputs === fresh) {
          const reference = (await bun.listTools()).tools;
          const offered = (await native.listTools()).tools;
          const index = offered.findIndex(tool => tool.name === alias);
          assert(index >= 0);
          assert.deepEqual(offered[index], reference.find(tool => tool.name === alias));
          const authorizationNames = ["control_authorize_transition", "control_authorize_step", "control_authorize_deletion"];
          if (installedAlias) {
            const start = offered.findIndex(tool => tool.name === authorizationNames[0]);
            assert(start >= 0);
            assert.deepEqual(offered.slice(start, start + 3),
              authorizationNames.map(name => reference.find(tool => tool.name === name)));
            assert.equal(offered[start + 3]?.name, "semctx_control_plan");
            for (const name of authorizationNames) assert.equal(offered.filter(tool => tool.name === name).length, 1);
          } else if (stepMode) {
            assert.equal(offered[index - 1]?.name, "control_authorize_transition");
            const deletionEnabled = offered.some(tool => tool.name === "control_authorize_deletion");
            if (deletionEnabled) assert.equal(offered[index + 1]?.name, "control_authorize_deletion");
            assert.equal(offered[index + (deletionEnabled ? 2 : 1)]?.name, "semctx_control_plan");
          } else {
            assert.equal(offered[index + 1]?.name, "semctx_control_plan");
          }
          assert.equal(offered.filter(tool => tool.name === alias).length, 1);
          if (!installedAlias && !stepMode) assert.equal(offered.some(tool => tool.name === "control_authorize_step"), false);
          if (!installedAlias && !deletion && !stepMode) assert.equal(offered.some(tool => tool.name === "control_authorize_deletion"), false);
          if (!product) {
            const disabled = await connect(resolve(featureOff), ["--semctx-mcp-native-preview"], root);
            try {
              const absentNames = installedAlias ? authorizationNames : [alias];
              const disabledNames = (await disabled.listTools()).tools.map(tool => tool.name);
              for (const name of absentNames) {
                assert.equal(disabledNames.includes(name), false);
                await assert.rejects(disabled.callTool({ name, arguments: {} }), new RegExp(`Tool ${name} not found`, "u"));
              }
            } finally { await disabled.close(); }
          }
        }
        const evaluatedAt = "2026-07-23T12:00:00.000Z";
        const executionState = plan && {
          schemaVersion: 1, planId: plan.id, planningCommit: plan.planningCommit,
          currentState: "OBSERVED", recordedAt: evaluatedAt, completedSteps: [],
        };
        const firstStep = plan?.steps[0];
        const request = {
          repositoryRoot: root, ...transitionFields,
          evaluatedAt, ...(plan ? { plan, step: firstStep, executionState } : { subject: "change.synthetic", planningCommit: commit }),
          attestationRequests: [{ schemaVersion: 1, attestationRef }],
        };
        if (fixtureInputs === fresh) {
          const unsupportedRoot = unsupportedProof?.root ?? root;
          const unsupportedClient: Client = unsupportedProof ? await connect(
            binaryPath, binaryArgs, unsupportedRoot,
          ) : native;
          try {
            const unsupported = await unsupportedClient.callTool({ name: alias, arguments: unsupportedProof ? {
              ...request, repositoryRoot: unsupportedRoot, planningCommit: unsupportedProof.commit,
              attestationRequests: [{ schemaVersion: 1, attestationRef: unsupportedProof.attestationRef }],
            } : firstStep ? { ...request, step: plan?.steps[1] } : { ...request, risk: "R1" } });
            assert.equal(unsupported.isError, true);
            assert.match(JSON.stringify(unsupported), /UNSUPPORTED/u);
            assert.deepEqual(snapshot(scratch), before);
          } finally {
            if (unsupportedClient !== native) await unsupportedClient.close();
          }
        }
        if (stepMode && fixtureInputs !== fresh) {
          const unsupported = await native.callTool({ name: alias, arguments: request });
          assert.equal(unsupported.isError, true);
          assert.match(JSON.stringify(unsupported), /UNSUPPORTED/u);
          assert.deepEqual(snapshot(scratch), before);
          continue;
        }
        const profileCases = firstStep && plan && executionState ? [
          [{ executionState: { ...executionState, planningCommit: "git:duplicate" } }, "PLANNING_COMMIT_MISMATCH"],
          [{ executionState: { ...executionState, planId: "unrelated" } }, "execution_plan_mismatch"],
          [{ executionState: { ...executionState, recordedAt: "2026-07-23T12:00:00.001Z" } }, "execution_state_stale"],
          [{ executionState: { ...executionState, currentState: "MODELED" } }, "execution_state_invalid"],
          [{ step: { ...firstStep, title: "Different valid title" } }, "step_invalid"],
          [{ step: { ...firstStep, risk: "R3" } }, "INVALID_ARGUMENTS"],
          [{ plan: { ...plan, steps: [firstStep] } }, "INVALID_ARGUMENTS"],
        ] as const : [];
        for (const [override, marker] of [...variants, ...profileCases]) {
          if (stepMode && "planningCommit" in override) continue;
          if (stepMode && "subject" in override) continue;
          const call = { ...request, ...override };
          const expected = await bun.callTool({ name: alias, arguments: call });
          assert.match(JSON.stringify(expected), new RegExp(marker, "u"));
          if (deletion && fixtureInputs === fresh && Object.keys(override).length === 0) {
            assert.match(JSON.stringify(expected), /human_approval_missing/u);
            const report = ControlQueryEnvelopeV1Schema.parse(expected.structuredContent);
            assert.equal(report.kind, "authorize_deletion");
            const payload = report.payload;
            assert(payload);
            assert.deepEqual(payload.acceptedAttestations.map(entry => entry.id), [attestationRef]);
            assert.deepEqual(payload.proofEvaluations.filter(entry => entry.satisfied).map(entry => entry.obligation), [obligation]);
          }
          assert.deepEqual(snapshot(scratch), before);
          assert.deepEqual(await native.callTool({ name: alias, arguments: call }), expected);
          assert.deepEqual(snapshot(scratch), before);
        }
      } finally { await bun.close(); await native.close(); }
    }
    console.log(`${alias} MCP proof matched ${mode === "legacy" ? "legacy" : "modern"}`);
  }
  }
} finally { rmSync(scratch, { recursive: true, force: true }); }
