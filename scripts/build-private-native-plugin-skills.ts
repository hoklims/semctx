import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { assertPluginBuildBunVersion, renderControlSkill, type SkillHost } from "./build-plugin-runtime";

const root = resolve(import.meta.dir, "..");

function nativeControlLadder(host: SkillHost, ladder: string): string {
  const native = ladder.replace(" (`bun install -g semctx@latest` / `bunx semctx@latest`)", "");
  if (host === "semctx-control") {
    return native.replace(
      /^This host does \*\*not\*\* substitute[\s\S]*?(?=^If `semctx` is not available)/m,
      "Use the CLI from the matching private npm archive. Keep commands relative to the repository.\n\n",
    );
  }
  return native.replaceAll('bun "${CLAUDE_PLUGIN_ROOT}/dist/semctx.js"',
    'node "${CLAUDE_PLUGIN_ROOT}/dist/semctx-native-cli.mjs"')
    .replace('bun "…/dist/semctx.js"', 'node "…/dist/semctx-native-cli.mjs"')
    .replace(/^3\. \*\*Oh My Pi only\*\*:[\s\S]*?(?=^4\. If none)/m, "")
    .replace("4. If none", "3. If none")
    .replace(/^# Oh My Pi only[\s\S]*?(?=^```$)/m, "");
}

function privateControlSkill(host: SkillHost): string {
  const skill = renderControlSkill(host);
  const begin = `<!-- BEGIN host-cli-ladder:${host} -->\n`;
  const end = "\n<!-- END host-cli-ladder -->";
  const ladderStart = skill.indexOf(begin);
  const ladderEnd = skill.indexOf(end, ladderStart + begin.length);
  if (ladderStart < 0 || ladderEnd < 0) throw new Error(`unrecognized host ladder for ${host}`);
  const bodyStart = ladderStart + begin.length;
  const ladder = nativeControlLadder(host, skill.slice(bodyStart, ladderEnd));
  const setup = host === "claude-code"
    ? 'node "<plugin-root>/dist/semctx-native-cli.mjs" setup'
    : "semctx setup";
  return (skill.slice(0, bodyStart) + ladder + skill.slice(ladderEnd))
    .replace("<!-- GENERATED leaves: edit this template only, then run `bun run plugin:build`. -->\n", "")
    .replace('`bun "<plugin-root>/dist/semctx.js" setup` or global `semctx setup`',
      host === "claude-code" ? `\`${setup}\` or global \`semctx setup\`` : `global \`${setup}\``);
}

function privateNativeConsumerSkills(host: SkillHost): Record<string, string> {
  const control = privateControlSkill(host);
  if (host === "semctx-control") return { "semctx-control": control };
  const additional = Object.fromEntries(["semctx-semantic", "semctx-verify"].map((name) => {
    const source = readFileSync(resolve(root, "plugins/claude-code/skills", name, "SKILL.md"), "utf8");
    const rendered = source.replaceAll('bun "${CLAUDE_PLUGIN_ROOT}/dist/semctx.js"',
      'node "${CLAUDE_PLUGIN_ROOT}/dist/semctx-native-cli.mjs"')
      .replace("(`dist/semctx.js`, same release as MCP)", "(`dist/semctx-native-cli.mjs`, same release as MCP)");
    if (rendered === source) throw new Error(`unrecognized private native skill source ${name}`);
    return [name, rendered];
  }));
  return { "semctx-control": control, ...additional };
}

const host = process.argv[2];
if (process.argv.length !== 3 || (host !== "claude-code" && host !== "semctx-control")) {
  throw new Error("private native skill rendering requires a plugin host");
}
assertPluginBuildBunVersion();
const skills = privateNativeConsumerSkills(host);
for (const [name, rendered] of Object.entries(skills)) {
  if (/\bbun(?:x)?\b|omp-cli\.mjs|dist\/semctx\.js/i.test(rendered)) {
    throw new Error(`unexpected Bun launcher in private native skill ${name}`);
  }
}
process.stdout.write(JSON.stringify(skills) + "\n");
