import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { closeSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, relative, resolve } from "node:path";

const [, , launcher, bunFixture, flavor] = process.argv;
assert.ok(launcher && bunFixture && (flavor === "packaged" || flavor === "source" || flavor === "native-only"));
const cli = resolve("apps/cli/src/index.ts");
const temp = realpathSync(mkdtempSync(join(tmpdir(), "semctx-index-read-")));
const root = join(temp, "sql repository");
const workspace = join(root, ".semctx");
const executableSuffix = process.platform === "win32" ? ".exe" : "";
const commands = join(temp, "commands");
const gitConfig = join(temp, "gitconfig");
const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1" };
const native = join(commands, `semctx${executableSuffix}`);
const bundledEntrypoint = join(commands, "semctx.js");

function run(args: string[], environment: NodeJS.ProcessEnv = env) {
  const result = Bun.spawnSync(args, { cwd: root, env: environment, stdin: "ignore", stdout: "pipe", stderr: "pipe" });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function git(...args: string[]) {
  const output = run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args]);
  assert.equal(output.code, 0, output.stderr);
}

function commandWords(command: string) {
  return command === "verify" || command === "impact" ? [command, "diff"] : [command];
}

function argsFor(command: string, ...args: string[]) {
  return command === "inspect"
    ? [command, ...args, "--json", "--root", root]
    : [...commandWords(command), "--json", "--root", root, ...args];
}

function reference(command: string, ...args: string[]) {
  return run([process.execPath, cli, ...argsFor(command, ...args)]);
}

function nativeOnly(command: string, ...args: string[]) {
  const nativeArgs = command === "inspect"
    ? [command, ...args, "--root", root, "--json"]
    : [...commandWords(command), "--root", root, "--json", ...args];
  return run([native, ...nativeArgs], nativeEnvironment());
}

function nativeEnvironment() {
  return {
    ...env,
    PATH: [commands, process.env.PATH ?? ""].join(delimiter),
    ...(flavor === "packaged" ? { SEMCTX_EXPECT_ENTRYPOINT: bundledEntrypoint } : {}),
    SEMCTX_LAUNCHER_TEST: "bun fallback must be detected",
  };
}

function workspaceBytes(excluded: readonly string[] = []) {
  return Object.fromEntries(readdirSync(workspace, { withFileTypes: true })
    .filter((entry) => entry.isFile() && !excluded.includes(entry.name))
    .map((entry) => [entry.name, readFileSync(join(workspace, entry.name))]));
}

function compareNativeRead(command: string, exit: number, ...args: string[]) {
  const expected = reference(command, ...args);
  assert.equal(expected.code, exit, expected.stderr);
  const before = workspaceBytes();
  assert.deepEqual(nativeOnly(command, ...args), expected);
  assert.deepEqual(workspaceBytes(), before);
}

function compareNativeText(command: string, exit: number, ...args: string[]) {
  const flags = [...commandWords(command), ...args, "--root", root];
  const expected = run([process.execPath, cli, ...flags]);
  assert.equal(expected.code, exit, expected.stderr);
  const before = workspaceBytes();
  const actual = run([native, ...flags], nativeEnvironment());
  assert.deepEqual(actual, expected);
  assert.deepEqual(workspaceBytes(), before);
}

