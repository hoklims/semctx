import { openChange } from "@semantic-context/app-services";
import { expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

for (const era of ["legacy", "modern"] as const) {
  test(`change open preserves existing files when cancelled before write admission (${era})`, async () => {
    const root = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-change-open-cancel-")));
    const active = join(root, ".semctx/working/active-change.sem");
    const previous = join(root, ".semctx/semantic/changes/change.previous.sem");
    const refused = join(root, ".semctx/semantic/changes/change.cancelled.sem");
    const ignore = join(root, ".gitignore");
    const state = () => ({
      active: readFileSync(active, "utf8"),
      previous: readFileSync(previous, "utf8"),
      ignore: readFileSync(ignore, "utf8"),
      refused: existsSync(refused),
    });
    try {
      openChange(root, { id: "previous", statement: "Preserve existing active change", provenance: "author" });
      writeFileSync(ignore, "local-only/\n");
      const before = state();
      const entry = resolve(import.meta.dir, "../src/index.ts");
      const child = Bun.spawn([process.execPath, entry], {
        cwd: root, env: { ...process.env, SEMCTX_ROOT: root },
        stdin: "pipe", stdout: "pipe", stderr: "ignore", signal: AbortSignal.timeout(10_000),
      });
      const lines = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
      let pending = "";
      const next = async () => {
        while (!pending.includes("\n")) {
          const chunk = await lines.read();
          if (chunk.done) return undefined;
          pending += chunk.value;
        }
        const end = pending.indexOf("\n");
        const response = JSON.parse(pending.slice(0, end)) as { id?: number; result?: unknown };
        pending = pending.slice(end + 1);
        return response;
      };
      const send = async (...messages: object[]) => {
        await child.stdin.write(messages.map(message => JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n").join(""));
        await child.stdin.flush();
      };
      const meta = era === "modern" ? {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
      } : undefined;
      try {
        await send(era === "modern"
          ? { id: 1, method: "server/discover", params: { _meta: meta } }
          : { id: 1, method: "initialize", params: { protocolVersion: "2025-03-26",
            capabilities: {}, clientInfo: { name: "fixture", version: "1" } } });
        const initialized = await next();
        expect(initialized?.id).toBe(1);
        expect(initialized?.result).toBeDefined();
        if (era === "legacy") await send({ method: "notifications/initialized" });
        await send(
          { id: 2, method: "tools/call", params: { _meta: meta, name: "semctx_change_open",
            arguments: { repositoryRoot: root, id: "cancelled", statement: "Cancelled before first write" } } },
          { method: "notifications/cancelled", params: { requestId: 2, reason: "ordinary client cancellation" } },
          { id: 3, method: "tools/list", params: { _meta: meta } },
        );
        const ids = [];
        for (let response = await next(); response !== undefined; response = await next()) {
          ids.push(response.id);
          if (response.id === 3) await child.stdin.end();
        }
        expect(await child.exited).toBe(0);
        expect(ids).toEqual([3]);
        expect(state()).toEqual(before);
      } finally {
        child.kill();
        await child.exited;
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }, 15_000);
}
