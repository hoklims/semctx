import { runPluginDeliveryQuery } from "../src/plugin-delivery";
import { describe, expect, spyOn, test } from "bun:test";
import * as fs from "node:fs";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  rmSync,
  symlinkSync,
  truncateSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import {
  codexPluginManifestIdentity,
  PLUGIN_DELIVERY_MAX_BUNDLE_BYTES,
  PLUGIN_DELIVERY_MAX_MANIFEST_BYTES,
  PLUGIN_DELIVERY_RELEASE_URL,
  PLUGIN_RUNTIME_BUNDLES,
  isCanonicalClaudeMarketplaceSource,
  isHostInterfaceUnsupportedFailure,
  pluginDeliveryStatus,
  readClaudePluginMetadataInventory,
  resolveClaudePluginHome,
  readConfinedFile,
  type InstalledPayloadProbe,
  type MarketplaceSnapshotProbe,
  type PluginDeliveryDependencies,
  type PluginDeliveryHost,
  type PluginDeliveryQueryOutcome,
  type PluginDeliveryReportV2,
  type PublicReleaseBundleWitnesses,
  type PublicReleaseProbe,
} from "../src/plugin-delivery";

/**
 * The measured 2026-08-10 state this contract exists for: `main` carries one commit more than the
 * public `stable` release while both declare the same SemVer. Nothing below may collapse those.
 */
const MAIN_COMMIT = "1acf1f14a5fb76a66e9686ba284081c29dd838d8";
const STABLE_COMMIT = "0173f8938facc1f1e91b25cba2275f838a1eba3a";
const RELEASE_VERSION = "0.1.17";
const PHYSICAL_TEMPORARY_ROOT = realpathSync.native(tmpdir());

// Absolute on every platform. Synthetic child trees are not created; fake probes provide their payloads.
const CODEX_HOME = join(PHYSICAL_TEMPORARY_ROOT, "semctx-fake-codex-delivery");
const CODEX_MARKETPLACE_ROOT = join(CODEX_HOME, ".tmp", "marketplaces", "semctx-stable");
const CODEX_CACHE_ROOT = join(CODEX_HOME, "plugins", "cache", "semctx-stable", "semctx-control");
const CODEX_CACHE_PATH = join(CODEX_CACHE_ROOT, RELEASE_VERSION);
const CLAUDE_HOME = join(PHYSICAL_TEMPORARY_ROOT, "semctx-fake-claude-delivery");
const CLAUDE_MARKETPLACE_ROOT = join(CLAUDE_HOME, "plugins", "marketplaces", "semctx-stable");
const CLAUDE_CACHE_ROOT = join(CLAUDE_HOME, "plugins", "cache", "semctx-stable", "semctx");
const CLAUDE_CACHE_PATH = join(CLAUDE_CACHE_ROOT, RELEASE_VERSION);

const SEMCTX_SOURCE = "https://github.com/hoklims/semctx.git";
/** Stands in for a user's own project: the diagnostic inspects it, it never authorises anything. */
const CONSUMER_ROOT = join(PHYSICAL_TEMPORARY_ROOT, "semctx-consumer-project");

/** Every command the diagnostic is allowed to run. Anything else is a mutation of user state. */
const READ_ONLY_QUERIES = [
  "codex --version",
  "codex plugin marketplace list --json",
  "codex plugin list --json",
  "claude --version",
  "claude plugin marketplace list --json",
  "claude plugin list --json",
];

/** Verbs that change installed plugin state; none may ever appear in a recorded command. */
const MUTATING_VERBS = [
  "add",
  "install",
  "update",
  "upgrade",
  "remove",
  "uninstall",
  "enable",
  "disable",
  "promote",
  "publish",
  "push",
  "fetch",
];

interface FakeOptions {
  codexDetected?: boolean;
  claudeDetected?: boolean;
  codexMarketplaces?: unknown;
  codexPlugins?: unknown;
  claudeMarketplaces?: unknown;
  claudePlugins?: unknown;
  /** Marketplace snapshot, keyed by absolute marketplace root. */
  snapshots?: Record<string, Partial<MarketplaceSnapshotProbe> | null>;
  /** Installed cache payload, keyed by absolute cache path. */
  installed?: Record<string, Partial<InstalledPayloadProbe> | null>;
  hostHomes?: Partial<Record<PluginDeliveryHost, string | null>>;
  publicRelease?: Partial<PublicReleaseProbe> & Record<string, unknown>;
  scope?: Parameters<typeof pluginDeliveryStatus>[0]["scope"];
  /** Per-command outcome overrides, keyed by the joined argv. */
  queryOutcomes?: Record<string, Partial<{ code: number; out: string; err: string; timedOut: boolean; truncated: boolean }>>;
  repositoryChannel?: ReturnType<PluginDeliveryDependencies["readRepositoryChannel"]>;
  sessions?: Partial<Record<PluginDeliveryHost, ReturnType<PluginDeliveryDependencies["observeSessionVersion"]>>>;
  claudeMetadata?: ReturnType<NonNullable<PluginDeliveryDependencies["readClaudePluginMetadata"]>>;
  failQuery?: string;
}

/**
 * The subcommand of a Git argv, past the top-level options. `-c key=value` pairs are skipped as a
 * pair: their value does not start with `-`, so a naive scan would read the configuration as the
 * verb and mistake a hardened `fetch` for something else entirely.
 */
function gitVerb(argv: readonly string[]): string {
  for (let index = 1; index < argv.length; index += 1) {
    const argument = argv[index] ?? "";
    if (argument === "-c") {
      index += 1;
      continue;
    }
    if (!argument.startsWith("-")) return argument;
  }
  return "";
}

/** Digests standing in for the split runtime; equal on both sides means proven-identical bytes. */
function digests(overrides: Record<string, string | null> = {}): Record<string, string | null> {
  const bundles: Record<string, string | null> = {};
  for (const name of PLUGIN_RUNTIME_BUNDLES) bundles[name] = `${name}-digest`;
  return { ...bundles, ...overrides };
}

/**
 * Release-side witnesses. A coherent release ships the same split runtime to both host plugins, so
 * the default carries one record per host with identical contents; a test that wants a divergent
 * release states it explicitly.
 */
function witnesses(overrides: Record<string, string | null> = {}): PublicReleaseBundleWitnesses {
  return { codex: digests(overrides), claude: digests(overrides) };
}

function snapshotProbe(overrides: Partial<MarketplaceSnapshotProbe> = {}): MarketplaceSnapshotProbe {
  const version = overrides.version === undefined ? RELEASE_VERSION : overrides.version;
  return {
    pluginIdentity: Object.prototype.hasOwnProperty.call(overrides, "pluginIdentity")
      ? overrides.pluginIdentity ?? null
      : version === null ? null : { name: "semctx-control", version },
    commit: STABLE_COMMIT,
    ref: "stable",
    source: SEMCTX_SOURCE,
    version: RELEASE_VERSION,
    bundles: digests(),
    ...overrides,
  };
}

function installedProbe(overrides: Partial<InstalledPayloadProbe> = {}): InstalledPayloadProbe {
  const version = overrides.version === undefined ? RELEASE_VERSION : overrides.version;
  return {
    pluginIdentity: Object.prototype.hasOwnProperty.call(overrides, "pluginIdentity")
      ? overrides.pluginIdentity ?? null
      : version === null ? null : { name: "semctx-control", version },
    version,
    bundles: digests(),
    ...overrides,
  };
}

function codexMarketplaces(overrides: Record<string, unknown> = {}): unknown {
  return {
    marketplaces: [
      {
        name: "semctx-stable",
        root: CODEX_MARKETPLACE_ROOT,
        marketplaceSource: { sourceType: "git", source: SEMCTX_SOURCE },
        ...overrides,
      },
    ],
  };
}

function codexPlugins(overrides: Record<string, unknown> = {}): unknown {
  return {
    installed: [
      {
        pluginId: "semctx-control@semctx-stable",
        name: "semctx-control",
        marketplaceName: "semctx-stable",
        version: RELEASE_VERSION,
        installed: true,
        enabled: true,
        source: { source: "local", path: `${CODEX_MARKETPLACE_ROOT}/plugins/semctx-control` },
        marketplaceSource: { sourceType: "git", source: SEMCTX_SOURCE },
        ...overrides,
      },
    ],
  };
}

function claudeMarketplaces(overrides: Record<string, unknown> = {}): unknown {
  return [
    {
      name: "semctx-stable",
      source: "github",
      repo: "hoklims/semctx",
      ref: "stable",
      installLocation: CLAUDE_MARKETPLACE_ROOT,
      ...overrides,
    },
  ];
}

function claudePlugins(overrides: Record<string, unknown> = {}): unknown {
  return [
    {
      id: "semctx@semctx-stable",
      version: RELEASE_VERSION,
      scope: "user",
      enabled: true,
      installPath: CLAUDE_CACHE_PATH,
      ...overrides,
    },
  ];
}

function fakeDependencies(
  options: FakeOptions = {},
): PluginDeliveryDependencies & { queries: string[][] } {
  const queries: string[][] = [];
  const ok = (out: string): { code: number; out: string; err: string } => ({ code: 0, out, err: "" });

  return {
    queries,
    ...(Object.prototype.hasOwnProperty.call(options, "claudeMetadata")
      ? {
          readClaudePluginMetadata: () => options.claudeMetadata ?? null,
        }
      : {}),
    runQuery(command, _cwd) {
      const argv = [...command];
      queries.push(argv);
      const joined = argv.join(" ");
      const override = options.queryOutcomes?.[joined];
      if (override !== undefined) {
        return { code: 1, out: "", err: "", ...override };
      }
      if (joined === options.failQuery) {
        return { code: 1, out: "", err: "injected query failure" };
      }
      if (joined === "codex --version") {
        return options.codexDetected === false
          ? { code: 1, out: "", err: "codex not found" }
          : ok("codex-cli 0.144.6\n");
      }
      if (joined === "claude --version") {
        return options.claudeDetected === false
          ? { code: 1, out: "", err: "claude not found" }
          : ok("2.1.220\n");
      }
      if (joined === "codex plugin marketplace list --json") {
        return ok(JSON.stringify(options.codexMarketplaces ?? codexMarketplaces()));
      }
      if (joined === "codex plugin list --json") {
        return ok(JSON.stringify(options.codexPlugins ?? codexPlugins()));
      }
      if (joined === "claude plugin marketplace list --json") {
        return ok(JSON.stringify(options.claudeMarketplaces ?? claudeMarketplaces()));
      }
      if (joined === "claude plugin list --json") {
        return ok(JSON.stringify(options.claudePlugins ?? claudePlugins()));
      }
      throw new Error(`unexpected query: ${joined}`);
    },
    readMarketplaceSnapshot(_host, root) {
      const defaults: Record<string, Partial<MarketplaceSnapshotProbe>> = {
        [CODEX_MARKETPLACE_ROOT]: {},
        [CLAUDE_MARKETPLACE_ROOT]: {},
      };
      const found = (options.snapshots ?? defaults)[root];
      return found === undefined || found === null ? null : snapshotProbe(found);
    },
    readInstalledPayload(_host, path) {
      const defaults: Record<string, Partial<InstalledPayloadProbe>> = {
        [CODEX_CACHE_PATH]: {},
        [CLAUDE_CACHE_PATH]: {},
      };
      const found = (options.installed ?? defaults)[path];
      return found === undefined || found === null ? null : installedProbe(found);
    },
    resolveHostHome(host) {
      const configured = options.hostHomes?.[host];
      if (configured !== undefined) return configured;
      return host === "codex" ? CODEX_HOME : CLAUDE_HOME;
    },
    readRepositoryChannel(_root) {
      return options.repositoryChannel ?? { commit: MAIN_COMMIT, originIsSemctx: true };
    },
    resolvePublicRelease(_root) {
      return {
        authority: "attested-release",
        status: "resolved",
        version: RELEASE_VERSION,
        commit: STABLE_COMMIT,
        source: "attested-public-release",
        reasons: [],
        bundles: witnesses(),
        ...(options.publicRelease ?? {}),
      } as PublicReleaseProbe;
    },
    observeSessionVersion(host) {
      return options.sessions?.[host] ?? {
        status: "observed",
        version: RELEASE_VERSION,
        reason: null,
      };
    },
  };
}

function statusOf(options: FakeOptions = {}): PluginDeliveryReportV2 {
  return pluginDeliveryStatus(
    {
      repositoryRoot: "/work/project",
      version: RELEASE_VERSION,
      ...(options.scope === undefined ? {} : { scope: options.scope }),
    },
    fakeDependencies(options),
  );
}

describe("isHostInterfaceUnsupportedFailure — closed recognition, shared with the installer", () => {
  test("recognizes a clap-style unexpected-argument rejection", () => {
    expect(isHostInterfaceUnsupportedFailure({
      code: 2,
      out: "",
      err: "error: unexpected argument 'marketplace' found\n\nUsage: codex plugin <COMMAND>\n",
    })).toBe(true);
  });

  test("recognizes an unrecognized-subcommand rejection", () => {
    expect(isHostInterfaceUnsupportedFailure({
      code: 2,
      out: "",
      err: "error: unrecognized subcommand 'marketplace'",
    })).toBe(true);
  });

  test("recognizes a Claude-style unknown-command rejection", () => {
    expect(isHostInterfaceUnsupportedFailure({
      code: 1, out: "", err: "error: unknown command 'plugin'\r\n",
    })).toBe(true);
    expect(isHostInterfaceUnsupportedFailure({
      code: 1, out: "", err: "error: unknown command 'login'\n",
    })).toBe(false);
  });

  test("never recognizes a successful outcome, whatever its text", () => {
    expect(isHostInterfaceUnsupportedFailure({
      code: 0,
      out: "",
      err: "error: unexpected argument 'marketplace' found",
    })).toBe(false);
  });

  test("never recognizes an arbitrary failure text as an interface incompatibility", () => {
    expect(isHostInterfaceUnsupportedFailure({ code: 1, out: "", err: "permission denied" })).toBe(false);
    expect(isHostInterfaceUnsupportedFailure({ code: 1, out: "", err: "connection timed out" })).toBe(false);
  });

  test("never recognizes a rejection naming a token this diagnostic never queried", () => {
    expect(isHostInterfaceUnsupportedFailure({
      code: 2,
      out: "",
      err: "error: unexpected argument 'foobar' found",
    })).toBe(false);
    expect(isHostInterfaceUnsupportedFailure({
      code: 2,
      out: "",
      err: "error: unrecognized subcommand 'status'",
    })).toBe(false);
  });

  test("never recognizes a quoted parser message embedded inside a larger generic error line", () => {
    expect(isHostInterfaceUnsupportedFailure({
      code: 1,
      out: "",
      err: "warning: legacy mode; error: unexpected argument 'marketplace' found; retrying",
    })).toBe(false);
  });
});

test("Claude Git source normalization preserves identities across large slash runs", () => {
  const slashRun = "/".repeat(100_000);
  expect(isCanonicalClaudeMarketplaceSource(
    "git",
    `https://github.com/hoklims/semctx.git${slashRun}`,
  )).toBe(true);
  expect(isCanonicalClaudeMarketplaceSource(
    "git",
    `https://github.com/hoklims/semctx${slashRun}x`,
  )).toBe(false);
  expect(isCanonicalClaudeMarketplaceSource("github", "hoklims/semctx")).toBe(true);
  expect(isCanonicalClaudeMarketplaceSource("git", "hoklims/semctx")).toBe(false);
}, 30_000);

