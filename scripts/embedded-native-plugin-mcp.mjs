import { launchEmbeddedMcp } from "./launch.mjs";
import { embeddedPluginRoot, measureEmbeddedPluginExecutable } from "./native-measure.mjs";

try {
  if (process.argv.length !== 2) throw new Error("unexpected arguments at the plugin MCP entry");
  measureEmbeddedPluginExecutable();
  process.chdir(embeddedPluginRoot);
  launchEmbeddedMcp();
} catch (error) {
  process.stderr.write(`semctx: ${error.message}\n`);
  process.exitCode = 1;
}
