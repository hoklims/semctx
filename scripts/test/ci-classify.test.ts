import { describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { classifyChanges, isDocumentationPath, isValidPath } from "../ci-classify.mjs";
import { hasPositiveLibtestSummary, privateFeatureSuites } from "../ci-rust-product-test.mjs";
import { readOsBoundaryTests } from "../ci-run-os-boundaries.mjs";

const repoRoot = resolve(import.meta.dir, "../..");

describe("ci-classify", () => {
  test("selects docs-only mode without running Rust, Bun, or tool suites", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["README.md", "README.fr.md", "docs/adr/0031-change-scoped-ci-gates.md", "docs/assets/overview.svg"],
    });
    expect(plan.mode).toBe("docs");
    expect(plan.run_rust_product).toBe(false);
    expect(plan.run_native_qualify).toBe(false);
    expect(plan.run_bun).toBe(false);
    expect(plan.run_tools_core).toBe(false);
    expect(plan.run_tools_r0).toBe(false);
    expect(plan.run_tools_ts7).toBe(false);
    expect(plan.os_matrix).toEqual(["ubuntu-latest"]);
    expect(plan.bun_matrix.include.length).toBeGreaterThan(0);
  });

  test("scopes rust/** PRs to Rust product + native qualification on Linux only", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["rust/verify-diff/src/lib.rs", "docs/adr/0031-change-scoped-ci-gates.md"],
    });
    expect(plan.mode).toBe("scoped");
    expect(plan.run_rust_product).toBe(true);
    expect(plan.run_native_qualify).toBe(true);
    expect(plan.run_bun).toBe(false);
    expect(plan.run_tools_core).toBe(false);
    expect(plan.run_tools_r0).toBe(false);
    expect(plan.run_tools_ts7).toBe(false);
    expect(plan.os_matrix).toEqual(["ubuntu-latest"]);
  });

  test("scopes packages/** and apps/** PRs to Bun suite + native qualification", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["packages/rust-analyzer/src/index.ts"],
    });
    expect(plan.mode).toBe("scoped");
    expect(plan.run_bun).toBe(true);
    expect(plan.run_native_qualify).toBe(true);
    expect(plan.run_rust_product).toBe(false);
    expect(plan.run_tools_core).toBe(false);
    expect(plan.run_tools_r0).toBe(false);
    expect(plan.run_tools_ts7).toBe(false);
    expect(plan.bun_matrix.include).toHaveLength(6);
    expect(plan.bun_matrix.include.every((lane: { os: string }) => lane.os === "ubuntu-latest")).toBe(true);
  });

  test("scopes plugins/** PRs to Bun suite without triggering Rust or tools", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["plugins/claude-code/hooks/semctx-guard.mjs"],
    });
    expect(plan.mode).toBe("scoped");
    expect(plan.run_bun).toBe(true);
    expect(plan.run_native_qualify).toBe(false);
    expect(plan.run_rust_product).toBe(false);
    expect(plan.run_tools_core).toBe(false);
    expect(plan.run_tools_r0).toBe(false);
    expect(plan.run_tools_ts7).toBe(false);
  });

  test("scopes tools/gates, tools/qualification, tools/rust-ts-r0, and TS7 crates independently", () => {
    const gates = classifyChanges({ event: "pull_request", paths: ["tools/gates/src/main.rs"] });
    expect(gates.run_tools_core).toBe(true);
    expect(gates.run_native_qualify).toBe(false);
    expect(gates.run_tools_r0).toBe(false);
    expect(gates.run_tools_ts7).toBe(false);
    expect(gates.run_rust_product).toBe(false);
    expect(gates.run_bun).toBe(false);

    const qual = classifyChanges({ event: "pull_request", paths: ["tools/qualification/src/lib.rs"] });
    expect(qual.run_tools_core).toBe(true);
    expect(qual.run_native_qualify).toBe(true);
    expect(qual.run_tools_r0).toBe(false);

    const r0 = classifyChanges({ event: "pull_request", paths: ["tools/rust-ts-r0/src/lib.rs"] });
    expect(r0.run_tools_r0).toBe(true);
    expect(r0.run_tools_core).toBe(false);
    expect(r0.run_tools_ts7).toBe(false);

    const ts7 = classifyChanges({ event: "pull_request", paths: ["tools/t00-ts7-oracle-sem-c/src/lib.rs"] });
    expect(ts7.run_tools_ts7).toBe(true);
    expect(ts7.run_tools_r0).toBe(false);
    expect(ts7.run_tools_core).toBe(false);
  });

  test("fails closed to full cross-OS verification on push, workflow_dispatch, and CI workflow changes", () => {
    for (const input of [
      { event: "push", paths: ["README.md"] },
      { event: "workflow_dispatch", paths: [] },
      { event: "pull_request", paths: [".github/workflows/ci.yml"] },
      { event: "pull_request", paths: ["rust-toolchain.toml"] },
    ]) {
      const plan = classifyChanges(input);
      expect(plan.mode).toBe("full");
      expect(plan.run_rust_product).toBe(true);
      expect(plan.run_native_qualify).toBe(true);
      expect(plan.run_bun).toBe(true);
      expect(plan.run_tools_core).toBe(true);
      expect(plan.run_tools_r0).toBe(true);
      expect(plan.run_tools_ts7).toBe(true);
      expect(plan.os_matrix).toEqual(["ubuntu-latest", "windows-latest"]);
      expect(plan.bun_matrix.include.filter((l: { os: string }) => l.os === "ubuntu-latest")).toHaveLength(6);
      expect(plan.bun_matrix.include.filter((l: { os: string }) => l.os === "windows-latest")).toHaveLength(3);
    }
  });

  test("fails closed to full Linux verification on empty diff, invalid paths, or unknown roots", () => {
    for (const paths of [[], ["../escape.ts"], ["unknown-root/file.rs"], ["docs/pilot.json"]]) {
      const plan = classifyChanges({ event: "pull_request", paths });
      expect(plan.mode).toBe("full");
      expect(plan.run_rust_product).toBe(true);
      expect(plan.run_bun).toBe(true);
      expect(plan.run_tools_core).toBe(true);
      expect(plan.run_tools_r0).toBe(true);
      expect(plan.run_tools_ts7).toBe(true);
    }
  });

  test("validates paths and documentation detection strictly", () => {
    expect(isValidPath("rust/app/src/main.rs")).toBe(true);
    expect(isValidPath("")).toBe(false);
    expect(isValidPath("a\\b")).toBe(false);
    expect(isValidPath("a/../b")).toBe(false);
    expect(isDocumentationPath("docs/guide.md")).toBe(true);
    expect(isDocumentationPath("docs/data.json")).toBe(false);
  });

  test("verifies positive libtest summaries and OS boundary test discovery", () => {
    expect(hasPositiveLibtestSummary("test result: ok. 12 passed; 0 failed; 0 ignored;")).toBe(true);
    expect(hasPositiveLibtestSummary("test result: ok. 0 passed; 0 failed; 0 ignored;")).toBe(false);
    expect(hasPositiveLibtestSummary("test result: FAILED. 1 passed; 1 failed;")).toBe(false);
    const boundaries = readOsBoundaryTests(repoRoot);
    expect(boundaries.length).toBeGreaterThan(50);
    expect(privateFeatureSuites("crates").map((s) => s.label)).toEqual([
      "rust/rust-extract/Cargo.toml (semctx-rust-extract --features pinned-wasm)",
      "rust/typescript-index/Cargo.toml (semctx-typescript-index --features partial-rust)",
    ]);
    expect(privateFeatureSuites("app").map((s) => s.label)).toEqual([
      "rust/app/Cargo.toml (semctx --features native-analysis-preview --bin semctx)",
    ]);
  });

  test("CLI skips git diff resolution for push events even when base commit is absent locally", () => {
    const out = execFileSync(
      "node",
      [
        resolve(repoRoot, "scripts/ci-classify.mjs"),
        "--root",
        repoRoot,
        "--event",
        "push",
        "--base",
        "1111111111111111111111111111111111111111",
        "--head",
        "HEAD",
      ],
      { cwd: repoRoot, encoding: "utf8" },
    );
    const parsed = JSON.parse(out) as { mode: string; os_matrix: string; run_rust_product: string };
    expect(parsed.mode).toBe("full");
    expect(parsed.run_rust_product).toBe("true");
    expect(JSON.parse(parsed.os_matrix)).toEqual(["ubuntu-latest", "windows-latest"]);
  });
});