describe("plugin delivery — five distinct layers", () => {
  test("uses declarative Claude metadata without launching Claude plugin inventory commands", () => {
    const dependencies = fakeDependencies({
      scope: "claude",
      claudeMetadata: {
        marketplaces: claudeMarketplaces() as Record<string, unknown>[],
        plugins: claudePlugins() as Record<string, unknown>[],
        settingsValid: true,
        effectiveEnablement: {},
      },
    });
    const report = pluginDeliveryStatus(
      { repositoryRoot: "/work/project", version: RELEASE_VERSION, scope: "claude" },
      dependencies,
    );

    expect(report.hosts.claude.installed.installed).toBe(true);
    expect(dependencies.queries.filter((command) => command[0] === "claude")).toEqual([
      ["claude", "--version"],
    ]);
  });

  test("declarative local sources never impersonate the canonical Git marketplace", () => {
    const directoryReport = statusOf({
      scope: "claude",
      claudeMetadata: {
        marketplaces: [{
          name: "semctx-stable",
          sourceKind: "directory",
          path: "hoklims/semctx",
          ref: "stable",
          installLocation: CLAUDE_MARKETPLACE_ROOT,
        }],
        plugins: claudePlugins() as Record<string, unknown>[],
        settingsValid: true,
        effectiveEnablement: {},
      },
    });

    expect(directoryReport.hosts.claude.marketplace.source).toBe("hoklims/semctx");
    expect(directoryReport.hosts.claude.marketplace.matchesSemctx).toBe(false);
    expect(directoryReport.hosts.claude.reasons).toContain("MARKETPLACE_SOURCE_MISMATCH");

    const relativeGitReport = statusOf({
      scope: "claude",
      claudeMetadata: {
        marketplaces: [{
          name: "semctx-stable",
          sourceKind: "git",
          repo: "hoklims/semctx",
          ref: "stable",
          installLocation: CLAUDE_MARKETPLACE_ROOT,
        }],
        plugins: claudePlugins() as Record<string, unknown>[],
        settingsValid: true,
        effectiveEnablement: {},
      },
    });
    expect(relativeGitReport.hosts.claude.marketplace.matchesSemctx).toBe(false);
    expect(relativeGitReport.hosts.claude.reasons).toContain("MARKETPLACE_SOURCE_MISMATCH");

    for (const marketplace of [
      { name: "semctx-stable", sourceKind: "github", repo: "hoklims/semctx\0" },
      { name: "semctx-stable", sourceKind: "git", repo: "https://github.com/hoklims/sem\nctx.git" },
    ]) {
      const malformedReport = statusOf({
        scope: "claude",
        claudeMetadata: {
          marketplaces: [marketplace],
          plugins: claudePlugins() as Record<string, unknown>[],
          settingsValid: true,
          effectiveEnablement: {},
        },
      });
      expect(malformedReport.hosts.claude.marketplace.matchesSemctx).toBe(false);
      expect(malformedReport.hosts.claude.reasons).toContain("MARKETPLACE_SOURCE_MISMATCH");
    }
  });

  test("uses raw Claude filesystem identities for snapshot and cache reads", () => {
    const suffixes = process.platform === "win32" ? ["\u00a0"] : [" ", "\u00a0"];
    for (const suffix of suffixes) {
      const rawMarketplace = `${CLAUDE_MARKETPLACE_ROOT}${suffix}`;
      const rawCache = `${CLAUDE_CACHE_PATH}${suffix}`;
      const report = statusOf({
        scope: "claude",
        claudeMetadata: {
          marketplaces: [{
            name: "semctx-stable",
            sourceKind: "github",
            repo: "hoklims/semctx",
            ref: "stable",
            installLocation: rawMarketplace,
          }],
          plugins: [{
            id: "semctx@semctx-stable",
            scope: "user",
            enabled: true,
            version: RELEASE_VERSION,
            installPath: rawCache,
          }],
          settingsValid: true,
          effectiveEnablement: {},
        },
        snapshots: {
          [rawMarketplace]: {},
          [CLAUDE_MARKETPLACE_ROOT]: {},
        },
        installed: {
          [rawCache]: { version: "0.1.16" },
          [CLAUDE_CACHE_PATH]: {},
        },
      });

      expect(report.hosts.claude.installed.version).toBe("0.1.16");
      expect(report.hosts.claude.verdict).toBe("UPDATE_AVAILABLE");
      expect(report.hosts.claude.reasons).toContain("INSTALLED_CACHE_BEHIND_SNAPSHOT");
    }
  });

  test("Codex cache lookup validates the raw version identity before reading a payload", () => {
    const inspect = (rawVersion: string) => {
      const dependencies = fakeDependencies({
        scope: "codex",
        codexPlugins: codexPlugins({ version: rawVersion }),
      });
      const payloadReads: string[] = [];
      dependencies.readInstalledPayload = (_host, path) => {
        payloadReads.push(path);
        return installedProbe();
      };
      const report = pluginDeliveryStatus(
        { repositoryRoot: "/work/project", version: RELEASE_VERSION, scope: "codex" },
        dependencies,
      );
      return {
        rawVersion,
        payloadReads,
        path: report.hosts.codex.installed.path,
        version: report.hosts.codex.installed.version,
        verdict: report.hosts.codex.verdict,
        reasons: report.hosts.codex.reasons,
      };
    };

    expect(["0.1.17 ", "0.1.17\u00a0", "0.1.17\n", "0.1.17"].map(inspect)).toEqual([
      {
        rawVersion: "0.1.17 ",
        payloadReads: [],
        path: null,
        version: null,
        verdict: "UNKNOWN",
        reasons: ["INSTALLED_CACHE_UNREADABLE"],
      },
      {
        rawVersion: "0.1.17\u00a0",
        payloadReads: [],
        path: null,
        version: null,
        verdict: "UNKNOWN",
        reasons: ["INSTALLED_CACHE_UNREADABLE"],
      },
      {
        rawVersion: "0.1.17\n",
        payloadReads: [],
        path: null,
        version: null,
        verdict: "UNKNOWN",
        reasons: ["INSTALLED_CACHE_UNREADABLE"],
      },
      {
        rawVersion: "0.1.17",
        payloadReads: [CODEX_CACHE_PATH],
        path: CODEX_CACHE_PATH,
        version: RELEASE_VERSION,
        verdict: "UP_TO_DATE",
        reasons: [],
      },
    ]);
  });

  test("legacy Claude marketplace shapes use the shared raw source matcher", () => {
    for (const marketplace of [
      { name: "semctx-stable", source: "git", repo: "hoklims/semctx" },
      { name: "semctx-stable", source: "future", repo: "hoklims/semctx" },
      { name: "semctx-stable", repo: "hoklims/semctx " },
      { name: "semctx-stable", source: null, repo: "hoklims/semctx" },
      { name: "semctx-stable", source: "", repo: "hoklims/semctx" },
      { name: "semctx-stable", source: 7, repo: "hoklims/semctx" },
      { name: "semctx-stable", source: "github\n", repo: "hoklims/semctx" },
      { name: "semctx-stable", sourceKind: "github", source: "git", repo: "hoklims/semctx" },
    ]) {
      const report = statusOf({ scope: "claude", claudeMarketplaces: [marketplace] });
      expect(report.hosts.claude.marketplace.matchesSemctx).toBe(false);
      expect(report.hosts.claude.verdict).toBe("UNKNOWN");
      expect(report.hosts.claude.reasons).toContain("MARKETPLACE_SOURCE_MISMATCH");
    }

    const documentedLegacy = statusOf({
      scope: "claude",
      claudeMarketplaces: [{ name: "semctx-stable", repo: "hoklims/semctx", ref: "stable" }],
    });
    expect(documentedLegacy.hosts.claude.marketplace.matchesSemctx).toBe(true);
    const documentedLegacyGit = statusOf({
      scope: "claude",
      claudeMarketplaces: [{ name: "semctx-stable", repo: SEMCTX_SOURCE, ref: "stable" }],
    });
    expect(documentedLegacyGit.hosts.claude.marketplace.matchesSemctx).toBe(true);
    const matchingDualKind = statusOf({
      scope: "claude",
      claudeMarketplaces: [{
        name: "semctx-stable",
        sourceKind: "github",
        source: "github",
        repo: "hoklims/semctx",
        ref: "stable",
      }],
    });
    expect(matchingDualKind.hosts.claude.marketplace.matchesSemctx).toBe(true);
  });

  test("emits a versioned, deterministic contract envelope", () => {
    const report = statusOf();

    expect(report.schemaVersion).toBe(2);
    expect(report.kind).toBe("plugin_delivery_status");
    // Determinism: two evaluations of identical evidence are byte-identical.
    expect(JSON.stringify(statusOf())).toBe(JSON.stringify(report));
  });

  test("reports a fully converged state as UP_TO_DATE", () => {
    const report = statusOf();

    expect(report.verdict).toBe("UP_TO_DATE");
    expect(report.hosts.codex.verdict).toBe("UP_TO_DATE");
    expect(report.hosts.claude.verdict).toBe("UP_TO_DATE");
    expect(report.hosts.codex.updateAvailable).toBe(false);
    expect(report.hosts.claude.updateAvailable).toBe(false);
  });

  test("reports the configured source and ref, the snapshot commit, and the installed cache separately per host", () => {
    const report = statusOf();

    expect(report.hosts.codex.marketplace).toMatchObject({
      name: "semctx-stable",
      configured: true,
      source: SEMCTX_SOURCE,
      ref: "stable",
      matchesSemctx: true,
    });
    expect(report.hosts.codex.snapshot).toMatchObject({ commit: STABLE_COMMIT, version: RELEASE_VERSION });
    expect(report.hosts.codex.installed).toMatchObject({
      version: RELEASE_VERSION,
      path: CODEX_CACHE_PATH,
      enabled: true,
    });

    expect(report.hosts.claude.marketplace).toMatchObject({
      name: "semctx-stable",
      configured: true,
      ref: "stable",
      matchesSemctx: true,
    });
    expect(report.hosts.claude.snapshot).toMatchObject({ commit: STABLE_COMMIT });
    expect(report.hosts.claude.installed).toMatchObject({
      version: RELEASE_VERSION,
      path: CLAUDE_CACHE_PATH,
    });
  });

  test("keeps the marketplace snapshot distinct from the executed cache", () => {
    const report = statusOf();

    // The snapshot path is never reported as the installed cache path.
    expect(report.hosts.codex.installed.path).not.toBe(CODEX_MARKETPLACE_ROOT);
    expect(report.hosts.claude.installed.path).not.toBe(CLAUDE_MARKETPLACE_ROOT);
  });
});

describe("plugin delivery — main is informative and never confers freshness", () => {
  test("main ahead of stable at the same SemVer stays UP_TO_DATE and is flagged as ahead", () => {
    const report = statusOf();

    // The measured case: different commits, identical version.
    expect(report.repository.commit).toBe(MAIN_COMMIT);
    expect(report.publicRelease.commit).toBe(STABLE_COMMIT);
    // Identical SemVer on both channels, at different commits — the case a version check misses.
    expect(report.repository.version).toBe(RELEASE_VERSION);
    expect(report.publicRelease.version).toBe(RELEASE_VERSION);
    expect(report.repository.commit).not.toBe(STABLE_COMMIT);

    // Reported as "not the released commit" — ancestry is not proven, so it is never claimed.
    expect(report.repository.matchesPublicRelease).toBe(false);
    // Being ahead on main must not degrade, nor improve, the delivery verdict.
    expect(report.verdict).toBe("UP_TO_DATE");
  });

  test("the repository channel structurally declares that it conveys no delivery freshness", () => {
    const report = statusOf();

    expect(report.repository.conveysDelivery).toBe(false);
  });

  test("a repository ahead of the release never makes an outdated cache look current", () => {
    const report = statusOf({
      codexPlugins: codexPlugins({ version: "0.1.16" }),
      claudePlugins: claudePlugins({ version: "0.1.16", installPath: join(CLAUDE_CACHE_ROOT, "0.1.16") }),
      installed: {
        [join(CODEX_CACHE_ROOT, "0.1.16")]: { version: "0.1.16" },
        [join(CLAUDE_CACHE_ROOT, "0.1.16")]: { version: "0.1.16" },
      },
    });

    expect(report.repository.matchesPublicRelease).toBe(false);
    expect(report.verdict).toBe("UPDATE_AVAILABLE");
    expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_NOT_PUBLIC_RELEASE");
  });
});

describe("plugin delivery — layer transitions", () => {
  test("stable ahead of the marketplace snapshot yields UPDATE_AVAILABLE", () => {
    const report = statusOf({
      publicRelease: {
        status: "resolved",
        version: "0.1.18",
        commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        source: "attested-public-release",
        reasons: [],
        bundles: witnesses({ "semctx.js": "next-release-bytes" }),
      },
    });

    expect(report.verdict).toBe("UPDATE_AVAILABLE");
    expect(report.hosts.codex.updateAvailable).toBe(true);
    expect(report.hosts.codex.reasons).toContain("SNAPSHOT_BEHIND_PUBLIC_RELEASE");
    expect(report.hosts.claude.reasons).toContain("SNAPSHOT_BEHIND_PUBLIC_RELEASE");
  });

  test("marketplace snapshot ahead of the installed cache yields UPDATE_AVAILABLE", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: {
          commit: STABLE_COMMIT,
          ref: "stable",
          source: SEMCTX_SOURCE,
          version: RELEASE_VERSION,
        },
        [CLAUDE_MARKETPLACE_ROOT]: {
          commit: STABLE_COMMIT,
          ref: "stable",
          source: SEMCTX_SOURCE,
          version: RELEASE_VERSION,
        },
      },
      codexPlugins: codexPlugins({ version: "0.1.16" }),
      claudePlugins: claudePlugins({
        version: "0.1.16",
        installPath: join(CLAUDE_CACHE_ROOT, "0.1.16"),
      }),
      installed: {
        [join(CODEX_CACHE_ROOT, "0.1.16")]: { version: "0.1.16", bundles: digests({ "semctx.js": "old" }) },
        [join(CLAUDE_CACHE_ROOT, "0.1.16")]: { version: "0.1.16", bundles: digests({ "semctx.js": "old" }) },
      },
    });

    expect(report.verdict).toBe("UPDATE_AVAILABLE");
    expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_BEHIND_SNAPSHOT");
    expect(report.hosts.claude.reasons).toContain("INSTALLED_CACHE_BEHIND_SNAPSHOT");
  });

  test("installed cache ahead of the active session is never reported as converged", () => {
    const report = statusOf({
      sessions: {
        codex: { status: "observed", version: "0.1.16", reason: null },
        claude: { status: "observed", version: "0.1.16", reason: null },
      },
    });

    expect(report.hosts.codex.session).toMatchObject({ status: "observed", version: "0.1.16" });
    expect(report.hosts.codex.reasons).toContain("SESSION_BEHIND_INSTALLED_CACHE");
    expect(report.hosts.codex.verdict).not.toBe("UP_TO_DATE");
    expect(report.hosts.claude.verdict).not.toBe("UP_TO_DATE");
    expect(report.verdict).not.toBe("UP_TO_DATE");
  });
});

describe("plugin delivery — the cache is proven by content, not by version string", () => {
  test("a stale cache that kept its version-keyed directory is never UP_TO_DATE", () => {
    // The #92 shape: `plugin add` could not replace a locked entry, so the directory name and the
    // manifest still say 0.1.17 while the bytes are the previous release.
    const report = statusOf({
      installed: {
        [CODEX_CACHE_PATH]: { version: RELEASE_VERSION, bundles: digests({ "semctx.js": "stale-bytes" }) },
        [CLAUDE_CACHE_PATH]: { version: RELEASE_VERSION, bundles: digests({ "semctx.js": "stale-bytes" }) },
      },
    });

    expect(report.hosts.codex.installed.version).toBe(RELEASE_VERSION);
    expect(report.hosts.codex.installed.contentMatchesSnapshot).toBe(false);
    expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_CONTENT_DIVERGED");
    expect(report.hosts.codex.delivery).toBe("UPDATE_AVAILABLE");
    expect(report.delivery).not.toBe("UP_TO_DATE");
    expect(report.verdict).not.toBe("UP_TO_DATE");
  });

  test("an undigestible bundle leaves the cache unproven rather than converged", () => {
    const report = statusOf({
      installed: {
        [CODEX_CACHE_PATH]: { version: RELEASE_VERSION, bundles: digests({ "semctx-mcp.js": null }) },
        [CLAUDE_CACHE_PATH]: { version: RELEASE_VERSION },
      },
    });

    expect(report.hosts.codex.installed.contentMatchesSnapshot).toBeNull();
    expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_CONTENT_UNPROVEN");
    expect(report.hosts.codex.delivery).toBe("UNKNOWN");
    expect(report.hosts.codex.updateAvailable).toBeNull();
  });

  test("a converged state proves every runtime bundle equal to the snapshot", () => {
    const report = statusOf();

    expect(report.hosts.codex.installed.contentMatchesSnapshot).toBe(true);
    expect(report.hosts.claude.installed.contentMatchesSnapshot).toBe(true);
    expect(report.delivery).toBe("UP_TO_DATE");
  });

  test("snapshot and cache bytes cannot jointly impersonate the public release", () => {
    const forgedBundles = digests({ "semctx.js": "jointly-forged-bytes" });
    const publicRelease = {
      status: "resolved" as const,
      version: RELEASE_VERSION,
      commit: STABLE_COMMIT,
      source: "attested-public-release",
      reasons: [],
      bundles: witnesses({ "semctx.js": "released-bytes" }),
    };
    const report = statusOf({
      publicRelease,
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { bundles: forgedBundles },
        [CLAUDE_MARKETPLACE_ROOT]: { bundles: forgedBundles },
      },
      installed: {
        [CODEX_CACHE_PATH]: { bundles: forgedBundles },
        [CLAUDE_CACHE_PATH]: { bundles: forgedBundles },
      },
    });

    expect(report.hosts.codex.installed.contentMatchesPublicRelease).toBe(false);
    expect(report.hosts.codex.reasons).toContain("SNAPSHOT_CONTENT_DIVERGED");
    expect(report.hosts.codex.delivery).toBe("UPDATE_AVAILABLE");
    expect(report.hosts.claude.delivery).toBe("UPDATE_AVAILABLE");
    expect(report.delivery).toBe("UPDATE_AVAILABLE");
  });
});

