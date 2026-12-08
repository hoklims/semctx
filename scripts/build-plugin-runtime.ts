import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, relative, resolve } from "node:path";
import {
  AGENT_LIFECYCLE_POLICY_V1,
  AGENT_LIFECYCLE_REPORT_DOMAIN_V1,
  AGENT_WORKFLOW_CONTRACT_V1,
  AgentLifecyclePolicyV1Schema,
  AgentWorkflowContractV1Schema,
  type AgentLifecyclePolicyV1,
  type AgentWorkflowContractV1,
} from "@semantic-context/control-model";

const root = resolve(import.meta.dir, "..");
const pluginDists = [
  resolve(root, "plugins/claude-code/dist"),
  resolve(root, "plugins/semctx-control/dist"),
];
const githubActionVerifyReportValidator = resolve(root, "packages/github-action/dist/verify-report.mjs");
const check = process.argv.includes("--check");
const typescriptEntrypoint = Bun.resolveSync("typescript", root);
const typescriptLibSource = dirname(typescriptEntrypoint);
const typescriptLibs = readdirSync(typescriptLibSource)
  .filter((name) => name.startsWith("lib") && name.endsWith(".d.ts"))
  .sort();

const absoluteTypeScriptPrelude = `var __dirname=${JSON.stringify(typescriptLibSource)},__filename=${JSON.stringify(typescriptEntrypoint)};`;
const portableTypeScriptPrelude =
  'var __dirname=import.meta.dir+"/typescript-lib",__filename=__dirname+"/typescript.js";';
const escapedRoot = JSON.stringify(root).slice(1, -1);

export const PLUGIN_RUNTIME_ARTIFACT_PATHS = [
  "semctx-mcp.js",
  "semctx.js",
] as const;

export const PLUGIN_BUILD_BUN_VERSION = "1.4.3";
/** Bun's `naming.chunk` target — the only artifact allowed to carry the TypeScript path prelude. */
const pluginRuntimeSharedChunk = "semctx-shared.js";
const pluginRuntimeCoreArtifactPaths = [
  "semctx-mcp.js",
  pluginRuntimeSharedChunk,
  "semctx.js",
] as const;
const pluginRuntimeArtifactPaths = [
  "semctx-mcp.js",
  "semctx-index-worker.js",
  "semctx-rust-worker.js",
  pluginRuntimeSharedChunk,
  "semctx.js",
  "rust-parser/web-tree-sitter.wasm",
  "rust-parser/tree-sitter-rust.wasm",
  "rust-parser/LICENSE-web-tree-sitter",
  "rust-parser/LICENSE-tree-sitter-rust",
] as const;

export interface BundleSpec {
  /** Output basename under each plugin dist/ */
  name: string;
  entrypoint: string;
  label: string;
  typeScriptPrelude?: "absent";
}

export const CLI_BUNDLE_SPEC: BundleSpec = {
  name: "semctx.js",
  entrypoint: "apps/cli/src/index.ts",
  label: "plugin CLI",
};

export const INDEX_WORKER_BUNDLE_SPEC: BundleSpec = {
  name: "semctx-index-worker.js",
  entrypoint: "packages/ts-analyzer/src/index-worker.ts",
  label: "index worker",
};

export const RUST_WORKER_BUNDLE_SPEC: BundleSpec = {
  name: "semctx-rust-worker.js",
  entrypoint: "packages/rust-analyzer/src/worker.ts",
  label: "Rust worker",
  typeScriptPrelude: "absent",
};

/** Host-specific shell ladder for the shared control skill (issue #40 option A). */
export type SkillHost = "claude-code" | "semctx-control";

const HOST_CLI_MARKER = "{{HOST_CLI_LADDER}}";
const SHARED_WORKFLOW_MARKER = "{{SHARED_WORKFLOW_CONTRACT}}";
const SHARED_LIFECYCLE_MARKER = "{{SHARED_LIFECYCLE_CONTRACT}}";
const HOST_CLI_BEGIN = (host: SkillHost) => `<!-- BEGIN host-cli-ladder:${host} -->`;
const HOST_CLI_END = "<!-- END host-cli-ladder -->";
// Strip markers + host body so parity can assert the shared contract is still one document.
export const HOST_CLI_STRIP =
  /<!-- BEGIN host-cli-ladder:(?:claude-code|semctx-control) -->\n[\s\S]*?<!-- END host-cli-ladder -->\n?/;

const skillTemplatePath = resolve(root, "plugins/shared/skills/semctx-control/SKILL.md");
const skillOutputs: Record<SkillHost, string> = {
  "claude-code": resolve(root, "plugins/claude-code/skills/semctx-control/SKILL.md"),
  "semctx-control": resolve(root, "plugins/semctx-control/skills/semctx-control/SKILL.md"),
};
const indexControlSkillSource = resolve(root, "plugins/shared/skills/index-control-plane");
const indexControlSkillOutputs = [
  resolve(root, "plugins/claude-code/skills/index-control-plane"),
  resolve(root, "plugins/semctx-control/skills/index-control-plane"),
];

export function skillFiles(directory: string, prefix = ""): string[] {
  return readdirSync(resolve(directory, prefix), { withFileTypes: true })
    .flatMap((entry) => {
      const path = prefix ? `${prefix}/${entry.name}` : entry.name;
      if (!entry.isDirectory() && !entry.isFile()) {
        throw new Error(`unsupported index-control-plane skill entry: ${path}`);
      }
      if (entry.name === "__pycache__" || entry.name.endsWith(".pyc")) {
        if (entry.isDirectory()) skillFiles(directory, path);
        return [];
      }
      return entry.isDirectory() ? skillFiles(directory, path) : [path];
    })
    .sort();
}

