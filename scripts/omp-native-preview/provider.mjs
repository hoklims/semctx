import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { getCapability, registerProvider } from "@oh-my-pi/pi-coding-agent/capability";
import { listClaudePluginRoots } from "@oh-my-pi/pi-coding-agent/discovery/helpers";
import { head, payloads } from "./native-payloads.mjs";
import { measuredFile } from "./native-measure.mjs";

export default function semctxNativeProviders() {
  const target = `${process.platform}-${process.arch}`;
  if (!["linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64"].includes(target)) {
    console.error(`Semctx OMP preview: unsupported target ${target}`);
    return;
  }
  const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
  const payload = resolve(root, "native", target);
  const executable = resolve(payload, "semctx-mcp");
  const skill = resolve(payload, "skills/semctx-control/SKILL.md");
  const cli = resolve(payload, "skills/semctx-control/scripts/semctx");
  const expected = payloads[target];
  const providerId = `semctx-native-preview-${createHash("sha256").update(root).digest("hex")}`;
  if (
    getCapability("mcps")?.providers.some(item => item.id === providerId) ||
    getCapability("skills")?.providers.some(item => item.id === providerId)
  ) {
    return;
  }
  const provider = {
    id: providerId,
    displayName: "Semctx Native Preview",
    description: `Installed Semctx resources at ${head}`,
    priority: 100,
  };
  const source = (path, scope) => ({
    provider: providerId, providerName: provider.displayName, path, level: scope, origin: "omp",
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
  const findInstallation = async context => {
    const { roots } = await listClaudePluginRoots(context.home, context.cwd);
    return roots.find(entry =>
      entry.origin === "omp" && (entry.scope === "project" || entry.scope === "user") &&
      entry.id === "semctx@semctx-stable" && entry.path === root
    );
  };
  registerProvider("mcps", {
    ...provider,
    async load(context) {
      const installation = await findInstallation(context);
      if (!installation) return { items: [] };
      readPayload();
      return { items: [{
        name: "semctx:semctx", command: executable, transport: "stdio", _source: source(executable, installation.scope),
      }] };
    },
  });
  registerProvider("skills", {
    ...provider,
    async load(context) {
      const installation = await findInstallation(context);
      if (!installation) return { items: [] };
      return { items: [{
        name: "semctx-control", path: skill, content: readPayload(), containRoot: root, level: installation.scope,
        frontmatter: { description: "Semctx repository control plane" }, _source: source(skill, installation.scope),
      }] };
    },
  });
}