function compareImpactOutput() {
  const relativeFile = join(".semctx", "impact report.json");
  const file = join(root, relativeFile);
  const external = join(temp, "report destination");
  mkdirSync(external);
  const outsideFile = join(external, "impact.json");
  const unrelated = join(external, "unrelated.txt");
  writeFileSync(unrelated, "unrelated bytes");
  for (const [argument, destination] of [[relativeFile, file], [relative(root, outsideFile), outsideFile]] as const) {
    const expected = reference("impact");
    const referenceResult = reference("impact", "--output", argument);
    assert.deepEqual(referenceResult, expected);
    assert.equal(readFileSync(destination, "utf8"), expected.stdout);
    const expectedMode = lstatSync(destination).mode;
    const before = workspaceBytes(["impact report.json"]);
    const directoryBefore = readdirSync(external).sort();
    writeFileSync(destination, "prior durable report");
    const old = process.platform === "win32" ? undefined : openSync(destination, "r");
    try {
      assert.deepEqual(nativeOnly("impact", "--output", argument), expected);
      if (old !== undefined) assert.equal(readFileSync(old, "utf8"), "prior durable report");
    } finally {
      if (old !== undefined) closeSync(old);
    }
    assert.equal(readFileSync(destination, "utf8"), expected.stdout);
    assert.equal(lstatSync(destination).mode, expectedMode);
    assert.deepEqual(workspaceBytes(["impact report.json"]), before);
    assert.deepEqual(readdirSync(external).sort(), directoryBefore);
    assert.equal(readFileSync(unrelated, "utf8"), "unrelated bytes");
  }
  rmSync(file);
  const textFlags = ["impact", "diff", "--root", root, "--output", relativeFile, "--format", "text"];
  const expectedText = run([process.execPath, cli, ...textFlags]);
  rmSync(file);
  assert.deepEqual(run([native, ...textFlags], nativeEnvironment()), expectedText);
  assert.equal(readFileSync(file, "utf8"), reference("impact").stdout);
  rmSync(file);
  assert.deepEqual(nativeOnly("impact", "--output"), reference("impact", "--output"));
  assert.equal(existsSync(file), false);

  const directory = join(external, "directory output");
  mkdirSync(directory);
  const existing = join(directory, "existing.txt");
  writeFileSync(existing, "kept bytes");
  const directoryBefore = readdirSync(external).sort();
  const referenceFailure = reference("impact", "--output", directory);
  assert.equal(referenceFailure.code, 1, referenceFailure.stderr);
  const nativeFailure = nativeOnly("impact", "--output", directory);
  assert.equal(nativeFailure.code, referenceFailure.code);
  assert.equal(nativeFailure.stdout, referenceFailure.stdout);
  assert.match(nativeFailure.stderr, /\[IO_ERROR\] failed to write impact report/);
  assert.deepEqual(readdirSync(external).sort(), directoryBefore);
  assert.equal(readFileSync(existing, "utf8"), "kept bytes");
  assert.equal(readFileSync(unrelated, "utf8"), "unrelated bytes");

  if (process.platform !== "win32") {
    const linked = join(workspace, "redirect");
    symlinkSync(external, linked, "dir");
    for (const destination of [join(linked, "absent.json"), join(external, "linked.json"), join(workspace, "dangling.json")]) {
      if (!destination.startsWith(linked + "/")) {
        symlinkSync(join(external, "absent.json"), destination);
      }
      const expected = reference("impact", "--output", destination);
      assert.equal(expected.code, 1, expected.stderr);
      assert.match(expected.stderr, /refusing to write through an existing symlink/);
      assert.deepEqual(nativeOnly("impact", "--output", destination), expected);
      assert.equal(existsSync(join(external, "absent.json")), false);
      if (!destination.startsWith(linked + "/")) {
        assert.equal(lstatSync(destination).isSymbolicLink(), true);
      }
    }
    const externalAlias = join(temp, "external user link");
    symlinkSync(external, externalAlias, "dir");
    const throughExternal = join(externalAlias, "external.json");
    const expectedOutside = reference("impact", "--output", throughExternal);
    assert.equal(expectedOutside.code, 0, expectedOutside.stderr);
    rmSync(join(external, "external.json"));
    assert.deepEqual(nativeOnly("impact", "--output", throughExternal), expectedOutside);
    assert.equal(readFileSync(join(external, "external.json"), "utf8"), expectedOutside.stdout);
  }
}