function syncIndexControlSkill(): void {
  const sourceFiles = skillFiles(indexControlSkillSource);
  const expected = sourceFiles.filter((path) =>
    !path.startsWith("tests/") && !/^evals\/(?:benchmark-2026|scip-)/.test(path));
  if (!expected.includes("SKILL.md") || !expected.includes("scripts/reconcile_worker.py")
    || !sourceFiles.includes("tests/test_reconcile_worker.py")) {
    throw new Error("incomplete shared index-control-plane skill");
  }
  for (const destination of indexControlSkillOutputs) {
    if (check) {
      if (!existsSync(destination) || skillFiles(destination).join("\n") !== expected.join("\n")) {
        throw new Error(`stale index-control-plane skill inventory: ${destination}; run 'bun run plugin:build'`);
      }
      for (const path of expected) {
        if (!filesEqual(resolve(indexControlSkillSource, path), resolve(destination, path))) {
          throw new Error(`stale index-control-plane skill file: ${resolve(destination, path)}`);
        }
      }
      continue;
    }
    const relativeDestination = relative(root, destination).replaceAll("\\", "/");
    if (!indexControlSkillOutputs.includes(destination)
      || !relativeDestination.startsWith("plugins/")
      || relativeDestination.includes("..")) {
      throw new Error(`unsafe index-control-plane output path: ${destination}`);
    }
    rmSync(destination, { recursive: true, force: true });
    for (const path of expected) {
      const output = resolve(destination, path);
      mkdirSync(dirname(output), { recursive: true });
      copyFileSync(resolve(indexControlSkillSource, path), output);
    }
  }
}

/**
 * The one lifecycle checkpoint a host event can carry on its own. The other three need the task
 * altitude, the observed touched coordinates, or the Handoff v2 payload — none of which a hook
 * envelope holds — so they stay manual and are deliberately absent from the shipped hook contract.
 */
export const AUTOMATED_LIFECYCLE_CHECKPOINT = "before_completion" as const;
/** Shared, host-neutral hook source. Both plugin trees receive it byte-identically. */
export const LIFECYCLE_HOOK_SOURCE_NAME = "semctx-lifecycle.mjs";
/** Generated policy projection the hook reads instead of restating the contract. */
export const LIFECYCLE_HOOK_CONTRACT_NAME = "semctx-lifecycle-contract.json";

const lifecycleHookSourcePath = resolve(root, "plugins/shared/hooks", LIFECYCLE_HOOK_SOURCE_NAME);
const lifecycleHookDirs: Record<SkillHost, string> = {
  "claude-code": resolve(root, "plugins/claude-code/hooks"),
  "semctx-control": resolve(root, "plugins/semctx-control/hooks"),
};

/**
 * OMP-only embedded CLI shim (ADR 0020). Claude Code and Codex both already reach the bundled CLI
 * their own way (a substituted `${CLAUDE_PLUGIN_ROOT}` path, and a global `semctx` respectively);
 * OMP has neither, so its skill instruction resolves this file through `skill://` expansion
 * instead. The bundle's own entrypoint (`apps/cli/src/index.ts`) reads `process.argv` and calls
 * `process.exit` unconditionally on import, so a bare re-export preserves argv and exit code
 * without any dirname resolution or subprocess spawning.
 */
export const OMP_CLI_SHIM_PATH = "plugins/claude-code/skills/semctx-control/scripts/omp-cli.mjs";
const ompCliShimOutput = resolve(root, OMP_CLI_SHIM_PATH);
const ompPluginRoot = resolve(root, "plugins/claude-code");

type JsonObject = Record<string, unknown>;

function jsonObject(path: string): JsonObject {
  const value = JSON.parse(readFileSync(path, "utf8")) as unknown;
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`expected JSON object: ${path}`);
  }
  return value as JsonObject;
}

function objectKeysEqual(value: unknown, expected: readonly string[]): boolean {
  return value !== null
    && typeof value === "object"
    && !Array.isArray(value)
    && Object.keys(value).sort().join("\n") === [...expected].sort().join("\n");
}

/** Closed local validation for the OMP Agent-Plugins package; no remote schema fetch is required. */
export function ompStandardContractErrors(input: {
  plugin: JsonObject;
  mcp: JsonObject;
  pkg: JsonObject;
  marketplace: JsonObject;
  releaseVersion: string;
}): string[] {
  const errors: string[] = [];
  const { plugin, mcp, pkg, marketplace, releaseVersion } = input;
  const pluginKeys = ["$schema", "name", "version", "description", "author", "homepage", "repository", "license", "keywords"];
  if (!objectKeysEqual(plugin, pluginKeys)) errors.push("plugin.json fields are not closed");
  if (plugin.$schema !== "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json") errors.push("plugin.json schema mismatch");
  if (plugin.name !== "semctx" || plugin.version !== releaseVersion) errors.push("plugin.json identity/version mismatch");

  if (!objectKeysEqual(mcp, ["$schema", "mcpServers"])) errors.push("mcp.json fields are not closed");
  if (mcp.$schema !== "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json") errors.push("mcp.json schema mismatch");
  const servers = mcp.mcpServers as JsonObject | undefined;
  const server = servers?.semctx as JsonObject | undefined;
  if (!objectKeysEqual(servers, ["semctx"]) || !objectKeysEqual(server, ["type", "command", "args"])) {
    errors.push("mcp.json server fields are not closed");
  }
  if (server?.type !== "stdio" || server.command !== "node"
    || JSON.stringify(server.args) !== JSON.stringify(["${PLUGIN_ROOT}/dist/semctx-mcp.js"])) {
    errors.push("mcp.json launch contract mismatch");
  }

  if (!objectKeysEqual(pkg, ["name", "version", "private", "omp"])) errors.push("package.json fields are not closed");
  const omp = pkg.omp as JsonObject | undefined;
  if (pkg.name !== "semctx" || pkg.version !== releaseVersion || pkg.private !== true
    || !objectKeysEqual(omp, ["extensions"])
    || JSON.stringify(omp?.extensions) !== JSON.stringify(["./omp/semctx-guard.ts"])) {
    errors.push("package.json OMP extension contract mismatch");
  }

  const entries = Array.isArray(marketplace.plugins) ? marketplace.plugins : [];
  const cataloguePlugin = entries.find((entry) => (
    entry !== null && typeof entry === "object" && !Array.isArray(entry) && (entry as JsonObject).name === "semctx"
  )) as JsonObject | undefined;
  const source = cataloguePlugin?.source as JsonObject | undefined;
  if (!objectKeysEqual(source, ["source", "url", "path", "ref"])) {
    errors.push("OMP catalogue git-subdir source fields are not closed");
  }
  if (cataloguePlugin?.version !== releaseVersion || source?.source !== "git-subdir"
    || source.url !== "https://github.com/hoklims/semctx.git" || source.path !== "plugins/claude-code"
    || source.ref !== `v${releaseVersion}`) {
    errors.push("OMP catalogue version or immutable git-subdir source mismatch");
  }
  return errors;
}

