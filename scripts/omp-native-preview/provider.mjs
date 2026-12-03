import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { getCapability, registerProvider } from "@oh-my-pi/pi-coding-agent/capability";
import { listClaudePluginRoots } from "@oh-my-pi/pi-coding-agent/discovery/helpers";
import { head, payloads, windowsProviderFixture } from "./native-payloads.mjs";
import { measuredFile } from "./native-measure.mjs";

export default function semctxNativeProviders() {
  const target = `${process.platform}-${process.arch}`;
  const windows = windowsProviderFixture && target === "win32-x64";
  if (!windows && !["linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64"].includes(target)) {
    console.error(`Semctx OMP preview: unsupported target ${target}`);
    return;
  }
  const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
  const payload = resolve(root, "native", target);
  const suffix = windows ? ".exe" : "";
  const executable = resolve(payload, `semctx-mcp${suffix}`);
  const skill = resolve(payload, "skills/semctx-control/SKILL.md");
  const cli = resolve(payload, `skills/semctx-control/scripts/semctx${suffix}`);
  const expected = payloads[target];
  const providerId = `semctx-native-preview-${createHash("sha256").update(root).digest("hex")}`;
  const provider = {
    id: providerId,
    displayName: "Semctx Native Preview",
    description: `Installed Semctx resources at ${head}`,
    priority: 100,
  };
  const source = (path, scope) => ({
    provider: providerId, providerName: provider.displayName, path, level: scope, origin: "omp",
  });
  const readUnixPayload = () => {
    measuredFile(executable, expected.mcp, 64 * 1024 * 1024);
    measuredFile(cli, expected.cli, 64 * 1024 * 1024);
    return measuredFile(skill, expected.skill, 256 * 1024).toString("utf8");
  };
  const reportFailure = error => {
    console.error(`Semctx OMP preview: ${String(error)}`);
  };
  const activate = readPayload => {
    if (
      getCapability("mcps")?.providers.some(item => item.id === providerId) ||
      getCapability("skills")?.providers.some(item => item.id === providerId)
    ) {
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
        await readPayload();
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
          name: "semctx-control", path: skill, content: await readPayload(), containRoot: root, level: installation.scope,
          frontmatter: { description: "Semctx repository control plane" }, _source: source(skill, installation.scope),
        }] };
      },
    });
  };
  if (windows) {
    return import("./native-measure-win32.mjs").then(async ({ openWindowsMeasurement }) => {
      const readWindowsPayload = async () => {
        const measurement = await openWindowsMeasurement();
        try {
          measurement.measurePayload(payload, "mcp", expected.mcp);
          measurement.measurePayload(payload, "cli", expected.cli);
          return measurement.measurePayload(payload, "skill", expected.skill).bytes.toString("utf8");
        } finally {
          measurement.close();
        }
      };
      await readWindowsPayload();
      activate(readWindowsPayload);
    }).catch(reportFailure);
  }
  try {
    readUnixPayload();
    activate(readUnixPayload);
  } catch (error) {
    reportFailure(error);
  }
}