function compareNativeRecordedVerify(removePrior: boolean) {
  const baseline = join(workspace, "verification-state.json");
  const previous = JSON.parse(readFileSync(baseline, "utf8"));
  if (removePrior) rmSync(baseline);
  const expected = reference("verify");
  assert.equal(expected.code, 0, expected.stderr);
  const before = workspaceBytes();
  assert.deepEqual(nativeOnly("verify", "--record"), expected);
  const next = JSON.parse(readFileSync(baseline, "utf8"));
  assert.match(next.recordedAt, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
  assert.deepEqual({ ...next, recordedAt: previous.recordedAt }, previous);
  const after = workspaceBytes();
  Reflect.deleteProperty(before, "verification-state.json");
  Reflect.deleteProperty(after, "verification-state.json");
  assert.deepEqual(after, before);
}

function assertNativeRefusal(command: string, ...args: string[]) {
  const output = nativeOnly(command, ...args);
  if (flavor === "native-only") {
    assert.equal(output.code, 2, output.stderr);
    assert.equal(output.stdout, "");
    assert.match(output.stderr, /outside native preview scope/);
  } else {
    assert.equal(output.code, 37, output.stderr);
    assert.equal(output.stderr, "bun fallback must be detected\n");
  }
}

function compareMarkdownVerification() {
  const repository = join(temp, "markdown repository");
  const metadata = join(repository, ".semctx");
  mkdirSync(metadata, { recursive: true });
  const policy = JSON.parse(readFileSync("packages/core/src/config-defaults-v1.json", "utf8"));
  policy.blockingRules = policy.blockingRules.map((rule: { when: string }) =>
    rule.when === "contradiction_unresolved" ? { ...rule, severity: "block", tier: "strict" } : rule);
  writeFileSync(join(metadata, "config.json"), JSON.stringify(policy));
  writeFileSync(join(repository, ".gitignore"), ".semctx/\n");
  writeFileSync(join(repository, "target.md"), "# Active rule\n");
  const source = join(repository, "source.md");
  const original = "---\ntype: adr\nstatus: deprecated\ncontradicts: [target.md]\n---\n# Rule\n";
  writeFileSync(source, original);
  git("-C", repository, "init", "-q");
  git("-C", repository, "config", "core.autocrlf", "false");
  git("-C", repository, "add", ".gitignore", "source.md", "target.md");
  git("-C", repository, "commit", "-qm", "authored documentation");

  const database = join(metadata, "semctx.db");
  const bytes = () => Object.fromEntries(readdirSync(metadata, { withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => [entry.name, readFileSync(join(metadata, entry.name))]));
  const bunIndex = () => {
    const indexed = run([process.execPath, cli, "index", "--root", repository, "--json"]);
    assert.equal(indexed.code, 0, indexed.stderr);
  };
  bunIndex();
  const impactArgs = ["impact", "diff", "--root", repository];
  const cleanBytes = bytes();
  for (const flags of [["--json"], [], ["--staged", "--json"], ["--base", "HEAD", "--json"]]) {
    const expected = run([process.execPath, cli, ...impactArgs, ...flags]);
    assert.equal(expected.code, 0, expected.stderr);
    assert.deepEqual(run([native, ...impactArgs, ...flags], nativeEnvironment()), expected);
    assert.deepEqual(bytes(), cleanBytes);
  }
  if (flavor === "native-only") {
    const output = join(temp, "markdown-impact.json");
    const expected = run([process.execPath, cli, ...impactArgs, "--json", "--output", output]);
    assert.equal(expected.code, 0, expected.stderr);
    const artifact = readFileSync(output);
    rmSync(output);
    assert.deepEqual(run([native, ...impactArgs, "--json", "--output", output], nativeEnvironment()), expected);
    assert.deepEqual(readFileSync(output), artifact);
    assert.deepEqual(bytes(), cleanBytes);
    writeFileSync(source, original.replace("---\n", "---  \n"));
    const refused = run([native, ...impactArgs, "--json", "--output", output], nativeEnvironment());
    assert.equal(refused.code, 2, refused.stderr);
    assert.equal(refused.stdout, "");
    assert.deepEqual(readFileSync(output), artifact);
    assert.deepEqual(bytes(), cleanBytes);
    writeFileSync(source, original);
  }

  const args = ["verify", "diff", "--root", repository, "--json"];
  const verify = (...flags: string[]) => run([native, ...args, ...flags], nativeEnvironment());
  const assertRefused = (result: ReturnType<typeof run>, flags: string[] = []) => {
    if (flavor === "native-only") {
      assert.equal(result.code, 1, result.stderr);
      assert.equal(result.stdout, "");
      assert.match(result.stderr, /\[INVALID_TASK_INPUT\]/);
    } else {
      assert.deepEqual(result, {
        code: 37, stdout: [...args, ...flags].join("\n") + "\n", stderr: "bun fallback must be detected\n",
      });
    }
  };
  const compare = (exit: number) => {
    const expected = run([process.execPath, cli, ...args]);
    assert.equal(expected.code, exit, expected.stderr);
    const before = bytes();
    assert.deepEqual(verify(), expected);
    assert.deepEqual(bytes(), before);
    return JSON.parse(expected.stdout);
  };
  const refuse = (...flags: string[]) => {
    const before = bytes();
    assertRefused(verify(...flags), flags);
    assert.deepEqual(bytes(), before);
  };

  writeFileSync(source, original.replace("---\n", "---  \n"));
  bunIndex();
  assert.equal(compare(3).findings[0].rule, "contradiction_unresolved");
  for (const flags of [["--json"], []]) {
    const inspection = ["inspect", "document", "Rule", "--root", repository, ...flags];
    const expected = run([process.execPath, cli, ...inspection]);
    assert.equal(expected.code, 0, expected.stderr);
    if (flags.length > 0) {
      const report = JSON.parse(expected.stdout);
      assert.deepEqual(report.contradictions.map((claim: { verificationStatus: string }) =>
        claim.verificationStatus), ["contradicted", "deprecated"]);
      assert.ok(report.relations.some((relation: { kind: string }) => relation.kind === "contradicts"));
    }
    const before = bytes();
    assert.deepEqual(run([native, ...inspection], nativeEnvironment()), expected);
    assert.deepEqual(bytes(), before);
  }
  refuse("--record");

  writeFileSync(source, original.replace("[target.md]", "[target.md#balance, target.md#audit]"));
  bunIndex();
  assert.deepEqual(compare(0).unknowns, [
    "Authored references name targets this repository does not contain: doc:source.md -(contradicts)-> doc:target.md#balance; doc:source.md -(contradicts)-> doc:target.md#audit.",
  ]);
  const live = readFileSync(database);
  const writable = new Database(database);
  const key = "plane_a_unresolved_reference_index_v1";
  const prior = writable.query<{ value: string }, [string]>("SELECT value FROM meta WHERE key = ?").get(key);
  assert.ok(prior);
  writable.run("UPDATE meta SET value = ? WHERE key = ?", [JSON.stringify({
    ...JSON.parse(prior.value),
    indexHash: `sha256:${Bun.CryptoHasher.hash("sha256", "[]", "hex")}`,
    references: [],
  }), key]);
  writable.close();
  if (flavor === "native-only") {
    const beforeCorrupted = bytes();
    const corrupted = verify();
    assert.equal(corrupted.code, 3, corrupted.stderr);
    assert.equal(corrupted.stderr, "");
    const corruptedReport = JSON.parse(corrupted.stdout);
    assert.equal(corruptedReport.verdict, "BLOCK");
    assert.ok(corruptedReport.findings.some((finding: { rule: string; message: string }) =>
      finding.rule === "index_binding_stale" && finding.message.includes("UNRESOLVED_REFERENCE_HASH_MISMATCH")));
    assert.deepEqual(bytes(), beforeCorrupted);
  } else {
    refuse();
  }
  writeFileSync(database, live);
  writeFileSync(join(repository, "target.md"), "# Changed target\n");
  refuse();
  const baseline = join(metadata, "verification-state.json");
  assert.equal(existsSync(baseline), false);

  if (process.platform !== "win32") {
    const config = join(metadata, "config.json");
    const strict = join(temp, "strict-markdown.json");
    writeFileSync(strict, readFileSync(config));
    policy.blockingRules = policy.blockingRules.map((rule: { when: string }) =>
      rule.when === "contradiction_unresolved" ? { ...rule, severity: "warn" } : rule);
    writeFileSync(config, JSON.stringify(policy));
    writeFileSync(source, original.replace("---\n", "---  \n"));
    writeFileSync(join(repository, "target.md"), "# Active rule\n");
    bunIndex();
    assert.equal(compare(0).verdict, "WARN");

    const shim = join(temp, "markdown-git");
    const counter = join(temp, "markdown-git-count");
    mkdirSync(shim);
    writeFileSync(join(shim, "git"), `#!/bin/sh
set -eu
for arg in "$@"; do
  if [ "$arg" = refs/replace/ ]; then
    count=0
    if [ -f "$SEMCTX_COUNTER" ]; then read -r count < "$SEMCTX_COUNTER"; fi
    count=$((count + 1))
    printf '%s\\n' "$count" > "$SEMCTX_COUNTER"
    if [ "$count" = "$SEMCTX_MUTATE_AT" ]; then
      cp "$SEMCTX_STRICT" "$SEMCTX_CONFIGURATION"
    fi
  fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
`, { mode: 0o755 });
    const realGit = Bun.which("git");
    assert.ok(realGit);
    const child = nativeEnvironment();
    const instrumented = {
      ...child,
      PATH: [shim, child.PATH].join(delimiter),
      SEMCTX_COUNTER: counter,
      SEMCTX_STRICT: strict,
      SEMCTX_CONFIGURATION: config,
      SEMCTX_FIXTURE_GIT: realGit,
      SEMCTX_MUTATE_AT: "",
    };
    assert.deepEqual(run([native, ...args], instrumented), verify());
    const finalProbe = readFileSync(counter, "utf8").trim();
    assert.ok(Number(finalProbe) > 0);
    rmSync(counter);
    const indexBytes = readFileSync(database);
    const changed = run([native, ...args], { ...instrumented, SEMCTX_MUTATE_AT: finalProbe });
    assertRefused(changed);
    assert.deepEqual(readFileSync(config), readFileSync(strict));
    assert.deepEqual(readFileSync(database), indexBytes);
    assert.equal(existsSync(baseline), false);
    assert.equal(JSON.parse(run([process.execPath, cli, ...args]).stdout).verdict, "BLOCK");
  }
}

try {
  mkdirSync(root);
  mkdirSync(commands);
  copyFileSync(launcher, native);
  copyFileSync(bunFixture, join(commands, `bun${executableSuffix}`));
  writeFileSync(bundledEntrypoint, "");
  writeFileSync(gitConfig, "");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "001.sql"), "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n");
  writeFileSync(join(root, "002.sql"), "CREATE TABLE invoice (id integer);\n");
  writeFileSync(join(root, "caller-directory"), "");
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  git("add", ".");
  git("commit", "-qm", "fixture");
  const setup = reference("init");
  assert.equal(setup.code, 0, setup.stderr);
  git("add", "-f", ".gitignore", ".semctx/config.json");
  git("commit", "-qm", "initialize");
  const indexed = reference("index", "--record");
  assert.equal(indexed.code, 0, indexed.stderr);
  compareNativeRead("status", 0);
  compareNativeText("status", 0);
  compareNativeRead("index-health", 2);
  compareNativeText("index-health", 2);
  compareNativeRead("index-health", 2, "--summary");
  compareNativeRead("index-health", 2, "--section", "candidates", "--limit", "1");
  compareNativeRead("verify", 0);
  compareNativeRecordedVerify(false);
  compareNativeRead("impact", 0);
  compareNativeText("impact", 0);
  compareNativeText("impact", 0, "--format", "text", "--json");
  const head = run(["git", "rev-parse", "--verify", "HEAD"]).stdout.trim();
  assert.match(head, /^[a-f0-9]{40,64}$/);
  for (const flags of [
    ["--staged"],
    ["--staged", "--head", "HEAD"],
    ["--head", head],
    ["--base", "HEAD"],
    ["--base", head, "--head", "HEAD"],
  ]) {
    compareNativeRead("impact", 0, ...flags);
    compareNativeText("impact", 0, ...flags);
  }
  assertNativeRefusal("impact", "--base", "HEAD~1");
  assertNativeRefusal("impact", "--staged", "--base", "HEAD");
  const stagedReport = join(temp, "staged impact report.json");
  assertNativeRefusal("impact", "--staged", "--output", stagedReport);
  assert.equal(existsSync(stagedReport), false);
  if (flavor === "native-only") {
    compareImpactOutput();
  } else {
    const file = join(temp, "fallback output.json");
    assertNativeRefusal("impact", "--output", file);
    assert.equal(existsSync(file), false);
  }
  const baseline = join(workspace, "verification-state.json");
  const savedBaseline = readFileSync(baseline);
  rmSync(baseline);
  compareNativeRead("impact", 0);
  writeFileSync(baseline, savedBaseline);
  const impactMigration = join(root, "001.sql");
  const secondImpactMigration = join(root, "002.sql");
  const originalMigration = readFileSync(impactMigration, "utf8");
  const originalSecondMigration = readFileSync(secondImpactMigration, "utf8");
  writeFileSync(impactMigration, originalMigration.replace("id integer", "id bigint"));
  compareNativeRead("impact", 0);
  compareNativeText("impact", 0);
  const localReport = JSON.parse(reference("impact").stdout);
  assert.equal(localReport.analysis.binding.rangeSide, "old");
  assert.equal(localReport.analysis.binding.freshness.verdict, "UNSEALED");
  assert.equal(localReport.exposedClaims[0].exposure, "possible");
  writeFileSync(secondImpactMigration, originalSecondMigration + "ALTER TABLE invoice ADD COLUMN total integer;\n");
  compareNativeRead("impact", 0, "--head", "HEAD");
  compareNativeText("impact", 0);
  const dirtyImpactOutput = join(temp, "dirty impact.json");
  assertNativeRefusal("impact", "--output", dirtyImpactOutput);
  assert.equal(existsSync(dirtyImpactOutput), false);
  rmSync(baseline);
  assertNativeRefusal("impact");
  writeFileSync(baseline, savedBaseline);
  writeFileSync(impactMigration, originalMigration);
  writeFileSync(secondImpactMigration, originalSecondMigration);
  compareNativeRead("inspect", 0, "any", "");
  compareNativeRead("inspect", 0, "invariant", "ACCOUNT");
  compareNativeRead("inspect", 0, "symbol", "account");
  compareNativeText("inspect", 0, "any", "");
  compareNativeText("inspect", 0, "symbol", "missing");
  git("commit", "--allow-empty", "-qm", "head changed");
  compareNativeRead("status", 3);
  compareNativeText("status", 3);
  compareNativeRead("index-health", 3);
  compareNativeText("index-health", 3);

  const database = join(workspace, "semctx.db");
  const sidecars = ["semctx.db-wal", "semctx.db-shm"];
  const configureWal = new Database(database);
  try {
    configureWal.exec("PRAGMA journal_mode = WAL;");
  } finally {
    configureWal.close();
  }
  const durableBefore = workspaceBytes(sidecars);
  const writable = new Database(database);
  try {
    writable.exec("BEGIN IMMEDIATE; UPDATE meta SET value = 'temporary' WHERE key = 'indexed_at';");
    const activeState = () => ({
      transactionOpen: writable.inTransaction,
      database: writable.serialize(),
      sqliteEntries: ["semctx.db", ...sidecars].map((name) => {
        const entry = lstatSync(join(workspace, name), { bigint: true });
        assert.ok(entry.isFile());
        return { name, dev: entry.dev, ino: entry.ino, mode: entry.mode, size: entry.size, mtimeMs: entry.mtimeMs };
      }),
      otherFiles: workspaceBytes(["semctx.db", ...sidecars]),
    });
    const before = activeState();
    assert.ok(before.transactionOpen);
    for (const command of ["status", "index-health", "verify", "impact"]) {
      if (flavor === "native-only" && (command === "status" || command === "index-health" || command === "verify")) {
        const output = nativeOnly(command);
        assert.equal(output.code, 1, output.stderr);
        assert.equal(output.stdout, "");
        assert.match(output.stderr, /\[STORE_ERROR\] ActiveSidecars/);
      } else {
        assertNativeRefusal(command);
      }
    }
    assert.deepEqual(activeState(), before);
    writable.exec("ROLLBACK");
  } finally {
    writable.close();
  }
  assert.deepEqual(workspaceBytes(sidecars), durableBefore);

  const editedDatabase = join(workspace, "semctx.db");
  const editedMigration = join(root, "001.sql");
  writeFileSync(editedMigration, "CREATE TABLE account_new (id integer);\n");
  const indexedDirty = reference("index", "--record");
  assert.equal(indexedDirty.code, 0, indexedDirty.stderr);
  assert.equal(JSON.parse(reference("status").stdout).verdict, "DIRTY_KNOWN");
  compareNativeRead("verify", 0);
  compareNativeRecordedVerify(true);
  compareNativeRead("status", 0);
  compareNativeText("status", 0);
  compareNativeRead("index-health", 2);
  compareNativeText("index-health", 2);
  compareNativeRead("index-health", 2, "--summary");
  const hunkKey = "control_observed_hunks_v1";
  const dirtyDatabase = new Database(editedDatabase);
  const hunks = dirtyDatabase.query<{ value: string }, [string]>("SELECT value FROM meta WHERE key = ?").get(hunkKey);
  assert.ok(hunks);
  const changedHunks = { ...JSON.parse(hunks.value), hunks: [] };
  dirtyDatabase.run("UPDATE meta SET value = ? WHERE key = ?", [JSON.stringify(changedHunks), hunkKey]);
  dirtyDatabase.close();
  if (flavor === "native-only") {
    const output = nativeOnly("status");
    assert.equal(output.code, 3, output.stderr);
    assert.equal(output.stderr, "");
    const report = JSON.parse(output.stdout);
    assert.equal(report.verdict, "UNSEALED");
    assert.equal(report.canRunHighRiskControl, false);
    assert.deepEqual(report.reasons, ["INDEX_SNAPSHOT_INVALID"]);
    assert.equal(report.freshnessSeal, null);
  } else {
    assertNativeRefusal("status");
  }
  if (flavor === "native-only") {
    const output = nativeOnly("index-health");
    assert.equal(output.code, 3, output.stderr);
    assert.equal(output.stderr, "");
    const report = JSON.parse(output.stdout);
    assert.equal(report.binding.status, "valid");
    assert.equal(report.freshness.verdict, "UNSEALED");
    assert.equal(report.freshness.canRunHighRiskControl, false);
    assert.deepEqual(report.freshness.reasons, ["INDEX_SNAPSHOT_INVALID"]);
    assert.equal(report.coverage.status, "insufficient");
    assert.deepEqual(report.reasonSummary, ["CURRENT_STATE_UNSEALED", "NEGATIVE_COMPLETENESS_MISSING"]);
  } else {
    assertNativeRefusal("index-health");
  }
  const restoreDatabase = new Database(editedDatabase);
  restoreDatabase.run("UPDATE meta SET value = ? WHERE key = ?", [hunks.value, hunkKey]);
  restoreDatabase.close();
  writeFileSync(editedMigration, "CREATE TABLE account_changed (id integer);\n");
  const staleBaseline = readFileSync(baseline);
  compareNativeRead("status", 3);
  compareNativeText("status", 3);
  compareNativeRead("verify", 0);
  const registryKey = "plane_a_unresolved_reference_index_v1";
  const invalidRegistry = new Database(editedDatabase);
  const priorRegistry = invalidRegistry.query<{ value: string }, [string]>("SELECT value FROM meta WHERE key = ?").get(registryKey);
  assert.ok(priorRegistry);
  invalidRegistry.run("DELETE FROM meta WHERE key = ?", [registryKey]);
  invalidRegistry.close();
  if (flavor === "native-only") {
    const output = nativeOnly("verify", "--record");
    assert.equal(output.code, 3, output.stderr);
    assert.equal(output.stderr, "");
    const report = JSON.parse(output.stdout);
    assert.equal(report.verdict, "BLOCK");
    assert.ok(report.findings.some((finding: { rule: string; message: string }) =>
      finding.rule === "index_binding_stale" && finding.message.includes("UNRESOLVED_REFERENCE_")));
    assert.equal(JSON.parse(readFileSync(baseline, "utf8")).verdict, "BLOCK");
    writeFileSync(baseline, staleBaseline);
  } else {
    assertNativeRefusal("verify", "--record");
    assert.deepEqual(readFileSync(baseline), staleBaseline);
  }
  const repaired = new Database(editedDatabase);
  repaired.run("INSERT INTO meta(key, value) VALUES (?, ?)", [registryKey, priorRegistry.value]);
  repaired.close();
  const referenceRecord = reference("verify", "--record");
  assert.equal(referenceRecord.code, 0, referenceRecord.stderr);
  assert.match(JSON.parse(referenceRecord.stdout).unknowns.join("\n"), /UNSEALED: SEMANTIC_LIFECYCLE_INVALID/);
  const referenceState = JSON.parse(readFileSync(baseline, "utf8"));
  writeFileSync(baseline, staleBaseline);
  const beforeRecord = workspaceBytes();
  assert.deepEqual(nativeOnly("verify", "--record"), referenceRecord);
  const nativeState = JSON.parse(readFileSync(baseline, "utf8"));
  assert.deepEqual({ ...nativeState, recordedAt: referenceState.recordedAt }, referenceState);
  const afterRecord = workspaceBytes();
  Reflect.deleteProperty(beforeRecord, "verification-state.json");
  Reflect.deleteProperty(afterRecord, "verification-state.json");
  assert.deepEqual(afterRecord, beforeRecord);
  git("restore", "--", "001.sql");

  writeFileSync(join(root, ".gitattributes"), "001.sql filter=semctx-observation-test\n");
  git("add", ".gitattributes");
  git("commit", "-qm", "attribute assignment");
  git("config", "filter.semctx-observation-test.clean", "echo observed > .semctx/filter-invoked; cat");
  writeFileSync(join(root, "001.sql"), "CREATE TABLE changed (id integer);\n");
  const filterMarker = join(workspace, "filter-invoked");
  assert.equal(existsSync(filterMarker), false);
  if (flavor === "native-only") {
    const output = nativeOnly("status");
    assert.equal(output.code, 1, output.stderr);
    assert.equal(output.stdout, "");
    assert.match(output.stderr, /\[GIT_ERROR\] unsupported Git conversion attributes/);
  } else {
    assertNativeRefusal("status");
  }
  if (flavor === "native-only") {
    const output = nativeOnly("index-health");
    assert.equal(output.code, 1, output.stderr);
    assert.equal(output.stdout, "");
    assert.match(output.stderr, /\[GIT_ERROR\] unsupported Git conversion attributes/);
  } else {
    assertNativeRefusal("index-health");
  }
  assert.equal(existsSync(filterMarker), false);
  git("--no-optional-locks", "diff", "--binary", "--no-ext-diff", "HEAD", "--", "001.sql");
  assert.equal(existsSync(filterMarker), true);
  compareMarkdownVerification();

  git("config", "--unset", "filter.semctx-observation-test.clean");
  git("rm", ".gitattributes");
  writeFileSync(impactMigration, "CREATE TABLE account (id integer);\n");
  git("add", "001.sql");
  git("commit", "-qm", "plain SQL range base");
  writeFileSync(impactMigration, "CREATE TABLE account (id integer);\nCREATE TABLE audit (id integer);\n");
  git("commit", "-qam", "committed SQL addition");
  git("tag", "impact-tip");
  const rangeIndex = reference("index", "--record");
  assert.equal(rangeIndex.code, 0, rangeIndex.stderr);
  const rangeBase = ["--base", "HEAD~1"];
  const gitIndex = join(root, ".git", "index");
  const gitIndexBeforeRange = readFileSync(gitIndex);
  compareNativeRead("impact", 0, ...rangeBase);
  compareNativeRead("impact", 0, ...rangeBase, "--head", "impact-tip");
  compareNativeText("impact", 0, ...rangeBase);
  compareNativeRead("impact", 1, "--base", "HEAD~999");
  compareNativeRead("impact", 1, "--base", "HEAD^{tree}", "--head", "missing");
  compareNativeText("impact", 1, ...rangeBase, "--head", "HEAD^{tree}");
  compareNativeText("impact", 1, ...rangeBase, "--head=-invalid-ref");
  assert.deepEqual(readFileSync(gitIndex), gitIndexBeforeRange);
} finally {
  rmSync(temp, { recursive: true, force: true });
}