function assertOmpStandardContract(): void {
  const releaseVersion = (jsonObject(resolve(ompPluginRoot, ".claude-plugin/plugin.json")).version as string);
  const errors = ompStandardContractErrors({
    plugin: jsonObject(resolve(ompPluginRoot, "plugin.json")),
    mcp: jsonObject(resolve(ompPluginRoot, "mcp.json")),
    pkg: jsonObject(resolve(ompPluginRoot, "package.json")),
    marketplace: jsonObject(resolve(root, ".omp-plugin/marketplace.json")),
    releaseVersion,
  });
  for (const legacy of [resolve(ompPluginRoot, ".omp-plugin/plugin.json"), resolve(ompPluginRoot, "mcp-omp.json")]) {
    if (existsSync(legacy)) errors.push(`legacy OMP provider surface remains: ${legacy}`);
  }
  if (errors.length > 0) throw new Error(`invalid OMP standard package:\n- ${errors.join("\n- ")}`);
}

export function renderOmpCliShim(): string {
  return `#!/usr/bin/env node
// GENERATED by 'bun run plugin:build' — do not hand-edit. Source: scripts/build-plugin-runtime.ts.
//
// OMP-only embedded CLI shim (ADR 0020). Invoked as \`node skill://semctx-control/scripts/omp-cli.mjs
// <args>\`; OMP's bash tool expands and shell-quotes that skill:// URI to this file's own absolute
// path before running the command, so argv beyond this file's own path reaches the launcher
// unchanged. The launcher forwards argv and exits with the native binary's status code on import.
import "../../../dist/semctx.js";
`;
}

/**
 * Project the canonical workflow and lifecycle contracts into the flat table the out-of-process hook
 * evaluates. Nothing here is authored: the tool-to-stage table, the stage order, the required stages,
 * the accumulation semantics and the report domain all come from the two parsed contracts, so
 * `plugin:check` turns any divergence into a red gate instead of a silently stale hook.
 */
export function renderLifecycleHookContract(
  workflow: AgentWorkflowContractV1 = AGENT_WORKFLOW_CONTRACT_V1,
  policy: AgentLifecyclePolicyV1 = AGENT_LIFECYCLE_POLICY_V1,
): string {
  const parsedWorkflow = AgentWorkflowContractV1Schema.parse(workflow) as AgentWorkflowContractV1;
  const parsedPolicy = AgentLifecyclePolicyV1Schema.parse(policy) as AgentLifecyclePolicyV1;
  const checkpoint = parsedPolicy.checkpoints.find(
    (candidate) => candidate.id === AUTOMATED_LIFECYCLE_CHECKPOINT,
  );
  if (checkpoint === undefined) {
    throw new Error(`lifecycle policy has no ${AUTOMATED_LIFECYCLE_CHECKPOINT} checkpoint`);
  }
  // The observable migration signal, derived rather than named: exactly one canonical stage carries
  // the `migration_task` condition, and observing it is the only migration evidence a tool observer
  // can hold.
  const migrationStages = parsedWorkflow.stages.filter((stage) => stage.condition === "migration_task");
  if (migrationStages.length !== 1) {
    throw new Error(
      `expected exactly one migration_task workflow stage, found ${migrationStages.length}`,
    );
  }
  const toolStages: Record<string, string> = {};
  for (const stage of parsedWorkflow.stages) {
    for (const tool of stage.mcpTools) toolStages[tool] = stage.id;
  }
  // Every stage this checkpoint requires must be reachable through some MCP tool, or a tool observer
  // would report `INCOMPLETE` forever. That property is structural rather than guarded here: the
  // workflow schema pins `inspect_repository` and `implement` as the only tool-less stages, and the
  // policy schema pins this checkpoint's required stages to an exact literal tuple. A test asserts
  // the property directly instead of adding a branch no schema-valid input can reach.
  return `${JSON.stringify({
    schemaVersion: 1,
    kind: "agent_lifecycle_hook_contract",
    checkpoint: checkpoint.id,
    profileStageId: migrationStages[0]!.id,
    requiredAltitude: checkpoint.minimumAltitude,
    reportDomain: AGENT_LIFECYCLE_REPORT_DOMAIN_V1,
    policy: {
      mcpTool: parsedPolicy.mcpTool,
      enforcementMode: parsedPolicy.enforcementMode,
      blockingEnabled: parsedPolicy.blockingEnabled,
      executionAuthority: parsedPolicy.executionAuthority,
      accumulationSemantics: parsedPolicy.coordinateAccumulation,
      maxRecordedStageIds: parsedPolicy.limits.maxRecordedStageIds,
    },
    stageOrder: parsedWorkflow.stages.map((stage) => stage.id),
    requiredStageIds: {
      implementation: checkpoint.requiredStageIds.implementation,
      migration: checkpoint.requiredStageIds.migration,
    },
    toolStages,
  }, null, 2)}\n`;
}

/** Shared hook body, LF-normalized so the two committed copies stay byte-identical across platforms. */
export function readLifecycleHookSource(): string {
  if (!existsSync(lifecycleHookSourcePath)) {
    throw new Error(`missing shared lifecycle hook source: ${lifecycleHookSourcePath}`);
  }
  return readFileSync(lifecycleHookSourcePath, "utf8").replaceAll("\r\n", "\n");
}

/**
 * Claude: load-time `${CLAUDE_PLUGIN_ROOT}` placeholder + global fallback.
 * Codex: global `semctx` only — no plugin-root substitution on that host.
 */
