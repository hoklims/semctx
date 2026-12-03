import { resolve } from "node:path";
import { head, payloads } from "./native-payloads.mjs";
import { packagedRecovery as unixRecovery } from "./native-recovery-unix.mjs";

const windows = process.platform === "win32" && process.arch === "x64";
const openWindowsMeasurement = windows
  ? await import("./native-measure-win32.mjs")
    .then(({ loadWindowsMeasurementFactory }) => loadWindowsMeasurementFactory())
    .catch(() => undefined)
  : undefined;

export function packagedRecovery(ownRoot, version, targetRoot, qualify, shellQuote) {
  if (!windows) return unixRecovery(ownRoot, version, targetRoot, qualify, shellQuote);
  const unavailable = "Recovery unavailable: verified packaged CLI missing or incompatible; repair the plugin installation.";
  if (!openWindowsMeasurement || head !== "__ASSEMBLED_HEAD__" || version !== "__VERSION__") return unavailable;
  const payload = resolve(ownRoot, "native", "win32-x64");
  const cli = resolve(payload, "skills/semctx-control/scripts/semctx.exe");
  try {
    const measurement = openWindowsMeasurement();
    try {
      measurement.measurePayload(payload, "cli", payloads["win32-x64"].cli);
    } finally {
      measurement.close();
    }
    if (qualify(cli, [])) {
      return `cd ${shellQuote(ownRoot)} && ${shellQuote(cli)} verify diff --record --root ${shellQuote(targetRoot)}`;
    }
  } catch {
    return unavailable;
  }
  return unavailable;
}