describe("plugin delivery — host-supplied paths are confined", () => {
  test("the same trusted home reached through a filesystem alias stays confined", () => {
    const root = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-plugin-delivery-home-alias-"));
    const home = join(root, "home");
    const alias = join(root, "home-alias");
    const marketplaceRoot = join(home, ".tmp", "marketplaces", "semctx-stable");
    const cachePath = join(home, "plugins", "cache", "semctx-stable", "semctx-control", RELEASE_VERSION);
    mkdirSync(marketplaceRoot, { recursive: true });
    mkdirSync(cachePath, { recursive: true });
    symlinkSync(home, alias, process.platform === "win32" ? "junction" : "dir");
    const canonicalMarketplaceRoot = realpathSync.native(marketplaceRoot);
    const canonicalCachePath = realpathSync.native(cachePath);

    try {
      const report = statusOf({
        hostHomes: { codex: alias },
        codexMarketplaces: codexMarketplaces({ root: canonicalMarketplaceRoot }),
        snapshots: { [canonicalMarketplaceRoot]: {} },
        installed: { [canonicalCachePath]: {} },
      });

      expect(report.hosts.codex.snapshot.path).not.toBeNull();
      expect(report.hosts.codex.installed.path).not.toBeNull();
      expect(report.hosts.codex.reasons).not.toContain("HOST_PATH_REJECTED");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("rejects an outside candidate before inspecting its physical lineage", () => {
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-host-path-order-")));
    const home = join(root, "home");
    const inside = join(home, ".tmp", "marketplaces", "semctx-stable");
    const outside = join(root, "outside", ".tmp", "marketplaces", "semctx-stable");
    mkdirSync(inside, { recursive: true });
    mkdirSync(outside, { recursive: true });
    const calls: string[] = [];
    const original = fs.lstatSync;
    const probe = spyOn(fs, "lstatSync").mockImplementation(((path, options) => {
      calls.push(String(path));
      return original(path, options as never);
    }) as typeof fs.lstatSync);
    try {
      const rejected = statusOf({
        hostHomes: { codex: home },
        codexMarketplaces: codexMarketplaces({ root: outside }),
      });
      expect(rejected.hosts.codex.snapshot.path).toBeNull();
      expect(calls.some((path) => path === outside || path.startsWith(outside + sep))).toBe(false);

      calls.length = 0;
      const accepted = statusOf({
        hostHomes: { codex: home },
        codexMarketplaces: codexMarketplaces({ root: inside }),
        snapshots: { [inside]: {} },
      });
      expect(accepted.hosts.codex.snapshot.path).not.toBeNull();
      expect(calls.some((path) => path === inside || path.startsWith(inside + sep))).toBe(true);
    } finally {
      probe.mockRestore();
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("a UNC marketplace root is rejected before any filesystem read", () => {
    const report = statusOf({
      codexMarketplaces: codexMarketplaces({ root: "\\\\10.0.0.5\\pwn\\.tmp\\marketplaces\\semctx-stable" }),
    });

    // Touching a UNC path would be SMB egress, a multi-second stall, and an NTLM attempt.
    expect(report.hosts.codex.snapshot.path).toBeNull();
    expect(report.hosts.codex.reasons).toContain("HOST_PATH_REJECTED");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });

  test("a UNC Claude install path is rejected", () => {
    const report = statusOf({
      claudePlugins: claudePlugins({ installPath: "\\\\10.0.0.5\\pwn\\payload" }),
    });

    expect(report.hosts.claude.installed.path).toBeNull();
    expect(report.hosts.claude.reasons).toContain("HOST_PATH_REJECTED");
    expect(report.hosts.claude.verdict).toBe("UNKNOWN");
  });

  test("a look-alike marketplace root outside the host home is rejected", () => {
    const elsewhere = join(PHYSICAL_TEMPORARY_ROOT, "semctx-not-codex-home", ".tmp", "marketplaces", "semctx-stable");
    const report = statusOf({ codexMarketplaces: codexMarketplaces({ root: elsewhere }) });

    // The tail matches the expected layout, but the tree is not the resolved Codex home.
    expect(report.hosts.codex.snapshot.path).toBeNull();
    expect(report.hosts.codex.reasons).toContain("HOST_PATH_REJECTED");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });

  test("an unresolvable host home leaves every host path unusable", () => {
    const report = statusOf({ hostHomes: { codex: null } });

    expect(report.hosts.codex.snapshot.path).toBeNull();
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });

  test("a marketplace junction escaping the host home is rejected before any read", () => {
    const root = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-plugin-delivery-junction-"));
    const home = join(root, "home");
    const external = join(root, "external");
    const marketplaceParent = join(home, ".tmp", "marketplaces");
    const marketplaceRoot = join(marketplaceParent, "semctx-stable");
    mkdirSync(marketplaceParent, { recursive: true });
    mkdirSync(external, { recursive: true });
    symlinkSync(external, marketplaceRoot, process.platform === "win32" ? "junction" : "dir");

    try {
      let snapshotReads = 0;
      const dependencies = fakeDependencies({
        claudeDetected: false,
        hostHomes: { codex: home },
        codexMarketplaces: codexMarketplaces({ root: marketplaceRoot }),
      });
      dependencies.readMarketplaceSnapshot = () => {
        snapshotReads += 1;
        return snapshotProbe();
      };

      const report = pluginDeliveryStatus(
        { repositoryRoot: "/work/project", version: RELEASE_VERSION, hosts: ["codex"] },
        dependencies,
      );

      expect(snapshotReads).toBe(0);
      expect(report.hosts.codex.snapshot.path).toBeNull();
      expect(report.hosts.codex.reasons).toContain("HOST_PATH_REJECTED");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("a nested plugin junction cannot move manifest and bundle reads outside the snapshot", () => {
    const root = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-plugin-delivery-nested-junction-"));
    const home = join(root, "home");
    const marketplaceRoot = join(home, ".tmp", "marketplaces", "semctx-stable");
    const pluginsRoot = join(marketplaceRoot, "plugins");
    const externalPlugin = join(root, "external-plugin");
    mkdirSync(pluginsRoot, { recursive: true });
    mkdirSync(join(externalPlugin, ".codex-plugin"), { recursive: true });
    mkdirSync(join(externalPlugin, "dist"), { recursive: true });
    writeFileSync(join(marketplaceRoot, ".codex-marketplace-install.json"), JSON.stringify({
      revision: STABLE_COMMIT,
      source_type: "git",
      sparse_paths: [],
      ref_name: "stable",
      source: SEMCTX_SOURCE,
    }));
    writeFileSync(join(externalPlugin, ".codex-plugin", "plugin.json"), JSON.stringify({
      name: "semctx-control",
      version: RELEASE_VERSION,
    }));
    for (const name of PLUGIN_RUNTIME_BUNDLES) writeFileSync(join(externalPlugin, "dist", name), `outside-${name}`);
    symlinkSync(externalPlugin, join(pluginsRoot, "semctx-control"), process.platform === "win32" ? "junction" : "dir");

    try {
      const allDependencies = fakeDependencies({
        claudeDetected: false,
        hostHomes: { codex: home },
        codexMarketplaces: codexMarketplaces({ root: marketplaceRoot }),
      });
      const dependencies: Partial<PluginDeliveryDependencies> = { ...allDependencies };
      delete dependencies.readMarketplaceSnapshot;
      const report = pluginDeliveryStatus(
        { repositoryRoot: "/work/project", version: RELEASE_VERSION, hosts: ["codex"] },
        dependencies,
      );

      expect(report.hosts.codex.snapshot.version).toBeNull();
      expect(report.hosts.codex.reasons).toContain("SNAPSHOT_UNREADABLE");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("plugin delivery — untrusted host output never reaches the report verbatim", () => {
  test("credentials embedded in a marketplace source are stripped", () => {
    const report = statusOf({
      codexMarketplaces: codexMarketplaces({
        marketplaceSource: {
          sourceType: "git",
          source: "https://x-access-token:ghp_SECRET123@github.com/hoklims/semctx.git",
        },
      }),
    });

    expect(JSON.stringify(report)).not.toContain("ghp_SECRET123");
    // Stripping the token must not break source recognition.
    expect(report.hosts.codex.marketplace.matchesSemctx).toBe(true);
  });

  test("terminal control sequences are stripped so a host cannot repaint a verdict", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { ref: "stable[2K\r  ok  Codex  UP_TO_DATE" },
        [CLAUDE_MARKETPLACE_ROOT]: {},
      },
    });

    expect(report.hosts.codex.marketplace.ref ?? "").not.toContain("");
    expect(report.hosts.codex.marketplace.ref ?? "").not.toContain("\r");
  });
});

describe("plugin delivery — the session version is never inferred", () => {
  test("an unobservable session version is reported as unknown, not as the cache version", () => {
    const report = statusOf({
      sessions: {
        codex: { status: "unknown", version: null, reason: "host exposes no loaded-plugin version" },
        claude: { status: "unknown", version: null, reason: "host exposes no loaded-plugin version" },
      },
    });

    expect(report.hosts.codex.session.status).toBe("unknown");
    expect(report.hosts.codex.session.version).toBeNull();
    expect(report.hosts.claude.session.status).toBe("unknown");
    expect(report.hosts.claude.session.version).toBeNull();
    // Explicitly not the installed cache version.
    expect(report.hosts.codex.session.version).not.toBe(RELEASE_VERSION);
  });

  test("an unobservable session version forbids UP_TO_DATE and names the activation action", () => {
    const report = statusOf({
      sessions: {
        codex: { status: "unknown", version: null, reason: "host exposes no loaded-plugin version" },
        claude: { status: "unknown", version: null, reason: "host exposes no loaded-plugin version" },
      },
    });

    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.reasons).toContain("SESSION_VERSION_UNOBSERVABLE");
    expect(report.verdict).toBe("UNKNOWN");

    expect(report.hosts.codex.activation ?? "").toContain("new Codex task");
    expect(report.hosts.claude.activation ?? "").toContain("/reload-plugins");
  });

  test("delivery and activation stay separate dimensions, and neither upgrades the other", () => {
    const report = statusOf({
      sessions: {
        codex: { status: "unknown", version: null, reason: "host exposes no loaded-plugin version" },
        claude: { status: "unknown", version: null, reason: "host exposes no loaded-plugin version" },
      },
    });

    // The cache is provably the public release, so delivery converged...
    expect(report.delivery).toBe("UP_TO_DATE");
    expect(report.hosts.codex.delivery).toBe("UP_TO_DATE");
    expect(report.hosts.codex.updateAvailable).toBe(false);
    // ...but an unproven session gap must never let the overall verdict claim convergence.
    expect(report.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    // Nothing to re-install: only activation is outstanding.
    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.codex.activation ?? "").toContain("new Codex task");
  });

  test("an outdated cache degrades delivery, not only the overall verdict", () => {
    const report = statusOf({
      codexPlugins: codexPlugins({ version: "0.1.16" }),
      claudePlugins: claudePlugins({ version: "0.1.16", installPath: join(CLAUDE_CACHE_ROOT, "0.1.16") }),
      installed: {
        [join(CODEX_CACHE_ROOT, "0.1.16")]: { version: "0.1.16" },
        [join(CLAUDE_CACHE_ROOT, "0.1.16")]: { version: "0.1.16" },
      },
    });

    expect(report.delivery).toBe("UPDATE_AVAILABLE");
    expect(report.hosts.codex.delivery).toBe("UPDATE_AVAILABLE");
    expect(report.hosts.codex.updateAvailable).toBe(true);
  });

  test("a global CLI claim is never exposed as the loaded plugin version", () => {
    const report = statusOf();
    const serialized = JSON.stringify(report);

    // The host `--version` banner must not leak into any plugin-version field.
    expect(serialized).not.toContain("codex-cli 0.144.6");
    expect(serialized).not.toContain("2.1.220");
  });
});

describe("plugin delivery — partial evidence never yields UP_TO_DATE", () => {
  test("an unattested local stable mirror remains informational, never authoritative", () => {
    const report = statusOf({
      publicRelease: {
        status: "resolved",
        version: RELEASE_VERSION,
        commit: STABLE_COMMIT,
        source: "git-remote-tracking-ref",
        reasons: ["PUBLIC_RELEASE_FROM_LOCAL_MIRROR"],
        bundles: witnesses(),
      },
    });

    expect(report.publicRelease.status).toBe("unknown");
    expect(report.delivery).toBe("UNKNOWN");
    expect(report.hosts.codex.updateAvailable).toBeNull();
    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.claude.convergence).toEqual([]);
  });

  test("an unresolvable public release yields UNKNOWN, not UP_TO_DATE", () => {
    const report = statusOf({
      publicRelease: {
        status: "unknown",
        version: null,
        commit: null,
        source: null,
        reasons: ["PUBLIC_RELEASE_REF_ABSENT"],
        bundles: null,
      },
    });

    expect(report.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.updateAvailable).toBeNull();
    expect(report.reasons).toContain("PUBLIC_RELEASE_UNRESOLVED");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_REF_ABSENT");
  });

  test("an offline public-release resolution failure is explicit and never optimistic", () => {
    const report = statusOf({
      publicRelease: {
        status: "unknown",
        version: null,
        commit: null,
        source: null,
        reasons: ["PUBLIC_RELEASE_OFFLINE"],
        bundles: null,
      },
    });

    expect(report.verdict).toBe("UNKNOWN");
    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_OFFLINE");
  });

  test("a public release claiming resolution without a version or commit is demoted, not trusted", () => {
    for (const partial of [
      { version: RELEASE_VERSION, commit: null },
      { version: null, commit: STABLE_COMMIT },
    ]) {
      const report = statusOf({
        publicRelease: {
          status: "resolved",
          version: partial.version,
          commit: partial.commit,
          source: "attested-public-release",
          reasons: [],
          bundles: witnesses(),
        },
      });

      // Without both halves the cache comparisons would simply be skipped; that must never read
      // as convergence.
      expect(report.publicRelease.status).toBe("unknown");
      expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_INCOMPLETE");
      expect(report.verdict).toBe("UNKNOWN");
      expect(report.delivery).toBe("UNKNOWN");
      expect(report.hosts.codex.updateAvailable).toBeNull();
    }
  });

  test("a failed host query yields UNKNOWN for that host", () => {
    const report = statusOf({ failQuery: "codex plugin list --json" });

    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.reasons).toContain("HOST_QUERY_FAILED");
    expect(report.hosts.codex.reasons).not.toContain("HOST_INTERFACE_UNSUPPORTED");
    // Unavailable inventory — not a proven empty one — must report `null`, never an optimistic `false`.
    expect(report.hosts.codex.marketplace.configured).toBeNull();
    expect(report.verdict).toBe("UNKNOWN");
  });

  test("a recognized host-CLI parser rejection reports HOST_INTERFACE_UNSUPPORTED, not a generic failure", () => {
    const report = statusOf({
      queryOutcomes: {
        "codex plugin marketplace list --json": {
          code: 2,
          err: "error: unexpected argument 'marketplace' found\n\nUsage: codex plugin <COMMAND>\n",
        },
      },
    });

    expect(report.hosts.codex.detected).toBe(true);
    expect(report.hosts.codex.reasons).toContain("HOST_INTERFACE_UNSUPPORTED");
    expect(report.hosts.codex.reasons).not.toContain("HOST_QUERY_FAILED");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.delivery).toBe("UNKNOWN");
    // Unavailable inventory, never an optimistic `false`.
    expect(report.hosts.codex.marketplace.configured).toBeNull();
    // No convergence or installation write is ever proposed for an incompatible interface.
    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.codex.activation).toBeNull();
  });

  test("a bounded failure takes precedence over a parser-rejection-shaped message", () => {
    const report = statusOf({
      queryOutcomes: {
        "codex plugin marketplace list --json": {
          code: 1,
          err: "error: unexpected argument 'marketplace' found",
          timedOut: true,
        },
      },
    });

    expect(report.hosts.codex.reasons).toContain("HOST_QUERY_TIMEOUT");
    expect(report.hosts.codex.reasons).not.toContain("HOST_INTERFACE_UNSUPPORTED");
  });

  test("a generic error string never masquerades as an unsupported interface", () => {
    const report = statusOf({
      queryOutcomes: {
        "codex plugin marketplace list --json": { code: 1, err: "permission denied" },
      },
    });

    expect(report.hosts.codex.reasons).toContain("HOST_QUERY_FAILED");
    expect(report.hosts.codex.reasons).not.toContain("HOST_INTERFACE_UNSUPPORTED");
  });

  test("a plugin installed with no reported enablement boolean is unproven, not disabled", () => {
    const report = statusOf({ codexPlugins: codexPlugins({ enabled: undefined }) });

    expect(report.hosts.codex.installed.enabled).toBeNull();
    expect(report.hosts.codex.reasons).toContain("PLUGIN_ENABLEMENT_UNKNOWN");
    expect(report.hosts.codex.reasons).not.toContain("PLUGIN_DISABLED");
    expect(report.hosts.codex.verdict).not.toBe("UP_TO_DATE");
  });

  test("malformed host JSON yields UNKNOWN instead of throwing", () => {
    const report = statusOf({ codexPlugins: "not-an-object" });

    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.reasons).toContain("HOST_OUTPUT_MALFORMED");
  });

  test("malformed inventory entries cannot prove marketplace or plugin absence", () => {
    for (const host of ["codex", "claude"] as const) {
      for (const entry of [null, 42, [], {}, { name: 7 }, { name: "" }]) {
        for (const entries of [[entry], [{ name: "unrelated" }, entry]]) {
          const options = host === "codex"
            ? { codexMarketplaces: { marketplaces: entries } }
            : { claudeMarketplaces: entries };
          const report = statusOf(options).hosts[host];
          expect(report.verdict).toBe("UNKNOWN");
          expect(report.reasons).toContain("HOST_OUTPUT_MALFORMED");
          expect(report.marketplace.configured).toBeNull();
          expect(report.installed.installed).toBeNull();
        }
      }
      const malformedPlugins = host === "codex"
        ? [null, 42, {}, { pluginId: 7 }, { pluginId: "semctx-control@semctx-stable" }]
        : [null, 42, {}, { id: 7 }, { id: "semctx@semctx-stable" }];
      for (const entry of malformedPlugins) {
        const options = host === "codex"
          ? { codexPlugins: { installed: [entry] } }
          : { claudePlugins: [entry] };
        const report = statusOf(options).hosts[host];
        expect(report.verdict).toBe("UNKNOWN");
        expect(report.reasons).toContain("HOST_OUTPUT_MALFORMED");
        expect(report.marketplace.configured).toBeNull();
        expect(report.installed.installed).toBeNull();
        expect(report.reasons).not.toContain("PLUGIN_NOT_INSTALLED");
      }
    }
  });

  test("an unreadable installed cache yields UNKNOWN", () => {
    const report = statusOf({ installed: {} });

    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_UNREADABLE");
  });

  test("an unknown snapshot commit forbids UP_TO_DATE", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { commit: null, ref: "stable", source: SEMCTX_SOURCE, version: RELEASE_VERSION },
        [CLAUDE_MARKETPLACE_ROOT]: { commit: null, ref: "stable", source: SEMCTX_SOURCE, version: RELEASE_VERSION },
      },
    });

    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.reasons).toContain("SNAPSHOT_COMMIT_UNKNOWN");
    expect(report.verdict).toBe("UNKNOWN");
  });

  test("an undetected requested host keeps the aggregate verdict unknown", () => {
    // Scopes now exist, so the host is named rather than implied; the invariant is unchanged —
    // a host that was asked about stays part of the answer even when it is absent.
    const report = statusOf({ scope: "all", claudeDetected: false });

    expect(report.hosts.claude.detected).toBe(false);
    expect(report.hosts.claude.verdict).toBe("UNKNOWN");
    expect(report.hosts.claude.reasons).toContain("HOST_NOT_DETECTED");
    expect(report.hosts.codex.verdict).toBe("UP_TO_DATE");
    expect(report.verdict).toBe("UNKNOWN");
    expect(report.delivery).toBe("UNKNOWN");
    expect(report.reasons).toContain("HOST_NOT_DETECTED");
    expect(report.next.some((step) => step.includes("not available on PATH"))).toBe(true);
  });

  test("an unknown marketplace ref is unprovable rather than silently accepted", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { ref: null },
        [CLAUDE_MARKETPLACE_ROOT]: {},
      },
    });

    expect(report.hosts.codex.marketplace.ref).toBeNull();
    expect(report.hosts.codex.reasons).toContain("MARKETPLACE_REF_UNKNOWN");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });

  test("an unknown snapshot version is unprovable rather than silently accepted", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { version: null },
        [CLAUDE_MARKETPLACE_ROOT]: {},
      },
    });

    expect(report.hosts.codex.snapshot.version).toBeNull();
    expect(report.hosts.codex.reasons).toContain("SNAPSHOT_UNREADABLE");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });

  test("a plugin installed but disabled is never UP_TO_DATE", () => {
    const report = statusOf({ codexPlugins: codexPlugins({ enabled: false }) });

    expect(report.hosts.codex.verdict).not.toBe("UP_TO_DATE");
    expect(report.hosts.codex.reasons).toContain("PLUGIN_DISABLED");
  });

  test("a marketplace pointing at another source is never treated as semctx", () => {
    const report = statusOf({
      codexMarketplaces: codexMarketplaces({
        marketplaceSource: { sourceType: "git", source: "https://github.com/someone/else.git" },
      }),
    });

    expect(report.hosts.codex.marketplace.matchesSemctx).toBe(false);
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.hosts.codex.reasons).toContain("MARKETPLACE_SOURCE_MISMATCH");
  });

  test("a marketplace configured against a ref other than stable is named", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { commit: STABLE_COMMIT, ref: "main", source: SEMCTX_SOURCE, version: RELEASE_VERSION },
        [CLAUDE_MARKETPLACE_ROOT]: { commit: STABLE_COMMIT, ref: "stable", source: SEMCTX_SOURCE, version: RELEASE_VERSION },
      },
    });

    expect(report.hosts.codex.marketplace.ref).toBe("main");
    expect(report.hosts.codex.reasons).toContain("MARKETPLACE_REF_UNEXPECTED");
    expect(report.hosts.codex.verdict).not.toBe("UP_TO_DATE");
  });

  test("an unconfigured marketplace is reported as missing, not as a mismatch", () => {
    const report = statusOf({ codexMarketplaces: { marketplaces: [] } });

    expect(report.hosts.codex.marketplace.configured).toBe(false);
    expect(report.hosts.codex.reasons).toContain("MARKETPLACE_NOT_CONFIGURED");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });
});

