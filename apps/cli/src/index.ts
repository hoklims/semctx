#!/usr/bin/env bun
import { isSemctxError } from "@semantic-context/core";
import packageJson from "../package.json";
import helpTemplate from "./help.json";
import { parseArgs, flagString, flagBool, type ParsedArgs } from "./args";
import { describeError, fail, info, c } from "./output";
import { runSetupAsync } from "./commands/setup";
import { runInit } from "./commands/init";
import { runIndexAsync } from "./commands/index-cmd";
import { runTaskCreate } from "./commands/task";
import { runContextPrepare } from "./commands/context";
import { runVerifyDiff, runVerifyHook } from "./commands/verify";
import { runImpactDiff } from "./commands/impact";
import { runInspect } from "./commands/inspect";
import { runBenchCmd } from "./commands/bench";
import { runDoctor } from "./commands/doctor";
import { runSemantic } from "./commands/semantic";
import { runChange } from "./commands/change";
import { runControl } from "./commands/control";
import { runStatus } from "./commands/status";
import { runIndexHealth } from "./commands/index-health";
import { runInstall } from "./commands/install";
import { runPluginStatus } from "./commands/plugin-status";
import { runMigrate } from "./commands/migrate";
import { runFeedback } from "./commands/feedback";
import { runSupport } from "./commands/support";

const HELP = `${helpTemplate.title} (v${packageJson.version})\n${helpTemplate.lines.join("\n")}\n`;

function resolveRoot(args: ParsedArgs): string {
  return flagString(args, "root") ?? process.cwd();
}

async function dispatch(args: ParsedArgs): Promise<number> {
  const command = args.positionals[0];
  const root = resolveRoot(args);

  // `--version` short-circuits only when it stands alone. Honouring it after a real command would
  // make `semctx verify diff --record --version` exit 0 without verifying anything — a fail-open in
  // a tool whose whole job is to gate.
  if (command === "version" || (command === undefined && flagBool(args, "version"))) {
    info(packageJson.version);
    return 0;
  }

  if (command === undefined) {
    info(HELP);
    // `--help` with no command is an explicit help request (exit 0); a bare invocation with no
    // command and no help flag is a usage error (exit 1).
    return flagBool(args, "help") ? 0 : 1;
  }
  const isAuthorizationVerification = command === "control" && args.positionals[1] === "verify-authorization";
  if (command === "help" || (flagBool(args, "help") && !isAuthorizationVerification)) {
    info(HELP);
    return 0;
  }

  switch (command) {
    case "install":
      return runInstall(root, args);
    case "plugin-status":
      return runPluginStatus(root, args);
    case "setup":
      return runSetupAsync(root, args);
    case "init":
      return runInit(root, args);
    case "index":
      return runIndexAsync(root, args);
    case "index-health":
      return runIndexHealth(root, args);
    case "task": {
      const sub = args.positionals[1];
      if (sub === "create") return runTaskCreate(root, args);
      fail(`unknown 'task' subcommand: ${sub ?? "(none)"} (expected: create)`);
      return 2;
    }
    case "context": {
      const sub = args.positionals[1];
      if (sub === "prepare") return runContextPrepare(root, args);
      fail(`unknown 'context' subcommand: ${sub ?? "(none)"} (expected: prepare)`);
      return 2;
    }
    case "inspect":
      return runInspect(root, args);
    case "bench":
      return runBenchCmd(root, args);
    case "verify": {
      const sub = args.positionals[1];
      if (sub === "diff") return runVerifyDiff(root, args);
      if (sub === "hook") return runVerifyHook(root, args);
      fail(`unknown 'verify' subcommand: ${sub ?? "(none)"} (expected: diff, hook)`);
      return 2;
    }
    case "impact": {
      const sub = args.positionals[1];
      if (sub === "diff") return runImpactDiff(root, args);
      fail(`unknown 'impact' subcommand: ${sub ?? "(none)"} (expected: diff)`);
      return 2;
    }
    case "semantic":
      return runSemantic(root, args);
    case "change":
      return runChange(root, args);
    case "control":
      return runControl(root, args);
    case "status":
      return runStatus(root, args);
    case "doctor":
      return runDoctor(root, args);
    case "support":
      return runSupport(root, args);
    case "feedback":
      return runFeedback(root, args);
    case "migrate":
      return runMigrate(root, args);
    default:
      fail(`unknown command: ${command}`);
      info(HELP);
      return 2;
  }
}

async function main(): Promise<void> {
  const args = parseArgs(process.argv.slice(2));
  try {
    const code = await dispatch(args);
    process.exitCode = code;
  } catch (err) {
    if (isSemctxError(err)) {
      fail(`[${err.code}] ${err.message}`);
      if (Object.keys(err.details).length > 0) info(c.dim(JSON.stringify(err.details, null, 2)));
      process.exitCode = err.code === "CONTROL_INPUTS_UNSAFE" ? 3 : 1;
      return;
    }
    fail(describeError(err));
    process.exitCode = 1;
  }
}

void main();