export function hostCliLadder(host: SkillHost): string {
  if (host === "claude-code") {
    return `Prefer MCP tools when they are connected. For shell fallbacks, resolve the CLI in this order
(stop at the first that works):

1. **Plugin-bundled CLI** (same release as the MCP runtime) — the \`node "…/dist/semctx.js"\` path in
   the block below. Claude Code substitutes the plugin root into this skill **when the skill is
   loaded**, so the path you read is already absolute. Never expect \`CLAUDE_PLUGIN_ROOT\` to exist
   in the shell — where it is set at all, it is exported to hooks and MCP servers, not to your
   terminal. Do not try to guess the plugin directory, and do not assume the shell's cwd is the
   plugin package root: it is the user's repository.
2. **Global \`semctx\` on PATH** (\`bun install -g semctx@latest\` / \`bunx semctx@latest\`) — keep it on the **same
   version** as the plugin (\`semctx --version\` should match the marketplace plugin version).
3. **Oh My Pi only**: OMP consumes this same plugin directory (ADR 0020) but never substitutes
   \`\${CLAUDE_PLUGIN_ROOT}\` inside skill body text, so rung 1 above resolves to a dead path there.
   Use \`node skill://semctx-control/scripts/omp-cli.mjs\` instead — OMP's bash tool expands and
   shell-quotes that \`skill://\` URI to this skill's own absolute \`scripts/omp-cli.mjs\` before
   running the command; the skill text is never substituted, only the command OMP actually runs.
4. If none of the above is available, say so and continue with MCP-only or ask the user to update
   the plugin / install the CLI — do not invent results.

\`\`\`text
# Plugin CLI (path substituted at skill load)
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" status --json
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" semantic check --json
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" semantic slice --change change.<slug> --format agent
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" control trace repo:<graph-id> --direction lift --to 6 --json
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" control plan change.<slug> --target target-architecture.json --json
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" verify diff --base origin/main
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" change verify change.<slug> --base origin/main

# Control Handoff v2 — manual shadow surface
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" control handoff <input.json> --json
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" control resume-handoff <capsule-hash> --json

# Legacy Plane-B Handoff v1 compatibility
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" semantic handoff
node "\${CLAUDE_PLUGIN_ROOT}/dist/semctx.js" semantic resume

# Global / CI fallback — same subcommands, no path
semctx --version
semctx status --json
semctx control handoff <input.json> --json
semctx control resume-handoff <capsule-hash> --json

# Oh My Pi only — skill:// URI, expanded by OMP's bash tool at run time (not skill-load time)
node skill://semctx-control/scripts/omp-cli.mjs status --json
node skill://semctx-control/scripts/omp-cli.mjs verify diff --base origin/main
\`\`\`
`;
  }

  return `Prefer MCP tools when they are connected. For shell fallbacks, use a global \`semctx\` on
PATH (\`bun install -g semctx@latest\` / \`bunx semctx@latest\`) — keep it on the **same version** as the plugin
(\`semctx --version\` should match the marketplace plugin version).

This host does **not** substitute a plugin-root path into skill content, and the agent's shell cwd
is the user's repository (not the plugin package root), so the bundled \`dist/semctx.js\` is not
addressable via a relative path such as \`node ./dist/semctx.js\` or a placeholder. The plugin still
ships the CLI launcher next to the MCP launcher for lockstep releases and for humans who know the absolute
path.

If \`semctx\` is not available, say so and continue with MCP-only or ask the user to install the CLI
— do not invent results.

\`\`\`text
# Global / CI CLI — same subcommands as the plugin MCP tools
semctx --version
semctx status --json
semctx semantic check --json
semctx verify diff --base origin/main

# Control Handoff v2 — manual shadow surface
semctx control handoff <input.json> --json
semctx control resume-handoff <capsule-hash> --json

# Legacy Plane-B Handoff v1 compatibility
semctx semantic handoff
semctx semantic resume
\`\`\`
`;
}

export function renderSharedWorkflowContract(
  contract: AgentWorkflowContractV1 = AGENT_WORKFLOW_CONTRACT_V1,
): string {
  const parsed = AgentWorkflowContractV1Schema.parse(contract) as AgentWorkflowContractV1;
  const stages = parsed.stages.map((stage, index) => {
    const tools = stage.mcpTools.length > 0
      ? stage.mcpTools.map((tool) => `\`${tool}\``).join(", ")
      : "host-local";
    return `${index + 1}. **${stage.id}** — ${stage.instruction}\n`
      + `   - Surface: ${tools}; effect: \`${stage.effect}\`; condition: \`${stage.condition}\`.`;
  }).join("\n");
  return `<!-- BEGIN shared-workflow-contract:v1 -->
Machine policy: enforcement is \`${parsed.enforcementMode}\`, blocking is disabled, repositories
without Semctx follow \`${parsed.nonSemctxRepository}\`, and execution authority is
\`${parsed.executionAuthority}\`.

${stages}

Completion requires: ${parsed.completion.requiredStageIds.map((id) => `\`${id}\``).join(" → ")}.
The bounded transfer stage is \`${parsed.completion.handoffStageId}\`.
<!-- END shared-workflow-contract -->`;
}

export function renderSharedLifecycleContract(
  policy: AgentLifecyclePolicyV1 = AGENT_LIFECYCLE_POLICY_V1,
): string {
  const parsed = AgentLifecyclePolicyV1Schema.parse(policy) as AgentLifecyclePolicyV1;
  const checkpoints = parsed.checkpoints.map((checkpoint) => {
    const implementation = checkpoint.requiredStageIds.implementation.length > 0
      ? checkpoint.requiredStageIds.implementation.map((id) => `\`${id}\``).join(" → ")
      : "no stage-presence requirement";
    const migration = checkpoint.requiredStageIds.migration.length > 0
      ? checkpoint.requiredStageIds.migration.map((id) => `\`${id}\``).join(" → ")
      : "no stage-presence requirement";
    const threshold = checkpoint.minimumAltitude === 2
      ? " Eligible from L2 through L6; L0-L1 is `NO_OP`."
      : "";
    const automation = checkpoint.id === AUTOMATED_LIFECYCLE_CHECKPOINT
      ? " Also reported automatically by the shipped shadow lifecycle hook."
      : " Manual: no automatic host hook.";
    return `- **${checkpoint.id}** — minimum altitude L${checkpoint.minimumAltitude}.${threshold}${automation}\n`
      + `  Implementation stages: ${implementation}.\n`
      + `  Migration stages: ${migration}.`;
  }).join("\n");

  return `<!-- BEGIN shared-lifecycle-contract:v1 -->
Codex and Claude Code expose \`${parsed.mcpTool}\` through the same Semctx MCP runtime.
Both hosts are instructed to invoke these checkpoints. Each plugin also ships a shadow lifecycle
hook that automates only the \`${AUTOMATED_LIFECYCLE_CHECKPOINT}\` checkpoint: it observes which
Semctx MCP tools the host actually invoked and reports that one checkpoint when the agent turn ends,
and only when the observed set has changed since its last advisory — a completed cycle never
re-reports over later turns that produced no evidence, and its silence is absence of evidence rather
than a renewed claim. It never blocks, and it grants nothing. Every other checkpoint has no automatic
host hook, so an instruction to invoke it is not proof that a host event ran.

This is a presence-only advisory contract. \`NO_OP\` means no stage-presence obligation applies,
\`RECORDED\` means every required stage id was caller-recorded, and \`INCOMPLETE\` means required
stage ids are missing. Recorded stage outcomes remain unevaluated and admissibility is not evaluated.
Enforcement is \`${parsed.enforcementMode}\`, blocking is disabled, and execution authority is \`${parsed.executionAuthority}\`.

Invoke the checkpoints in policy order:
${checkpoints}

After repository edits, fold prior and newly observed touched coordinate ids as
\`caller_observed_advisory\` evidence. Accumulation is
\`${parsed.coordinateAccumulation}\`: the caller must reinject prior ids, and Semctx binds them to
no task, session, diff, commit, or handoff. Before completion, record the required completion
stages; before compaction or owner transfer, record \`handoff\`.

The shadow lifecycle hook keeps that separation: it accumulates canonical stage ids only, in a
session-local git-ignored ledger, never coordinate ids, never source content, and never a prompt,
transcript or tool payload. It does not start the Semctx runtime, so it never asserts
\`semctx_ready\`, and its report carries the same \`shadow\` enforcement, disabled blocking and
\`${parsed.executionAuthority}\` execution authority as the tool.
<!-- END shared-lifecycle-contract -->`;
}