describe("plugin delivery — convergence guidance", () => {
  test("emits the exact supported Codex convergence path", () => {
    const report = statusOf({
      publicRelease: {
        status: "resolved",
        version: "0.1.18",
        commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        source: "attested-public-release",
        reasons: [],
        bundles: witnesses({ "semctx.js": "next-release-bytes" }),
      },
    });

    expect(report.hosts.codex.convergence).toEqual([
      ["codex", "plugin", "marketplace", "upgrade", "semctx-stable", "--json"],
      ["codex", "plugin", "add", "semctx-control@semctx-stable", "--json"],
    ]);
    expect(report.hosts.codex.activation ?? "").toContain("new Codex task");
  });

  test("emits the exact supported Claude convergence path", () => {
    const report = statusOf({
      publicRelease: {
        status: "resolved",
        version: "0.1.18",
        commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        source: "attested-public-release",
        reasons: [],
        bundles: witnesses({ "semctx.js": "next-release-bytes" }),
      },
    });

    expect(report.hosts.claude.convergence).toEqual([
      ["claude", "plugin", "marketplace", "update", "semctx-stable"],
      ["claude", "plugin", "update", "semctx@semctx-stable", "--scope", "user"],
    ]);
    expect(report.hosts.claude.activation ?? "").toContain("/reload-plugins");
  });

  test("never recommends a user enable command against a project or local disable override", () => {
    const reportFor = (enablementScope: "user" | "project" | "local") => statusOf({
      scope: "claude",
      claudeMetadata: {
        marketplaces: claudeMarketplaces() as Record<string, unknown>[],
        plugins: claudePlugins({ enabled: false, enablementScope }) as Record<string, unknown>[],
        settingsValid: true,
        effectiveEnablement: {
          "semctx@semctx-stable": { enabled: false, scope: enablementScope },
        },
      },
    });
    for (const scope of ["project", "local"] as const) {
      const report = reportFor(scope);
      expect(report.hosts.claude.installed.enabled).toBe(false);
      expect(report.hosts.claude.reasons).toContain("PLUGIN_DISABLED");
      expect(report.hosts.claude.convergence).not.toContainEqual([
        "claude",
        "plugin",
        "enable",
        "semctx@semctx-stable",
        "--scope",
        "user",
      ]);
    }
    expect(reportFor("user").hosts.claude.convergence).toContainEqual([
      "claude",
      "plugin",
      "enable",
      "semctx@semctx-stable",
      "--scope",
      "user",
    ]);
  });

  test("a converged host proposes no convergence command", () => {
    const report = statusOf();

    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.claude.convergence).toEqual([]);
  });
});

describe("plugin delivery — the diagnostic is strictly read-only", () => {
  test("runs only read-only host queries and never a mutating command", () => {
    const dependencies = fakeDependencies();
    pluginDeliveryStatus({ repositoryRoot: "/work/project", version: RELEASE_VERSION }, dependencies);

    const executed = dependencies.queries.map((command) => command.join(" "));
    for (const command of executed) {
      expect(READ_ONLY_QUERIES).toContain(command);
    }
    for (const command of dependencies.queries) {
      for (const verb of MUTATING_VERBS) {
        expect(command).not.toContain(verb);
      }
    }
  });

  test("every command reaching the process seam is read-only, including the Git reads", () => {
    // Only `runQuery` is injected, so the default resolvers run for real — their Git reads are
    // routed through the same seam and are therefore observable here rather than invisible.
    const queries: string[][] = [];
    pluginDeliveryStatus(
      { repositoryRoot: join(PHYSICAL_TEMPORARY_ROOT, "semctx-plugin-delivery-readonly"), version: RELEASE_VERSION },
      {
        runQuery(command) {
          queries.push([...command]);
          return { code: 1, out: "", err: "not available" };
        },
      },
    );

    expect(queries.length).toBeGreaterThan(0);
    for (const command of queries) {
      for (const verb of MUTATING_VERBS) {
        expect(command).not.toContain(verb);
      }
      if (command[0] === "git") {
        // The only Git verbs allowed on this path are pure reads; `fetch`, `pull`, `push` must
        // never appear.
        expect(["rev-parse", "config", "cat-file"]).toContain(gitVerb(command));
      }
    }
  });

  test("never runs a convergence command it recommends", () => {
    const dependencies = fakeDependencies({
      publicRelease: {
        status: "resolved",
        version: "0.1.18",
        commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        source: "attested-public-release",
        reasons: [],
        bundles: witnesses({ "semctx.js": "next-release-bytes" }),
      },
    });
    const report = pluginDeliveryStatus(
      { repositoryRoot: "/work/project", version: RELEASE_VERSION },
      dependencies,
    );

    const executed = dependencies.queries.map((command) => command.join(" "));
    const recommended = [
      ...report.hosts.codex.convergence,
      ...report.hosts.claude.convergence,
    ].map((command) => command.join(" "));

    expect(recommended.length).toBeGreaterThan(0);
    for (const command of recommended) {
      expect(executed).not.toContain(command);
    }
  });
});

describe("plugin delivery — the public release carries a typed authority", () => {
  test("only an attested release licenses UP_TO_DATE", () => {
    const report = statusOf();

    expect(report.publicRelease.authority).toBe("attested-release");
    expect(report.publicRelease.status).toBe("resolved");
    expect(report.delivery).toBe("UP_TO_DATE");
  });

  test("a local mirror is informative and never licenses UP_TO_DATE", () => {
    const report = statusOf({
      publicRelease: { authority: "local-mirror", source: "git-remote-tracking-ref" },
    });

    // The mirror still reports what it knows...
    expect(report.publicRelease.version).toBe(RELEASE_VERSION);
    expect(report.publicRelease.commit).toBe(STABLE_COMMIT);
    // ...but it cannot prove no newer public release exists.
    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_UNATTESTED");
    expect(report.delivery).toBe("UNKNOWN");
    expect(report.verdict).toBe("UNKNOWN");
  });

  test("an absent authority yields UNKNOWN with no release facts trusted", () => {
    const report = statusOf({
      publicRelease: {
        authority: "absent",
        version: null,
        commit: null,
        bundles: null,
        reasons: ["PUBLIC_RELEASE_OFFLINE"],
      },
    });

    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_OFFLINE");
    expect(report.delivery).toBe("UNKNOWN");
  });

  test("an unrecognised authority fails closed instead of being trusted", () => {
    const report = statusOf({
      publicRelease: { authority: "totally-legit" as never },
    });

    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_AUTHORITY_UNKNOWN");
    expect(report.delivery).toBe("UNKNOWN");
    expect(report.hosts.codex.updateAvailable).toBeNull();
  });

  test("the cache is compared against the attested release witness, not only the snapshot", () => {
    // Snapshot and cache agree with each other but both differ from the attested release: a
    // jointly altered pair must never impersonate the public channel.
    const forged = digests({ "semctx.js": "forged" });
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { bundles: forged },
        [CLAUDE_MARKETPLACE_ROOT]: { bundles: forged },
      },
      installed: {
        [CODEX_CACHE_PATH]: { bundles: forged },
        [CLAUDE_CACHE_PATH]: { bundles: forged },
      },
    });

    expect(report.hosts.codex.installed.contentMatchesSnapshot).toBe(true);
    expect(report.hosts.codex.reasons).toContain("SNAPSHOT_CONTENT_DIVERGED");
    expect(report.delivery).not.toBe("UP_TO_DATE");
  });

  test("a release whose two host payloads disagree licenses nothing", () => {
    // Both plugins ship the same split runtime. If the release itself carries different bytes for
    // Codex and Claude it is not one artifact, and applying either set to both hosts would invent
    // the cross-host equality the witnesses exist to prove.
    const report = statusOf({
      publicRelease: {
        bundles: { codex: digests(), claude: digests({ "semctx.js": "other-host-bytes" }) },
      },
    });

    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_HOST_ARTIFACTS_DIVERGED");
    expect(report.publicRelease.status).toBe("unknown");
    expect(report.delivery).toBe("UNKNOWN");
    expect(report.hosts.codex.updateAvailable).toBeNull();
    expect(report.hosts.claude.updateAvailable).toBeNull();
    // Nothing is proposed on an unusable release: uncertainty never emits an install command.
    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.claude.convergence).toEqual([]);
  });

  test("a release missing one host's witnesses is incomplete rather than half-trusted", () => {
    const report = statusOf({
      publicRelease: { bundles: { codex: digests(), claude: digests({ "semctx-mcp.js": null }) } },
    });

    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_INCOMPLETE");
    expect(report.publicRelease.status).toBe("unknown");
    expect(report.delivery).toBe("UNKNOWN");
  });
});

describe("plugin delivery — every probe is bounded", () => {
  test("a timed-out host query is a stable UNKNOWN reason", () => {
    const report = statusOf({
      queryOutcomes: { "codex plugin list --json": { code: 1, timedOut: true } },
    });

    expect(report.hosts.codex.reasons).toContain("HOST_QUERY_TIMEOUT");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
    expect(report.delivery).toBe("UNKNOWN");
  });

  test("an oversized host response is a stable UNKNOWN reason", () => {
    const report = statusOf({
      queryOutcomes: { "codex plugin list --json": { code: 0, truncated: true, out: "{}" } },
    });

    expect(report.hosts.codex.reasons).toContain("HOST_OUTPUT_TOO_LARGE");
    expect(report.hosts.codex.verdict).toBe("UNKNOWN");
  });

  test("a bounded failure never proposes an update or an activation command", () => {
    const report = statusOf({
      queryOutcomes: { "codex plugin list --json": { code: 1, timedOut: true } },
    });

    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.codex.activation).toBeNull();
  });
});

describe("plugin delivery — scope selection", () => {
  test("auto omits a host that is not installed", () => {
    const report = statusOf({ scope: "auto", claudeDetected: false });

    expect(report.hosts.claude.requested).toBe(false);
    expect(report.delivery).toBe("UP_TO_DATE");
    expect(report.reasons).not.toContain("HOST_NOT_DETECTED");
  });

  test("an explicitly requested but absent host keeps the aggregate UNKNOWN", () => {
    const report = statusOf({ scope: "all", claudeDetected: false });

    expect(report.hosts.claude.requested).toBe(true);
    expect(report.hosts.claude.detected).toBe(false);
    expect(report.hosts.claude.reasons).toContain("HOST_NOT_DETECTED");
    expect(report.delivery).toBe("UNKNOWN");
    expect(report.verdict).toBe("UNKNOWN");
  });

  test("a single-host scope evaluates only that host", () => {
    const report = statusOf({ scope: "codex" });

    expect(report.hosts.codex.requested).toBe(true);
    expect(report.hosts.claude.requested).toBe(false);
    expect(report.delivery).toBe("UP_TO_DATE");
  });

  test("a single-host scope on an absent host is UNKNOWN, never omitted", () => {
    const report = statusOf({ scope: "claude", claudeDetected: false });

    expect(report.hosts.claude.requested).toBe(true);
    expect(report.delivery).toBe("UNKNOWN");
  });
});

describe("plugin delivery — sensitive fragments never reach an output", () => {
  test("bidi overrides are stripped so a host cannot reverse rendered text", () => {
    const report = statusOf({
      snapshots: {
        [CODEX_MARKETPLACE_ROOT]: { ref: "stable\u202estable\u202c" },
        [CLAUDE_MARKETPLACE_ROOT]: {},
      },
    });

    const serialized = JSON.stringify(report);
    for (const bidi of ["\u202a", "\u202b", "\u202c", "\u202d", "\u202e", "\u2066", "\u2069"]) {
      expect(serialized).not.toContain(bidi);
    }
  });

  test("secret query parameters are redacted from a marketplace source", () => {
    const report = statusOf({
      codexMarketplaces: codexMarketplaces({
        marketplaceSource: {
          sourceType: "git",
          source: "https://github.com/hoklims/semctx.git?access_token=ghs_LEAKED42",
        },
      }),
    });

    expect(JSON.stringify(report)).not.toContain("ghs_LEAKED42");
  });
});

/**
 * The attestation resolver, exercised for real.
 *
 * Only the process seam is doubled. Which authority is asked, which object store is targeted,
 * which per-host paths are read, how they are cross-checked and what a failure degrades to are all
 * the production resolver's own decisions here — and every argv, cwd and environment it produces is
 * recorded, so those decisions are asserted rather than assumed.
 *
 * This deliberately cannot prove the public channel end to end: making a local machine able to
 * stand in for the canonical authority through production code is precisely the defect being
 * removed. What the public transport really answers is covered by an out-of-suite smoke.
 */
const ATTESTED_REF = "refs/semctx-attestation/stable";

interface RecordedQuery {
  argv: readonly string[];
  cwd: string;
  env: Readonly<Record<string, string | null>> | undefined;
  hermeticGit: boolean;
}

interface ReleaseScript {
  version?: string;
  /** Version declared by an individual host plugin's manifest, when it should differ. */
  pluginVersions?: Partial<Record<PluginDeliveryHost, string>>;
  /** Bundle contents per host plugin, when the two should differ. */
  bundleContent?: Partial<Record<PluginDeliveryHost, Record<string, string>>>;
  origin?: string | null;
  partialClone?: string;
  mirrorCommit?: string | null;
  /** Host inventories, when a case exercises the host layers as well as the release. */
  inventories?: Partial<Record<PluginDeliveryHost, { marketplaces: unknown; plugins: unknown }>>;
  /** Outcome overrides, keyed by a substring of the joined argv. */
  outcomes?: Record<string, Partial<PluginDeliveryQueryOutcome>>;
}

/** The bytes a release carries for a given bundle; the on-disk fixtures are written to match. */
function releasedBundle(bundle: string): string {
  return `released ${bundle}`;
}

function releaseRunner(script: ReleaseScript = {}): {
  runQuery: PluginDeliveryDependencies["runQuery"];
  recorded: RecordedQuery[];
} {
  const version = script.version ?? RELEASE_VERSION;
  const recorded: RecordedQuery[] = [];
  const emit = (text: string): PluginDeliveryQueryOutcome => ({
    code: 0,
    out: text,
    err: "",
    bytes: new TextEncoder().encode(text),
  });
  const releaseFile = (path: string): string | null => {
    if (path === "apps/cli/package.json") return JSON.stringify({ name: "semctx", version });
    for (const host of ["codex", "claude"] as const) {
      const directory = host === "codex" ? "semctx-control" : "claude-code";
      const manifest = host === "codex" ? ".codex-plugin" : ".claude-plugin";
      if (path === `plugins/${directory}/${manifest}/plugin.json`) {
        return JSON.stringify({
          ...(host === "codex" ? { name: "semctx-control" } : {}),
          version: script.pluginVersions?.[host] ?? version,
        });
      }
      const bundle = PLUGIN_RUNTIME_BUNDLES.find((name) => path === `plugins/${directory}/dist/${name}`);
      if (bundle !== undefined) return script.bundleContent?.[host]?.[bundle] ?? releasedBundle(bundle);
    }
    return null;
  };

  return {
    recorded,
    runQuery(command, cwd, limits) {
      const argv = [...command];
      recorded.push({ argv, cwd, env: limits?.env, hermeticGit: limits?.hermeticGit === true });
      const joined = argv.join(" ");
      for (const [needle, outcome] of Object.entries(script.outcomes ?? {})) {
        if (joined.includes(needle)) return { code: 1, out: "", err: "", ...outcome };
      }
      const inventory = argv[0] === "codex" || argv[0] === "claude"
        ? script.inventories?.[argv[0]]
        : undefined;
      if (inventory !== undefined) {
        const rest = argv.slice(1).join(" ");
        if (rest === "--version") return emit(`${argv[0]} 0.0.0-test\n`);
        if (rest === "plugin marketplace list --json") return emit(JSON.stringify(inventory.marketplaces));
        if (rest === "plugin list --json") return emit(JSON.stringify(inventory.plugins));
        return { code: 1, out: "", err: "unsupported host query" };
      }
      // No host CLI unless a case supplies one: most subjects here are the release, not the hosts.
      if (argv[0] !== "git") return { code: 1, out: "", err: "host not installed" };

      const verb = gitVerb(argv);
      if (verb === "config") {
        if (joined.includes("remote.origin.url")) {
          return script.origin === null
            ? { code: 1, out: "", err: "no origin" }
            : emit(`${script.origin ?? SEMCTX_SOURCE}\n`);
        }
        if (joined.includes("extensions.partialclone")) {
          return script.partialClone === undefined
            ? { code: 1, out: "", err: "" }
            : emit(`${script.partialClone}\n`);
        }
        return { code: 1, out: "", err: "" };
      }
      if (verb === "init") {
        // A runner that reports a successful `git init` while creating nothing would be lying,
        // and the production code is right to refuse an unmeasurable store.
        const store = argv[argv.length - 1] ?? "";
        mkdirSync(store, { recursive: true });
        return { code: 0, out: "", err: "" };
      }
      if (verb === "fetch") return { code: 0, out: "", err: "" };
      if (verb === "rev-parse") {
        if (joined.includes(ATTESTED_REF)) return emit(`${STABLE_COMMIT}\n`);
        if (joined.includes("refs/remotes/origin/stable")) {
          return script.mirrorCommit === null
            ? { code: 1, out: "", err: "no such ref" }
            : emit(`${script.mirrorCommit ?? STABLE_COMMIT}\n`);
        }
        return emit(`${MAIN_COMMIT}\n`);
      }
      if (verb === "cat-file") {
        const specifier = argv[argv.length - 1] ?? "";
        const content = releaseFile(specifier.slice(specifier.indexOf(":") + 1));
        return content === null ? { code: 1, out: "", err: "missing object" } : emit(content);
      }
      return { code: 1, out: "", err: `unexpected: ${joined}` };
    },
  };
}

