import { mock } from "bun:test";
import * as fs from "node:fs";
import { basename, join } from "node:path";
const rename = fs.renameSync;
const read = fs.readFileSync;
const write = fs.writeFileSync;
await mock.module("node:fs", () => ({
  ...fs,
  renameSync(from: fs.PathLike, to: fs.PathLike) {
    if (typeof to === "string" && basename(to) === "change.account.sem") {
      const config = join(process.cwd(), ".semctx", "config.json");
      write(config, Buffer.concat([read(config), Buffer.from("\n")]));
    }
    return rename(from, to);
  },
}));