export function renderControlSkill(host: SkillHost, template: string = readSkillTemplate()): string {
  if (!template.includes(HOST_CLI_MARKER)) {
    throw new Error(
      `skill template missing ${HOST_CLI_MARKER}: ${skillTemplatePath}`,
    );
  }
  if (!template.includes(SHARED_WORKFLOW_MARKER)) {
    throw new Error(
      `skill template missing ${SHARED_WORKFLOW_MARKER}: ${skillTemplatePath}`,
    );
  }
  if (!template.includes(SHARED_LIFECYCLE_MARKER)) {
    throw new Error(
      `skill template missing ${SHARED_LIFECYCLE_MARKER}: ${skillTemplatePath}`,
    );
  }
  if (template.includes("CLAUDE_PLUGIN_ROOT")) {
    throw new Error(
      `skill template must not embed CLAUDE_PLUGIN_ROOT (host-specific; lives in hostCliLadder only): ${skillTemplatePath}`,
    );
  }
  const body = hostCliLadder(host).replace(/\n$/, "");
  const workflow = renderSharedWorkflowContract();
  const lifecycle = renderSharedLifecycleContract();
  const filled = template.replace(
    SHARED_WORKFLOW_MARKER,
    workflow,
  ).replace(
    SHARED_LIFECYCLE_MARKER,
    lifecycle,
  ).replace(
    HOST_CLI_MARKER,
    `${HOST_CLI_BEGIN(host)}\n${body}\n${HOST_CLI_END}`,
  );
  // Normalize to LF for deterministic committed artifacts across platforms.
  return filled.replaceAll("\r\n", "\n");
}

function readSkillTemplate(): string {
  if (!existsSync(skillTemplatePath)) {
    throw new Error(`missing shared skill template: ${skillTemplatePath}`);
  }
  return readFileSync(skillTemplatePath, "utf8").replaceAll("\r\n", "\n");
}

export function assertPluginBuildBunVersion(actualVersion: string = Bun.version): void {
  if (actualVersion !== PLUGIN_BUILD_BUN_VERSION) {
    throw new Error(
      `plugin artifact generation requires Bun ${PLUGIN_BUILD_BUN_VERSION}; found Bun ${actualVersion}`,
    );
  }
}

/** Build the canonical VerifyReport validator for the pure-Node GitHub Action adapter. */
export async function buildGitHubActionVerifyReportValidator(): Promise<Uint8Array> {
  assertPluginBuildBunVersion();
  const entrypoint = resolve(root, "semctx-action-verify-report.ts");
  const result = await Bun.build({
    entrypoints: [entrypoint],
    files: {
      [entrypoint]: 'export { VerifyReportSchema } from "./packages/core/src/verify-report.ts";\n',
    },
    root,
    target: "node",
    format: "esm",
    minify: true,
    packages: "bundle",
  });
  if (!result.success || result.outputs.length !== 1) {
    for (const log of result.logs) process.stderr.write(`${formatBuildLog(log)}\n`);
    throw new Error("failed to build the GitHub Action VerifyReport validator");
  }
  const generated = (await result.outputs[0]!.text()).replaceAll("\r\n", "\n");
  return new TextEncoder().encode(
    `// GENERATED by 'bun run plugin:build' from packages/core/src/verify-report.ts.\n${generated}`,
  );
}

/** Write or verify the one Node-only Action schema artifact without touching plugin bundles. */
export async function syncGitHubActionVerifyReportValidator(checkOnly: boolean = check): Promise<void> {
  const expected = await buildGitHubActionVerifyReportValidator();
  if (checkOnly) {
    if (!existsSync(githubActionVerifyReportValidator)) {
      throw new Error(`missing generated Action validator: ${githubActionVerifyReportValidator}`);
    }
    if (!bytesEqual(readFileSync(githubActionVerifyReportValidator), expected)) {
      throw new Error(
        `stale generated Action validator: ${githubActionVerifyReportValidator}; run 'bun run plugin:build'`,
      );
    }
    return;
  }
  mkdirSync(dirname(githubActionVerifyReportValidator), { recursive: true });
  await Bun.write(githubActionVerifyReportValidator, expected);
}

export async function buildPortableBundle(spec: BundleSpec): Promise<Uint8Array> {
  const result = await Bun.build({
    entrypoints: [spec.entrypoint],
    root,
    target: "bun",
    minify: true,
    packages: "bundle",
  });

  if (!result.success || result.outputs.length !== 1) {
    for (const log of result.logs) process.stderr.write(`${log.message}\n`);
    throw new Error(`failed to build the ${spec.label}`);
  }

  const generated = await result.outputs[0]!.text();
  const preludeCount = generated.split(absoluteTypeScriptPrelude).length - 1;
  const expectedPreludeCount = spec.typeScriptPrelude === "absent" ? 0 : 1;
  if (preludeCount !== expectedPreludeCount) {
    throw new Error(
      `expected ${expectedPreludeCount} bundled TypeScript path preludes in ${spec.label}, found ${preludeCount}`,
    );
  }
  const portable = generated
    .replace(absoluteTypeScriptPrelude, portableTypeScriptPrelude)
    .replace(/[ \t]+(?=\r?\n)/g, "");
  if (portable.includes(escapedRoot)) {
    throw new Error(`generated ${spec.label} still contains the build checkout path`);
  }
  return new TextEncoder().encode(portable);
}

