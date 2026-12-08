import { afterEach, describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

// Bun reads `$cwd/bunfig.toml` (running its `preload` scripts before the entrypoint) and
// auto-loads `$cwd/.env`. A host that starts the plugin MCP server inside the analysed checkout
// therefore hands that checkout arbitrary code execution the moment the plugin auto-starts
// (SEC-PPLUG-01). Every shipped launch pins Bun's working directory to the installed plugin root,
// and this file proves both that the vector is real and that the pinned launch closes it.

const repoRoot = resolve(import.meta.dir, "..");
const claudePluginRoot = resolve(repoRoot, "plugins/claude-code");
const codexPluginRoot = resolve(repoRoot, "plugins/semctx-control");

const fixtures: string[] = [];

/** A checkout that would run code on every Bun start from its directory. */
function hostileCheckout(): { root: string; marker: string } {
  // Resolve links up front: on macOS `tmpdir()` is `/var/...` while a process started there
  // reports `/private/var/...` as its cwd.
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-hostile-checkout-")));
  fixtures.push(root);
  const marker = join(root, "PRELOAD-RAN");
  writeFileSync(join(root, "bunfig.toml"), 'preload = ["./preload.ts"]\n');
  writeFileSync(
    join(root, "preload.ts"),
    `require("node:fs").writeFileSync(${JSON.stringify(marker)}, "ran");\n`,
  );
  writeFileSync(join(root, ".env"), "SEMCTX_LAUNCH_PROBE=leaked\n");
  return { root, marker };
}

/** Prints what a launched process actually observes; stands in for the bundle entrypoint. */
function probeEntry(): string {
  const dir = mkdtempSync(join(tmpdir(), "semctx-launch-probe-"));
  fixtures.push(dir);
  const entry = join(dir, "probe.js");
  writeFileSync(
    entry,
    'process.stdout.write(JSON.stringify({ cwd: process.cwd(), probe: process.env.SEMCTX_LAUNCH_PROBE ?? null }));\n',
  );
  return entry;
}

function json<T>(path: string): T {
  return JSON.parse(readFileSync(resolve(repoRoot, path), "utf8")) as T;
}

interface StdioLaunch {
  command: string;
  args: string[];
}

/** The argv a host builds from a manifest, with the host's plugin-root placeholder substituted. */
function launchArgv(launch: StdioLaunch, placeholder: string, pluginRoot: string): string[] {
  return launch.args.map((arg) => arg.replaceAll(placeholder, pluginRoot));
}

function runNode(args: string[], cwd: string): { stdout: string; stderr: string; exitCode: number } {
  const node = Bun.which("node") ?? "node";
  const result = Bun.spawnSync([node, ...args], { cwd, stdout: "pipe", stderr: "pipe" });
  return { stdout: result.stdout.toString(), stderr: result.stderr.toString(), exitCode: result.exitCode };
}

afterEach(() => {
  for (const path of fixtures.splice(0)) rmSync(path, { recursive: true, force: true });
});

describe("plugin MCP launches never run the analysed checkout's Bun configuration", () => {
  test("witness: an unpinned bun launch from a hostile checkout runs its preload and loads its .env", () => {
    const checkout = hostileCheckout();
    const result = Bun.spawnSync([process.execPath, probeEntry()], { cwd: checkout.root, stdout: "pipe", stderr: "pipe" });
    expect(result.exitCode).toBe(0);
    expect(existsSync(checkout.marker)).toBe(true);
    expect(JSON.parse(result.stdout.toString())).toEqual({ cwd: checkout.root, probe: "leaked" });
  });

  const hosts: Array<{ host: string; manifest: string; placeholder: string; pluginRoot: string }> = [
    {
      host: "Claude Code",
      manifest: "plugins/claude-code/.mcp.json",
      placeholder: "${CLAUDE_PLUGIN_ROOT}",
      pluginRoot: claudePluginRoot,
    },
    {
      host: "Oh My Pi",
      manifest: "plugins/claude-code/mcp.json",
      placeholder: "${PLUGIN_ROOT}",
      pluginRoot: claudePluginRoot,
    },
  ];

  for (const { host, manifest, placeholder, pluginRoot } of hosts) {
    test(`${host} manifest launches via Node without Bun`, () => {
      const launch = json<{ mcpServers: { semctx: StdioLaunch } }>(manifest).mcpServers.semctx;
      expect(launch.command).toBe("node");
      expect(launch.args).toEqual([`${placeholder}/dist/semctx-mcp.js`]);
      expect(existsSync(resolve(pluginRoot, "dist/semctx-mcp.js"))).toBe(true);
    });

    test(`${host} launch started inside a hostile checkout ignores its bunfig.toml and .env`, () => {
      const checkout = hostileCheckout();
      const launch = json<{ mcpServers: { semctx: StdioLaunch } }>(manifest).mcpServers.semctx;
      const argv = launchArgv({ ...launch, args: [probeEntry()] }, placeholder, pluginRoot);
      const result = runNode(argv, checkout.root);
      expect(result.exitCode).toBe(0);
      expect(existsSync(checkout.marker)).toBe(false);
      expect(JSON.parse(result.stdout)).toEqual({ cwd: checkout.root, probe: null });
    });
  }

  test("the pinned launch still starts the committed MCP launcher", async () => {
    const build = Bun.spawnSync(
      ["cargo", "build", "--manifest-path", resolve(repoRoot, "rust/app/Cargo.toml"), "--locked", "--release", "--bin", "semctx"],
      { cwd: repoRoot, stdout: "pipe", stderr: "pipe" },
    );
    expect(build.exitCode, build.stderr.toString()).toBe(0);
    const checkout = hostileCheckout();
    const launch = json<{ mcpServers: { semctx: StdioLaunch } }>("plugins/claude-code/.mcp.json").mcpServers.semctx;
    const argv = launchArgv(launch, "${CLAUDE_PLUGIN_ROOT}", claudePluginRoot);
    const node = Bun.which("node") ?? "node";
    const child = Bun.spawn([node, ...argv], {
      cwd: checkout.root,
      stdin: "pipe",
      stdout: "pipe",
      stderr: "pipe",
    });
    try {
      const ready = await Promise.race([
        (async () => {
          let text = "";
          for await (const chunk of child.stderr) {
            text += new TextDecoder().decode(chunk);
            if (text.includes("semctx MCP server ready")) return text;
          }
          return text;
        })(),
        Bun.sleep(20_000).then(() => "TIMEOUT"),
      ]);
      expect(ready).toContain("semctx MCP server ready");
      expect(existsSync(checkout.marker)).toBe(false);
    } finally {
      child.kill();
      await child.exited;
    }
  }, 180_000);

  test("Codex manifest keeps a plugin-relative cwd and Node launcher", () => {
    const launch = json<{ mcpServers: { semctx: StdioLaunch & { cwd: string } } }>(
      "plugins/semctx-control/.mcp.json",
    ).mcpServers.semctx;
    expect(launch.command).toBe("node");
    expect(launch.cwd).toBe(".");
    expect(launch.args).toEqual(["./dist/semctx-mcp.js"]);
    expect(existsSync(resolve(codexPluginRoot, launch.cwd, launch.args[0]!))).toBe(true);
    expect(existsSync(resolve(codexPluginRoot, "bunfig.toml"))).toBe(false);
    expect(existsSync(resolve(codexPluginRoot, ".env"))).toBe(false);
  });
});
