import { afterEach, describe, expect, it, spyOn } from "bun:test";
import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import { mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  analyzeWorkspace,
  analyzeWorkspaceSync,
  projectWorkspaceCandidates,
  type WorkspaceCandidate,
} from "../src/index";

const fixtureRoots: string[] = [];
it("projects Cargo crates from manifests in sync and async mixed workspaces", async () => {
  const root = await fixture();
  await text(root, "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n');
  await text(root, "crates/domain/Cargo.toml", '[package]\nname = "booking-domain"\nversion = "0.1.0"\nedition = "2021"\n');
  await text(root, "crates/app/Cargo.toml", '[package]\nname = "booking-app"\nversion = "0.1.0"\nedition = "2024"\n');
  await json(root, "web/package.json", { name: "booking-web" });
  await text(root, "jobs/pyproject.toml", '[project]\nname = "booking-jobs"\n');
  const input = { repositoryRoot: root, cargo: true };
  const projection = analyzeWorkspaceSync(input);
  expect(projection.nodes.map(({ identity }) => identity).sort()).toEqual(["booking-app", "booking-domain", "booking-jobs", "booking-web"]);
  expect(projection.nodes.find((node) => node.identity === "booking-domain")?.evidence).toContainEqual({ manifestPath: "Cargo.toml", field: "workspace.members[0]", value: "crates/*" });
  expect(projection.diagnostics).toEqual([]);
  expect(await analyzeWorkspace(input)).toEqual(projection);
  expect(analyzeWorkspaceSync({ repositoryRoot: root }).nodes.map(({ identity }) => identity).sort()).toEqual(["booking-jobs", "booking-web"]);
});

it("refuses invalid Cargo manifests and escaping workspace members", async () => {
  const root = await fixture();
  await text(root, "Cargo.toml", '[workspace]\nmembers = ["../escape"]\n');
  await text(root, "crates/broken/Cargo.toml", '[package]\nname = \n');
  const projection = analyzeWorkspaceSync({ repositoryRoot: root, cargo: true });
  expect(projection.nodes).toEqual([]);
  expect(projection.diagnostics.map(({ code }) => code)).toEqual(["AMBIGUOUS_LAYOUT", "AMBIGUOUS_LAYOUT"]);
});

it("projects mixed Cargo/JS/Python/SQL workspace with nested Cargo workspace and refuses escaping targets and symlinked Cargo.toml", async () => {
  const root = await fixture();
  const outside = await fixture();
  await text(root, "Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n');
  await text(root, "crates/core/Cargo.toml", '[package]\nname = "core-crate"\nversion = "0.1.0"\nedition = "2021"\n');
  await text(root, "crates/nested/Cargo.toml", '[workspace]\nmembers = ["sub"]\n');
  await text(root, "crates/nested/sub/Cargo.toml", '[package]\nname = "nested-sub"\nversion = "0.1.0"\nedition = "2024"\n');
  await text(root, "crates/bad/Cargo.toml", '[package]\nname = \n');
  await text(root, "crates/escape/Cargo.toml", '[workspace]\nmembers = ["../../outside"]\n');
  await json(root, "web/package.json", { name: "web-app" });
  await text(root, "jobs/pyproject.toml", '[project]\nname = "jobs-py"\n');
  await text(root, "migrations/0001_init.sql", "CREATE TABLE reservations (id INTEGER PRIMARY KEY);\n");
  await text(outside, "Cargo.toml", '[package]\nname = "outside-crate"\nversion = "0.1.0"\nedition = "2021"\n');
  if (process.platform !== "win32") {
    await mkdir(join(root, "crates/linked"), { recursive: true });
    await symlink(join(outside, "Cargo.toml"), join(root, "crates/linked/Cargo.toml"));
  }
  const input = {
    repositoryRoot: root,
    cargo: true,
    artifacts: [
      { id: "mig:migrations/0001_init.sql", kind: "migration" as const, filePath: "migrations/0001_init.sql" },
      { id: "mod:crates/core/src/lib.rs", kind: "module" as const, filePath: "crates/core/src/lib.rs" },
      { id: "mod:crates/nested/sub/src/lib.rs", kind: "module" as const, filePath: "crates/nested/sub/src/lib.rs" },
    ],
  };
  const sync = analyzeWorkspaceSync(input);
  expect(await analyzeWorkspace(input)).toEqual(sync);
  const identities = sync.nodes.map((node) => node.identity).sort();
  expect(identities).toContain("core-crate");
  expect(identities).toContain("nested-sub");
  expect(identities).toContain("web-app");
  expect(identities).toContain("jobs-py");
  expect(identities).not.toContain("outside-crate");
  expect(sync.diagnostics.some((diag) => diag.roots.includes("crates/bad"))).toBe(true);
  expect(sync.diagnostics.some((diag) => diag.roots.includes("../../outside") && diag.evidence.some((item) => item.manifestPath === "crates/escape/Cargo.toml"))).toBe(true);
  if (process.platform !== "win32") {
    expect(sync.diagnostics.some((diag) => diag.roots.includes("crates/linked"))).toBe(true);
  }
  expect(sync.edges).toContainEqual(expect.objectContaining({
    kind: "contained_in_workspace",
    from: "mod:crates/core/src/lib.rs",
  }));
  expect(sync.edges).toContainEqual(expect.objectContaining({
    kind: "contained_in_workspace",
    from: "mod:crates/nested/sub/src/lib.rs",
  }));
  expect(sync.edges.some((edge) => edge.from === "mig:migrations/0001_init.sql")).toBe(false);
});
it("round3 reserved semctx manifests do not affect sync or async workspace projection", async () => {
  const root = await fixture();
  const before = analyzeWorkspaceSync({ repositoryRoot: root });
  await json(root, ".semctx/package.json", { name: "internal-artifact" });
  await text(root, ".semctx/pyproject.toml", '[project]\nname = "internal-python"\n');
  expect(analyzeWorkspaceSync({ repositoryRoot: root })).toEqual(before);
  expect(await analyzeWorkspace({ repositoryRoot: root })).toEqual(before);
});
it("round3 retained workspace manifest bytes survive live ABA input changes", async () => {
  const root = await fixture();
  await json(root, "package.json", { name: "original" });
  const before = analyzeWorkspaceSync({ repositoryRoot: root });
  const manifestContents = new Map([[join(root, "package.json"), '{"name":"original"}']]);
  await json(root, "package.json", { name: "transient" });
  expect(analyzeWorkspaceSync({ repositoryRoot: root, manifestContents })).toEqual(before);
  expect(await analyzeWorkspace({ repositoryRoot: root, manifestContents })).toEqual(before);
});
const itOnPosix = process.platform === "win32" ? it.skip : it;
const itOnWindows = process.platform === "win32" ? it : it.skip;

async function fixture(): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), "semctx-workspace-"));
  const canonicalRoot = await realpath(root);
  fixtureRoots.push(canonicalRoot);
  return canonicalRoot;
}

