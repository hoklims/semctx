import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { closeSync, constants, openSync, writeSync } from "node:fs";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";

const [bun, bundle, native, selector, cwd, ps, mkfifo, ...extra] = process.argv.slice(2);
assert(bun && bundle && native && selector && cwd && ps && mkfifo && extra.length === 0);
const input = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {
  protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "selector-cancellation", version: "1" },
} }) + "\n";
const env = { ...process.env, SEMCTX_ROOT: cwd };

const fifo = join(dirname(cwd), "selector-cancellation-input");
assert.equal(spawnSync(mkfifo, [fifo]).status, 0);

function inspectChildren(parent) {
  const processes = spawnSync(ps, ["-A", "-o", "pid=", "-o", "ppid="], { encoding: "utf8" });
  assert.equal(processes.status, 0);
  return processes.stdout.trim().split("\n").flatMap((record) => {
    const [pid, ppid] = record.trim().split(/\s+/u).map(Number);
    return ppid === parent ? [pid] : [];
  });
}

async function cancelMcp([command, ...argv], signal) {
  const prepareFd = openSync(fifo, constants.O_RDWR);
  const inputFd = openSync(fifo, constants.O_RDONLY);
  const writerFd = openSync(fifo, constants.O_WRONLY);
  closeSync(prepareFd);
  const child = spawn(command, argv, { cwd, env, stdio: [inputFd, "pipe", "pipe"] });
  closeSync(inputFd);
  const reader = createInterface({ input: child.stdout });
  const deadline = AbortSignal.timeout(10_000);
  const closed = once(child, "close", { signal: deadline });
  const ended = once(child.stdout, "end", { signal: deadline });
  let directChildren = [];
  const initialized = once(reader, "line", { signal: deadline }).then(([line]) => {
    const reply = JSON.parse(line);
    assert.equal(reply.id, 1);
    assert.equal(reply.result.protocolVersion, "2025-11-25");
    directChildren = inspectChildren(child.pid);
    if (command === selector) assert.equal(directChildren.length, 1);
    assert(child.kill(signal));
  });
  writeSync(writerFd, input);
  try {
    const [[code, exitSignal]] = await Promise.all([closed, ended, initialized]);
    assert.equal(code, null);
    assert.equal(exitSignal, signal);
    for (const pid of directChildren) assert.throws(() => process.kill(pid, 0), { code: "ESRCH" });
  } catch (error) {
    throw new Error(`${command} did not close its initialized MCP transport after ${signal}`, { cause: error });
  } finally {
    closeSync(writerFd);
    reader.close();
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  }
}

for (const signal of ["SIGTERM", "SIGINT"]) {
  await cancelMcp([bun, bundle], signal);
  await cancelMcp([native], signal);
  await cancelMcp([selector], signal);
}
