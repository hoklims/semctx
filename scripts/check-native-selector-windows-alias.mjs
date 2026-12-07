import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { lstatSync } from "node:fs";
import { isAbsolute } from "node:path";

const [cmd, shim, option, ...extra] = process.argv.slice(2);
assert(process.platform === "win32" && process.arch === "x64");
assert(isAbsolute(cmd) && isAbsolute(shim) && lstatSync(shim).isFile());
assert(/\.cmd$/iu.test(shim) && !/["%!\r\n]/u.test(shim));
assert(extra.length === 0 && (option === undefined || option === "--version" || option === "--doctor-json"));
const flags = option === "--doctor-json" ? " doctor --json" : option === "--version" ? " --version" : "";
const command = `""${shim}"${flags}"`;
const result = spawnSync(cmd, ["/d", "/s", "/c", command], {
  stdio: "inherit", shell: false, windowsVerbatimArguments: true,
});
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
