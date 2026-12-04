import { embeddedPluginRoot, measureEmbeddedPluginExecutable } from "./native-measure.mjs";

export function packagedRecovery(ownRoot, version, targetRoot, qualify, shellQuote) {
  const unavailable = "Recovery unavailable: verified packaged CLI missing or incompatible; repair the plugin installation.";
  if ((process.platform !== "darwin" && process.platform !== "linux") ||
      ownRoot !== embeddedPluginRoot || version !== "__PLUGIN_VERSION__") return unavailable;
  try {
    const cli = measureEmbeddedPluginExecutable();
    if (qualify(cli, [])) {
      return `cd ${shellQuote(ownRoot)} && ${shellQuote(cli)} verify diff --record --root ${shellQuote(targetRoot)}`;
    }
  } catch {
    return unavailable;
  }
  return unavailable;
}
