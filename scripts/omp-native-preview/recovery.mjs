import { resolve } from "node:path";
import { head, payloads } from "./native-payloads.mjs";
import { measuredFile } from "./native-measure.mjs";

export function packagedRecovery(ownRoot, version, targetRoot, qualify, shellQuote) {
  const unavailable = "Recovery unavailable: verified packaged CLI missing or incompatible; repair the plugin installation.";
  const target = `${process.platform}-${process.arch}`;
  if (!["linux-arm64", "linux-x64", "darwin-arm64", "darwin-x64"].includes(target) || head !== "__ASSEMBLED_HEAD__" || version !== "__VERSION__") {
    return unavailable;
  }
  const cli = resolve(ownRoot, "native", target, "skills/semctx-control/scripts/semctx");
  try {
    measuredFile(cli, payloads[target].cli, 64 * 1024 * 1024);
    if (qualify(cli, [])) {
      return `cd ${shellQuote(ownRoot)} && ${shellQuote(cli)} verify diff --record --root ${shellQuote(targetRoot)}`;
    }
  } catch {
    return unavailable;
  }
  return unavailable;
}
