import { existsSync, realpathSync } from "node:fs";
import { delimiter, dirname, join } from "node:path";

/** Exercise the installed launcher with Node and no Bun available to children. */
export function nodeOnlyEnvironment(): Record<string, string | undefined> {
  const node = Bun.which("node");
  if (!node) throw new Error("Node is required for the packaged runtime test");
  const bunName = process.platform === "win32" ? "bun.exe" : "bun";
  // A shared bin directory can contain symlinks to both runtimes. Expose the
  // resolved Node directory only if it also satisfies the no-Bun requirement.
  const entries = [...(process.env.PATH ?? "").split(delimiter), dirname(realpathSync(node))];
  const clean = entries.filter((entry) => entry.length > 0 && !existsSync(join(entry, bunName)));
  const path = [...new Set(clean)].join(delimiter);
  const selected = Bun.which("node", { PATH: path });
  if (!selected || realpathSync(selected) !== realpathSync(node) || Bun.which("bun", { PATH: path })) {
    throw new Error("Cannot isolate the selected Node executable from Bun");
  }
  return { ...process.env, PATH: path };
}