/** Resolve a release with the real resolver; hosts are out of scope for these cases. */
function releaseOf(
  script: ReleaseScript = {},
  attest = true,
): { report: PluginDeliveryReportV2; recorded: RecordedQuery[] } {
  const { runQuery, recorded } = releaseRunner(script);
  const report = pluginDeliveryStatus(
    { repositoryRoot: CONSUMER_ROOT, version: RELEASE_VERSION, hosts: [], attest },
    { runQuery },
  );
  return { report, recorded };
}

function gitCalls(recorded: readonly RecordedQuery[]): string[] {
  return recorded.filter((query) => query.argv[0] === "git").map((query) => query.argv.join(" "));
}

describe("Codex release manifest consumer", () => {
  const invalid = [
    ["duplicate version", Buffer.from(`{"version":"0.3.6","version":"${RELEASE_VERSION}"}`)],
    ["escaped equivalent version", Buffer.from(String.raw`{"version":"0.3.6","\u0076ersion":"${RELEASE_VERSION}"}`)],
    ["unpaired escaped surrogate", Buffer.from(String.raw`{"version":"${RELEASE_VERSION}","note":"\ud800"}`)],
    ["invalid UTF-8", Buffer.concat([Buffer.from(`{"version":"${RELEASE_VERSION}","note":"`),
      Buffer.from([0xff]), Buffer.from('"}')])],
    ["UTF-8 BOM", Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(`{"version":"${RELEASE_VERSION}"}`)])],
    ["malformed syntax", Buffer.from("{")],
    ["version whitespace", Buffer.from(JSON.stringify({ version: ` ${RELEASE_VERSION} ` }))],
    ["version embedded NUL", Buffer.from(JSON.stringify({ version: RELEASE_VERSION.slice(0, -1) + "\u0000" + RELEASE_VERSION.slice(-1) }))],
    ["version bidi control", Buffer.from(JSON.stringify({ version: RELEASE_VERSION.slice(0, -1) + "\u202e" + RELEASE_VERSION.slice(-1) }))],
  ] as const;
  for (const path of ["apps/cli/package.json", "plugins/semctx-control/.codex-plugin/plugin.json"] as const) {
    for (const [name, bytes] of invalid) {
      test(`${path} ${name} refuses raw release identity and bundle witnesses`, () => {
        const { report, recorded } = releaseOf({ outcomes: { [`:${path}`]: {
          code: 0, out: JSON.stringify({ version: RELEASE_VERSION }), bytes,
        } } });
        expect(report.publicRelease.version).toBeNull();
        expect(gitCalls(recorded).filter((call) => call.includes("plugins/semctx-control/dist/"))).toEqual([]);
        expect(report.publicRelease.status).toBe("unknown");
        expect(recorded.every((query) => query.argv[0] === "git")).toBe(true);
      });
    }
  }

  test("the local mirror also refuses raw ambiguous common release metadata", () => {
    const { report, recorded } = releaseOf({ outcomes: { ":apps/cli/package.json": {
      code: 0, out: JSON.stringify({ version: RELEASE_VERSION }), bytes: invalid[0][1],
    } } }, false);
    expect(report.publicRelease.version).toBeNull();
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_MANIFEST_UNREADABLE");
    expect(gitCalls(recorded).filter((call) => call.includes("/dist/"))).toEqual([]);
  });

  test("local mirror raw version identities never compare equal after display cleanup", () => {
    for (const version of [` ${RELEASE_VERSION} `,
      RELEASE_VERSION.slice(0, -1) + "\u0000" + RELEASE_VERSION.slice(-1),
      RELEASE_VERSION.slice(0, -1) + "\u202e" + RELEASE_VERSION.slice(-1)]) {
      const bytes = Buffer.from(JSON.stringify({ version }));
      const { report } = releaseOf({ outcomes: { ":apps/cli/package.json": { code: 0, out: bytes.toString("utf8"), bytes } } }, false);
      expect(report.publicRelease.version).toBeNull();
      expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_MANIFEST_UNREADABLE");
    }
  });

  test("raw quoted strings, independent nested scopes and paired Unicode remain valid", () => {
    const bytes = Buffer.from(JSON.stringify({ version: RELEASE_VERSION, note: '{"version":"literal"}',
      left: { value: "left" }, right: { value: "right" }, array: ['"version"', "{}"], emoji: "😀" }));
    const pluginBytes = Buffer.from(JSON.stringify({ name: "semctx-control", version: RELEASE_VERSION,
      note: '{"version":"literal"}', left: { value: "left" }, right: { value: "right" },
      array: ['"version"', "{}"], emoji: "😀" }));
    const { report, recorded } = releaseOf({ outcomes: {
      ":apps/cli/package.json": { code: 0, out: "{", bytes },
      ":plugins/semctx-control/.codex-plugin/plugin.json": { code: 0, out: "{", bytes: pluginBytes },
    } });
    expect(report.publicRelease.version).toBe(RELEASE_VERSION);
    expect(report.publicRelease.status).toBe("resolved");
    for (const name of PLUGIN_RUNTIME_BUNDLES) {
      expect(gitCalls(recorded).some((call) => call.endsWith(`:plugins/semctx-control/dist/${name}`))).toBe(true);
    }
    expect(recorded.every((query) => query.argv[0] === "git")).toBe(true);
  });

  test("plain stale Codex version remains a refused release", () => {
    const { report } = releaseOf({ pluginVersions: { codex: "0.3.6" } });
    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_VERSION_DIVERGED");
  });

  test("a foreign Codex plugin manifest cannot inherit release authority", () => {
    const bytes = Buffer.from(JSON.stringify({ name: "foreign-plugin", version: RELEASE_VERSION }));
    const { report, recorded } = releaseOf({ outcomes: {
      ":plugins/semctx-control/.codex-plugin/plugin.json": {
        code: 0,
        out: bytes.toString("utf8"),
        bytes,
      },
    } });
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_MANIFEST_UNREADABLE");
    expect(gitCalls(recorded).some((call) => call.includes("plugins/semctx-control/dist/"))).toBe(false);
  });

  test("Claude release manifest parsing keeps its existing contract", () => {
    const out = String.raw`{"version":"0.3.6","version":"${RELEASE_VERSION}","note":"\ud800"}`;
    const { report } = releaseOf({ outcomes: {
      ":plugins/claude-code/.claude-plugin/plugin.json": { code: 0, out, bytes: Buffer.from(out) },
    } });
    expect(report.publicRelease.status).toBe("resolved");
    expect(report.publicRelease.version).toBe(RELEASE_VERSION);
    const invalid = releaseOf({ outcomes: {
      ":plugins/claude-code/.claude-plugin/plugin.json": { code: 0, out: "{", bytes: Buffer.from("{") },
    } });
    expect(invalid.report.publicRelease.reasons).toContain("PUBLIC_RELEASE_VERSION_DIVERGED");
  });
});