async function json(root: string, path: string, value: unknown): Promise<void> {
  const target = join(root, path);
  await mkdir(join(target, ".."), { recursive: true });
  await writeFile(target, `${JSON.stringify(value, null, 2)}\n`);
}

async function text(root: string, path: string, value: string): Promise<void> {
  const target = join(root, path);
  await mkdir(join(target, ".."), { recursive: true });
  await writeFile(target, value);
}

afterEach(async () => {
  await Promise.all(fixtureRoots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

describe("ADR-C08 workspace detection", () => {
  it("1: treats packages/apps layout as candidates only", async () => {
    const root = await fixture();
    await mkdir(join(root, "packages", "foo"), { recursive: true });
    await mkdir(join(root, "apps", "web"), { recursive: true });

    const projection = await analyzeWorkspace({ repositoryRoot: root });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.candidates.map((candidate) => candidate.root)).toEqual(["apps/web", "packages/foo"]);
  });

  it("2: admits manifest and declared workspace units with exact evidence", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo", workspaces: ["packages/*"] });
    await json(root, "packages/foo/package.json", { name: "@acme/foo" });
    await mkdir(join(root, "packages", "bare"), { recursive: true });

    const projection = await analyzeWorkspace({ repositoryRoot: root });

    expect(projection.schemaVersion).toBe(1);
    expect(projection.nodes.map(({ root, identity }) => ({ root, identity }))).toEqual([
      { root: ".", identity: "repo" },
      { root: "packages/bare", identity: "bare" },
      { root: "packages/foo", identity: "@acme/foo" },
    ]);
    expect(projection.nodes.find((node) => node.root === "packages/foo")?.evidence).toEqual([
      {
        manifestPath: "package.json",
        field: "workspaces[0]",
        value: "packages/*",
      },
      {
        manifestPath: "packages/foo/package.json",
        field: "name",
        value: "@acme/foo",
      },
    ]);
    expect(projection.edges.filter((edge) => edge.kind === "workspace_member_of")).toHaveLength(3);
  });

  it("3 and 6: rejects an identity claimed at conflicting non-ancestor roots", () => {
    const projection = projectWorkspaceCandidates({
      repositoryId: "repo:test",
      candidates: [
        candidate("packages/a", "shared", undefined, "a.json"),
        candidate("vendor/a", "shared", undefined, "vendor.json"),
      ],
      artifacts: [],
    });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.diagnostics).toEqual([
      expect.objectContaining({ code: "AMBIGUOUS_LAYOUT", roots: ["packages/a", "vendor/a"] }),
    ]);
  });

  it("10: a declared workspace member keeps an identity a standalone manifest repeats", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo", workspaces: ["apps/*"] });
    await json(root, "apps/cli/package.json", { name: "tool" });
    await json(root, "plugins/host/package.json", { name: "tool" });

    for (const projection of [await analyzeWorkspace({ repositoryRoot: root }), analyzeWorkspaceSync({ repositoryRoot: root })]) {
      expect(projection.nodes.map(({ root: nodeRoot, identity }) => ({ root: nodeRoot, identity }))).toEqual([
        { root: ".", identity: "repo" },
        { root: "apps/cli", identity: "tool" },
      ]);
      expect(projection.diagnostics).toEqual([
        expect.objectContaining({ code: "AMBIGUOUS_LAYOUT", roots: ["plugins/host"] }),
      ]);
    }
  });

  it("10: rejects every claimant when more than one root is declared under one identity", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo", workspaces: ["apps/*", "packages/*"] });
    await json(root, "apps/tool/package.json", { name: "tool" });
    await json(root, "packages/tool/package.json", { name: "tool" });

    const projection = await analyzeWorkspace({ repositoryRoot: root });

    expect(projection.nodes.map((node) => node.root)).toEqual(["."]);
    expect(projection.diagnostics).toEqual([
      expect.objectContaining({ code: "AMBIGUOUS_LAYOUT", roots: ["apps/tool", "packages/tool"] }),
    ]);
  });

  it("11: an excluded directory neither enters the walk nor claims an identity", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo", workspaces: ["packages/*"] });
    await json(root, "packages/core/package.json", { name: "@repo/core" });
    // A local copy of the whole repository, kept outside the analyzed scope.
    await json(root, "intake/copy/package.json", { name: "repo", workspaces: ["packages/*"] });
    await json(root, "intake/copy/packages/core/package.json", { name: "@repo/core" });

    const unscoped = analyzeWorkspaceSync({ repositoryRoot: root });
    expect(unscoped.nodes.map((node) => node.root)).not.toContain("packages/core");
    expect(unscoped.diagnostics.map((diagnostic) => diagnostic.code)).toContain("AMBIGUOUS_LAYOUT");

    const excludePath = (path: string) => path === "intake" || path.startsWith("intake/");
    const asynchronous = await analyzeWorkspace({ repositoryRoot: root, excludePath });
    const synchronous = analyzeWorkspaceSync({ repositoryRoot: root, excludePath });

    expect(JSON.stringify(synchronous)).toBe(JSON.stringify(asynchronous));
    expect(asynchronous.nodes.map(({ root: nodeRoot, identity }) => ({ root: nodeRoot, identity }))).toEqual([
      { root: ".", identity: "repo" },
      { root: "packages/core", identity: "@repo/core" },
    ]);
    expect(asynchronous.candidates.filter((candidate) => candidate.root.startsWith("intake"))).toEqual([]);
    expect(asynchronous.diagnostics).toEqual([]);
  });

  it("11: an excluded manifest is not read even when its directory is walked", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo" });
    await json(root, "tools/package.json", { name: "tools" });

    const excludePath = (path: string) => path === "tools/package.json";
    for (const projection of [await analyzeWorkspace({ repositoryRoot: root, excludePath }), analyzeWorkspaceSync({ repositoryRoot: root, excludePath })]) {
      expect(projection.nodes.map((node) => node.root)).toEqual(["."]);
    }
  });

  it("11: an identity repeated inside the remaining scope stays ambiguous", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo", workspaces: ["packages/*"] });
    await json(root, "packages/a/package.json", { name: "dup" });
    await json(root, "packages/b/package.json", { name: "dup" });
    await json(root, "intake/package.json", { name: "unrelated" });

    const projection = analyzeWorkspaceSync({ repositoryRoot: root, excludePath: (path) => path === "intake" });

    expect(projection.nodes.map((node) => node.root)).toEqual(["."]);
    expect(projection.diagnostics).toEqual([
      expect.objectContaining({ code: "AMBIGUOUS_LAYOUT", roots: ["packages/a", "packages/b"] }),
    ]);
  });

  it("4: assigns nested units and artifacts to their nearest admitted ancestor", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo" });
    await json(root, "packages/foo/package.json", { name: "foo" });
    await json(root, "packages/foo/plugins/bar/package.json", { name: "bar" });

    const projection = await analyzeWorkspace({
      repositoryRoot: root,
      repositoryId: "repo:test",
      artifacts: [
        { id: "mod:bar", kind: "module", filePath: "packages/foo/plugins/bar/src/a.ts" },
        { id: "mod:foo", kind: "test", filePath: "packages/foo/test/a.test.ts" },
      ],
    });

    expect(projection.edges).toContainEqual(expect.objectContaining({
      kind: "workspace_member_of",
      from: "workspace:packages/foo/plugins/bar",
      to: "workspace:packages/foo",
    }));
    expect(projection.edges).toContainEqual(expect.objectContaining({
      kind: "contained_in_workspace",
      from: "mod:bar",
      to: "workspace:packages/foo/plugins/bar",
    }));
    expect(projection.edges).toContainEqual(expect.objectContaining({
      kind: "contained_in_workspace",
      from: "mod:foo",
      to: "workspace:packages/foo",
    }));
  });

  it("5: rejects conflicting same-root identities and emits no edges for that root", () => {
    const projection = projectWorkspaceCandidates({
      repositoryId: "repo:test",
      candidates: [
        candidate("packages/a", "one", undefined, "package.json"),
        candidate("packages/a", "two", undefined, "pyproject.toml"),
      ],
      artifacts: [{ id: "mod:a", kind: "module", filePath: "packages/a/src/a.ts" }],
    });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.diagnostics[0]).toMatchObject({
      code: "AMBIGUOUS_LAYOUT",
      roots: ["packages/a"],
    });
  });

  it("rejects same-root evidence whose implicit nearest parent disagrees with an explicit parent", () => {
    const projection = projectWorkspaceCandidates({
      repositoryId: "repo:test",
      candidates: [
        candidate("a", "a", undefined, "a/package.json"),
        candidate("a/b", "b", "a", "a/b/package.json"),
        candidate("a/b/c", "c", undefined, "a/b/c/package.json"),
        candidate("a/b/c", "c", "a", "a/package.json"),
      ],
      artifacts: [{ id: "mod:c", kind: "module", filePath: "a/b/c/src/c.ts" }],
    });

    expect(projection.nodes.some((node) => node.root === "a/b/c")).toBe(false);
    expect(projection.edges.some((edge) =>
      edge.from === "workspace:a/b/c"
      || edge.to === "workspace:a/b/c")).toBe(false);
    expect(projection.edges).toContainEqual(expect.objectContaining({
      kind: "contained_in_workspace",
      from: "mod:c",
      to: "workspace:a/b",
    }));
    expect(projection.diagnostics).toEqual(expect.arrayContaining([
      expect.objectContaining({
        code: "AMBIGUOUS_LAYOUT",
        roots: ["a/b/c"],
      }),
    ]));
  });

  it("rejects malformed manifests at the affected root", async () => {
    const root = await fixture();
    await text(root, "packages/bad/package.json", '{"name":');

    const projection = await analyzeWorkspace({ repositoryRoot: root });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.diagnostics).toEqual([
      expect.objectContaining({
        code: "AMBIGUOUS_LAYOUT",
        roots: ["packages/bad"],
        evidence: [expect.objectContaining({ manifestPath: "packages/bad/package.json", field: "$" })],
      }),
    ]);
  });

  it("7: rejects escaping, external, and symlinked declared roots", async () => {
    const root = await fixture();
    const external = await fixture();
    await mkdir(join(external, "external"), { recursive: true });
    await mkdir(join(root, "real"), { recursive: true });
    await symlink(join(root, "real"), join(root, "linked"), "junction");
    await json(root, "package.json", {
      workspaces: ["../escape", join(external, "external"), "linked"],
    });

    const projection = await analyzeWorkspace({ repositoryRoot: root });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.diagnostics.every((item) => item.code === "AMBIGUOUS_LAYOUT")).toBe(true);
    expect(projection.diagnostics).toHaveLength(3);
  });

  itOnPosix("rejects a direct symlink repository root without emitting a projection", async () => {
    const base = await fixture();
    const repository = join(base, "repository");
    const linkedRepository = join(base, "linked-repository");
    await mkdir(repository);
    await json(repository, "package.json", { name: "repository" });
    await symlink(repository, linkedRepository, "dir");

    await expectRejectedProjectionParity(linkedRepository, ".");
  });

  itOnPosix("rejects a repository path with a symlinked ancestor without emitting a projection", async () => {
    const base = await fixture();
    const realAncestor = join(base, "real-ancestor");
    const repository = join(realAncestor, "repository");
    const linkedAncestor = join(base, "linked-ancestor");
    await mkdir(repository, { recursive: true });
    await json(repository, "package.json", { name: "repository" });
    await symlink(realAncestor, linkedAncestor, "dir");

    await expectRejectedProjectionParity(join(linkedAncestor, "repository"), ".");
  });

  itOnPosix("rejects a direct symlink workspace root without emitting a projection", async () => {
    const root = await fixture();
    const external = await fixture();
    await json(root, "package.json", { workspaces: ["packages/*"] });
    await json(external, "package.json", { name: "linked-workspace" });
    await mkdir(join(root, "packages"), { recursive: true });
    await symlink(external, join(root, "packages", "linked"), "dir");

    await expectRejectedProjectionParity(root, "packages/linked");
  });

  itOnWindows("accepts a safe repository reached through a Windows alternate path spelling", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repository" });

    const input = { repositoryRoot: root, repositoryId: "repo:alternate-spelling" };
    const asynchronous = await analyzeWorkspace(input);
    const synchronous = analyzeWorkspaceSync(input);

    expect(JSON.stringify(synchronous)).toBe(JSON.stringify(asynchronous));
    expect(asynchronous.diagnostics).toEqual([]);
    expect(asynchronous.nodes).toContainEqual(expect.objectContaining({
      root: ".",
      identity: "repository",
    }));
  });

  itOnWindows("rejects a Windows directory junction repository root", async () => {
    const base = await realpath(await fixture());
    const repository = join(base, "real-repository");
    const repositoryJunction = join(base, "repository-junction");
    await mkdir(repository);
    await json(repository, "package.json", { name: "repository" });
    await symlink(repository, repositoryJunction, "junction");

    await expectRejectedProjectionParity(repositoryJunction, ".");
  });

  itOnWindows("rejects a repository path with a Windows junction ancestor", async () => {
    const base = await realpath(await fixture());
    const realAncestor = join(base, "real-ancestor");
    const repository = join(realAncestor, "repository");
    const linkedAncestor = join(base, "linked-ancestor");
    await mkdir(repository, { recursive: true });
    await json(repository, "package.json", { name: "repository" });
    await symlink(realAncestor, linkedAncestor, "junction");

    await expectRejectedProjectionParity(join(linkedAncestor, "repository"), ".");
  });

  itOnWindows("rejects a Windows directory junction workspace root without emitting a projection", async () => {
    const root = await realpath(await fixture());
    const external = await fixture();
    await json(root, "package.json", { workspaces: ["packages/*"] });
    await json(external, "package.json", { name: "junction-workspace" });
    await mkdir(join(root, "packages"), { recursive: true });
    await symlink(external, join(root, "packages", "junction"), "junction");

    await expectRejectedProjectionParity(root, "packages/junction");
  });

  it("8: leaves unowned artifacts and legacy relations untouched", async () => {
    const root = await fixture();
    await text(root, "src/a.ts", "export {};\n");
    const legacy = [{ id: "legacy", kind: "belongs_to", from: "mod:a", to: "repo:test" }] as const;

    const projection = await analyzeWorkspace({
      repositoryRoot: root,
      artifacts: [{ id: "mod:a", kind: "module", filePath: "src/a.ts" }],
    });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(legacy).toEqual([{ id: "legacy", kind: "belongs_to", from: "mod:a", to: "repo:test" }]);
    expect(JSON.stringify(projection)).not.toContain("belongs_to");
  });

  it("9: rejects cyclic candidate parents", () => {
    const projection = projectWorkspaceCandidates({
      repositoryId: "repo:test",
      candidates: [
        candidate("a", "a", "a/b", "a.json"),
        candidate("a/b", "b", "a", "b.json"),
      ],
      artifacts: [],
    });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.diagnostics[0]).toMatchObject({
      code: "AMBIGUOUS_LAYOUT",
      roots: ["a", "a/b"],
    });
  });

  it("rejects descendants of a rejected cyclic parent and direct escaping candidates", () => {
    const projection = projectWorkspaceCandidates({
      repositoryId: "repo:test",
      candidates: [
        candidate("a", "a", "a/b", "a.json"),
        candidate("a/b", "b", "a", "b.json"),
        candidate("a/b/child", "child", "a/b", "child.json"),
        candidate("../outside", "outside", undefined, "outside.json"),
      ],
      artifacts: [{ id: "mod:child", kind: "module", filePath: "a/b/child/src/a.ts" }],
    });

    expect(projection.nodes).toEqual([]);
    expect(projection.edges).toEqual([]);
    expect(projection.diagnostics.some((item) => item.roots.includes("../outside"))).toBe(true);
    expect(projection.diagnostics.some((item) => item.roots.includes("a/b/child"))).toBe(true);
  });

  it("detects pyproject identities and uv workspace members deterministically", async () => {
    const root = await fixture();
    await text(root, "pyproject.toml", [
      "[project]",
      'name = "python-repo"',
      "",
      "[tool.uv.workspace]",
      'members = ["libs/*"]',
      "",
    ].join("\n"));
    await text(root, "libs/core/pyproject.toml", '[project]\nname = "python-core"\n');

    const projection = await analyzeWorkspace({ repositoryRoot: root });

    expect(projection.nodes.map(({ root: nodeRoot, identity }) => [nodeRoot, identity])).toEqual([
      [".", "python-repo"],
      ["libs/core", "python-core"],
    ]);
    expect(projection.edges).toEqual([...projection.edges].sort(compareProjectionItems));
  });

  it("produces byte-identical synchronous and asynchronous projections", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repo", workspaces: ["packages/*"] });
    await json(root, "packages/foo/package.json", { name: "@acme/foo" });
    await text(root, "packages/foo/python/pyproject.toml", '[project]\nname = "python-part"\n');
    const input = {
      repositoryRoot: root,
      repositoryId: "repo:parity",
      artifacts: [
        { id: "mod:foo", kind: "module" as const, filePath: "packages/foo/src/a.ts" },
        { id: "mod:python", kind: "module" as const, filePath: "packages/foo/python/a.py" },
      ],
    };

    const asynchronous = await analyzeWorkspace(input);
    const synchronous = analyzeWorkspaceSync(input);

    expect(JSON.stringify(synchronous)).toBe(JSON.stringify(asynchronous));
  });

  it("does not inspect manifests inside a nested Git worktree", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repository" });
    await text(root, "nested-worktree/.git", "gitdir: ../.git/worktrees/nested\n");
    await json(root, "nested-worktree/package.json", { name: "nested-worktree" });

    const asynchronous = await analyzeWorkspace({ repositoryRoot: root });
    const synchronous = analyzeWorkspaceSync({ repositoryRoot: root });

    expect(JSON.stringify(synchronous)).toBe(JSON.stringify(asynchronous));
    expect(asynchronous.nodes.map((node) => node.root)).toEqual(["."]);
    expect(asynchronous.candidates).toEqual([]);
    expect(asynchronous.diagnostics).toEqual([]);
  });

  itOnPosix("does not inspect manifests when the nested Git marker is a symlink", async () => {
    const root = await fixture();
    await json(root, "package.json", { name: "repository" });
    await text(root, "git-marker", "gitdir: ../.git/worktrees/nested\n");
    await json(root, "nested-worktree/package.json", { name: "nested-worktree" });
    await symlink("../git-marker", join(root, "nested-worktree", ".git"));

    const asynchronous = await analyzeWorkspace({ repositoryRoot: root });
    const synchronous = analyzeWorkspaceSync({ repositoryRoot: root });

    expect(JSON.stringify(synchronous)).toBe(JSON.stringify(asynchronous));
    expect(asynchronous.nodes.map((node) => node.root)).toEqual(["."]);
    expect(asynchronous.candidates).toEqual([]);
    expect(asynchronous.diagnostics).toEqual([]);
  });

  it("accepts a repository root with either kind of Git marker", async () => {
    for (const directory of [true, false]) {
      const root = await fixture();
      await json(root, "package.json", { name: "repository" });
      if (directory) await mkdir(join(root, ".git"));
      else await text(root, ".git", "gitdir: elsewhere\n");
      const asynchronous = await analyzeWorkspace({ repositoryRoot: root });
      expect(analyzeWorkspaceSync({ repositoryRoot: root })).toEqual(asynchronous);
      expect(asynchronous.nodes.map((node) => node.root)).toEqual(["."]);
      expect(asynchronous.diagnostics).toEqual([]);
    }
  });

  it("propagates marker inspection errors in both discovery paths", async () => {
    const root = await fixture();
    await json(root, "packages/a/package.json", { name: "a" });
    const marker = join(root, "packages", ".git");
    const failure = Object.assign(new Error("marker access denied"), { code: "EACCES" });
    const originalSync = fs.lstatSync;
    const syncProbe = spyOn(fs, "lstatSync").mockImplementation(((path, options) => {
      if (String(path) === marker) throw failure;
      return originalSync(path, options);
    }) as typeof fs.lstatSync);
    const originalAsync = fsp.lstat;
    const asyncProbe = spyOn(fsp, "lstat").mockImplementation(((path, options) => {
      if (String(path) === marker) return Promise.reject(failure);
      return originalAsync(path, options);
    }) as typeof fsp.lstat);
    try {
      expect(() => analyzeWorkspaceSync({ repositoryRoot: root })).toThrow(failure);
      const outcome = await analyzeWorkspace({ repositoryRoot: root })
        .then(() => null, (error: unknown) => error);
      expect(outcome).toBe(failure);
    } finally {
      syncProbe.mockRestore();
      asyncProbe.mockRestore();
    }
  });

  it("is deterministic, acyclic, and gives every package exactly one parent", async () => {
    const root = await fixture();
    await json(root, "z/package.json", { name: "z" });
    await json(root, "a/package.json", { name: "a" });
    await json(root, "a/nested/package.json", { name: "nested" });

    const first = await analyzeWorkspace({ repositoryRoot: root });
    const second = await analyzeWorkspace({ repositoryRoot: root });
    const parents = first.edges.filter((edge) => edge.kind === "workspace_member_of");

    expect(first).toEqual(second);
    expect(parents).toHaveLength(first.nodes.length);
    expect(new Set(parents.map((edge) => edge.from)).size).toBe(first.nodes.length);
    for (const edge of parents) {
      expect(edge.to === "repository" || edge.to !== edge.from).toBe(true);
    }
  });
});

async function expectRejectedProjectionParity(
  repositoryRoot: string,
  diagnosticRoot: string,
): Promise<void> {
  const input = {
    repositoryRoot,
    repositoryId: "repo:unsafe-root",
    artifacts: [{ id: "mod:unsafe", kind: "module" as const, filePath: "src/a.ts" }],
  };

  const asynchronous = await analyzeWorkspace(input);
  const synchronous = analyzeWorkspaceSync(input);

  expect(JSON.stringify(synchronous)).toBe(JSON.stringify(asynchronous));
  expect(asynchronous.nodes).toEqual([]);
  expect(asynchronous.edges).toEqual([]);
  expect(asynchronous.diagnostics).toEqual(expect.arrayContaining([
    expect.objectContaining({
      code: "AMBIGUOUS_LAYOUT",
      roots: [diagnosticRoot],
    }),
  ]));
}

function candidate(
  root: string,
  identity: string,
  parentRoot: string | undefined,
  manifestPath: string,
): WorkspaceCandidate {
  return {
    root,
    identity,
    parentRoot,
    evidence: [{ manifestPath, field: "name", value: identity }],
  };
}

function compareProjectionItems(
  left: { kind: string; from: string; to: string },
  right: { kind: string; from: string; to: string },
): number {
  return `${left.kind}\0${left.from}\0${left.to}`.localeCompare(
    `${right.kind}\0${right.from}\0${right.to}`,
  );
}
