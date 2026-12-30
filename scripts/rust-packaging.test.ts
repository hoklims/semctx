import { expect, test } from "bun:test";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createGlobSelectionConfig } from "@semantic-context/core";
import { initWorkspace } from "@semantic-context/repository-store";
import { SAMPLE_RUST_REPO } from "@semantic-context/test-fixtures";

const repository = resolve(import.meta.dir, "..");
const RUST_ANCHOR = "sym:function:domain/src/reservation.rs:confirm";
const MCP_EXE = process.platform === "win32" ? "semctx-mcp.exe" : "semctx-mcp";

function run(root: string, args: string[], expectedExitCode = 0): string {
  const result = Bun.spawnSync(args, { cwd: root, stdout: "pipe", stderr: "pipe" });
  if (result.exitCode !== expectedExitCode) {
    throw new Error(
      `${args.join(" ")} (${result.exitCode}, expected ${expectedExitCode}): ${new TextDecoder().decode(result.stdout).slice(0, 500)} ${new TextDecoder().decode(result.stderr).slice(0, 500)}`,
    );
  }
  return new TextDecoder().decode(result.stdout);
}

async function callMcpTools(
  mcpBinary: string,
  root: string,
  calls: readonly { name: string; arguments: Record<string, unknown> }[],
  timeoutMs = 30_000,
): Promise<Record<string, unknown>[]> {
  const messages = [
    {
      jsonrpc: "2.0",
      id: 0,
      method: "initialize",
      params: {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: { name: "rust-packaging", version: "1" },
      },
    },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    ...calls.map((call, index) => ({
      jsonrpc: "2.0",
      id: index + 1,
      method: "tools/call",
      params: {
        name: call.name,
        arguments: { repositoryRoot: root, ...call.arguments },
      },
    })),
  ];
  const proc = Bun.spawn([mcpBinary], {
    cwd: root,
    stdin: "pipe",
    stdout: "pipe",
    stderr: "pipe",
  });
  const stderrPromise = new Response(proc.stderr).text();
  const expectedIds = new Set(calls.map((_, index) => index + 1));
  const responses = new Map<number, Record<string, unknown>>();
  const reader = proc.stdout.getReader();
  const decoder = new TextDecoder();
  let timedOut = false;
  let stdinClosed = false;
  const closeStdin = async (): Promise<void> => {
    if (stdinClosed) return;
    stdinClosed = true;
    await proc.stdin.end();
  };
  const recordLine = (line: string): void => {
    if (!line.trim()) return;
    const parsed = JSON.parse(line) as { id?: number; error?: unknown; result?: Record<string, unknown> };
    if (parsed.error !== undefined) {
      throw new Error(`MCP error for id=${String(parsed.id)}: ${JSON.stringify(parsed.error)}`);
    }
    if (typeof parsed.id === "number" && expectedIds.has(parsed.id) && parsed.result !== undefined) {
      responses.set(parsed.id, parsed.result);
    }
  };
  const timer = setTimeout(() => {
    timedOut = true;
    proc.kill();
    void reader.cancel();
  }, timeoutMs);
  let buffer = "";
  try {
    await proc.stdin.write(`${messages.map((m) => JSON.stringify(m)).join("\n")}\n`);
    await proc.stdin.flush();
    while (responses.size < expectedIds.size) {
      const chunk = await reader.read();
      if (chunk.done) break;
      buffer += decoder.decode(chunk.value, { stream: true });
      const lines = buffer.split(/\r?\n/);
      buffer = lines.pop() ?? "";
      for (const line of lines) recordLine(line);
    }
    buffer += decoder.decode();
    if (buffer.trim()) recordLine(buffer);
    await closeStdin();
    const exitCode = await proc.exited;
    const stderr = await stderrPromise;
    if (timedOut) {
      throw new Error(`${mcpBinary} timed out after ${timeoutMs}ms waiting for responses: ${stderr.slice(0, 500)}`);
    }
    if (exitCode !== 0) {
      throw new Error(`${mcpBinary} (${exitCode}): ${stderr.slice(0, 500)}`);
    }
  } finally {
    clearTimeout(timer);
    reader.releaseLock();
    await closeStdin();
    if (proc.exitCode === null) {
      proc.kill();
      await proc.exited;
    }
  }
  return calls.map((_, index) => {
    const response = responses.get(index + 1);
    if (!response) throw new Error(`missing MCP response for call ${calls[index]!.name}`);
    if (response["isError"] === true) {
      throw new Error(`MCP tool ${calls[index]!.name} returned error: ${JSON.stringify(response)}`);
    }
    const structured = response["structuredContent"];
    if (structured === null || typeof structured !== "object" || Array.isArray(structured)) {
      throw new Error(`MCP tool ${calls[index]!.name} missing structuredContent: ${JSON.stringify(response)}`);
    }
    return structured as Record<string, unknown>;
  });
}