/**
 * `BuildMessage` declares no `toString()`, so interpolating a Bun log would
 * stringify it as `[object Object]`. Render both shapes field by field instead,
 * keeping the resolution detail that only `ResolveMessage` carries.
 */
function formatBuildLog(log: BuildMessage | ResolveMessage): string {
  const where = log.position
    ? ` (${log.position.file}:${log.position.line}:${log.position.column})`
    : "";
  const resolution =
    log.name === "ResolveMessage"
      ? ` [${log.code}] ${log.importKind} "${log.specifier}" from "${log.referrer}"`
      : "";
  return `${log.level}: ${log.message}${where}${resolution}`;
}

export interface TypeScriptPreludePair {
  /** Checkout-bound prelude Bun emits into whichever output owns the TypeScript payload. */
  bundled: string;
  /** `import.meta.dir`-relative replacement shipped in the plugin artifacts. */
  portable: string;
}

const typeScriptPreludes: TypeScriptPreludePair = {
  bundled: absoluteTypeScriptPrelude,
  portable: portableTypeScriptPrelude,
};

/**
 * Fail closed on *where* the TypeScript path prelude lives, not only on how many exist. A single
 * prelude that Bun hoisted into an entry bundle keeps the total at one while breaking the split:
 * each entry would carry its own TypeScript payload again, which is the duplication the shared
 * chunk exists to remove. Counting alone accepts that regression silently.
 */
function assertSharedTypeScriptPrelude(
  sources: ReadonlyMap<string, string>,
  prelude: string,
  stage: "bundled" | "portable",
): void {
  let total = 0;
  let shared = 0;
  const located: string[] = [];
  for (const path of [...sources.keys()].sort()) {
    const count = sources.get(path)!.split(prelude).length - 1;
    total += count;
    if (path === pluginRuntimeSharedChunk) shared = count;
    located.push(`${path}=${count}`);
  }
  if (total === 1 && shared === 1) return;

  throw new Error(
    `expected exactly one ${stage} TypeScript path prelude, in ${pluginRuntimeSharedChunk}; `
      + `found ${located.join(", ")}`,
  );
}

/**
 * Validate and portabilise the split runtime outputs. Extracted from the `Bun.build` call because
 * `Bun.build` cannot run inside `bun test` (see `plugins/plugin-build.test.ts`): keeping the
 * topology rules in a pure function is what makes the generator's refusal provable rather than
 * merely observed on today's Bun output.
 */
export function portablePluginRuntimeArtifacts(
  generated: ReadonlyMap<string, string>,
  prelude: TypeScriptPreludePair = typeScriptPreludes,
): Map<string, Uint8Array> {
  const actualPaths = [...generated.keys()].sort();
  const expectedPaths = [...pluginRuntimeCoreArtifactPaths].sort();
  if (actualPaths.join("\n") !== expectedPaths.join("\n")) {
    throw new Error(
      `unexpected split plugin artifact set; expected ${expectedPaths.join(", ")}, found ${actualPaths.join(", ")}`,
    );
  }

  assertSharedTypeScriptPrelude(generated, prelude.bundled, "bundled");

  const portableSources = new Map<string, string>();
  const built = new Map<string, Uint8Array>();
  for (const relativePath of actualPaths) {
    const portable = generated
      .get(relativePath)!
      .replace(prelude.bundled, prelude.portable)
      .replace(/[ \t]+(?=\r?\n)/g, "");
    if (portable.includes(escapedRoot)) {
      throw new Error(`generated plugin artifact still contains the build checkout path: ${relativePath}`);
    }
    portableSources.set(relativePath, portable);
    built.set(relativePath, new TextEncoder().encode(portable));
  }

  assertSharedTypeScriptPrelude(portableSources, prelude.portable, "portable");

  return built;
}

export async function buildPortablePluginArtifacts(): Promise<Map<string, Uint8Array>> {
  assertPluginBuildBunVersion();

  const temporaryRoot = mkdtempSync(resolve(tmpdir(), "semctx-plugin-build-"));
  const outdir = resolve(temporaryRoot, "dist");
  const mcpEntrypoint = resolve(root, "semctx-mcp.ts");
  const cliEntrypoint = resolve(root, "semctx.ts");

  try {
    const result = await Bun.build({
      entrypoints: [mcpEntrypoint, cliEntrypoint],
      files: {
        [mcpEntrypoint]: 'import { main } from "./packages/mcp-server/src/index.ts";\nmain();\n',
        [cliEntrypoint]: 'import "./apps/cli/src/index.ts";\n',
      },
      root,
      outdir,
      target: "bun",
      minify: true,
      packages: "bundle",
      splitting: true,
      naming: {
        entry: "[name].[ext]",
        chunk: "semctx-shared.[ext]",
        asset: "[name]-[hash].[ext]",
      },
    });

    if (!result.success) {
      for (const log of result.logs) process.stderr.write(`${formatBuildLog(log)}\n`);
      throw new Error("failed to build the split plugin runtimes");
    }

    const generated = new Map<string, string>();
    for (const output of result.outputs) {
      const relativePath = relative(outdir, output.path).replaceAll("\\", "/");
      if (
        relativePath.length === 0
        || isAbsolute(relativePath)
        || relativePath === ".."
        || relativePath.startsWith("../")
      ) {
        throw new Error(`generated plugin artifact escaped its output directory: ${output.path}`);
      }
      if (generated.has(relativePath)) {
        throw new Error(`generated duplicate plugin artifact: ${relativePath}`);
      }
      generated.set(relativePath, await output.text());
    }

    const built = portablePluginRuntimeArtifacts(generated);
    built.set(
      INDEX_WORKER_BUNDLE_SPEC.name,
      await buildPortableBundle(INDEX_WORKER_BUNDLE_SPEC),
    );
    built.set(RUST_WORKER_BUNDLE_SPEC.name, await buildPortableBundle(RUST_WORKER_BUNDLE_SPEC));
    for (const [path, bytes] of rustParserAssets()) built.set(path, bytes);
    if ([...built.keys()].sort().join("\n") !== [...pluginRuntimeArtifactPaths].sort().join("\n")) {
      throw new Error("unexpected complete plugin runtime artifact set");
    }
    return built;
  } finally {
    rmSync(temporaryRoot, { recursive: true, force: true });
  }
}

