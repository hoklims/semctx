import { afterEach, describe, expect, it } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createDefaultConfig, createGlobSelectionConfig, type SemctxConfigV2 } from "@semantic-context/core";
import { initWorkspace } from "@semantic-context/repository-store";
import { indexRepository, runVerify } from "../src";

/**
 * A PR is checked as a committed range against its base, with the index built at the PR head. What
 * the PR removes is therefore absent from the indexed graph, so every guard it deletes, strips or
 * moves has to be recovered from the base commit instead. Each case below is the same change a
 * working-tree check already refuses; a range check must not be the easier path.
 */

const roots: string[] = [];

const MONEY = [
  "/**",
  " * @invariant money-never-negative: amounts must never be negative",
  " */",
  "export function clamp(x: number): number {",
  "  return x < 0 ? 0 : x;",
  "}",
  "",
].join("\n");

const CART = [
  "export interface CartTotal {",
  "  subtotalCents: number;",
  "  taxCents: number;",
  "}",
  "",
].join("\n");

const HELPER = "export function helper(x: number): number {\n  return x + 1;\n}\n";

function git(root: string, ...args: string[]): string {
  const result = Bun.spawnSync(
    ["git", "-c", "user.name=Semctx Test", "-c", "user.email=semctx@example.test", "-c", "commit.gpgsign=false", ...args],
    { cwd: root, stdout: "pipe", stderr: "pipe" },
  );
  if (result.exitCode !== 0) throw new Error(new TextDecoder().decode(result.stderr));
  return new TextDecoder().decode(result.stdout).trim();
}

function write(root: string, path: string, content: string): void {
  mkdirSync(join(root, path, ".."), { recursive: true });
  writeFileSync(join(root, path), content);
}

/** `main` holds a guarded function, an exported interface and an unguarded helper, all untested. */
function repository(money = MONEY): string {
  const root = mkdtempSync(join(tmpdir(), "semctx-removed-guards-"));
  roots.push(root);
  write(root, ".gitignore", ".semctx/\n");
  write(root, "src/money.ts", money);
  write(root, "src/cart.ts", CART);
  write(root, "src/helper.ts", HELPER);
  git(root, "init", "-q", "-b", "main");
  git(root, "add", ".");
  git(root, "commit", "-q", "-m", "base");
  initWorkspace(root, createDefaultConfig(root));
  return root;
}

/** Commit `edit` on a PR branch, index its head, and verify the range against `main`. */
function verifyPullRequest(edit: (root: string) => void, money = MONEY) {
  const root = repository(money);
  git(root, "checkout", "-q", "-b", "pr");
  edit(root);
  git(root, "add", "-A");
  git(root, "commit", "-q", "-m", "pr");
  indexRepository(root, "2026-10-11T10:00:00.000Z");
  return runVerify(root, { kind: "range", base: "main" }).result;
}

const rulesOf = (result: ReturnType<typeof verifyPullRequest>): string[] => result.findings.map((finding) => finding.rule);

afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true });
});

describe("a diff with no content hunks", () => {
  it("names the renamed paths as not compared instead of claiming nothing changed", () => {
    const result = verifyPullRequest((root) => git(root, "mv", "src/cart.ts", "src/cart2.ts"));
    const unknowns = result.unknowns.join("\n");
    expect(unknowns).not.toContain("No changes detected");
    expect(unknowns).toContain("no content hunks");
    expect(unknowns).toContain("src/cart.ts");
  });
});