function seedSemanticModel(root: string): void {
  const semanticDir = join(root, ".semctx", "semantic");
  mkdirSync(semanticDir, { recursive: true });
  writeFileSync(
    join(semanticDir, "model.sem"),
    [
      "invariant invariant.rust-capacity",
      "  statement: Confirmed seats never exceed total capacity.",
      "  status: declared",
      `  link: ${RUST_ANCHOR}`,
      "",
      "unknown unknown.rust-runtime",
      "  statement: Runtime confirmation path not observed.",
      "  status: declared",
      "",
      "change change.rust-booking",
      "  statement: Check Rust reservation confirmation.",
      "  status: active",
      `  link: ${RUST_ANCHOR}`,
      "  unknown: unknown.rust-runtime",
      "",
    ].join("\n"),
  );
}

function prepareFixture(): string {
  const root = mkdtempSync(join(tmpdir(), "semctx-rust-package-"));
  cpSync(SAMPLE_RUST_REPO, root, { recursive: true });
  writeFileSync(join(root, ".gitignore"), ".semctx/\ntarget/\n");
  run(root, ["git", "init", "-q"]);
  run(root, ["git", "add", "."]);
  run(root, ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture"]);
  initWorkspace(root, {
    ...createGlobSelectionConfig(root),
    include: ["**/*.rs", "docs/**/*.md"],
    languages: { rust: "on", markdown: "on" },
  });
  seedSemanticModel(root);
  return root;
}

async function expectPackagedRustIndex(entrypoint: string, mcpBinary?: string): Promise<void> {
  const root = prepareFixture();
  const node = Bun.which("node") ?? "node";
  try {
    const command = [node, entrypoint];
    const index = JSON.parse(run(root, [...command, "index", "--json"]));
    expect(index.indexed).toBe(true);
    expect(index.nodeKinds["function"] > 0).toBe(true);

    const health = JSON.parse(run(root, [...command, "index-health", "--json"], 2));
    expect(health).toMatchObject({
      binding: { status: "valid" },
      freshness: { verdict: "FRESH" },
      coverage: { status: "partial" },
    });
    const rust = health.candidates.filter((candidate: { language: string }) => candidate.language === "rust");
    expect(rust.length).toBeGreaterThan(0);
    expect(rust.every((candidate: { analysisOutcome: string }) => candidate.analysisOutcome === "analyzed")).toBe(true);

    const inspection = JSON.parse(run(root, [...command, "inspect", "symbol", "confirm", "--json"]));
    expect(inspection.matchedNodes).toContainEqual(
      expect.objectContaining({ name: "confirm", filePath: "domain/src/reservation.rs" }),
    );
    expect(inspection.relations).toContainEqual(
      expect.objectContaining({ kind: "constrained_by", to: "inv:confirmed-never-exceeds-capacity" }),
    );
    expect(inspection.evidence).toContainEqual(
      expect.objectContaining({ filePath: "domain/src/reservation.rs" }),
    );

    const semanticInspect = JSON.parse(
      run(root, [...command, "semantic", "inspect", "invariant.rust-capacity", "--json"]),
    );
    expect(semanticInspect.found).toBe(true);
    expect(semanticInspect.node).toMatchObject({ id: "invariant.rust-capacity" });
    expect(semanticInspect.linkResolutions).toContainEqual(
      expect.objectContaining({
        resolved: true,
        link: { kind: "symbol", ref: RUST_ANCHOR },
      }),
    );

    const semanticSlice = JSON.parse(
      run(root, [...command, "semantic", "slice", "--symbol", RUST_ANCHOR, "--format", "json"]),
    );
    expect(semanticSlice.linkedRepository).toContainEqual({ kind: "symbol", ref: RUST_ANCHOR });
    expect(semanticSlice.openUnknowns).toContainEqual(
      expect.objectContaining({ id: "unknown.rust-runtime" }),
    );
    expect(semanticSlice.changes).toContainEqual(
      expect.objectContaining({ id: "change.rust-booking" }),
    );

    const controlGraph = JSON.parse(run(root, [...command, "control", "graph", "--json"]));
    expect(controlGraph.terminalStatus).toBe("success");
    expect(controlGraph.payload?.structuralEdges).toContainEqual(
      expect.objectContaining({
        from: `repo:${RUST_ANCHOR}`,
        to: "semantic:invariant.rust-capacity",
        sourceRelation: "repository_link:symbol",
      }),
    );

    if (mcpBinary !== undefined) {
      const [mcpHealth, mcpInspect, mcpSemanticInspect, mcpSemanticSlice, mcpControlGraph] = await callMcpTools(
        mcpBinary,
        root,
        [
          { name: "semctx_index_health", arguments: {} },
          { name: "semctx_inspect", arguments: { query: "confirm", kind: "symbol" } },
          { name: "semctx_semantic_inspect", arguments: { id: "invariant.rust-capacity" } },
          { name: "semctx_semantic_slice", arguments: { symbolRef: RUST_ANCHOR } },
          { name: "semctx_control_graph", arguments: {} },
        ],
      );
      expect(mcpHealth).toMatchObject({
        binding: { status: "valid" },
        freshness: { verdict: "FRESH" },
        coverage: { status: "partial" },
      });
      expect(mcpInspect).toEqual(inspection);
      expect(mcpSemanticInspect).toEqual(semanticInspect);
      expect(mcpSemanticSlice?.["slice"]).toEqual(semanticSlice);
      expect(mcpControlGraph).toEqual(controlGraph);
    }

    const sourcePath = join(root, "domain/src/reservation.rs");
    writeFileSync(sourcePath, readFileSync(sourcePath, "utf8").replace("> 0", ">= 0"));
    run(root, [...command, "index", "--json"]);

    const verification = JSON.parse(run(root, [...command, "verify", "diff", "--format", "json"], 3));
    expect(verification.verdict).toBe("BLOCK");
    expect(verification.findings).toContainEqual(
      expect.objectContaining({ rule: "invariant_touched_without_test" }),
    );

    const dirtyImpact = JSON.parse(run(root, [...command, "impact", "diff", "--format", "json"]));
    expect(dirtyImpact).toMatchObject({
      kind: "change_impact",
      schemaVersion: 1,
      directlyAffected: null,
      transitivelyAffected: null,
      possiblyAffected: null,
      exposedClaims: null,
      explicitlyUnaffected: [],
      analysis: {
        binding: {
          status: "broken",
          breaks: expect.arrayContaining(["INDEX_COORDINATES_NOT_ON_DIFF_SIDE"]),
          freshness: { verdict: "DIRTY_KNOWN" },
        },
      },
      changes: { units: null },
    });
    expect("proofLevel" in dirtyImpact).toBe(false);
    expect("decision" in dirtyImpact).toBe(false);

    run(root, ["git", "add", "domain/src/reservation.rs"]);
    run(root, ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "break invariant"]);
    run(root, [...command, "index", "--json"]);

    const impact = JSON.parse(
      run(root, [...command, "impact", "diff", "--base", "HEAD~1", "--head", "HEAD", "--format", "json"]),
    );
    expect(impact).toMatchObject({
      kind: "change_impact",
      schemaVersion: 1,
      explicitlyUnaffected: [],
      analysis: { binding: { status: "bound" } },
    });
    expect("proofLevel" in impact).toBe(false);
    expect("decision" in impact).toBe(false);
    expect(impact.changes?.units).toContainEqual(
      expect.objectContaining({ file: "domain/src/reservation.rs" }),
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("packaged native CLI, MCP and plugin exercise Rust parity with colocated WASM", async () => {
  run(repository, [process.execPath, "scripts/build-cli-package.ts"]);
  const cliEntrypoint = join(repository, "apps/cli/dist/index.js");
  await expectPackagedRustIndex(cliEntrypoint, join(dirname(cliEntrypoint), "bin", MCP_EXE));
  await expectPackagedRustIndex(join(repository, "plugins/claude-code/dist/semctx.js"));
}, 240_000);

test("the package smoke rejects a bundle whose Rust WASM parser is absent", async () => {
  const copy = mkdtempSync(join(tmpdir(), "semctx-rust-package-artifacts-"));
  try {
    cpSync(join(repository, "apps/cli/dist"), join(copy, "dist"), { recursive: true });
    rmSync(join(copy, "dist", "bin", "rust-parser"), { recursive: true, force: true });
    let thrown: unknown;
    try {
      await expectPackagedRustIndex(join(copy, "dist", "index.js"));
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(Error);
  } finally {
    rmSync(copy, { recursive: true, force: true });
  }
}, 180_000);
