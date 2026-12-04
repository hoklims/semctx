import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const binary = process.argv[2];
const git = Bun.which("git");
assert.ok(binary && git && process.platform !== "win32");
const directory = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-setup-publication-")));
const root = join(directory, "repository");
const workspace = join(root, ".semctx");
const bin = join(directory, "bin");
const marker = join(directory, "reached");
const release = join(directory, "release");
const ignored = join(root, "migrations", "ignored.sql");
const original = join(import.meta.dir, "../src/index.ts");
const path = process.env.PATH ?? "";
const sql = "CREATE TABLE account (id integer);\n";
const candidate = "CREATE TABLE ignored (id integer);\n";
const changed = "CREATE TABLE drift (id integer);\n";
const witnessDeadlineMs = 12_000;

function gitCall(...args: string[]) {
  assert.ok(git);
  const result = Bun.spawnSync([git, ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
  assert.equal(result.exitCode, 0, result.stderr.toString());
}

async function probe(mode: "before" | "after" | "cancel", native: boolean) {
  assert.ok(binary && git);
  rmSync(workspace, { recursive: true, force: true });
  rmSync(marker, { force: true });
  rmSync(release, { force: true });
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(ignored, candidate);
  const child = Bun.spawn(native ? [resolve(binary), "--semctx-mcp-native-preview"] : [process.execPath, original], {
    cwd: directory, stdin: "pipe", stdout: "pipe", stderr: "pipe",
    env: { ...process.env, PATH: native ? bin : `${bin}:${path}`, SEMCTX_ROOT: root,
      SEMCTX_SETUP_GIT: git, SEMCTX_SETUP_MODE: mode, SEMCTX_SETUP_MARKER: marker,
      SEMCTX_SETUP_RELEASE: release, SEMCTX_SETUP_WORKSPACE: workspace,
      SEMCTX_SETUP_IGNORED: ignored, SEMCTX_SETUP_CHANGED: changed },
  });
  const reader = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  const diagnostics = new Response(child.stderr).text();
  let remainder = "";
  const responses: Record<string, unknown>[] = [];
  const send = async (record: Record<string, unknown>) => {
    await child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...record }) + "\n");
    await child.stdin.flush();
  };
  const waitFor = async (id: number) => {
    const deadline = AbortSignal.timeout(witnessDeadlineMs);
    const timeout = new Promise<never>((_, reject) => {
      deadline.addEventListener("abort", () => reject(new Error(`Timed out waiting for ${id}`)), { once: true });
    });
    for (;;) {
      const match = responses.find((response) => response["id"] === id);
      if (match) return match;
      const chunk = await Promise.race([reader.read(), timeout]);
      assert.ok(!chunk.done, `Server closed before response ${id}`);
      const lines = (remainder + chunk.value).split("\n");
      remainder = lines.pop() ?? "";
      for (const line of lines) if (line.length) responses.push(JSON.parse(line));
    }
  };
  try {
    await send({ id: 0, method: "initialize", params: {
      protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "publication", version: "1.0.0" },
    } });
    await waitFor(0);
    await send({ method: "notifications/initialized" });
    await send({ id: 1, method: "tools/call", params: {
      name: "semctx_setup", arguments: { repositoryRoot: root, confirm: true },
    } });
    if (mode === "cancel") {
      const until = performance.now() + witnessDeadlineMs;
      while (!existsSync(marker) && performance.now() < until) await Bun.sleep(10);
      assert.ok(existsSync(marker), `${native ? "Native" : "Bun"} setup did not reach the post-scaffold Git barrier`);
      assert.ok(existsSync(join(workspace, "config.json")));
      if (native) assert.ok(!existsSync(join(workspace, "semctx.db")));
      await send({ method: "notifications/cancelled", params: { requestId: 1 } });
      if (native) {
        await send({ id: 3, method: "ping" });
        assert.deepEqual((await waitFor(3))["result"], {});
      }
      writeFileSync(release, "");
    } else {
      const report = await waitFor(1);
      assert.equal((report["result"] as Record<string, unknown>)["isError"], true, JSON.stringify(report));
    }
    await send({ id: 2, method: "tools/call", params: {
      name: "semctx_setup", arguments: { repositoryRoot: root, confirm: false },
    } });
    await waitFor(2);
    await child.stdin.end();
    assert.equal(await child.exited, 0);
    const log = await diagnostics;
    assert.ok(existsSync(marker));
    assert.ok(!existsSync(join(workspace, "verification-state.json")));
    if (mode === "before") {
      assert.equal(readFileSync(ignored, "utf8"), changed);
      assert.ok(!existsSync(workspace), "Producer drift must stop setup before creating .semctx");
      assert.equal(readFileSync(join(root, ".gitignore"), "utf8"), ".semctx/\n");
    } else if (mode === "after") {
      assert.equal(readFileSync(ignored, "utf8"), changed);
      assert.ok(existsSync(join(workspace, "config.json")));
      assert.ok(!existsSync(join(workspace, "semctx.db")));
      assert.match(log, /native setup stopped during index/);
    } else {
      const database = new Database(join(workspace, "semctx.db"), { readonly: true });
      try {
        const nodes = database.query<{ count: number }, []>("SELECT COUNT(*) AS count FROM nodes").get();
        assert.ok(nodes && nodes.count > 0);
        assert.equal(responses.some((response) => response["id"] === 1), !native);
        return { config: readFileSync(join(workspace, "config.json"), "utf8"),
          gitignore: readFileSync(join(root, ".gitignore"), "utf8"), nodes };
      } finally { database.close(); }
    }
  } finally { child.kill(); }
}

try {
  mkdirSync(join(root, "migrations"), { recursive: true });
  mkdirSync(bin);
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "migrations", "fixture.sql"), sql);
  gitCall("init", "-q");
  gitCall("config", "core.autocrlf", "false");
  gitCall("add", "-f", ".gitignore", "migrations/fixture.sql");
  gitCall("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  writeFileSync(join(root, ".git", "info", "exclude"), "migrations/ignored.sql\n");
  writeFileSync(join(bin, "git"), `#!/bin/sh
if [ "$SEMCTX_SETUP_MODE" = before ]; then
  case "$*" in
    '--no-optional-locks --no-optional-locks rev-parse --show-toplevel'|'--no-optional-locks --no-lazy-fetch --no-optional-locks rev-parse --show-toplevel')
      printf '%s' "$SEMCTX_SETUP_CHANGED" > "$SEMCTX_SETUP_IGNORED"
      : > "$SEMCTX_SETUP_MARKER"
      ;;
  esac
elif [ -f "$SEMCTX_SETUP_WORKSPACE/config.json" ] && [ ! -f "$SEMCTX_SETUP_MARKER" ]; then
  : > "$SEMCTX_SETUP_MARKER"
  if [ "$SEMCTX_SETUP_MODE" = after ]; then
    printf '%s' "$SEMCTX_SETUP_CHANGED" > "$SEMCTX_SETUP_IGNORED"
  else
    i=0
    while [ ! -f "$SEMCTX_SETUP_RELEASE" ] && [ "$i" -lt 150 ]; do
      /bin/sleep .02
      i=$((i + 1))
    done
  fi
fi
exec "$SEMCTX_SETUP_GIT" "$@"
`, { mode: 0o755 });
  await probe("before", true);
  await probe("after", true);
  const native = await probe("cancel", true);
  assert.ok(native);
  assert.deepEqual(native, await probe("cancel", false));
  console.log("Verified pre-scaffold drift, bounded post-scaffold failure, and authorized cancellation effects");
} finally { rmSync(directory, { recursive: true, force: true }); }