describe("a pull request that removes a guard", () => {
  it("blocks deleting the file that holds an untested @invariant", () => {
    const result = verifyPullRequest((root) => git(root, "rm", "-q", "src/money.ts"));
    expect(rulesOf(result)).toContain("invariant_touched_without_test");
    expect(result.verdict).toBe("BLOCK");
  });

  it("warns on deleting an exported interface that no test covers", () => {
    const result = verifyPullRequest((root) => write(root, "src/cart.ts", ""));
    expect(rulesOf(result)).toContain("contract_changed_without_test");
    expect(result.verdict).toBe("WARN");
  });

  it("warns on a pure rename of a file that exports an uncovered interface, and does not claim nothing changed", () => {
    const result = verifyPullRequest((root) => git(root, "mv", "src/cart.ts", "src/cart2.ts"));
    expect(rulesOf(result)).toContain("contract_changed_without_test");
    expect(result.verdict).toBe("WARN");
    expect(result.unknowns.join("\n")).not.toContain("No changes detected");
  });

  it("blocks stripping only the invariant marker without changing the declaration", () => {
    const result = verifyPullRequest((root) => write(root, "src/money.ts", MONEY.replace(" * @invariant money-never-negative: amounts must never be negative\n", "")));
    expect(rulesOf(result)).toContain("invariant_touched_without_test");
    expect(result.verdict).toBe("BLOCK");
  });

  it("blocks replacing only the invariant identity without changing the declaration", () => {
    const result = verifyPullRequest((root) => write(root, "src/money.ts", MONEY.replace(
      "money-never-negative: amounts must never be negative",
      "money-finite: amounts must be finite",
    )));
    expect(rulesOf(result)).toContain("invariant_touched_without_test");
    expect(result.verdict).toBe("BLOCK");
    expect(result.unknowns.join("\n")).toContain("money-never-negative");
    expect(result.unknowns.join("\n")).not.toContain("[money-finite]");
  });

  it("blocks losing one invariant even when another original identity survives", () => {
    const twoGuards = MONEY.replace(" */", " * @invariant money-finite: amounts must be finite\n */");
    const result = verifyPullRequest((root) => write(root, "src/money.ts", twoGuards.replace(
      " * @invariant money-never-negative: amounts must never be negative\n",
      "",
    )), twoGuards);
    expect(rulesOf(result)).toContain("invariant_touched_without_test");
    expect(result.verdict).toBe("BLOCK");
    expect(result.unknowns.join("\n")).toContain("[money-never-negative]");
    expect(result.unknowns.join("\n")).not.toContain("[money-never-negative, money-finite]");
  });

  it("blocks stripping only a security marker without changing the declaration", () => {
    const root = repository();
    write(root, "src/money.ts", MONEY.replace("@invariant money-never-negative: amounts must never be negative", "@tag security"));
    git(root, "add", "src/money.ts");
    git(root, "commit", "-q", "-m", "security base");
    git(root, "checkout", "-q", "-b", "pr");
    write(root, "src/money.ts", MONEY.replace(" * @invariant money-never-negative: amounts must never be negative\n", ""));
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "remove security");
    indexRepository(root, "2026-10-11T10:00:00.000Z");
    const result = runVerify(root, { kind: "range", base: "main" }).result;
    expect(rulesOf(result)).toContain("security_surface_without_verification");
    expect(result.verdict).toBe("BLOCK");
  });

  it("keeps security distinct from a replacement critical tag", () => {
    const security = MONEY.replace("@invariant money-never-negative: amounts must never be negative", "@tag security");
    const result = verifyPullRequest((root) => write(root, "src/money.ts", security.replace("@tag security", "@tag critical")), security);
    expect(rulesOf(result)).toContain("security_surface_without_verification");
    expect(rulesOf(result)).not.toContain("invariant_touched_without_test");
    expect(result.verdict).toBe("BLOCK");
  });

  it("blocks stripping the @invariant marker while changing the body", () => {
    const result = verifyPullRequest((root) =>
      write(root, "src/money.ts", "export function clamp(x: number): number {\n  return x;\n}\n"));
    expect(rulesOf(result)).toContain("invariant_touched_without_test");
    expect(result.verdict).toBe("BLOCK");
  });
});

