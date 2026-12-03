import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { Database } from "bun:sqlite";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { CONTROL_ATTESTATION_INDEX_META_KEY, indexRepository } from "@semantic-context/app-services";
import { computeAttestationSetHash, computeCanonicalProofAttestationDigest } from "@semantic-context/control-model";
import { initWorkspace, openReader, openStore } from "@semantic-context/repository-store";

const [binary, featureOff] = process.argv.slice(2);
assert(binary && featureOff);
assert.equal(Bun.version, "1.4.3");
const alias = "control_authorize_transition";
const source = resolve(import.meta.dir, "../src/index.ts");
const git = Bun.which("git");
assert(git);
const path = dirname(git);
assert.equal(Bun.which("bun", { PATH: path }), null);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-transition-mcp-")));
const gitConfig = join(scratch, "empty git config");
writeFileSync(gitConfig, "");
const env = { PATH: path, NO_COLOR: "1", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: gitConfig,
  GIT_OPTIONAL_LOCKS: "0", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" };

function checkedGit(root: string, ...args: string[]) {
  const result = Bun.spawnSync([git!, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args],
    { cwd: root, env, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString().trim();
}

function fixture(name: string) {
  const root = join(scratch, name);
  mkdirSync(root);
  writeFileSync(join(root, "schema.sql"), "-- @semctx-table account\nCREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  checkedGit(root, "init", "-q");
  checkedGit(root, "config", "core.autocrlf", "false");
  checkedGit(root, "config", "maintenance.auto", "false");
  initWorkspace(root);
  checkedGit(root, "add", "-f", ".gitignore", ".semctx/config.json", "schema.sql");
  checkedGit(root, "commit", "-qm", "Synthetic SQL");
  const commit = "git:" + checkedGit(root, "rev-parse", "HEAD");
  const indexedAt = "2026-07-19T00:00:00.000Z";
  indexRepository(root, indexedAt);
  const reader = openReader(root);
  const evidence = reader.loadEvidence().find(entry => entry.sourceKind === "code");
  reader.close();
  assert(evidence);
  const proof = {
    schemaVersion: 1, id: "attestation.synthetic-baseline", obligation: "baseline_captured",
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
  return { root, commit, attestationRef: proof.id };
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

try {
  const fresh = fixture("bound v2 index");
  const legacy = fixture("legacy snapshot variant");
  const mismatched = fixture("different attestation set");
  const stale = fixture("older index");
  rewriteFixtureBinding(legacy.root, "legacy");
  rewriteFixtureBinding(mismatched.root, "mismatched");
  checkedGit(stale.root, "commit", "--allow-empty", "-qm", "New HEAD");
  for (const mode of ["legacy", { pin: "2026-07-28" }] as const) {
    async function connect(command: string, args: string[], root: string) {
      const client = new Client({ name: "semctx-transition-proof", version: "1" },
        { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
      await client.connect(new StdioClientTransport({
        command, args, stderr: "pipe", env: { ...env, SEMCTX_ROOT: root },
      }));
      return client;
    }
    for (const [fixtureInputs, variants] of [
      [fresh, [
        [{}, "ALLOW"],
        [{ evaluatedAt: "2026-07-25T00:00:00.000Z" }, "DENY"],
        [{ subject: "change.another" }, "DENY"],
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
      const { root, commit, attestationRef } = fixtureInputs;
      const before = snapshot(scratch);
      const bun = await connect(process.execPath, [source], root);
      const native = await connect(resolve(binary), ["--semctx-mcp-native-preview"], root);
      try {
        if (fixtureInputs === fresh) {
          const reference = (await bun.listTools()).tools;
          const offered = (await native.listTools()).tools;
          const index = offered.findIndex(tool => tool.name === alias);
          assert(index >= 0);
          assert.deepEqual(offered[index], reference.find(tool => tool.name === alias));
          assert.equal(offered[index + 1]?.name, "semctx_control_plan");
          assert.equal(offered.filter(tool => tool.name === alias).length, 1);
          assert.equal(offered.some(tool => /control_authorize_(step|deletion)/.test(tool.name)), false);
          const disabled = await connect(resolve(featureOff), ["--semctx-mcp-native-preview"], root);
          try {
            assert.equal((await disabled.listTools()).tools.some(tool => tool.name === alias), false);
            await assert.rejects(disabled.callTool({ name: alias, arguments: {} }), /Tool control_authorize_transition not found/u);
          } finally { await disabled.close(); }
        }
        if (fixtureInputs === fresh) {
          const unsupported = await native.callTool({ name: alias, arguments: {
            repositoryRoot: root, fromState: "OBSERVED", toState: "MODELED", risk: "R1",
            subject: "change.synthetic", planningCommit: commit, evaluatedAt: "2026-07-23T12:00:00.000Z",
            proofObligations: ["baseline_captured"], changesL4Invariant: false,
            attestationRequests: [{ schemaVersion: 1, attestationRef }],
          } });
          assert.equal(unsupported.isError, true);
          assert.match(JSON.stringify(unsupported), /UNSUPPORTED/u);
          assert.deepEqual(snapshot(scratch), before);
        }
        for (const [override, marker] of variants) {
          const request = {
            repositoryRoot: root, fromState: "OBSERVED", toState: "MODELED", risk: "R0",
            subject: "change.synthetic", planningCommit: commit, evaluatedAt: "2026-07-23T12:00:00.000Z",
            proofObligations: ["baseline_captured"], changesL4Invariant: false,
            attestationRequests: [{ schemaVersion: 1, attestationRef }], ...override,
          };
          const expected = await bun.callTool({ name: alias, arguments: request });
          assert.match(JSON.stringify(expected), new RegExp(marker, "u"));
          assert.deepEqual(snapshot(scratch), before);
          assert.deepEqual(await native.callTool({ name: alias, arguments: request }), expected);
          assert.deepEqual(snapshot(scratch), before);
        }
      } finally { await bun.close(); await native.close(); }
    }
    console.log("Private transition authorization MCP proof matched " + (mode === "legacy" ? "legacy" : "modern"));
  }
} finally { rmSync(scratch, { recursive: true, force: true }); }