describe("plugin delivery — the attestation authority is canonical, not the inspected project", () => {
  test("default attestation excludes a configured Claude home even when inventory refuses its alias", () => {
    const root = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-attestation-claude-home-alias-"));
    const physicalHome = join(root, "profile");
    const alias = join(root, "profile-alias");
    const outside = join(root, "outside");
    const project = join(root, "project");
    mkdirSync(physicalHome);
    mkdirSync(outside);
    mkdirSync(project);
    symlinkSync(physicalHome, alias, process.platform === "win32" ? "junction" : "dir");
    const previous = {
      claude: process.env["CLAUDE_CONFIG_DIR"],
      temp: process.env["TEMP"],
      tmp: process.env["TMP"],
      tmpdir: process.env["TMPDIR"],
    };
    const attempts: string[] = [];
    const queries: string[][] = [];
    const probe = spyOn(fs, "mkdtempSync").mockImplementation(((prefix) => {
      attempts.push(String(prefix));
      throw new Error("injected before scratch creation");
    }) as typeof fs.mkdtempSync);
    const restore = (name: string, value: string | undefined): void => {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    };
    const status = (temporaryRoot: string): PluginDeliveryReportV2 => {
      process.env["TEMP"] = temporaryRoot;
      process.env["TMP"] = temporaryRoot;
      process.env["TMPDIR"] = temporaryRoot;
      return pluginDeliveryStatus(
        { repositoryRoot: project, version: RELEASE_VERSION, hosts: [], attest: true },
        {
          runQuery(command) {
            queries.push([...command]);
            return { code: 1, out: "", err: "unexpected query" };
          },
          readRepositoryChannel: () => ({ commit: MAIN_COMMIT, originIsSemctx: false }),
        },
      );
    };

    try {
      process.env["CLAUDE_CONFIG_DIR"] = alias;
      expect(resolveClaudePluginHome(alias)).toBeNull();

      const blocked = status(physicalHome);
      expect(blocked.publicRelease.reasons).toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(attempts).toEqual([]);
      expect(queries).toEqual([]);
      expect(readdirSync(physicalHome)).toEqual([]);

      const allowed = status(outside);
      expect(allowed.publicRelease.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_STORE_UNAVAILABLE");
      expect(attempts).toEqual([join(outside, "semctx-attestation-")]);
      expect(queries).toEqual([]);
      expect(readdirSync(outside)).toEqual([]);
    } finally {
      probe.mockRestore();
      restore("CLAUDE_CONFIG_DIR", previous.claude);
      restore("TEMP", previous.temp);
      restore("TMP", previous.tmp);
      restore("TMPDIR", previous.tmpdir);
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("canonicalizes a local temporary alias while preserving project and host exclusions", () => {
    const root = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-attestation-temp-alias-"));
    const source = pathToFileURL(join(import.meta.dir, "..", "src", "plugin-delivery.ts")).href;
    const invoke = (temporaryRoot: string, repositoryRoot: string, hostHome: string | null) => {
      const program = `
        const { pluginDeliveryStatus } = await import(${JSON.stringify(source)});
        let calls = 0;
        const report = pluginDeliveryStatus(
          {
            repositoryRoot: ${JSON.stringify(repositoryRoot)},
            version: ${JSON.stringify(RELEASE_VERSION)},
            hosts: [],
            attest: true,
          },
          {
            readRepositoryChannel: () => ({ commit: ${JSON.stringify(MAIN_COMMIT)}, originIsSemctx: false }),
            resolveHostHome: () => ${JSON.stringify(hostHome)},
            runQuery() {
              calls += 1;
              return { code: 1, out: "", err: "injected before network" };
            },
          },
        );
        process.stdout.write(JSON.stringify({ reasons: report.publicRelease.reasons, calls }));
      `;
      const child = Bun.spawnSync([process.execPath, "-e", program], {
        env: { ...process.env, TEMP: temporaryRoot, TMP: temporaryRoot, TMPDIR: temporaryRoot },
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(new TextDecoder().decode(child.stderr)).toBe("");
      expect(child.exitCode).toBe(0);
      return JSON.parse(new TextDecoder().decode(child.stdout)) as { reasons: string[]; calls: number };
    };
    const runAlias = (base: string, alias: string, repositoryRoot: string, hostHome: string | null) => {
      mkdirSync(base, { recursive: true });
      symlinkSync(base, alias, process.platform === "win32" ? "junction" : "dir");
      return invoke(alias, repositoryRoot, hostHome);
    };

    try {
      const ordinaryBase = join(root, "ordinary-base");
      const ordinaryAlias = join(root, "ordinary-alias");
      const ordinary = runAlias(ordinaryBase, ordinaryAlias, join(root, "consumer"), null);
      expect(ordinary.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_STORE_UNAVAILABLE");
      expect(ordinary.reasons).not.toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(ordinary.calls).toBe(1);
      expect(readdirSync(ordinaryBase)).toEqual([]);

      const project = join(root, "project");
      const projectBase = join(project, "temporary");
      const projectAlias = join(root, "project-alias");
      const projectExcluded = runAlias(projectBase, projectAlias, project, null);
      expect(projectExcluded.reasons).toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(projectExcluded.calls).toBe(0);
      expect(readdirSync(projectBase)).toEqual([]);

      const home = join(root, "home");
      const homeBase = join(home, "temporary");
      const homeAlias = join(root, "home-alias");
      const homeExcluded = runAlias(homeBase, homeAlias, join(root, "other-consumer"), home);
      expect(homeExcluded.reasons).toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(homeExcluded.calls).toBe(0);
      expect(readdirSync(homeBase)).toEqual([]);

      const safeBase = join(root, "safe-base");
      const safeChild = join(safeBase, "child");
      mkdirSync(safeChild, { recursive: true });
      const safeTraversal = invoke(`${safeChild}${sep}..`, join(root, "safe-consumer"), null);
      expect(safeTraversal.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_STORE_UNAVAILABLE");
      expect(safeTraversal.calls).toBe(1);
      expect(readdirSync(safeBase)).toEqual(["child"]);

      const traversalParent = join(root, "traversal-parent");
      const traversalTarget = join(traversalParent, "target");
      const traversalLink = join(traversalParent, "link");
      const traversalBase = join(traversalParent, "temporary");
      mkdirSync(traversalTarget, { recursive: true });
      mkdirSync(traversalBase);
      symlinkSync(traversalTarget, traversalLink, process.platform === "win32" ? "junction" : "dir");
      const unsafeTraversal = invoke(
        `${traversalLink}${sep}..${sep}${basename(traversalBase)}`,
        join(root, "traversal-consumer"),
        null,
      );
      expect(unsafeTraversal.reasons).toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(unsafeTraversal.calls).toBe(0);
      expect(readdirSync(traversalBase)).toEqual([]);

      const exclusionParent = join(root, "exclusion-parent");
      const exclusionTarget = join(exclusionParent, "target");
      const exclusionLink = join(exclusionParent, "link");
      const exclusionProject = join(exclusionParent, "project");
      mkdirSync(exclusionTarget, { recursive: true });
      mkdirSync(exclusionProject);
      symlinkSync(exclusionTarget, exclusionLink, process.platform === "win32" ? "junction" : "dir");
      const unsafeProject = invoke(
        ordinaryAlias,
        `${exclusionLink}${sep}..${sep}${basename(exclusionProject)}`,
        null,
      );
      expect(unsafeProject.reasons).toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(unsafeProject.calls).toBe(0);
      expect(readdirSync(ordinaryBase)).toEqual([]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("rejects a repository temporary base for absolute and equivalent relative roots", () => {
    const repository = realpathSync.native(process.cwd());
    const source = pathToFileURL(join(import.meta.dir, "..", "src", "plugin-delivery.ts")).href;
    const invoke = (repositoryRoot: string) => {
      const program = `
        const { pluginDeliveryStatus } = await import(${JSON.stringify(source)});
        let calls = 0;
        const report = pluginDeliveryStatus(
          {
            repositoryRoot: ${JSON.stringify(repositoryRoot)},
            version: ${JSON.stringify(RELEASE_VERSION)},
            hosts: [],
            attest: true,
          },
          {
            readRepositoryChannel: () => ({ commit: ${JSON.stringify(MAIN_COMMIT)}, originIsSemctx: false }),
            resolveHostHome: () => null,
            runQuery() {
              calls += 1;
              return { code: 1, out: "", err: "injected before network" };
            },
          },
        );
        process.stdout.write(JSON.stringify({ reasons: report.publicRelease.reasons, calls }));
      `;
      const child = Bun.spawnSync([process.execPath, "-e", program], {
        cwd: repository,
        env: { ...process.env, TEMP: repository, TMP: repository, TMPDIR: repository },
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(new TextDecoder().decode(child.stderr)).toBe("");
      expect(child.exitCode).toBe(0);
      return JSON.parse(new TextDecoder().decode(child.stdout)) as { reasons: string[]; calls: number };
    };

    const before = readdirSync(repository).filter((name) => name.startsWith("semctx-attestation-"));
    for (const root of [repository, ".", `packages${sep}..`]) {
      const outcome = invoke(root);
      expect(outcome.reasons).toContain("PUBLIC_RELEASE_SCRATCH_LOCATION_REJECTED");
      expect(outcome.calls).toBe(0);
    }
    const after = readdirSync(repository).filter((name) => name.startsWith("semctx-attestation-"));
    expect(after).toEqual(before);
  });

  test("asks the canonical public repository and never the inspected project's remote", () => {
    const { report, recorded } = releaseOf();

    expect(report.publicRelease.authority).toBe("attested-release");
    expect(report.publicRelease.commit).toBe(STABLE_COMMIT);
    expect(report.publicRelease.version).toBe(RELEASE_VERSION);
    expect(report.publicRelease.source).toBe("canonical-public-release");

    const fetches = gitCalls(recorded).filter((command) => command.includes(" fetch "));
    expect(fetches).toHaveLength(1);
    expect(fetches[0]).toContain(PLUGIN_DELIVERY_RELEASE_URL);
    // `origin` is a name the inspected project controls; the authority must not be reached by it.
    expect(fetches[0]).not.toContain(" origin ");
  });

  test("removes its scratch store when an internal query seam throws unexpectedly", () => {
    const base = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-attestation-throw-"));
    try {
      const source = pathToFileURL(join(import.meta.dir, "..", "src", "plugin-delivery.ts")).href;
      const program = `
        const { pluginDeliveryStatus } = await import(${JSON.stringify(source)});
        const report = pluginDeliveryStatus(
          ${JSON.stringify({ repositoryRoot: CONSUMER_ROOT, version: RELEASE_VERSION, hosts: [], attest: true })},
          {
            readRepositoryChannel: () => ({ commit: ${JSON.stringify(MAIN_COMMIT)}, originIsSemctx: false }),
            resolveHostHome: () => null,
            runQuery(command) {
              if (command.includes("init")) throw new Error("injected attestation failure");
              return { code: 1, out: "", err: "not reached" };
            },
          },
        );
        process.stdout.write(JSON.stringify(report.publicRelease.reasons));
      `;
      const child = Bun.spawnSync([process.execPath, "-e", program], {
        env: { ...process.env, TEMP: base, TMP: base },
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(new TextDecoder().decode(child.stderr)).toBe("");
      expect(child.exitCode).toBe(0);
      expect(JSON.parse(new TextDecoder().decode(child.stdout))).toContain("PUBLIC_RELEASE_ATTESTATION_UNAVAILABLE");
      expect(readdirSync(base)).toEqual([]);
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });

  test("reads the release from its own store, never from the inspected project's objects", () => {
    const { recorded } = releaseOf();

    const reads = recorded.filter((query) => query.argv.includes("cat-file"));
    expect(reads.length).toBeGreaterThan(0);
    for (const read of reads) {
      const store = read.argv.find((argument) => argument.startsWith("--git-dir="));
      expect(store).toBeDefined();
      // The store is a scratch directory of its own; the inspected project is never the object
      // source, and a forged or replaced object there cannot reach the witnesses.
      expect(store).not.toContain(CONSUMER_ROOT);
      expect(read.cwd).not.toBe(CONSUMER_ROOT);
      expect(read.argv).toContain("--no-replace-objects");
    }
  });

  test("attests from a project whose origin is not semctx", () => {
    // The regression: an attestation gated on the consumer's `origin` cannot answer for a user
    // running `semctx plugin-status --attest` inside their own project.
    const { report } = releaseOf({ origin: "https://github.com/someone/their-app.git" });

    expect(report.publicRelease.authority).toBe("attested-release");
    expect(report.publicRelease.status).toBe("resolved");
    expect(report.publicRelease.reasons).not.toContain("PUBLIC_RELEASE_ORIGIN_NOT_SEMCTX");
  });

  test("attests from a directory that is not a Git repository at all", () => {
    const { report } = releaseOf({ origin: null, mirrorCommit: null });

    expect(report.publicRelease.authority).toBe("attested-release");
    expect(report.publicRelease.status).toBe("resolved");
  });

  test("severs the ambient Git configuration that could redirect the authority", () => {
    const { recorded } = releaseOf();

    const fetch = recorded.find((query) => query.argv.includes("fetch"));
    // The whole inherited Git namespace is dropped rather than patched name by name: enumerating
    // the dangerous ones missed `GIT_CONFIG_PARAMETERS`, which re-injects configuration wholesale.
    expect(fetch?.hermeticGit).toBe(true);
    const environment = fetch?.env ?? {};
    // What is then reintroduced is an allowlist, and it pins configuration at paths that do not
    // exist and transport at verified https.
    expect(environment["GIT_CONFIG_NOSYSTEM"]).toBe("1");
    expect(environment["GIT_CONFIG_GLOBAL"]).toContain("absent-global-config");
    expect(environment["GIT_CONFIG_SYSTEM"]).toContain("absent-system-config");
    expect(environment["GIT_ALLOW_PROTOCOL"]).toBe("https");
    // Nothing in the allowlist re-enables tracing, object redirection or replacement.
    for (const reintroduced of Object.keys(environment)) {
      expect(reintroduced.startsWith("GIT_TRACE")).toBe(false);
    }
    expect(environment["GIT_OBJECT_DIRECTORY"]).toBeUndefined();
    expect(environment["GIT_ALTERNATE_OBJECT_DIRECTORIES"]).toBeUndefined();
    expect(environment["GIT_SSL_NO_VERIFY"]).toBeUndefined();
  });

  test("every local read is hermetic too, so no inherited variable can redirect it", () => {
    const { recorded } = releaseOf({}, false);

    for (const query of recorded.filter((entry) => entry.argv[0] === "git")) {
      expect(query.hermeticGit).toBe(true);
      // The local lane must still read the repository it was pointed at, so it sets no GIT_DIR.
      expect(query.env?.["GIT_DIR"]).toBeUndefined();
      expect(query.env?.["GIT_OPTIONAL_LOCKS"]).toBe("0");
    }
  });

  test("reads each host's witnesses from that host's own plugin in the release", () => {
    const { recorded } = releaseOf();
    const read = gitCalls(recorded).join("\n");

    for (const bundle of PLUGIN_RUNTIME_BUNDLES) {
      expect(read).toContain(`plugins/semctx-control/dist/${bundle}`);
      expect(read).toContain(`plugins/claude-code/dist/${bundle}`);
    }
  });

  test("a release whose two host plugins carry different bytes is refused", () => {
    const { report } = releaseOf({
      bundleContent: { claude: { "semctx.js": "a different build for the other host" } },
    });

    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_HOST_ARTIFACTS_DIVERGED");
  });

  test("a release bundle past the per-bundle ceiling is refused before it can become a witness", () => {
    const oversized = "x".repeat(PLUGIN_DELIVERY_MAX_BUNDLE_BYTES + 1);
    const { report } = releaseOf({
      bundleContent: {
        codex: { "semctx.js": oversized },
        claude: { "semctx.js": oversized },
      },
    });

    expect(report.publicRelease.status).toBe("unknown");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_INCOMPLETE");
  });

  test("a host plugin declaring another version is refused rather than averaged", () => {
    const { report } = releaseOf({ pluginVersions: { claude: "0.1.16" } });

    expect(report.publicRelease.authority).toBe("absent");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_VERSION_DIVERGED");
    expect(report.publicRelease.version).toBeNull();
  });

  test("an unreachable authority degrades to absent, never to the local mirror", () => {
    const { report } = releaseOf({ outcomes: { " fetch ": { code: 128 } } });

    expect(report.publicRelease.authority).toBe("absent");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_UNAVAILABLE");
    expect(report.publicRelease.commit).toBeNull();
    expect(report.publicRelease.source).not.toBe("git-remote-tracking-ref");
  });

  test("a timed-out attestation is its own stable reason", () => {
    const { report } = releaseOf({ outcomes: { " fetch ": { code: 1, timedOut: true } } });

    expect(report.publicRelease.authority).toBe("absent");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_TIMEOUT");
  });

  test("an unusable scratch store is refused instead of falling back to local objects", () => {
    const { report, recorded } = releaseOf({ outcomes: { " init ": { code: 1 } } });

    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_STORE_UNAVAILABLE");
    // No object read is attempted once the isolated store could not be created.
    expect(gitCalls(recorded).some((command) => command.includes("cat-file"))).toBe(false);
  });

  test("a malformed attested commit is refused rather than pasted into a path", () => {
    const { report } = releaseOf({
      outcomes: { [`rev-parse ${ATTESTED_REF}`]: { code: 0, out: "not-a-commit\n" } },
    });

    expect(report.publicRelease.authority).toBe("absent");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_ATTESTATION_MALFORMED");
  });
});

describe("plugin delivery — the default path leaves the machine alone", () => {
  test("performs no network call and reaches no remote authority", () => {
    const { report, recorded } = releaseOf({}, false);

    const commands = gitCalls(recorded);
    expect(commands.length).toBeGreaterThan(0);
    for (const command of commands) {
      expect(command).not.toContain("fetch");
      expect(command).not.toContain("ls-remote");
      expect(command).not.toContain(PLUGIN_DELIVERY_RELEASE_URL);
    }
    expect(report.publicRelease.authority).toBe("local-mirror");
    expect(report.publicRelease.status).toBe("unknown");
  });

  test("reads the mirror with replacement objects and lazy fetching disabled", () => {
    const { recorded } = releaseOf({}, false);

    for (const query of recorded.filter((entry) => entry.argv[0] === "git")) {
      // Replacement is refused by `--no-replace-objects` on the command itself, and any inherited
      // `GIT_REPLACE_REF_BASE` is gone with the rest of the namespace.
      expect(query.hermeticGit).toBe(true);
      expect(query.env?.["GIT_NO_LAZY_FETCH"]).toBe("1");
    }
    const reads = recorded.filter((query) => query.argv.includes("cat-file")
      || query.argv.includes("rev-parse"));
    for (const read of reads) expect(read.argv).toContain("--no-replace-objects");
  });

  test("refuses a partial clone rather than letting a local read become a fetch", () => {
    const { report, recorded } = releaseOf({ partialClone: "origin" }, false);

    expect(report.publicRelease.authority).toBe("absent");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_LOCAL_STORE_PARTIAL");
    // The commit is never read, so no missing object can trigger a promisor round trip.
    expect(gitCalls(recorded).some((command) => command.includes("cat-file"))).toBe(false);
  });

  test("stays informational in a project that is not a semctx clone", () => {
    const { report } = releaseOf({ origin: "https://github.com/someone/their-app.git" }, false);

    expect(report.publicRelease.authority).toBe("absent");
    expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_ORIGIN_NOT_SEMCTX");
  });
});

describe("plugin delivery — activation is an independent dimension", () => {
  const unobservable = {
    codex: { status: "unknown" as const, version: null, reason: "no loaded-plugin version" },
    claude: { status: "unknown" as const, version: null, reason: "no loaded-plugin version" },
  };

  test("an unknown delivery authority does not suppress the activation action", () => {
    // The mirror cannot license delivery, but how a running session picks up what is already on
    // disk is a different question, and the answer to it does not become unknown.
    const report = statusOf({
      publicRelease: { authority: "local-mirror", source: "git-remote-tracking-ref" },
      sessions: unobservable,
    });

    expect(report.delivery).toBe("UNKNOWN");
    expect(report.hosts.codex.activation ?? "").toContain("new Codex task");
    expect(report.hosts.claude.activation ?? "").toContain("/reload-plugins");
  });

  test("an unknown delivery authority still proposes no install or update command", () => {
    const report = statusOf({
      publicRelease: { authority: "local-mirror", source: "git-remote-tracking-ref" },
      sessions: unobservable,
    });

    expect(report.hosts.codex.convergence).toEqual([]);
    expect(report.hosts.claude.convergence).toEqual([]);
    expect(report.next.some((step) => step.includes("plugin add"))).toBe(false);
    expect(report.next.some((step) => step.includes("plugin update"))).toBe(false);
  });

  test("a host that never reached the session layer proposes nothing at all", () => {
    const report = statusOf({ queryOutcomes: { "codex plugin list --json": { code: 1, timedOut: true } } });

    expect(report.hosts.codex.activation).toBeNull();
    expect(report.hosts.codex.convergence).toEqual([]);
  });
});

describe("plugin delivery — local artifacts are bounded before they are read", () => {
  test("refuses a POSIX backslash before any confined filesystem walk", () => {
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-backslash-root-")));
    const outside = resolve(root, "..", `${basename(root)}-outside.json`);
    const inside = join(root, "inside.json");
    writeFileSync(outside, "outside");
    writeFileSync(inside, "inside");
    const calls: string[] = [];
    const original = fs.lstatSync;
    const probe = spyOn(fs, "lstatSync").mockImplementation(((path, options) => {
      calls.push(String(path));
      return original(path, options as never);
    }) as typeof fs.lstatSync);
    try {
      expect(readConfinedFile(outside, root, 64)).toBeNull();
      expect(calls.some((path) => path === outside || path.startsWith(outside + sep))).toBe(false);
      calls.length = 0;
      expect(readConfinedFile(inside, root, 64)?.toString("utf8")).toBe("inside");
      expect(calls.some((path) => path === inside)).toBe(true);
      const ambiguous = `${root}/..\\${basename(outside)}`;
      expect(readConfinedFile(ambiguous, root, 64)).toBeNull();
      expect(readConfinedFile(`${inside}${sep}.${sep}`, root, 64)).toBeNull();
      const safe = join(root, "safe");
      mkdirSync(safe);
      expect(readConfinedFile(
        `${safe}${sep}..${sep}${basename(inside)}`,
        root,
        64,
      )?.toString("utf8")).toBe("inside");

      const linkedRoot = join(root, "linked-root");
      const other = join(root, "other");
      mkdirSync(other);
      symlinkSync(other, linkedRoot, process.platform === "win32" ? "junction" : "dir");
      expect(readConfinedFile(inside, `${linkedRoot}${sep}..${sep}`, 64)).toBeNull();

      const fileRoot = join(root, "file-root");
      writeFileSync(fileRoot, "not a directory");
      expect(readConfinedFile(inside, `${fileRoot}${sep}..${sep}`, 64)).toBeNull();
      expect(readConfinedFile(inside, `${safe}${sep}..${sep}`, 64)?.toString("utf8")).toBe("inside");
    } finally {
      probe.mockRestore();
      rmSync(root, { recursive: true, force: true });
      rmSync(outside, { force: true });
    }
  });

  test("an oversized manifest and an oversized bundle are refused on their metadata", () => {
    const home = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-plugin-delivery-oversized-"));
    const codexMarketplaceRoot = join(home, ".tmp", "marketplaces", "semctx-stable");
    const claudeMarketplaceRoot = join(home, "plugins", "marketplaces", "semctx-stable");
    const codexCache = join(home, "plugins", "cache", "semctx-stable", "semctx-control", RELEASE_VERSION);
    const claudeCache = join(home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION);
    // Host-reported paths are only accepted when they exist inside the host home, so the tree has
    // to be real; the ceilings are what is under test, not the confinement.
    mkdirSync(codexMarketplaceRoot, { recursive: true });
    mkdirSync(claudeMarketplaceRoot, { recursive: true });
    mkdirSync(join(codexCache, ".codex-plugin"), { recursive: true });
    mkdirSync(join(codexCache, "dist"), { recursive: true });
    mkdirSync(join(claudeCache, ".claude-plugin"), { recursive: true });

    writeFileSync(join(codexCache, ".codex-plugin", "plugin.json"), JSON.stringify({
      name: "semctx-control",
      version: RELEASE_VERSION,
    }));
    for (const name of PLUGIN_RUNTIME_BUNDLES) writeFileSync(join(codexCache, "dist", name), `bundle ${name}`);
    // One bundle past the ceiling: its digest stays unproven rather than being allocated.
    writeFileSync(
      join(codexCache, "dist", "semctx-mcp.js"),
      Buffer.alloc(PLUGIN_DELIVERY_MAX_BUNDLE_BYTES + 1024, 0x61),
    );
    // A "manifest" far past the ceiling: refused before it is parsed, so the payload is unreadable.
    writeFileSync(
      join(claudeCache, ".claude-plugin", "plugin.json"),
      Buffer.alloc(PLUGIN_DELIVERY_MAX_MANIFEST_BYTES + 1024, 0x20),
    );

    try {
      const dependencies = fakeDependencies({
        hostHomes: { codex: home, claude: home },
        codexMarketplaces: codexMarketplaces({ root: codexMarketplaceRoot }),
        claudeMarketplaces: claudeMarketplaces({ installLocation: claudeMarketplaceRoot }),
        claudePlugins: claudePlugins({ installPath: claudeCache }),
        snapshots: { [codexMarketplaceRoot]: {}, [claudeMarketplaceRoot]: {} },
      });
      const partial: Partial<PluginDeliveryDependencies> = { ...dependencies };
      // The real payload reader runs: the ceilings under test are the ones it applies.
      delete partial.readInstalledPayload;
      // Snapshot behavior is not under test. Keep this injected probe path-insensitive because a
      // Windows runner may canonicalize the accepted root away from its original drive alias.
      partial.readMarketplaceSnapshot = () => snapshotProbe();
      const report = pluginDeliveryStatus(
        { repositoryRoot: "/work/project", version: RELEASE_VERSION, hosts: ["codex", "claude"] },
        partial,
      );

      expect(report.hosts.codex.installed.contentMatchesSnapshot).toBeNull();
      expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_CONTENT_UNPROVEN");
      expect(report.hosts.claude.reasons).toContain("INSTALLED_CACHE_UNREADABLE");
      expect(report.delivery).toBe("UNKNOWN");
    } finally {
      rmSync(home, { recursive: true, force: true });
    }
  });

  test("a bundle enlarged after its metadata was read is never hashed past the ceiling", () => {
    // Deterministically enlarge the same open file after fstat and before its first read. A
    // stat-then-read implementation would allocate or hash past the declared ceiling; the bounded
    // descriptor reader requests one extra byte and refuses the artifact instead.
    const home = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-plugin-delivery-swap-"));
    const swapped = join(home, "semctx.js");
    writeFileSync(swapped, "bundle semctx.js");

    try {
      let enlarged = false;
      const bytes = readConfinedFile(swapped, home, PLUGIN_DELIVERY_MAX_BUNDLE_BYTES, () => {
        truncateSync(swapped, PLUGIN_DELIVERY_MAX_BUNDLE_BYTES + 4096);
        enlarged = true;
      });

      expect(enlarged).toBe(true);
      expect(bytes).toBeNull();
    } finally {
      rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("Claude plugin metadata — declarative read-only inventory", () => {
  test("honours an absolute CLAUDE_CONFIG_DIR and refuses relative or network roots", () => {
    const physicalTemporaryRoot = PHYSICAL_TEMPORARY_ROOT;
    const configured = join(physicalTemporaryRoot, "claude-config-root");
    expect(resolveClaudePluginHome(configured, join(physicalTemporaryRoot, "ignored-home"))).toBe(resolve(configured));
    const nonBreakingSpace = `${configured}\u00a0`;
    expect(resolveClaudePluginHome(nonBreakingSpace, join(physicalTemporaryRoot, "ignored-home"))).toBe(
      resolve(nonBreakingSpace),
    );
    expect(resolveClaudePluginHome("relative-profile", join(physicalTemporaryRoot, "ignored-home"))).toBeNull();
    expect(resolveClaudePluginHome("   ", join(physicalTemporaryRoot, "ignored-home"))).toBeNull();
    expect(resolveClaudePluginHome("\\\\server\\share", join(physicalTemporaryRoot, "ignored-home"))).toBeNull();
    if (process.platform === "win32") {
      expect(resolveClaudePluginHome("\\other-project", join(physicalTemporaryRoot, "ignored-home"))).toBeNull();
      expect(resolveClaudePluginHome("/other-project", join(physicalTemporaryRoot, "ignored-home"))).toBeNull();
      expect(resolveClaudePluginHome("C:other-project", join(physicalTemporaryRoot, "ignored-home"))).toBeNull();
      expect(resolveClaudePluginHome("C:\\physical\\profile", join(physicalTemporaryRoot, "ignored-home")))
        .toBe(resolve("C:\\physical\\profile"));
    } else {
      expect(resolveClaudePluginHome("/other-project", join(physicalTemporaryRoot, "ignored-home")))
        .toBe("/other-project");
    }
    expect(resolveClaudePluginHome("", join(physicalTemporaryRoot, "user-home"))).toBe(
      resolve(join(physicalTemporaryRoot, "user-home", ".claude")),
    );
    expect(resolveClaudePluginHome(undefined, join(physicalTemporaryRoot, "user-home"))).toBe(
      resolve(join(physicalTemporaryRoot, "user-home", ".claude")),
    );
  });

  test("validates raw home traversal before normalization erases unsafe components", () => {
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-claude-raw-home-")));
    const profile = join(root, "profile");
    const safe = join(root, "safe");
    const target = join(root, "target", "nested");
    const linked = join(root, "linked");
    const regular = join(root, "regular");
    const project = join(root, "project");
    mkdirSync(profile);
    mkdirSync(safe);
    mkdirSync(target, { recursive: true });
    mkdirSync(project);
    symlinkSync(target, linked, process.platform === "win32" ? "junction" : "dir");
    writeFileSync(regular, "not a directory");
    const through = (component: string): string => `${component}${sep}..${sep}profile`;
    const safeHome = through(safe);
    try {
      expect(resolveClaudePluginHome(through(linked))).toBeNull();
      expect(resolveClaudePluginHome(through(regular))).toBeNull();
      expect(readClaudePluginMetadataInventory(project, through(linked))).toBeNull();
      expect(readClaudePluginMetadataInventory(project, through(regular))).toBeNull();
      expect(resolveClaudePluginHome(safeHome)).toBe(safeHome);
      expect(readClaudePluginMetadataInventory(project, safeHome)).toEqual({
        marketplaces: [],
        plugins: [],
        settingsValid: true,
        effectiveEnablement: {},
      });
      expect(readClaudePluginMetadataInventory(project, safeHome, () => {
        rmSync(safe, { recursive: true });
        symlinkSync(target, safe, process.platform === "win32" ? "junction" : "dir");
      })).toBeNull();
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  function fixture(): { home: string; project: string; marketplace: string; installed: string } {
    // macOS exposes tmpdir() through /var -> /private/var. The production reader correctly rejects
    // a linked root, so fixtures must pass the physical directory they actually own.
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-claude-metadata-")));
    const home = join(root, ".claude");
    const project = join(root, "project");
    const plugins = join(home, "plugins");
    mkdirSync(plugins, { recursive: true });
    mkdirSync(join(project, ".claude"), { recursive: true });
    const marketplace = join(plugins, "known_marketplaces.json");
    const installed = join(plugins, "installed_plugins.json");
    writeFileSync(marketplace, JSON.stringify({
      "semctx-stable": {
        source: { source: "github", repo: "hoklims/semctx", ref: "stable" },
        installLocation: join(plugins, "marketplaces", "semctx-stable"),
        lastUpdated: "2026-09-26T00:00:00Z",
      },
    }));
    writeFileSync(installed, JSON.stringify({
      version: 2,
      plugins: {
        "semctx@semctx-stable": [{
          scope: "user",
          installPath: join(plugins, "cache", "semctx-stable", "semctx", RELEASE_VERSION),
          version: RELEASE_VERSION,
        }],
      },
    }));
    writeFileSync(join(home, "settings.json"), JSON.stringify({
      enabledPlugins: { "semctx@semctx-stable": true },
    }));
    return { home, project, marketplace, installed };
  }

  test("projects the pinned Claude metadata shape without changing profile bytes", () => {
    const value = fixture();
    const before = [value.marketplace, value.installed, join(value.home, "settings.json")]
      .map((path) => readFileSync(path));
    try {
      const inventory = readClaudePluginMetadataInventory(value.project, value.home);
      expect(inventory?.marketplaces).toEqual([{
        name: "semctx-stable",
        sourceKind: "github",
        repo: "hoklims/semctx",
        ref: "stable",
        installLocation: join(value.home, "plugins", "marketplaces", "semctx-stable"),
      }]);
      expect(inventory?.plugins).toEqual([{
        id: "semctx@semctx-stable",
        scope: "user",
        enabled: true,
        enablementScope: "user",
        version: RELEASE_VERSION,
        installPath: join(value.home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION),
      }]);
      const after = [value.marketplace, value.installed, join(value.home, "settings.json")]
        .map((path) => readFileSync(path));
      expect(after).toEqual(before);
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("projects every native marketplace source form and rejects unknown or incomplete entries", () => {
    const sources = [
      {
        kind: "github",
        source: { source: "github", repo: "hoklims/semctx", ref: "stable" },
        value: "hoklims/semctx",
      },
      {
        kind: "git",
        source: { source: "git", url: "https://github.com/hoklims/semctx.git", ref: "stable" },
        value: "https://github.com/hoklims/semctx.git",
      },
    ] as const;
    for (const scenario of sources) {
      const value = fixture();
      try {
        writeFileSync(value.marketplace, JSON.stringify({
          "semctx-stable": {
            source: scenario.source,
            installLocation: join(value.home, "plugins", "marketplaces", "semctx-stable"),
            lastUpdated: "2026-09-26T00:00:00Z",
          },
        }));
        const inventory = readClaudePluginMetadataInventory(value.project, value.home);
        expect(inventory?.marketplaces[0]?.["repo"]).toBe(scenario.value);
        expect(inventory?.marketplaces[0]?.["sourceKind"]).toBe(scenario.kind);
      } finally {
        rmSync(join(value.home, ".."), { recursive: true, force: true });
      }
    }

    for (const source of [
      { source: "github", repo: "hoklims/semctx", ref: "stable" },
      { source: "git", url: "https://github.com/hoklims/semctx.git", ref: "stable" },
    ]) {
      const value = fixture();
      try {
        for (const installLocation of [
          "\0",
          "relative-marketplace",
          `${value.home}\nmarketplace`,
          ...(process.platform === "win32" ? ["\\other", "/other", "C:other"] : []),
        ]) {
          writeFileSync(value.marketplace, JSON.stringify({
            "semctx-stable": {
              source,
              installLocation,
              lastUpdated: "2026-09-26T00:00:00Z",
            },
          }));
          expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
        }
      } finally {
        rmSync(join(value.home, ".."), { recursive: true, force: true });
      }
    }

    const directory = fixture();
    try {
      const directoryPath = join(directory.home, "local-marketplace");
      writeFileSync(directory.marketplace, JSON.stringify({
        "semctx-stable": {
          source: { source: "directory", path: directoryPath },
          installLocation: join(directory.home, "plugins", "marketplaces", "semctx-stable"),
          lastUpdated: "2026-09-26T00:00:00Z",
        },
      }));
      expect(readClaudePluginMetadataInventory(directory.project, directory.home)?.marketplaces[0])
        .toEqual({
          name: "semctx-stable",
          sourceKind: "directory",
          path: directoryPath,
          installLocation: join(directory.home, "plugins", "marketplaces", "semctx-stable"),
        });
    } finally {
      rmSync(join(directory.home, ".."), { recursive: true, force: true });
    }

    for (const entry of [
      {
        source: { source: "future", repo: "hoklims/semctx" },
        installLocation: "C:/fixture",
        lastUpdated: "2026-09-26T00:00:00Z",
      },
      {
        source: { source: "github", repo: "hoklims/semctx" },
        installLocation: "C:/fixture",
      },
      {
        source: { source: "directory", path: "hoklims/semctx" },
        installLocation: "C:/fixture",
        lastUpdated: "2026-09-26T00:00:00Z",
      },
      {
        source: { source: "github", repo: "hoklims/semctx\0" },
        installLocation: join(PHYSICAL_TEMPORARY_ROOT, "marketplace"),
        lastUpdated: "2026-09-26T00:00:00Z",
      },
      {
        source: { source: "git", url: "https://github.com/hoklims/sem\nctx.git" },
        installLocation: join(PHYSICAL_TEMPORARY_ROOT, "marketplace"),
        lastUpdated: "2026-09-26T00:00:00Z",
      },
    ]) {
      const value = fixture();
      try {
        writeFileSync(value.marketplace, JSON.stringify({ "semctx-stable": entry }));
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
      } finally {
        rmSync(join(value.home, ".."), { recursive: true, force: true });
      }
    }
  });

  test("matches native optional installed fields while refusing present fields of the wrong type", () => {
    const value = fixture();
    const writeEntry = (entry: Record<string, unknown>): void => writeFileSync(
      value.installed,
      JSON.stringify({ version: 2, plugins: { "semctx@semctx-stable": [entry] } }),
    );
    const base = {
      scope: "user",
      installPath: join(value.home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION),
    };
    try {
      writeEntry(base);
      expect(readClaudePluginMetadataInventory(value.project, value.home)?.plugins[0]?.["version"])
        .toBeUndefined();
      writeEntry({ ...base, installedAt: "2026-09-26T00:00:00Z" });
      expect(readClaudePluginMetadataInventory(value.project, value.home)).not.toBeNull();
      for (const malformed of [
        { ...base, version: 7 },
        { ...base, installedAt: 7 },
        { ...base, lastUpdated: 7 },
        { ...base, gitCommitSha: 7 },
      ]) {
        writeEntry(malformed);
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
      }
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("rejects malformed declared paths before filtering another project's registration", () => {
    const value = fixture();
    const writeEntry = (entry: Record<string, unknown>): void => writeFileSync(
      value.installed,
      JSON.stringify({ version: 2, plugins: { "semctx@semctx-stable": [entry] } }),
    );
    const installPath = join(value.home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION);
    try {
      for (const projectPath of ["\0", "relative-project", `${value.project}\nchild`]) {
        writeEntry({ scope: "project", projectPath, installPath, version: RELEASE_VERSION });
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
        writeEntry({ scope: "user", projectPath, installPath, version: RELEASE_VERSION });
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
      }
      if (process.platform === "win32") {
        for (const projectPath of ["\\other-project", "/other-project", "C:other-project"]) {
          writeEntry({ scope: "project", projectPath, installPath, version: RELEASE_VERSION });
          expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
        }
      }
      for (const malformedInstallPath of ["\0", "relative-cache", `${installPath}\nchild`]) {
        writeEntry({ scope: "user", installPath: malformedInstallPath, version: RELEASE_VERSION });
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
      }
      if (process.platform !== "win32") {
        writeEntry({ scope: "user", installPath: `${installPath}\\child`, version: RELEASE_VERSION });
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
      }
      if (process.platform === "win32") {
        for (const malformedInstallPath of ["\\cache", "/cache", "C:cache"]) {
          writeEntry({ scope: "user", installPath: malformedInstallPath, version: RELEASE_VERSION });
          expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
        }
      }

      writeEntry({
        scope: "local",
        projectPath: join(value.project, "..", "other-project"),
        installPath,
        version: RELEASE_VERSION,
      });
      expect(readClaudePluginMetadataInventory(value.project, value.home)).toEqual({
        marketplaces: [{
          name: "semctx-stable",
          sourceKind: "github",
          repo: "hoklims/semctx",
          ref: "stable",
          installLocation: join(value.home, "plugins", "marketplaces", "semctx-stable"),
        }],
        plugins: [],
        settingsValid: true,
        effectiveEnablement: { "semctx@semctx-stable": { enabled: true, scope: "user" } },
      });

      writeEntry({
        scope: "user",
        projectPath: value.project,
        installPath,
        version: RELEASE_VERSION,
      });
      expect(readClaudePluginMetadataInventory(value.project, value.home)?.plugins[0])
        .toMatchObject({ scope: "user", projectPath: value.project });
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("accepts native Windows separators and refuses unsupported POSIX backslashes", () => {
    const value = fixture();
    const installPath = join(value.home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION);
    const declaredProject = process.platform === "win32"
      ? value.project
      : `${resolve(value.project, "..")}\\project`;
    try {
      writeFileSync(value.installed, JSON.stringify({
        version: 2,
        plugins: {
          "semctx@semctx-stable": [{
            scope: "project",
            projectPath: declaredProject,
            installPath,
            version: RELEASE_VERSION,
          }],
        },
      }));
      const inventory = readClaudePluginMetadataInventory(value.project, value.home);
      if (process.platform === "win32") expect(inventory?.plugins).toHaveLength(1);
      else expect(inventory).toBeNull();
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("keeps enablement unknown when settings are absent or malformed", () => {
    for (const settings of [null, "{not-json"]) {
      const value = fixture();
      try {
        const path = join(value.home, "settings.json");
        rmSync(path, { force: true });
        if (settings !== null) writeFileSync(path, settings);
        const inventory = readClaudePluginMetadataInventory(value.project, value.home);
        expect(inventory?.plugins[0]?.["enabled"]).toBeUndefined();
      } finally {
        rmSync(join(value.home, ".."), { recursive: true, force: true });
      }
    }
  });

  test("treats proven missing registries as empty and refuses malformed, linked or drifting metadata", () => {
    const missing = fixture();
    try {
      rmSync(missing.installed);
      expect(readClaudePluginMetadataInventory(missing.project, missing.home)?.plugins).toEqual([]);
    } finally {
      rmSync(join(missing.home, ".."), { recursive: true, force: true });
    }

    const malformed = fixture();
    try {
      writeFileSync(malformed.installed, JSON.stringify({ version: 2, plugins: [] }));
      expect(readClaudePluginMetadataInventory(malformed.project, malformed.home)).toBeNull();
    } finally {
      rmSync(join(malformed.home, ".."), { recursive: true, force: true });
    }

    const linked = fixture();
    try {
      const outside = join(linked.home, "..", "outside-plugins");
      mkdirSync(outside);
      writeFileSync(join(outside, "known_marketplaces.json"), readFileSync(linked.marketplace));
      writeFileSync(join(outside, "installed_plugins.json"), readFileSync(linked.installed));
      rmSync(join(linked.home, "plugins"), { recursive: true });
      symlinkSync(outside, join(linked.home, "plugins"), process.platform === "win32" ? "junction" : "dir");
      expect(readClaudePluginMetadataInventory(linked.project, linked.home)).toBeNull();
    } finally {
      rmSync(join(linked.home, ".."), { recursive: true, force: true });
    }

    const drifting = fixture();
    try {
      expect(readClaudePluginMetadataInventory(drifting.project, drifting.home, () => {
        writeFileSync(drifting.installed, JSON.stringify({ version: 2, plugins: {} }));
      })).toBeNull();
    } finally {
      rmSync(join(drifting.home, ".."), { recursive: true, force: true });
    }
  });

  test("a fresh physical profile is empty, creates nothing, and rejects an absent-parent link swap", () => {
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-claude-fresh-profile-")));
    const home = join(root, ".claude");
    const project = join(root, "project");
    mkdirSync(home);
    mkdirSync(project);
    try {
      expect(readClaudePluginMetadataInventory(project, home)).toEqual({
        marketplaces: [],
        plugins: [],
        settingsValid: true,
        effectiveEnablement: {},
      });
      expect(readdirSync(home)).toEqual([]);

      const outside = join(root, "outside");
      mkdirSync(outside);
      writeFileSync(join(outside, "known_marketplaces.json"), "{}");
      writeFileSync(join(outside, "installed_plugins.json"), '{"version":2,"plugins":{}}');
      const swapped = readClaudePluginMetadataInventory(project, home, () => {
        symlinkSync(outside, join(home, "plugins"), process.platform === "win32" ? "junction" : "dir");
      });
      expect(swapped).toBeNull();

      const linkedParent = join(root, "linked-parent");
      symlinkSync(outside, linkedParent, process.platform === "win32" ? "junction" : "dir");
      expect(readClaudePluginMetadataInventory(project, join(linkedParent, "missing-profile")))
        .toBeNull();
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("validates repository-root controls before resolving relative segments", () => {
    const value = fixture();
    try {
      for (const control of ["\0", "\n", "\u007f"]) {
        expect(readClaudePluginMetadataInventory(
          `${value.project}/invalid${control}/..`,
          value.home,
        )).toBeNull();
      }
      if (process.platform !== "win32") {
        expect(readClaudePluginMetadataInventory(
          `${value.project}/unsupported\\component/..`,
          value.home,
        )).toBeNull();
      }
      mkdirSync(join(value.project, "subdir"));
      const relativeProject = relative(process.cwd(), value.project);
      expect(readClaudePluginMetadataInventory(
        join(relativeProject, "subdir", ".."),
        value.home,
      )).not.toBeNull();

      const root = resolve(value.project, "..");
      const target = join(root, "target", "nested");
      const linked = join(root, "linked-project");
      const regular = join(root, "regular-project");
      mkdirSync(target, { recursive: true });
      symlinkSync(target, linked, process.platform === "win32" ? "junction" : "dir");
      writeFileSync(regular, "not a directory");
      expect(readClaudePluginMetadataInventory(
        `${linked}${sep}..${sep}project`,
        value.home,
      )).toBeNull();
      expect(readClaudePluginMetadataInventory(
        `${regular}${sep}..${sep}project`,
        value.home,
      )).toBeNull();
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("rejects nonlocal repository shapes before any filesystem inspection", () => {
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-repository-shape-")));
    const home = join(root, "profile");
    const project = join(root, "project");
    mkdirSync(home);
    mkdirSync(join(project, "subdir"), { recursive: true });
    const calls: string[] = [];
    const original = fs.lstatSync;
    const probe = spyOn(fs, "lstatSync").mockImplementation(((path, options) => {
      calls.push(String(path));
      return original(path, options as never);
    }) as typeof fs.lstatSync);
    const invalid = process.platform === "win32"
      ? ["\\\\audit.invalid\\share", "\\\\?\\C:\\device", "\\root-relative", "/root-relative", "C:drive-relative"]
      : ["\\\\audit.invalid\\share", "relative\\backslash"];
    try {
      for (const repositoryRoot of invalid) {
        calls.length = 0;
        expect(readClaudePluginMetadataInventory(repositoryRoot, home)).toBeNull();
        expect(calls).toEqual([]);
      }

      calls.length = 0;
      const relativeProject = relative(process.cwd(), project);
      expect(readClaudePluginMetadataInventory(
        join(relativeProject, "subdir", ".."),
        home,
      )).not.toBeNull();
      expect(calls.length).toBeGreaterThan(0);
    } finally {
      probe.mockRestore();
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("fails closed on Bun 1.4 POSIX backslash paths while normal physical profiles remain readable", () => {
    const root = realpathSync.native(mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-claude-separator-")));
    const project = join(root, "project");
    const ordinaryProfile = join(root, "profile");
    const home = process.platform === "win32" ? ordinaryProfile : `${ordinaryProfile}\\literal`;
    const plugins = join(home, "plugins");
    const installed = join(plugins, "installed_plugins.json");
    mkdirSync(project);
    mkdirSync(plugins, { recursive: true });
    writeFileSync(join(home, "settings.json"), "{}");
    writeFileSync(installed, "{not-json");
    const malformedBefore = readFileSync(installed);
    try {
      expect(readClaudePluginMetadataInventory(project, home)).toBeNull();
      expect(readFileSync(installed)).toEqual(malformedBefore);

      writeFileSync(installed, '{"version":2,"plugins":{}}');
      if (process.platform !== "win32") {
        expect(readClaudePluginMetadataInventory(project, home)).toBeNull();
      }
      mkdirSync(ordinaryProfile, { recursive: true });
      writeFileSync(join(ordinaryProfile, "settings.json"), "{}");
      expect(readClaudePluginMetadataInventory(project, ordinaryProfile)).toEqual({
        marketplaces: [],
        plugins: [],
        settingsValid: true,
        effectiveEnablement: {},
      });
    } finally {
      rmSync(root, { recursive: true, force: true });
      if (process.platform !== "win32") rmSync(home, { recursive: true, force: true });
    }
  });

  test("uses only the selected project's project and local enablement scopes", () => {
    const value = fixture();
    try {
      writeFileSync(value.installed, JSON.stringify({
        version: 2,
        plugins: {
          "semctx@semctx-stable": [
            {
              scope: "project",
              projectPath: value.project,
              installPath: join(value.home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION),
              version: RELEASE_VERSION,
            },
            {
              scope: "local",
              projectPath: join(value.project, "..", "other"),
              installPath: join(value.home, "plugins", "cache", "semctx-stable", "semctx", RELEASE_VERSION),
              version: RELEASE_VERSION,
            },
          ],
        },
      }));
      writeFileSync(join(value.project, ".claude", "settings.json"), JSON.stringify({
        enabledPlugins: { "semctx@semctx-stable": false },
      }));
      const inventory = readClaudePluginMetadataInventory(value.project, value.home);
      expect(inventory?.plugins).toHaveLength(1);
      expect(inventory?.plugins[0]).toMatchObject({ scope: "project", enabled: false });
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("matches Claude's user then project then local enablement precedence", () => {
    const scenarios = [
      { user: true, project: undefined, local: undefined, expected: true },
      { user: true, project: false, local: undefined, expected: false },
      { user: true, project: true, local: false, expected: false },
      { user: false, project: true, local: undefined, expected: true },
    ] as const;
    for (const scenario of scenarios) {
      const value = fixture();
      try {
        const id = "semctx@semctx-stable";
        writeFileSync(join(value.home, "settings.json"), JSON.stringify({
          enabledPlugins: { [id]: scenario.user },
        }));
        if (scenario.project !== undefined) {
          writeFileSync(join(value.project, ".claude", "settings.json"), JSON.stringify({
            enabledPlugins: { [id]: scenario.project },
          }));
        }
        if (scenario.local !== undefined) {
          writeFileSync(join(value.project, ".claude", "settings.local.json"), JSON.stringify({
            enabledPlugins: { [id]: scenario.local },
          }));
        }
        const inventory = readClaudePluginMetadataInventory(value.project, value.home);
        expect(inventory?.plugins[0]?.["enabled"]).toBe(scenario.expected);
        const expectedScope = scenario.local !== undefined
          ? "local"
          : scenario.project !== undefined ? "project" : "user";
        expect(inventory?.plugins[0]?.["enablementScope"]).toBe(expectedScope);
      } finally {
        rmSync(join(value.home, ".."), { recursive: true, force: true });
      }
    }
  });

  test("a malformed higher-precedence settings file makes enablement unknown", () => {
    const value = fixture();
    try {
      writeFileSync(join(value.project, ".claude", "settings.json"), "{not-json");
      const inventory = readClaudePluginMetadataInventory(value.project, value.home);
      expect(inventory?.plugins[0]?.["enabled"]).toBeUndefined();
      expect(inventory?.settingsValid).toBe(false);
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("revalidates every settings layer before returning effective enablement", () => {
    const value = fixture();
    try {
      const projectSettings = join(value.project, ".claude", "settings.json");
      writeFileSync(projectSettings, JSON.stringify({
        enabledPlugins: { "semctx@semctx-stable": true },
      }));
      const inventory = readClaudePluginMetadataInventory(value.project, value.home, () => {
        writeFileSync(projectSettings, JSON.stringify({
          enabledPlugins: { "semctx@semctx-stable": false },
        }));
      });
      expect(inventory).toBeNull();
    } finally {
      rmSync(join(value.home, ".."), { recursive: true, force: true });
    }
  });

  test("revalidates every declared traversal observation before returning inventory", () => {
    const exercise = (
      configure: (value: ReturnType<typeof fixture>, rawPath: string) => void,
    ): void => {
      for (const dotted of [false, true]) {
        const value = fixture();
        const root = resolve(value.home, "..");
        const erased = join(root, "erased");
        const target = join(root, "target", "nested");
        mkdirSync(erased);
        mkdirSync(target, { recursive: true });
        const rawPath = dotted
          ? `${erased}${sep}..${sep}declared-target`
          : join(erased, "declared-target");
        try {
          configure(value, rawPath);
          expect(readClaudePluginMetadataInventory(value.project, value.home)).not.toBeNull();
          expect(readClaudePluginMetadataInventory(value.project, value.home, () => {
            rmSync(erased, { recursive: true });
            symlinkSync(target, erased, process.platform === "win32" ? "junction" : "dir");
          })).toBeNull();
        } finally {
          rmSync(root, { recursive: true, force: true });
        }
      }
    };

    const exerciseField = (
      configure: (value: ReturnType<typeof fixture>, rawPath: string) => void,
    ): void => {
      exercise(configure);
      const value = fixture();
      const root = resolve(value.home, "..");
      const rawPath = join(root, "declared-regular-file");
      writeFileSync(rawPath, "not a directory");
      try {
        configure(value, rawPath);
        expect(readClaudePluginMetadataInventory(value.project, value.home)).toBeNull();
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    };

    for (const source of [
      { source: "github", repo: "hoklims/semctx", ref: "stable" },
      { source: "git", url: "https://github.com/hoklims/semctx.git", ref: "stable" },
      { source: "directory", path: join(PHYSICAL_TEMPORARY_ROOT, "semctx-local-marketplace") },
    ]) {
      exerciseField((value, rawPath) => {
        writeFileSync(value.marketplace, JSON.stringify({
          "semctx-stable": {
            source,
            installLocation: rawPath,
            lastUpdated: "2026-09-27T00:00:00Z",
          },
        }));
      });
    }

    exerciseField((value, rawPath) => {
      writeFileSync(value.marketplace, JSON.stringify({
        "semctx-stable": {
          source: { source: "directory", path: rawPath },
          installLocation: join(value.home, "plugins", "marketplaces", "semctx-stable"),
          lastUpdated: "2026-09-27T00:00:00Z",
        },
      }));
    });

    exerciseField((value, rawPath) => {
      writeFileSync(value.installed, JSON.stringify({
        version: 2,
        plugins: {
          "semctx@semctx-stable": [{
            scope: "user",
            installPath: rawPath,
            version: RELEASE_VERSION,
          }],
        },
      }));
    });

    exerciseField((value, rawPath) => {
      writeFileSync(value.installed, JSON.stringify({
        version: 2,
        plugins: {
          "semctx@semctx-stable": [{
            scope: "user",
            projectPath: rawPath,
            installPath: join(value.home, "plugins", "cache", "semctx", RELEASE_VERSION),
            version: RELEASE_VERSION,
          }],
        },
      }));
    });
  });
});

/**
 * The three delivery states over real artifacts.
 *
 * Everything below the release is genuine: real marketplace snapshots and real cache entries on
 * disk, read by the production probes, digested by the production digester, confined by the
 * production path checks, and composed by the production verdict logic. Only the process seam is
 * doubled — including the attestation's, because a local stand-in for the public authority is
 * exactly what the design now refuses to accept.
 */
describe("plugin delivery — the three delivery states over real artifacts", () => {
  const MARKETPLACE = "semctx-stable";

  function writePlugin(root: string, manifest: string, version: string, bundle: (name: string) => string): void {
    mkdirSync(join(root, manifest), { recursive: true });
    mkdirSync(join(root, "dist"), { recursive: true });
    writeFileSync(join(root, manifest, "plugin.json"), JSON.stringify({
      ...(manifest === ".codex-plugin" ? { name: "semctx-control" } : {}),
      version,
    }));
    for (const name of PLUGIN_RUNTIME_BUNDLES) writeFileSync(join(root, "dist", name), bundle(name));
  }

  /** A host home laid out exactly as its installer leaves it, holding the released payload. */
  function materialise(home: string, bundle: (name: string) => string = releasedBundle): {
    codexMarketplace: string;
    claudeMarketplace: string;
    codexCache: string;
    claudeCache: string;
  } {
    const codexMarketplace = join(home, ".tmp", "marketplaces", MARKETPLACE);
    const claudeMarketplace = join(home, "plugins", "marketplaces", MARKETPLACE);
    const codexCache = join(home, "plugins", "cache", MARKETPLACE, "semctx-control", RELEASE_VERSION);
    const claudeCache = join(home, "plugins", "cache", MARKETPLACE, "semctx", RELEASE_VERSION);

    for (const marketplace of [codexMarketplace, claudeMarketplace]) {
      mkdirSync(marketplace, { recursive: true });
      writeFileSync(
        join(marketplace, ".codex-marketplace-install.json"),
        JSON.stringify({ source_type: "git", source: SEMCTX_SOURCE, ref_name: "stable", sparse_paths: [], revision: STABLE_COMMIT }),
      );
      writePlugin(join(marketplace, "plugins", "semctx-control"), ".codex-plugin", RELEASE_VERSION, releasedBundle);
      writePlugin(join(marketplace, "plugins", "claude-code"), ".claude-plugin", RELEASE_VERSION, releasedBundle);
    }
    writePlugin(codexCache, ".codex-plugin", RELEASE_VERSION, bundle);
    writePlugin(claudeCache, ".claude-plugin", RELEASE_VERSION, bundle);
    return { codexMarketplace, claudeMarketplace, codexCache, claudeCache };
  }

  function inventoriesFor(paths: ReturnType<typeof materialise>): NonNullable<ReleaseScript["inventories"]> {
    return {
      codex: {
        marketplaces: {
          marketplaces: [{
            name: MARKETPLACE,
            root: paths.codexMarketplace,
            marketplaceSource: { sourceType: "git", source: SEMCTX_SOURCE },
            ref: "stable",
          }],
        },
        plugins: {
          installed: [{
            pluginId: "semctx-control@semctx-stable",
            version: RELEASE_VERSION,
            installed: true,
            enabled: true,
          }],
        },
      },
      claude: {
        marketplaces: [{
          name: MARKETPLACE,
          source: "github",
          repo: "hoklims/semctx",
          ref: "stable",
          installLocation: paths.claudeMarketplace,
        }],
        plugins: [{
          id: "semctx@semctx-stable",
          version: RELEASE_VERSION,
          scope: "user",
          enabled: true,
          installPath: paths.claudeCache,
        }],
      },
    };
  }

  function statusOverRealArtifacts(
    home: string,
    paths: ReturnType<typeof materialise>,
    attest: boolean,
  ): PluginDeliveryReportV2 {
    const { runQuery } = releaseRunner({ inventories: inventoriesFor(paths) });
    return pluginDeliveryStatus(
      { repositoryRoot: CONSUMER_ROOT, version: RELEASE_VERSION, scope: "all", attest },
      // Only the process seam and the host home are supplied; snapshot reads, payload reads,
      // digests and path confinement are the production implementations.
      { runQuery, resolveHostHome: () => home },
    );
  }

  function withHome(
    bundle: (name: string) => string,
    body: (home: string, paths: ReturnType<typeof materialise>) => void,
  ): void {
    const home = mkdtempSync(join(PHYSICAL_TEMPORARY_ROOT, "semctx-delivery-states-"));
    try {
      body(home, materialise(home, bundle));
    } finally {
      rmSync(home, { recursive: true, force: true });
    }
  }

  test("Codex manifest identity keeps raw build metadata and ignores unrelated fields", () => {
    expect(codexPluginManifestIdentity({
      name: "semctx-control",
      version: "0.3.7+build.15",
      helper: { enabled: true },
    }, "semctx-control")).toEqual({ name: "semctx-control", version: "0.3.7+build.15" });
    expect(codexPluginManifestIdentity({
      name: "foreign-plugin",
      version: "0.3.7+build.15",
    }, "semctx-control")).toBeNull();
  });

  test("a sidecar-absent Codex branch keeps bidi in raw ref identity before display cleanup", () => {
    withHome(releasedBundle, (home, paths) => {
      rmSync(join(paths.codexMarketplace, ".codex-marketplace-install.json"));
      const inventories = inventoriesFor(paths);
      const codexInventory = inventories.codex?.marketplaces as { marketplaces: Record<string, unknown>[] };
      delete codexInventory.marketplaces[0]?.["ref"];
      const script = releaseRunner({ inventories });
      const bidiRef = "sta\u202eble\n";
      const runQuery: PluginDeliveryDependencies["runQuery"] = (command, cwd, limits) =>
        cwd === paths.codexMarketplace && command.includes("--abbrev-ref")
          ? { code: 0, out: bidiRef, err: "", bytes: new TextEncoder().encode(bidiRef) }
          : script.runQuery(command, cwd, limits);
      const report = pluginDeliveryStatus(
        { repositoryRoot: CONSUMER_ROOT, version: RELEASE_VERSION, hosts: ["codex"], attest: true },
        { runQuery, resolveHostHome: () => home },
      );

      expect(report.hosts.codex.marketplace.ref).toBe("stable");
      expect(report.hosts.codex.reasons).toContain("MARKETPLACE_REF_UNEXPECTED");
      expect(report.hosts.codex.delivery).not.toBe("UP_TO_DATE");
    });
  });

  for (const target of ["snapshot", "cache"] as const) {
    test(`a foreign Codex ${target} manifest cannot reuse admitted version and bundle bytes`, () => {
      withHome(releasedBundle, (home, paths) => {
        const root = target === "snapshot"
          ? join(paths.codexMarketplace, "plugins", "semctx-control")
          : paths.codexCache;
        writeFileSync(join(root, ".codex-plugin", "plugin.json"), JSON.stringify({
          name: "foreign-plugin",
          version: RELEASE_VERSION,
        }));
        const report = statusOverRealArtifacts(home, paths, true);

        expect(report.hosts.codex.installed.contentMatchesSnapshot).not.toBe(true);
        expect(report.hosts.codex.reasons).toContain(
          target === "snapshot" ? "SNAPSHOT_UNREADABLE" : "INSTALLED_CACHE_UNREADABLE",
        );
        expect(report.hosts.codex.delivery).not.toBe("UP_TO_DATE");
      });
    });
  }

  test("state 0: an attested release matching both real caches converges", () => {
    withHome(releasedBundle, (home, paths) => {
      const report = statusOverRealArtifacts(home, paths, true);

      expect(report.publicRelease.authority).toBe("attested-release");
      expect(report.publicRelease.commit).toBe(STABLE_COMMIT);
      expect(report.hosts.codex.installed.contentMatchesPublicRelease).toBe(true);
      expect(report.hosts.claude.installed.contentMatchesPublicRelease).toBe(true);
      expect(report.hosts.codex.delivery).toBe("UP_TO_DATE");
      expect(report.hosts.claude.delivery).toBe("UP_TO_DATE");
      expect(report.delivery).toBe("UP_TO_DATE");
      // Delivery converged; activation never can, because no host exposes a loaded version.
      expect(report.verdict).toBe("UNKNOWN");
      expect(report.hosts.codex.convergence).toEqual([]);
      expect(report.hosts.codex.activation ?? "").toContain("new Codex task");
    });
  });

  test("state 2: a real cache whose bytes differ from the attested release needs an update", () => {
    withHome((name) => (name === "semctx.js" ? "stale bytes" : releasedBundle(name)), (home, paths) => {
      const report = statusOverRealArtifacts(home, paths, true);

      // Same version-keyed directory and the same manifest version — only the bytes differ.
      expect(report.hosts.codex.installed.version).toBe(RELEASE_VERSION);
      expect(report.hosts.codex.reasons).toContain("INSTALLED_CACHE_CONTENT_DIVERGED");
      expect(report.hosts.claude.reasons).toContain("INSTALLED_CACHE_CONTENT_DIVERGED");
      expect(report.delivery).toBe("UPDATE_AVAILABLE");
      expect(report.hosts.codex.convergence).not.toEqual([]);
    });
  });

  test("state 3: without attestation the same artifacts stay unknown", () => {
    withHome(releasedBundle, (home, paths) => {
      const report = statusOverRealArtifacts(home, paths, false);

      expect(report.publicRelease.authority).toBe("local-mirror");
      expect(report.publicRelease.reasons).toContain("PUBLIC_RELEASE_UNATTESTED");
      expect(report.delivery).toBe("UNKNOWN");
      // An honest gap, not a false green — and nothing to install on an unproven authority.
      expect(report.hosts.codex.convergence).toEqual([]);
      expect(report.hosts.claude.convergence).toEqual([]);
    });
  });

  test("each host is proven against its own release payload", () => {
    withHome(releasedBundle, (home, paths) => {
      const { runQuery, recorded } = releaseRunner({ inventories: inventoriesFor(paths) });
      pluginDeliveryStatus(
        { repositoryRoot: CONSUMER_ROOT, version: RELEASE_VERSION, scope: "all", attest: true },
        { runQuery, resolveHostHome: () => home },
      );

      const read = gitCalls(recorded).join("\n");
      for (const bundle of PLUGIN_RUNTIME_BUNDLES) {
        expect(read).toContain(`plugins/semctx-control/dist/${bundle}`);
        expect(read).toContain(`plugins/claude-code/dist/${bundle}`);
      }
    });
  });
});

test("the production host-query deadline terminates a real unresponsive host", () => {
  const started = performance.now();
  const result = runPluginDeliveryQuery([process.execPath, "-e", 'process.on("SIGTERM", () => {}); await Bun.sleep(6500); console.log("late")'], tmpdir());
  expect(result.timedOut).toBe(true);
  expect(result.code).not.toBe(0);
  expect(result.out).toBe("");
  expect(performance.now() - started).toBeLessThan(6000);
}, 10000);