describe("a pull request that must keep passing", () => {
  it("still blocks a body change under a surviving @invariant", () => {
    const result = verifyPullRequest((root) => write(root, "src/money.ts", MONEY.replace("? 0 : x", "? 1 : x")));
    expect(result.verdict).toBe("BLOCK");
  });

  it("preserves an unchanged invariant when an unrelated marker is added", () => {
    const result = verifyPullRequest((root) => write(root, "src/money.ts", MONEY.replace(
      " */",
      " * @tag accounting\n */",
    )));
    expect(result.findings).toEqual([]);
    expect(result.verdict).toBe("PASS");
  });

  it("preserves the same canonical invariant identity across a statement-only edit", () => {
    const result = verifyPullRequest((root) => write(root, "src/money.ts", MONEY.replace(
      "amounts must never be negative",
      "amounts remain nonnegative",
    )));
    expect(result.findings).toEqual([]);
    expect(result.verdict).toBe("PASS");
  });

  it("passes an invariant identity replacement when the same PR adds a covering test", () => {
    const result = verifyPullRequest((root) => {
      write(root, "src/money.ts", MONEY.replace(
        "money-never-negative: amounts must never be negative",
        "money-finite: amounts must be finite",
      ));
      write(
        root,
        "test/money.test.ts",
        'import { expect, test } from "bun:test";\nimport { clamp } from "../src/money";\ntest("clamp", () => expect(clamp(-1)).toBe(0));\n',
      );
    });
    expect(result.findings).toEqual([]);
    expect(result.verdict).toBe("PASS");
  });

  it("passes deleting an unguarded function that is not an exported contract", () => {
    const result = verifyPullRequest((root) => git(root, "rm", "-q", "src/helper.ts"));
    expect(result.verdict).toBe("PASS");
  });

  it("passes changing a guarded body when the same PR adds a test that imports it", () => {
    const result = verifyPullRequest((root) => {
      write(root, "src/money.ts", MONEY.replace("? 0 : x", "? 1 : x"));
      write(
        root,
        "test/money.test.ts",
        'import { expect, test } from "bun:test";\nimport { clamp } from "../src/money";\ntest("clamp", () => expect(clamp(-1)).toBe(1));\n',
      );
    });
    expect(result.verdict).toBe("PASS");
  });

  it("passes a pure addition", () => {
    const result = verifyPullRequest((root) => write(root, "src/extra.ts", "export function extra(): number {\n  return 3;\n}\n"));
    expect(result.verdict).toBe("PASS");
  });
});

