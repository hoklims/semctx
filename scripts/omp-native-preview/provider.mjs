import { realpathSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { registerProvider } from "@oh-my-pi/pi-coding-agent/capability";
import { head, payloads } from "./native-payloads.mjs";
import { measuredFile } from "./native-measure.mjs";

export default function semctxNativeProviders() {
  const target = `${process.platform}-${process.arch}`;
  if (!["linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64"].includes(target)) {
    console.error(`Semctx OMP preview: unsupported target ${target}`);
    return;
  }
  const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
  const scope = realpathSync(process.cwd());
  const payload = resolve(root, "native", target);
  const executable = resolve(payload, "semctx-mcp");
  const skill = resolve(payload, "skills/semctx-control/SKILL.md");
  const cli = resolve(payload, "skills/semctx-control/scripts/semctx");
  const expected = payloads[target];
  const providerId = "semctx-native-preview";
  const provider = {
    id: providerId,
    displayName: "Semctx Native Preview",
    description: `Project-scoped Semctx resources at ${head}`,
    priority: 100,
  };
  const source = (path) => ({
    provider: providerId, providerName: provider.displayName, path, level: "project",
  });
  const readPayload = () => {
    measuredFile(executable, expected.mcp, 64 * 1024 * 1024);
    measuredFile(cli, expected.cli, 64 * 1024 * 1024);
    return measuredFile(skill, expected.skill, 256 * 1024).toString("utf8");
  };
  try {
    readPayload();
  } catch (error) {
    console.error(`Semctx OMP preview: ${String(error)}`);
    return;
  }
  const inScope = (context) => realpathSync(context.cwd) === scope;
  registerProvider("mcps", {
    ...provider,
    async load(context) {
      if (!inScope(context)) return { items: [] };
      readPayload();
      return { items: [{
        name: "semctx:semctx", command: executable, transport: "stdio", _source: source(executable),
      }] };
    },
  });
  registerProvider("skills", {
    ...provider,
    async load(context) {
      if (!inScope(context)) return { items: [] };
      return { items: [{
        name: "semctx-control", path: skill, content: readPayload(), containRoot: root, level: "project",
        frontmatter: { description: "Semctx repository control plane" }, _source: source(skill),
      }] };
    },
  });
}
