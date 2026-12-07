import { createHash } from "node:crypto";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { lstatSync, readdirSync, realpathSync } from "node:fs";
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
  const skill = resolve(payload, "skills/semctx-control/SKILL.md");
  const cli = resolve(payload, `skills/semctx-control/scripts/semctx${suffix}`);
  const expected = payloads[target];
  const selectedDarwin = target.startsWith("darwin-") && expected?.profile === `${target}-v8-selected-leaf`;
  const selectedGnu = ["linux-x64", "linux-arm64"].includes(target) && expected?.profile === `${target}-v8-selected-leaf`;
  const selectedWindows = windows && expected?.profile === "win32-x64-v8-selected-leaf";
  const selected = selectedDarwin || selectedGnu;
  const selectedOS = selectedDarwin ? "Darwin" : "GNU";
  if (!expected || (expected.profile !== undefined && !selected && !selectedWindows)) {
    console.error(`Semctx OMP preview: unavailable payload profile for ${target}`);
    return;
  }
  const executable = selected || selectedWindows ? cli : resolve(payload, `semctx-mcp${suffix}`);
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
    if (!selected) {
      measuredFile(cli, expected.cli, 64 * 1024 * 1024);
    } else {
      if (expected.cli !== expected.mcp || !Object.hasOwn(expected.runtime, "libexec/v8-overlay")) {
        throw new Error(`invalid selected ${selectedOS} V8 cache profile`);
      }
      if (selectedGnu && ((lstatSync(cli).mode & 0o777) !== expected.cliMode || (expected.cliMode & 0o100) === 0)) {
        throw new Error("selected GNU V8 CLI mode differs");
      }
      const root = dirname(cli);
      const directories = new Map([
        ["libexec", new Set()],
        ["libexec/v8-inputs", new Set()],
        ...(selectedDarwin ? [["libexec/v8-notices", new Set()]] : []),
      ]);
      for (const [member, entry] of Object.entries(expected.runtime)) {
        const separator = member.lastIndexOf("/");
        const file = member.slice(separator + 1);
        const directory = directories.get(member.slice(0, separator));
        if (!directory || !/^[A-Za-z0-9._-]+$/u.test(file) || file === "." || file === ".."
          || !Number.isSafeInteger(entry.size) || entry.size <= 0 || entry.size > 64 * 1024 * 1024) {
          throw new Error(`invalid selected ${selectedOS} V8 cache inventory`);
        }
        directory.add(file);
        const path = resolve(root, member);
        if (measuredFile(path, entry.sha256, entry.size).length !== entry.size) {
          throw new Error(`selected ${selectedOS} V8 member length differs: ${member}`);
        }
        if (selectedGnu && (lstatSync(path).mode & 0o777) !== entry.mode) {
          throw new Error(`selected GNU V8 member mode differs: ${member}`);
        }
        if (member === "libexec/v8-overlay" && (lstatSync(path).mode & 0o100) === 0) {
          throw new Error(`expected executable ${selectedOS} worker`);
        }
      }
      directories.get("libexec").add("v8-inputs");
      if (selectedDarwin) directories.get("libexec").add("v8-notices");
      for (const [relative, entries] of directories) {
        const path = resolve(root, relative);
        if (!lstatSync(path).isDirectory() || realpathSync(path) !== path
          || readdirSync(path).sort().join("\0") !== [...entries].sort().join("\0")) {
          throw new Error(`selected ${selectedOS} V8 cache inventory differs: ${relative}`);
        }
      }
    }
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
          name: "semctx:semctx", command: executable, ...(selected || selectedWindows ? {args: ["--semctx-mcp-native-preview"]} : {}),
          transport: "stdio", _source: source(executable, installation.scope),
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
          if (!selectedWindows) measurement.measurePayload(payload, "mcp", expected.mcp);
          measurement.measurePayload(payload, "cli", expected.cli);
          if (selectedWindows) {
            if (expected.cli !== expected.mcp || !Object.hasOwn(expected.runtime, "libexec/semctx-v8-diagnostic.exe")) {
              throw new Error("invalid selected Windows V8 cache profile");
            }
            const runtimeRoot = dirname(cli);
            const directories = new Map([
              ["libexec", new Set(["v8-inputs", "v8-host-assets", "v8-notices"])],
              ["libexec/v8-inputs", new Set()],
              ["libexec/v8-host-assets", new Set()],
              ["libexec/v8-notices", new Set()],
            ]);
            for (const [member, entry] of Object.entries(expected.runtime)) {
              const separator = member.lastIndexOf("/");
              const name = member.slice(separator + 1);
              const directory = directories.get(member.slice(0, separator));
              if (!directory || !/^[A-Za-z0-9._-]+$/u.test(name) || name === "." || name === ".." ||
                  !/^[a-f0-9]{64}$/u.test(entry.sha256) || !Number.isSafeInteger(entry.size) ||
                  entry.size <= 0 || entry.size > 64 * 1024 * 1024) {
                throw new Error("invalid selected Windows V8 cache member");
              }
              const observed = measurement.measure(resolve(runtimeRoot, member), entry.sha256, entry.size);
              if (observed.bytes.length !== entry.size) {
                throw new Error("selected Windows V8 cache member length differs");
              }
              directory.add(name);
            }
            for (const [relative, entries] of directories) {
              const path = resolve(runtimeRoot, relative);
              if (!lstatSync(path).isDirectory() ||
                  JSON.stringify(readdirSync(path).sort()) !== JSON.stringify([...entries].sort())) {
                throw new Error("selected Windows V8 cache inventory differs");
              }
            }
          }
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
