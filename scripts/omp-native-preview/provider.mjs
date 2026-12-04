import { createHash } from "node:crypto";
import { isAbsolute, relative, resolve, sep } from "node:path";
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
  const trace = windows && process.env.SEMCTX_OMP_WINDOWS_PROVIDER_DIAGNOSTIC === "1";
  const mark = phase => {
    if (trace) console.error(`Semctx OMP Windows fixture: ${phase}`);
  };
  mark("factory");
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
    mark("activation-rejected");
    console.error(`Semctx OMP preview: ${String(error)}`);
  };
  const activate = (readPayload, observeWindowsRoot, matchWindowsRegistryAlias) => {
    if (
      getCapability("mcps")?.providers.some(item => item.id === providerId) ||
      getCapability("skills")?.providers.some(item => item.id === providerId)
    ) {
      return;
    }
    const findInstallation = async context => {
      const { roots } = await listClaudePluginRoots(context.home, context.cwd);
      const candidates = roots.filter(entry => entry.origin === "omp" && entry.id === "semctx@semctx-stable");
      let installation = candidates.find(entry =>
        (entry.scope === "project" || entry.scope === "user") && entry.path === root
      );
      const shortProjectPath = windows && !installation
        ? candidates.find(entry => entry.scope === "project" && entry.path.includes("~"))
        : undefined;
      if (shortProjectPath && await matchWindowsRegistryAlias(shortProjectPath.path)) {
        installation = shortProjectPath;
        mark("installation-short-alias-match");
      }
      if (trace) {
        const candidate = candidates[0];
        mark(installation ? "installation-match" : !candidate ? "installation-absent"
          : candidate.path.toLowerCase() === root.toLowerCase() ? "installation-case-or-scope" : "installation-path-or-scope");
        if (candidate) {
          const key = path => resolve(path).toLowerCase();
          const label = path => {
            const paths = [
              ["cache", process.env.SEMCTX_OMP_WINDOWS_FIXTURE_CACHE],
              ["runtime", process.env.SEMCTX_OMP_WINDOWS_FIXTURE_RUNTIME],
            ];
            return paths.find(([, expected]) => expected && key(path) === key(expected))?.[0] ?? "other";
          };
          const scope = ["project", "user"].includes(candidate.scope) ? candidate.scope : "other";
          const relation = candidate.path === root ? "exact" : key(candidate.path) === key(root) ? "normalized" : "different";
          mark(`installation-observation root=${label(root)} registry=${label(candidate.path)} scope=${scope} relation=${relation}`);
          await observeWindowsRoot(candidate.path);
        }
      }
      return installation;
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
    mark("providers-registered");
  };
  if (windows) {
    return import("./native-measure-win32.mjs").then(async ({ openWindowsMeasurement }) => {
      mark("measurement-module-loaded");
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
      mark("payload-measured");
      const observeWindowsRoot = registry => {
        if (!trace) return;
        const compare = (measurement, other) => {
          if (!other) return "unavailable";
          try {
            return measurement.sameOrdinaryDirectory(root, other) ? "same" : "different";
          } catch (error) {
            switch (error?.message) {
              case "ordinary fixed-drive path required": return "grammar";
              case "ordinary fixed drive required":
              case "ordinary fixed volume required": return "volume";
              case "missing directory": return "missing";
              case "reparse directory": return "reparse";
              case "file attributes unavailable":
              case "file identity unavailable": return "identity";
              default: return /^NtCreateFile status 0x[0-9a-f]{8}$/u.test(error?.message ?? "") ? "ntstatus" : "unavailable";
            }
          }
        };
        return openWindowsMeasurement().then(measurement => {
          try {
            const scratch = process.env.SEMCTX_OMP_WINDOWS_FIXTURE_SCRATCH;
            const relativeRoot = scratch ? relative(scratch, root) : null;
            const location = relativeRoot !== null && !isAbsolute(relativeRoot) &&
              relativeRoot !== ".." && !relativeRoot.startsWith(`..${sep}`) ? "scratch" : "other";
            const registryIdentity = compare(measurement, registry);
            const sourceIdentity = compare(measurement, process.env.SEMCTX_OMP_WINDOWS_FIXTURE_SOURCE);
            const shape = path => /^[a-z]:\\/iu.test(path) ? "drive" : path.includes("/") ? "slash" : "other";
            mark(`installation-identity registry=${registryIdentity} source=${sourceIdentity} location=${location} rootShape=${shape(root)} registryShape=${shape(registry)}`);
            const physicalCache = process.env.SEMCTX_OMP_WINDOWS_FIXTURE_PHYSICAL_CACHE;
            const physicalScratch = process.env.SEMCTX_OMP_WINDOWS_FIXTURE_PHYSICAL_SCRATCH;
            const physicalRelative = physicalScratch ? relative(physicalScratch, root) : null;
            const physicalLocation = physicalRelative !== null && !isAbsolute(physicalRelative) &&
              physicalRelative !== ".." && !physicalRelative.startsWith(`..${sep}`) ? "scratch" : "other";
            const relation = root === physicalCache ? "exact" :
              physicalCache && root.toLowerCase() === physicalCache.toLowerCase() ? "case" : "different";
            mark(`installation-physical cache=${compare(measurement, physicalCache)} relation=${relation} location=${physicalLocation} registryTilde=${registry.includes("~")}`);
          } finally {
            measurement.close();
          }
        }).catch(() => mark("installation-identity-unavailable"));
      };
      const matchWindowsRegistryAlias = async registry => {
        try {
          const measurement = await openWindowsMeasurement();
          try {
            return measurement.sameRegistryAliasDirectory(root, registry);
          } finally {
            measurement.close();
          }
        } catch {
          return false;
        }
      };
      activate(readWindowsPayload, observeWindowsRoot, matchWindowsRegistryAlias);
    }).catch(reportFailure);
  }
  try {
    readUnixPayload();
    activate(readUnixPayload);
  } catch (error) {
    reportFailure(error);
  }
}
