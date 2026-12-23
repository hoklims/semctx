import { describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import {
  classifyChanges,
  isDocumentationPath,
  isNativePreviewTriggerPath,
  isValidPath,
  isWindowsTriggerPath,
} from "../ci-classify.mjs";
import {
  hasPositiveLibtestSummary,
  matchesScope,
  privateFeatureSuites,
  selectWorkspaceMembers,
} from "../ci-rust-product-test.mjs";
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
    expect(plan.run_native_preview).toBe(false);
    expect(plan.os_matrix).toEqual(["ubuntu-latest"]);
    expect(plan.bun_matrix.include.length).toBeGreaterThan(0);
  });

  test("keeps docs-only Windows markdown changes Ubuntu-only", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["WINDOWS-IMPLEMENTATION.md", "docs/contributing/rust-gates.md"],
    });
    expect(plan.mode).toBe("docs");
    expect(plan.run_rust_product).toBe(false);
    expect(plan.run_bun).toBe(false);
    expect(plan.run_native_preview).toBe(false);
    expect(plan.os_matrix).toEqual(["ubuntu-latest"]);
    expect(plan.bun_matrix.include.every((lane: { os: string }) => lane.os === "ubuntu-latest")).toBe(true);
  });

  test("scopes non-OS rust/** PRs to Rust product + native qualification on Linux only", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["rust/verify-diff/src/lib.rs", "docs/adr/0031-change-scoped-ci-gates.md", "WINDOWS-IMPLEMENTATION.md"],
    });
    expect(plan.mode).toBe("scoped");
    expect(plan.run_rust_product).toBe(true);
    expect(plan.run_native_qualify).toBe(true);
    expect(plan.run_bun).toBe(false);
    expect(plan.run_tools_core).toBe(false);
    expect(plan.run_tools_r0).toBe(false);
    expect(plan.run_tools_ts7).toBe(false);
    expect(plan.run_native_preview).toBe(false);
    expect(plan.os_matrix).toEqual(["ubuntu-latest"]);
    expect(plan.bun_matrix.include.every((lane: { os: string }) => lane.os === "ubuntu-latest")).toBe(true);
  });

  test("triggers Bun parity suite in addition to Rust product and native qualification for rust/assets/*-only PRs", () => {
    for (const path of [
      "rust/assets/product-versions.json",
      "rust/assets/analyzer-identity.json",
      "rust/assets/repository-store-schema.sql",
      "rust/assets/control-explorer-app.html",
    ]) {
      const plan = classifyChanges({ event: "pull_request", paths: [path] });
      expect(plan.mode, path).toBe("scoped");
      expect(plan.run_rust_product, path).toBe(true);
      expect(plan.run_native_qualify, path).toBe(true);
      expect(plan.run_bun, path).toBe(true);
      expect(plan.run_tools_core, path).toBe(false);
      expect(plan.run_tools_r0, path).toBe(false);
      expect(plan.run_tools_ts7, path).toBe(false);
      expect(plan.os_matrix, path).toEqual(["ubuntu-latest"]);
      expect(plan.bun_matrix.include, path).toHaveLength(6);
      expect(plan.bun_matrix.include.every((lane: { os: string }) => lane.os === "ubuntu-latest"), path).toBe(true);
    }
  });

  test("triggers Windows pre-merge in scoped mode for Windows and OS-boundary Rust paths", () => {
    for (const path of [
      "rust/app/src/anchored_local_read/windows.rs",
      "rust/app/src/anchored_local_read.rs",
      "rust/index-write/src/windows_first.rs",
      "rust/index-write/src/lib.rs",
      "rust/verification-state/src/replace.rs",
      "rust/app/src/cli_control/input_file.rs",
      "rust/app/src/cli_control/bind_scope.rs",
      "rust/app/src/cli_control/bind_scope_windows.rs",
      "rust/app/src/semantic_slice/bind_scope.rs",
      "rust/app/src/init/windows.rs",
      "rust/git-observation/src/capture.rs",
      "rust/index-publication/src/publication.rs",
      "rust/mcp-root/src/lib.rs",
    ]) {
      const plan = classifyChanges({ event: "pull_request", paths: [path] });
      expect(plan.mode, path).toBe("scoped");
      expect(plan.run_rust_product, path).toBe(true);
      expect(plan.run_native_qualify, path).toBe(true);
      expect(plan.run_bun, path).toBe(false);
      expect(plan.os_matrix, path).toEqual(["ubuntu-latest", "windows-latest"]);
      expect(plan.bun_matrix.include.every((lane: { os: string }) => lane.os === "ubuntu-latest"), path).toBe(true);
    }
  });

  test("triggers Windows OS-boundary Bun shards when OS-boundary Bun or packaging paths change", () => {
    for (const path of [
      "scripts/build-cli-package.ts",
      "scripts/build-native-product.ts",
      "scripts/build-plugin-runtime.ts",
      "scripts/install.ps1",
      "scripts/test/cli-launcher-cache.test.ts",
      "scripts/test/direct-installers.test.ts",
      "packages/semantic-engine/src/paths.ts",
      "packages/app-services/src/bounded-process.ts",
      "packages/app-services/src/git-process.ts",
      "packages/mcp-server/src/repository-root.ts",
      "packages/repository-store/src/workspace.ts",
      "packages/core/src/path.ts",
    ]) {
      const plan = classifyChanges({ event: "pull_request", paths: [path] });
      expect(plan.mode, path).toBe("scoped");
      expect(plan.run_bun, path).toBe(true);
      expect(plan.os_matrix, path).toEqual(["ubuntu-latest", "windows-latest"]);
      expect(plan.bun_matrix.include.filter((l: { os: string }) => l.os === "ubuntu-latest"), path).toHaveLength(6);
      expect(plan.bun_matrix.include.filter((l: { os: string }) => l.os === "windows-latest"), path).toHaveLength(3);
    }
  });

  test("triggers Windows pre-merge for tools/gates OS-boundary and process files while keeping main.rs Ubuntu-only", () => {
    for (const path of ["tools/gates/src/os_boundaries.rs", "tools/gates/src/process.rs"]) {
      const plan = classifyChanges({ event: "pull_request", paths: [path] });
      expect(plan.mode, path).toBe("scoped");
      expect(plan.run_tools_core, path).toBe(true);
      expect(plan.run_bun, path).toBe(false);
      expect(plan.os_matrix, path).toEqual(["ubuntu-latest", "windows-latest"]);
    }
    const gatesMain = classifyChanges({ event: "pull_request", paths: ["tools/gates/src/main.rs"] });
    expect(gatesMain.os_matrix).toEqual(["ubuntu-latest"]);
  });

  test("preserves Windows trigger when combined with full-trigger manifests", () => {
    const plan = classifyChanges({
      event: "pull_request",
      paths: ["package.json", "rust/index-write/src/windows_first.rs"],
    });
    expect(plan.mode).toBe("full");
    expect(plan.os_matrix).toEqual(["ubuntu-latest", "windows-latest"]);
    expect(plan.bun_matrix.include.filter((l: { os: string }) => l.os === "windows-latest")).toHaveLength(3);
  });

  test("triggers run_native_preview for native-preview paths regardless of branch name", () => {
    for (const path of [
      "rust/typescript-index/src/preview.rs",
      "rust/typescript-index/examples/qualify_bundle.py",
      "rust/app/src/index_repository/verify/native_preview.rs",
      "rust/app/tests/index_repository/verify/native_preview.rs",
      "rust/app/tests/mcp_native_preview.rs",
      "rust/app/src/index_repository/backend.rs",
      ".github/workflows/native-analysis-comparison.yml",
    ]) {
      const plan = classifyChanges({ event: "pull_request", paths: [path] });
      expect(plan.run_native_preview, path).toBe(true);
    }

    const unrelated = classifyChanges({
      event: "pull_request",
      paths: ["rust/verify-diff/src/lib.rs"],
    });
    expect(unrelated.run_native_preview).toBe(false);
    expect(isNativePreviewTriggerPath("docs/adr/0031-change-scoped-ci-gates.md")).toBe(false);
    expect(isWindowsTriggerPath("WINDOWS-IMPLEMENTATION.md")).toBe(false);
    expect(isWindowsTriggerPath("rust/verify-diff/src/lib.rs")).toBe(false);
    expect(isWindowsTriggerPath("rust/app/src/anchored_local_read/windows.rs")).toBe(true);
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

  test("triggers Windows pre-merge and Bun shards when scripts/install.ps1 or any .ps1 script changes", () => {
    const installPlan = classifyChanges({
      event: "pull_request",
      paths: ["scripts/install.ps1"],
    });
    expect(installPlan.mode).toBe("scoped");
    expect(installPlan.run_bun).toBe(true);
    expect(installPlan.os_matrix).toEqual(["ubuntu-latest", "windows-latest"]);
    expect(installPlan.bun_matrix.include.filter((l: { os: string }) => l.os === "windows-latest")).toHaveLength(3);

    const rustPs1Plan = classifyChanges({
      event: "pull_request",
      paths: ["rust/tools/helper.ps1"],
    });
    expect(rustPs1Plan.run_bun).toBe(true);
    expect(rustPs1Plan.os_matrix).toEqual(["ubuntu-latest", "windows-latest"]);
    expect(rustPs1Plan.bun_matrix.include.filter((l: { os: string }) => l.os === "windows-latest")).toHaveLength(3);
    expect(isWindowsTriggerPath("scripts/install.ps1")).toBe(true);
    expect(isWindowsTriggerPath("tools/custom-check.PS1")).toBe(true);
  });

  test("verifies positive libtest summaries and OS boundary test discovery", () => {
    expect(hasPositiveLibtestSummary("test result: ok. 12 passed; 0 failed; 0 ignored;")).toBe(true);
    expect(hasPositiveLibtestSummary("test result: ok. 0 passed; 0 failed; 0 ignored;")).toBe(false);
    expect(hasPositiveLibtestSummary("test result: FAILED. 1 passed; 1 failed;")).toBe(false);
    const boundaries = readOsBoundaryTests(repoRoot);
    expect(boundaries.length).toBeGreaterThan(50);
    expect(boundaries).toContain("scripts/test/direct-installers.test.ts");
    expect(boundaries).toContain("scripts/test/cli-launcher-cache.test.ts");
    expect(privateFeatureSuites("crates").map((s) => s.label)).toEqual([
      "rust/rust-extract/Cargo.toml (semctx-rust-extract --features pinned-wasm)",
      "rust/typescript-index/Cargo.toml (semctx-typescript-index --features partial-rust)",
    ]);
    expect(privateFeatureSuites("app").map((s) => s.label)).toEqual([
      "rust/app/Cargo.toml (semctx --features native-analysis-preview --bin semctx)",
    ]);
  });

  test("filters Cargo workspace members by scope and refuses untracked manifests or locks", () => {
    const fakeRoot = "/repo";
    const meta = {
      workspace_root: `${fakeRoot}/rust`,
      workspace_members: ["id-app", "id-lib-a", "id-lib-b"],
      packages: [
        { id: "id-app", name: "semctx", manifest_path: `${fakeRoot}/rust/app/Cargo.toml` },
        { id: "id-lib-a", name: "semctx-canonical", manifest_path: `${fakeRoot}/rust/canonical-json/Cargo.toml` },
        { id: "id-lib-b", name: "semctx-verify-diff", manifest_path: `${fakeRoot}/rust/verify-diff/Cargo.toml` },
      ],
    };
    const tracked = new Set([
      "rust/Cargo.toml",
      "rust/Cargo.lock",
      "rust/app/Cargo.toml",
      "rust/canonical-json/Cargo.toml",
      "rust/verify-diff/Cargo.toml",
    ]);

    expect(selectWorkspaceMembers(meta, fakeRoot, "app", tracked)).toEqual({
      wsManifest: "rust/Cargo.toml",
      members: ["semctx"],
      covered: [
        "rust/Cargo.toml",
        "rust/app/Cargo.toml",
        "rust/canonical-json/Cargo.toml",
        "rust/verify-diff/Cargo.toml",
      ],
    });
    expect(selectWorkspaceMembers(meta, fakeRoot, "crates", tracked).members).toEqual([
      "semctx-canonical",
      "semctx-verify-diff",
    ]);
    expect(selectWorkspaceMembers(meta, fakeRoot, "all", tracked).members).toEqual([
      "semctx",
      "semctx-canonical",
      "semctx-verify-diff",
    ]);
    expect(matchesScope("tools/gates/Cargo.toml", "all")).toBe(false);
    expect(() => matchesScope("rust/app/Cargo.toml", "unknown")).toThrow("unsupported scope");

    const missingLock = new Set(tracked);
    missingLock.delete("rust/Cargo.lock");
    expect(() => selectWorkspaceMembers(meta, fakeRoot, "app", missingLock)).toThrow(
      "workspace manifest or lock is untracked",
    );

    const untrackedMember = new Set(tracked);
    untrackedMember.delete("rust/verify-diff/Cargo.toml");
    expect(() => selectWorkspaceMembers(meta, fakeRoot, "crates", untrackedMember)).toThrow(
      "workspace member manifest is untracked",
    );

    const nestedMeta = {
      workspace_root: `${fakeRoot}/rust/excluded-sub`,
      workspace_members: ["id-sub"],
      packages: [
        { id: "id-sub", name: "excluded-sub", manifest_path: `${fakeRoot}/rust/excluded-sub/Cargo.toml` },
      ],
    };
    const nestedTracked = new Set([
      "rust/Cargo.toml",
      "rust/Cargo.lock",
      "rust/excluded-sub/Cargo.toml",
    ]);
    expect(() => selectWorkspaceMembers(nestedMeta, fakeRoot, "crates", nestedTracked)).toThrow(
      "workspace manifest or lock is untracked",
    );

    for (const rootRustFile of ["rust/Cargo.toml", "rust/Cargo.lock"]) {
      const plan = classifyChanges({ event: "pull_request", paths: [rootRustFile] });
      expect(plan.mode).toBe("full");
      expect(plan.os_matrix).toEqual(["ubuntu-latest", "windows-latest"]);
      expect(plan.run_rust_product).toBe(true);
      expect(plan.run_native_qualify).toBe(true);
      expect(plan.run_bun).toBe(true);
      expect(plan.run_native_preview).toBe(true);
    }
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
    const parsed = JSON.parse(out) as {
      mode: string;
      os_matrix: string;
      run_rust_product: string;
      run_native_preview: string;
    };
    expect(parsed.mode).toBe("full");
    expect(parsed.run_rust_product).toBe("true");
    expect(parsed.run_native_preview).toBe("false");
    expect(JSON.parse(parsed.os_matrix)).toEqual(["ubuntu-latest", "windows-latest"]);
  });
});
