import assert from "node:assert/strict";
import { appendFileSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { indexRepository, loadControlState } from "@semantic-context/app-services";
import { initWorkspace } from "@semantic-context/repository-store";

const [era, boundary] = process.argv.slice(2);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-target-proposal-")));
const root = join(scratch, "repository");
assert.equal(Bun.version, "1.4.3");
assert.ok(["legacy", "modern"].includes(era ?? ""));
const inFlight = boundary?.startsWith("during") === true;
assert.ok(["before", "after", "during", "during-existing", "during-wal", "during-database", "unignored-stage"].includes(boundary ?? ""));
const candidate = process.env["SEMCTX_TARGET_NATIVE"];
assert.ok((!inFlight && boundary !== "unignored-stage") || candidate !== undefined);
for (const name of Object.keys(process.env)) {
  if (/^(?:GIT$|GIT_|GCM_)/iu.test(name)) delete process.env[name];
}
const gitConfig = join(scratch, "gitconfig");
writeFileSync(gitConfig, "");
Object.assign(process.env, { GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });
const indexedAt = "2026-03-04T05:06:07.000Z";
const proposal = {
  schemaVersion: 1, targetId: "target.account", revision: 1, statement: "  Preserve account identity  ",
  elements: [], relations: [], preservedInvariantIds: [],
};
const artifactPath = ".semctx/semantic/targets/target.account/r1.target.json";
function seed() {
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
  writeFileSync(join(root, "src/schema.sql"), "CREATE TABLE account (id integer);\n");
  const ignore = ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n/.semctx/semantic/targets/\n";
  writeFileSync(join(root, ".gitignore"), ignore);
  run("init", "-qb", "main");
  run("config", "core.autocrlf", "false");
  run("config", "core.excludesFile", gitConfig);
  initWorkspace(root);
  if (boundary === "unignored-stage") appendFileSync(join(root, ".gitignore"), "!/.semctx/.semctx-target-*.tmp\n");
  run("add", "-f", ".gitignore", ".semctx/config.json", "src");
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  indexRepository(root, indexedAt);
  return run;
}

function contents(directory = root, prefix = ""): Map<string, string> {
  const values = new Map<string, string>();
  for (const entry of readdirSync(directory, { withFileTypes: true }).sort((a, b) => a.name < b.name ? -1 : a.name === b.name ? 0 : 1)) {
    const path = prefix + entry.name;
    if (path === ".git") continue;
    const location = join(directory, entry.name);
    if (entry.isDirectory()) {
      values.set(path + "/", "directory");
      for (const [nested, bytes] of contents(location, path + "/")) values.set(nested, bytes);
    } else {
      assert.ok(entry.isFile());
      values.set(path, readFileSync(location).toString("base64"));
    }
  }
  return values;
}
try {
  const git = seed();
  assert.equal(loadControlState(root).freshnessStatus.verdict, "FRESH");
  if (boundary === "unignored-stage") {
    const ignore = Bun.spawnSync(["git", "check-ignore", "-q", "--", ".semctx/.semctx-target-test.tmp/"], { cwd: root });
    assert.equal(ignore.exitCode, 1, ignore.stdout.toString() + readFileSync(join(root, ".gitignore"), "utf8"));
  }
  if (boundary === "during-existing") mkdirSync(join(root, ".semctx/semantic/targets/target.account"), { recursive: true });
  const before = contents();
  const index = readFileSync(join(root, ".git/index"));
  const head = git("rev-parse", "HEAD");
  const ready = join(scratch, "git-revalidation-ready");
  const release = join(scratch, "git-revalidation-release");
  const env: typeof process.env = { ...process.env, SEMCTX_ROOT: root };
  if (candidate !== undefined) {
    const gitExecutable = Bun.which("git");
    assert.ok(gitExecutable);
    const gitOnly = join(scratch, "git-only");
    mkdirSync(gitOnly);
    if (inFlight) {
      Object.assign(env, { SEMCTX_REAL_GIT: realpathSync.native(gitExecutable),
        SEMCTX_REVALIDATION_READY: ready, SEMCTX_REVALIDATION_RELEASE: release });
      writeFileSync(join(gitOnly, "git"), `#!/bin/sh
for file in .semctx/.semctx-target-*.tmp; do
  if [ -e "$file" ] && [ ! -e "$SEMCTX_REVALIDATION_READY" ]; then
    : > "$SEMCTX_REVALIDATION_READY"
    while [ ! -e "$SEMCTX_REVALIDATION_RELEASE" ]; do /bin/sleep 0.02; done
  fi
done
exec "$SEMCTX_REAL_GIT" "$@"
`, { mode: 0o755 });
    } else symlinkSync(realpathSync.native(gitExecutable), join(gitOnly, "git"));
    assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
    env.PATH = gitOnly;
  }
  const argv = candidate === undefined
    ? [process.execPath, join(import.meta.dir, "../src/index.ts")]
    : basename(candidate) === "semctx-mcp" ? [candidate] : [candidate, "--semctx-mcp-native-preview"];
  const child = Bun.spawn(argv, {
    cwd: root, env, stdin: "pipe",
    stdout: "pipe", stderr: "ignore", signal: AbortSignal.timeout(10_000),
  });
  const reader = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let remainder = "";
  const next = async () => {
    while (!remainder.includes("\n")) {
      const chunk = await reader.read();
      if (chunk.done) return undefined;
      remainder += chunk.value;
    }
    const cut = remainder.indexOf("\n");
    const result = JSON.parse(remainder.slice(0, cut)) as {id?: number; result?: unknown};
    remainder = remainder.slice(cut + 1);
    return result;
  };
  const send = async (...messages: object[]) => {
    await child.stdin.write(messages.map(message => JSON.stringify({jsonrpc:"2.0", ...message}) + "\n").join(""));
    await child.stdin.flush();
  };
  const meta = era === "modern" ? {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
  } : undefined;
  try {
    await send(era === "modern"
      ? {id: 1, method: "server/discover", params: {_meta: meta}}
      : {id: 1, method: "initialize", params: {protocolVersion:"2025-03-26",capabilities:{},clientInfo:{name:"fixture",version:"1"}}});
    const initialized = await next();
    assert.equal(initialized?.id, 1);
    assert.ok(initialized?.result);
    if (era === "legacy") await send({method:"notifications/initialized"});
    const call = {id:2, method:"tools/call", params:{_meta:meta,name:"semctx_control_target_propose",arguments:{repositoryRoot:root,command:proposal}}};
    const cancel = {method:"notifications/cancelled",params:{requestId:2,reason:"ordinary client cancellation"}};
    const barrier = {id:3, method:"tools/list",params:{_meta:meta}};
    let published: Map<string, string> | undefined;
    if (boundary === "after") {
      await send(call);
      const response = await next();
      assert.equal(response?.id, 2);
      const result = response.result as {content: Array<{text: string}>};
      const value = JSON.parse(result.content[0]!.text);
      assert.equal(value.executionAuthority, "none");
      assert.equal(value.certifying, false);
      assert.equal(value.relativePath, artifactPath);
      published = contents();
      assert.deepEqual(JSON.parse(Buffer.from(published.get(artifactPath)!, "base64").toString("utf8")), value.artifact);
      await send(cancel, barrier);
    } else if (inFlight) {
      await send(call);
      const started = performance.now();
      while (!existsSync(ready)) {
        assert.ok(performance.now() - started < 5_000, "Git never reached the staged proposal");
        await Bun.sleep(10);
      }
      assert.equal(existsSync(join(root, artifactPath)), false);
      assert.equal(readdirSync(join(root, ".semctx")).filter(name => name.startsWith(".semctx-target-")).length, 1);
      if (boundary === "during-wal" || boundary === "during-database") {
        const database = join(root, ".semctx/semctx.db");
        const sidecar = database + "-wal";
        const replacement = join(scratch, "replacement.db");
        if (boundary === "during-wal") writeFileSync(sidecar, "");
        else {
          copyFileSync(database, replacement);
          renameSync(replacement, database);
        }
        writeFileSync(release, "");
        const refusal = await next();
        assert.equal(refusal?.id, 2);
        const result = refusal.result as {content: Array<{text: string}>};
        assert.equal(JSON.parse(result.content[0]!.text).code, "IO_ERROR");
        if (boundary === "during-wal") rmSync(sidecar);
      } else {
        await send(cancel, barrier);
        const acknowledged = await next();
        assert.equal(acknowledged?.id, 3);
        writeFileSync(release, "");
      }
      await child.stdin.end();
    } else if (boundary === "unignored-stage") {
      await send(call);
      const refusal = await next();
      assert.equal(refusal?.id, 2);
      const result = refusal.result as {content: Array<{text: string}>};
      assert.equal(JSON.parse(result.content[0]!.text).code, "UNSUPPORTED");
      await child.stdin.end();
    } else await send(call, cancel, barrier);
    const replies = [];
    for (let response = await next(); response !== undefined; response = await next()) {
      replies.push(response.id);
      if (response.id === 3) await child.stdin.end();
    }
    assert.equal(await child.exited, 0);
    const after = contents();
    const additions = [...after.keys()].filter(path => !before.has(path));
    assert.deepEqual(new Map([...after].filter(([path]) => before.has(path))), before);
    assert.deepEqual(readFileSync(join(root, ".git/index")), index);
    assert.equal(git("rev-parse", "HEAD"), head);
    assert.deepEqual(replies, inFlight || boundary === "unignored-stage" ? [] : [3]);
    assert.equal(git("status", "--porcelain", "--untracked-files=all"), "");
    if (boundary === "after") {
      assert.deepEqual(additions, [".semctx/semantic/", ".semctx/semantic/targets/", ".semctx/semantic/targets/target.account/", artifactPath]);
      assert.deepEqual(after, published);
    } else assert.deepEqual(additions, []);
    console.log(JSON.stringify({era,boundary,replies,additions}));
  } finally {
    if (inFlight && !existsSync(release)) writeFileSync(release, "");
    child.kill();
    await child.exited;
  }
} finally { rmSync(scratch, { recursive: true, force: true }); }
