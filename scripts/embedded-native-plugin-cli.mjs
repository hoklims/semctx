import { launchEmbeddedCli } from "./launch.mjs";
import { measureEmbeddedPluginExecutable } from "./native-measure.mjs";

const args = process.argv.slice(2);
if (process.platform !== "darwin" && process.platform !== "linux") {
  process.stderr.write("semctx: private Claude CLI fixture requires Linux or macOS\n");
  process.exitCode = 2;
} else if (JSON.stringify(args) !== '["--version"]' && JSON.stringify(args) !== '["status","--json"]') {
  process.stderr.write("semctx: command outside the private Claude CLI fixture\n");
  process.exitCode = 2;
} else {
  try {
    measureEmbeddedPluginExecutable();
    launchEmbeddedCli(args);
  } catch (error) {
    process.stderr.write(`semctx: ${error.message}\n`);
    process.exitCode = 1;
  }
}