export function rustParserAssets(): Map<string, Uint8Array> {
  const grammar = resolve(root, "packages/rust-analyzer/vendor");
  const runtime = dirname(Bun.resolveSync("web-tree-sitter/web-tree-sitter.wasm", resolve(root, "packages/rust-analyzer")));
  return new Map([
    ["rust-parser/web-tree-sitter.wasm", readFileSync(resolve(runtime, "web-tree-sitter.wasm"))],
    ["rust-parser/tree-sitter-rust.wasm", readFileSync(resolve(grammar, "tree-sitter-rust.wasm"))],
    ["rust-parser/LICENSE-web-tree-sitter", readFileSync(resolve(runtime, "LICENSE"))],
    ["rust-parser/LICENSE-tree-sitter-rust", readFileSync(resolve(grammar, "LICENSE"))],
  ]);
}

export function writePortableTypeScriptLibs(dist: string): void {
  const typescriptLibOutput = resolve(dist, "typescript-lib");
  rmSync(typescriptLibOutput, { recursive: true, force: true });
  mkdirSync(typescriptLibOutput, { recursive: true });
  for (const lib of typescriptLibs) {
    copyFileSync(resolve(typescriptLibSource, lib), resolve(typescriptLibOutput, lib));
  }
}

function filesEqual(left: string, right: string): boolean {
  const leftBytes = readFileSync(left);
  const rightBytes = readFileSync(right);
  return leftBytes.length === rightBytes.length && leftBytes.every((value, index) => value === rightBytes[index]);
}

function bytesEqual(current: Buffer, expected: Uint8Array): boolean {
  return current.length === expected.length && current.every((value, index) => value === expected[index]);
}

function listPluginRuntimeArtifacts(dist: string, directory: string = dist): string[] {
  if (!existsSync(directory)) return [];

  const artifacts: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (directory === dist && entry.name === "typescript-lib" && entry.isDirectory()) continue;

    const absolutePath = resolve(directory, entry.name);
    const relativePath = relative(dist, absolutePath).replaceAll("\\", "/");
    if (entry.isDirectory()) {
      artifacts.push(...listPluginRuntimeArtifacts(dist, absolutePath));
    } else {
      artifacts.push(relativePath);
    }
  }
  return artifacts.sort();
}

export function assertPluginRuntimeArtifactsExact(
  dist: string,
  expected: ReadonlyMap<string, Uint8Array>,
): void {
  const expectedPaths = [...expected.keys()].sort();
  const actualPaths = listPluginRuntimeArtifacts(dist);
  if (actualPaths.join("\n") !== expectedPaths.join("\n")) {
    throw new Error(
      `stale generated plugin artifact set: ${dist}; expected ${expectedPaths.join(", ")}, found ${actualPaths.join(", ")}; run 'bun run plugin:build'`,
    );
  }

  for (const relativePath of expectedPaths) {
    const current = readFileSync(resolve(dist, relativePath));
    const expectedBytes = expected.get(relativePath)!;
    if (!bytesEqual(current, expectedBytes)) {
      throw new Error(
        `stale generated plugin artifact: ${resolve(dist, relativePath)}; run 'bun run plugin:build'`,
      );
    }
  }
}

function textEqual(current: string, expected: string): boolean {
  return current.replaceAll("\r\n", "\n") === expected.replaceAll("\r\n", "\n");
}

export function renderNativePluginLauncher(tool: "semctx" | "semctx-mcp"): string {
  const isMcp = tool === "semctx-mcp";
  return [
    "#!/usr/bin/env node",
    'import { spawnSync } from "node:child_process";',
    'import { existsSync, realpathSync } from "node:fs";',
    'import { dirname, isAbsolute, join } from "node:path";',
    'import { fileURLToPath } from "node:url";',
    "",
    `const TOOL = ${JSON.stringify(tool)};`,
    'const ext = process.platform === "win32" ? ".exe" : "";',
    'const exe = TOOL + ext;',
    'const cliExe = "semctx" + ext;',
    "const selfFile = realpathSync(fileURLToPath(import.meta.url));",
    "const distDir = dirname(selfFile);",
    "const pluginRoot = dirname(distDir);",
    "const cliArgs = process.argv.slice(2);",
    "",
    "function spawnNative(binary, args) {",
    '  const result = spawnSync(binary, args, { stdio: "inherit" });',
    "  if (result.error) {",
    '    process.stderr.write(`${TOOL} native binary error: ${result.error.message}\\n`);',
    "    process.exit(1);",
    "  }",
    "  if (result.signal) {",
    "    process.kill(process.pid, result.signal);",
    "    process.exit(1);",
    "  }",
    "  process.exit(result.status ?? 1);",
    "}",
    "",
    "function resolveFromCliBinary(candidate) {",
    "  if (!existsSync(candidate)) return null;",
    "  try {",
    "    const real = realpathSync(candidate);",
    '    const npmSibling = join(dirname(real), "bin", exe);',
    "    if (existsSync(npmSibling)) return { binary: npmSibling, args: cliArgs };",
    "    if (real !== selfFile && !/\\.(?:m?js|cjs|cmd|bat)$/i.test(real)) {",
    `      return { binary: real, args: ${isMcp ? 'cliArgs.length === 0 ? ["--semctx-mcp-native-preview"] : cliArgs' : "cliArgs"} };`,
    "    }",
    "  } catch {}",
    "  return null;",
    "}",
    "",
    "function resolveCandidate() {",
    "  const local = [",
    '    join(distDir, "bin", exe),',
    "    join(distDir, exe),",
    '    join(pluginRoot, "..", "..", "apps", "cli", "dist", "bin", exe),',
    "  ];",
    "  for (const candidate of local) {",
    "    if (existsSync(candidate)) return { binary: candidate, args: cliArgs };",
    "  }",
    '  const cargoRelease = join(pluginRoot, "..", "..", "rust", "app", "target", "release", cliExe);',
    "  if (existsSync(cargoRelease)) {",
    `    return { binary: cargoRelease, args: ${isMcp ? 'cliArgs.length === 0 ? ["--semctx-mcp-native-preview"] : cliArgs' : "cliArgs"} };`,
    "  }",
    '  const pathEntries = String(process.env.PATH || "")',
    '    .split(process.platform === "win32" ? ";" : ":")',
    "    .filter((entry) => entry.length > 0 && isAbsolute(entry));",
    "  for (const entry of pathEntries) {",
    "    const direct = join(entry, exe);",
    "    if (existsSync(direct)) {",
    "      try {",
    "        const realDirect = realpathSync(direct);",
    "        if (realDirect !== selfFile && !/\\.(?:m?js|cjs|cmd|bat)$/i.test(realDirect)) {",
    "          return { binary: direct, args: cliArgs };",
    "        }",
    "      } catch {}",
    "    }",
    '    for (const candidate of [join(entry, cliExe), join(entry, "node_modules", "semctx", "dist", "bin", exe), join(entry, "..", "lib", "node_modules", "semctx", "dist", "bin", exe)]) {',
    "      if (existsSync(candidate) && candidate.endsWith(exe)) {",
    "        try {",
    "          const real = realpathSync(candidate);",
    "          if (real !== selfFile && !/\\.(?:m?js|cjs|cmd|bat)$/i.test(real)) return { binary: candidate, args: cliArgs };",
    "        } catch {}",
    "      }",
    "      const resolved = resolveFromCliBinary(candidate);",
    "      if (resolved !== null) return resolved;",
    "    }",
    "  }",
    "  return null;",
    "}",
    "",
    "const resolved = resolveCandidate();",
    "if (!resolved) {",
    '  process.stderr.write(`${TOOL}: native binary not found; install semctx or build native artifacts before invoking plugin runtime\\n`);',
    "  process.exit(1);",
    "}",
    "spawnNative(resolved.binary, resolved.args);",
    "",
  ].join("\n");
}