describe("v2 globs-v1 deleted and renamed paths after reindex", () => {
  function v2Repository(python: "on" | "off" = "on"): string {
    const root = mkdtempSync(join(tmpdir(), "semctx-v2-removed-"));
    roots.push(root);
    write(root, ".gitignore", ".semctx/\n");
    write(root, "src/money.ts", MONEY);
    write(root, "src/cart.ts", CART);
    write(root, "src/helper.ts", HELPER);
    write(root, "src/job.py", "def run_job():\n    return 1\n");
    write(root, "docs/guide.md", "---\ntype: doc\n---\n# Guide\n");
    write(root, "migrations/001_init.sql", "CREATE TABLE orders (id INTEGER PRIMARY KEY);\n");
    write(root, "README.txt", "excluded readme\n");
    git(root, "init", "-q", "-b", "main");
    git(root, "add", ".");
    git(root, "commit", "-q", "-m", "v2 base");
    const config: SemctxConfigV2 = {
      ...createGlobSelectionConfig(root),
      include: ["src/**/*.{ts,js,py}", "docs/**/*.md", "migrations/**/*.sql"],
      exclude: ["discard/**"],
      docsDirs: ["docs"],
      languages: {
        typescript: "on",
        javascript: "on",
        python,
        markdown: "on",
        sql: "on",
      },
    };
    initWorkspace(root, config);
    indexRepository(root, "2026-10-11T10:00:00.000Z");
    return root;
  }

  function verifyV2Range(edit: (root: string) => void, python: "on" | "off" = "on") {
    const root = v2Repository(python);
    git(root, "checkout", "-q", "-b", "pr");
    edit(root);
    git(root, "add", "-A");
    git(root, "commit", "-q", "-m", "pr");
    indexRepository(root, "2026-10-11T10:01:00.000Z");
    return runVerify(root, { kind: "range", base: "main" }).result;
  }

  it("warns instead of blocking when deleting an unguarded TS file in range and working-tree after reindex", () => {
    const rangeResult = verifyV2Range((root) => git(root, "rm", "-q", "src/helper.ts"));
    expect(rangeResult.verdict).toBe("WARN");
    expect(rangeResult.findings.some((f) => f.severity === "block")).toBe(false);

    const wtRoot = v2Repository();
    git(wtRoot, "rm", "-q", "src/helper.ts");
    indexRepository(wtRoot, "2026-10-11T10:01:00.000Z");
    const wtResult = runVerify(wtRoot, { kind: "working-tree" }).result;
    expect(wtResult.verdict).toBe("WARN");
    expect(wtResult.findings.some((f) => f.severity === "block")).toBe(false);
  }, 20_000);

  it("blocks deleting a file with @invariant on invariant_touched_without_test rather than blocking analysis_scope_incomplete", () => {
    const result = verifyV2Range((root) => git(root, "rm", "-q", "src/money.ts"));
    expect(result.verdict).toBe("BLOCK");
    expect(result.findings.some((f) => f.rule === "invariant_touched_without_test" && f.severity === "block")).toBe(true);
    expect(result.findings.some((f) => f.rule === "analysis_scope_incomplete" && f.severity === "block")).toBe(false);
  }, 20_000);

  it("warns without false blocks on git mv across TS, Python, Markdown, and SQL after reindex", () => {
    const result = verifyV2Range((root) => {
      git(root, "mv", "src/cart.ts", "src/cart2.ts");
      git(root, "mv", "src/job.py", "src/job2.py");
      git(root, "mv", "docs/guide.md", "docs/guide2.md");
      git(root, "mv", "migrations/001_init.sql", "migrations/002_init.sql");
    });
    expect(result.verdict).toBe("WARN");
    expect(result.findings.some((f) => f.rule === "contract_changed_without_test")).toBe(true);
    expect(result.findings.some((f) => f.severity === "block")).toBe(false);
  }, 20_000);

  it("passes deleting an excluded file (README.txt) after reindex", () => {
    const result = verifyV2Range((root) => git(root, "rm", "-q", "README.txt"));
    expect(result.verdict).toBe("PASS");
    expect(result.findings).toEqual([]);
  }, 20_000);

  it("fails closed when deleting a disabled-language file, renaming to an excluded path, or verifying a provided patch", () => {
    const disabledDelete = verifyV2Range((root) => git(root, "rm", "-q", "src/job.py"), "off");
    expect(disabledDelete.verdict).toBe("BLOCK");
    expect(disabledDelete.findings.some((f) => f.rule === "analysis_scope_incomplete" && f.severity === "block")).toBe(true);

    const renameToExcluded = verifyV2Range((root) => {
      mkdirSync(join(root, "discard"), { recursive: true });
      git(root, "mv", "src/helper.ts", "discard/helper.ts");
    });
    expect(renameToExcluded.verdict).toBe("BLOCK");
    expect(renameToExcluded.findings.some((f) => f.rule === "analysis_scope_incomplete" && f.severity === "block")).toBe(true);

    const root = v2Repository();
    git(root, "rm", "-q", "src/helper.ts");
    git(root, "commit", "-q", "-m", "delete helper");
    indexRepository(root, "2026-10-11T10:01:00.000Z");
    const provided = runVerify(root, {
      kind: "provided",
      head: "HEAD",
      diffText: [
        "diff --git a/src/helper.ts b/src/helper.ts",
        "deleted file mode 100644",
        "index 1111111..0000000",
        "--- a/src/helper.ts",
        "+++ /dev/null",
        "@@ -1,3 +0,0 @@",
        "-export function helper(x: number): number {",
        "-  return x + 1;",
        "-}",
        "",
      ].join("\n"),
    }).result;
    expect(provided.verdict).toBe("BLOCK");
    expect(provided.findings.some((f) => f.rule === "index_binding_stale" && f.severity === "block")).toBe(true);
  }, 20_000);

  it("blocks with index_binding_stale when a git rm --cached file remains on disk or staged sources diverge from working tree", () => {
    // 1) git rm --cached leaves a modified copy on disk -> BLOCK (index_binding_stale), never WARN/PASS.
    const cachedRoot = v2Repository();
    git(cachedRoot, "rm", "--cached", "-q", "src/helper.ts");
    write(cachedRoot, "src/helper.ts", "export function helper(x: number): number {\n  return x + 99;\n}\n");
    indexRepository(cachedRoot, "2026-10-11T10:01:00.000Z");
    const cachedResult = runVerify(cachedRoot, { kind: "staged" }).result;
    expect(cachedResult.verdict).toBe("BLOCK");
    expect(cachedResult.findings.some((f) => f.rule === "index_binding_stale" && f.severity === "block")).toBe(true);

    // 2) Staged deletion with unrelated working-tree divergence -> BLOCK (index_binding_stale).
    const divergedRoot = v2Repository();
    git(divergedRoot, "rm", "-q", "src/helper.ts");
    write(divergedRoot, "src/cart.ts", `${CART}// unstaged working-tree edit\n`);
    indexRepository(divergedRoot, "2026-10-11T10:01:00.000Z");
    const divergedResult = runVerify(divergedRoot, { kind: "staged" }).result;
    expect(divergedResult.verdict).toBe("BLOCK");
    expect(divergedResult.findings.some((f) => f.rule === "index_binding_stale" && f.severity === "block")).toBe(true);
  }, 20_000);
});