export function buildNativePluginLaunchers(): Map<string, Uint8Array> {
  const encode = (text: string) => new TextEncoder().encode(text);
  return new Map([
    ["semctx-mcp.js", encode(renderNativePluginLauncher("semctx-mcp"))],
    ["semctx.js", encode(renderNativePluginLauncher("semctx"))],
  ]);
}

async function main(): Promise<void> {
  await syncGitHubActionVerifyReportValidator();
  assertOmpStandardContract();
  const built = buildNativePluginLaunchers();

  const skillTemplate = readSkillTemplate();
  const renderedSkills = {
    "claude-code": renderControlSkill("claude-code", skillTemplate),
    "semctx-control": renderControlSkill("semctx-control", skillTemplate),
  } as const;

  for (const dist of pluginDists) {
    if (check) {
      assertPluginRuntimeArtifactsExact(dist, built);
      continue;
    }

    rmSync(dist, { recursive: true, force: true });
    mkdirSync(dist, { recursive: true });
    for (const [relativePath, bytes] of built) {
      const output = resolve(dist, relativePath);
      mkdirSync(dirname(output), { recursive: true });
      writeFileSync(output, bytes);
    }
    assertPluginRuntimeArtifactsExact(dist, built);
  }

  // Host-generated control skills (always build + check — independent of dist loop).
  for (const host of Object.keys(skillOutputs) as SkillHost[]) {
    const output = skillOutputs[host];
    const expected = renderedSkills[host];
    if (check) {
      if (!existsSync(output)) {
        throw new Error(`missing generated control skill: ${output}; run 'bun run plugin:build'`);
      }
      const current = readFileSync(output, "utf8");
      if (!textEqual(current, expected)) {
        throw new Error(`stale generated control skill: ${output}; run 'bun run plugin:build'`);
      }
      continue;
    }
    mkdirSync(dirname(output), { recursive: true });
    await Bun.write(output, expected);
  }
  syncIndexControlSkill();

  // Shadow lifecycle hook: one shared body plus one generated contract, byte-identical per host.
  const lifecycleHookFiles: Record<string, string> = {
    [LIFECYCLE_HOOK_SOURCE_NAME]: readLifecycleHookSource(),
    "process-budget.mjs": readFileSync(resolve(root, "plugins/shared/hooks/process-budget.mjs"), "utf8"),
    [LIFECYCLE_HOOK_CONTRACT_NAME]: renderLifecycleHookContract(),
  };
  for (const directory of Object.values(lifecycleHookDirs)) {
    for (const [name, expected] of Object.entries(lifecycleHookFiles)) {
      const output = resolve(directory, name);
      if (check) {
        if (!existsSync(output)) {
          throw new Error(`missing generated lifecycle hook file: ${output}; run 'bun run plugin:build'`);
        }
        if (!textEqual(readFileSync(output, "utf8"), expected)) {
          throw new Error(`stale generated lifecycle hook file: ${output}; run 'bun run plugin:build'`);
        }
        continue;
      }
      mkdirSync(directory, { recursive: true });
      await Bun.write(output, expected);
    }
  }

  // OMP-only embedded CLI shim: one file, Claude plugin tree only (Codex has its own global-CLI
  // fallback rung and no relative dist/ path; see hostCliLadder("semctx-control")).
  {
    const expected = renderOmpCliShim();
    if (check) {
      if (!existsSync(ompCliShimOutput)) {
        throw new Error(`missing generated OMP CLI shim: ${ompCliShimOutput}; run 'bun run plugin:build'`);
      }
      if (!textEqual(readFileSync(ompCliShimOutput, "utf8"), expected)) {
        throw new Error(`stale generated OMP CLI shim: ${ompCliShimOutput}; run 'bun run plugin:build'`);
      }
    } else {
      mkdirSync(dirname(ompCliShimOutput), { recursive: true });
      await Bun.write(ompCliShimOutput, expected);
    }
  }

  const sizes = [...built].map(([path, bytes]) => `${path}=${bytes.length}`).join(", ");
  process.stdout.write(
    `${check ? "verified" : "built"} byte-identical plugin native launchers (${sizes}) + host control skills + shadow lifecycle hooks + OMP CLI shim\n`,
  );
}

if (import.meta.main) {
  await main();
}
