import { expect, test } from "bun:test";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { runProcessWithinBudget } from "../../../plugins/shared/hooks/process-budget.mjs";

test("completed concurrent budgets release their signal listeners", async () => {
  const before = [process.listenerCount("SIGINT"), process.listenerCount("SIGTERM")];
  const outcomes = await Promise.all([1, 2].map(() => runProcessWithinBudget(
    [process.execPath, "-e", "await Bun.sleep(40)"], { cwd: tmpdir(), budgetMs: 5000 },
  )));
  expect(outcomes.every((outcome) => outcome.kind === "exited" && outcome.exitCode === 0)).toBe(true);
  expect([process.listenerCount("SIGINT"), process.listenerCount("SIGTERM")]).toEqual(before);
});

test.skipIf(process.platform === "win32")("a host handler's replacement budget retains cancellation across a second SIGTERM", async () => {
  const directory = mkdtempSync(join(tmpdir(), "semctx-cancellation-transition-"));
  const eventsFile = join(directory, "events.jsonl");
  const names = ["original", "replacement"];
  const worker = "const {writeFileSync,appendFileSync}=await import('node:fs'); const {join}=await import('node:path'); const directory=process.env.SEMCTX_FIXTURE_DIRECTORY; const name=process.env.SEMCTX_FIXTURE_WORKER_NAME; writeFileSync(join(directory,name+'.pid'),String(process.pid)); setInterval(()=>appendFileSync(join(directory,name+'.beat'),'x'),25);";
  const supervisorCode = [
    "const {runProcessWithinBudget}=await import(process.env.SEMCTX_FIXTURE_BUDGET_MODULE);",
    "const {appendFileSync}=await import('node:fs');",
    "const {join}=await import('node:path'); const directory=process.env.SEMCTX_FIXTURE_DIRECTORY;",
    "const record=(event)=>appendFileSync(join(directory,'events.jsonl'),JSON.stringify({event,sigterm:process.listenerCount('SIGTERM'),sigint:process.listenerCount('SIGINT')})+'\\n');",
    `const worker=${JSON.stringify(worker)};`,
    "const start=(name)=>{const result=runProcessWithinBudget([process.execPath,'-e',worker],{cwd:directory,env:{...process.env,SEMCTX_FIXTURE_WORKER_NAME:name},budgetMs:20000}); record(name+'-started'); void result.then(()=>record(name+'-settled'));};",
    "let signals=0; process.on('SIGTERM',()=>{signals++; record('signal-'+signals); if(signals===1) start('replacement');});",
    "start('original');",
  ].join("\n");
  const supervisor = spawn(process.execPath, ["-e", supervisorCode], {
    detached: true, stdio: "ignore", env: {
      ...process.env,
      SEMCTX_FIXTURE_DIRECTORY: directory,
      SEMCTX_FIXTURE_BUDGET_MODULE: pathToFileURL(join(import.meta.dir, "../../../plugins/shared/hooks/process-budget.mjs")).href,
    },
  });
  const exited = new Promise<void>((resolve, reject) => {
    supervisor.once("error", reject);
    supervisor.once("exit", () => resolve());
  });
  const beats = () => names.map((name) => {
    const path = join(directory, `${name}.beat`);
    return existsSync(path) ? readFileSync(path, "utf8").length : 0;
  });
  const events = (): { event: string; sigterm: number; sigint: number }[] => existsSync(eventsFile)
    ? readFileSync(eventsFile, "utf8").trim().split("\n").map((line) => JSON.parse(line)) : [];
  const waitFor = async (ready: () => boolean) => {
    const deadline = performance.now() + 5000;
    while (!ready() && performance.now() < deadline) await Bun.sleep(25);
    expect(ready()).toBe(true);
  };
  try {
    await waitFor(() => beats()[0]! >= 2);
    process.kill(supervisor.pid!, "SIGTERM");
    await waitFor(() => beats()[1]! >= 2 && events().some(({ event }) => event === "original-settled"));
    process.kill(supervisor.pid!, "SIGTERM");
    await waitFor(() => events().some(({ event }) => event === "signal-2"));
    await Bun.sleep(250);
    const stopped = beats();
    await Bun.sleep(200);
    expect(beats()).toEqual(stopped);
    expect(events().filter(({ event }) => event.startsWith("signal-"))).toHaveLength(2);
    expect(events().find(({ event }) => event === "replacement-started")).toEqual({ event: "replacement-started", sigterm: 2, sigint: 1 });
    await waitFor(() => events().some(({ event }) => event === "replacement-settled"));
    expect(events().find(({ event }) => event === "replacement-settled")).toEqual({ event: "replacement-settled", sigterm: 1, sigint: 0 });
  } finally {
    for (const pid of [supervisor.pid, ...names.map((name) => {
      const path = join(directory, `${name}.pid`);
      return existsSync(path) ? Number(readFileSync(path, "utf8")) : undefined;
    })]) {
      if (pid === undefined) continue;
      try { process.kill(-pid, "SIGKILL"); } catch { /* group already gone */ }
      try { process.kill(pid, "SIGKILL"); } catch { /* process already gone */ }
    }
    await exited;
    rmSync(directory, { recursive: true, force: true });
  }
}, 15000);

test.skipIf(process.platform === "win32").each([
  ["SIGINT", "default"], ["SIGTERM", "default"],
  ["SIGTERM", "host"], ["SIGTERM", "host-exit"],
] as const)(
  "%s cancellation with %s handling stops detached descendants", async (signal, handling) => {
    const directory = mkdtempSync(join(tmpdir(), "semctx-cancellation-"));
    const pidsFile = join(directory, "pids.json");
    const beats = [join(directory, "leaf.beat"), join(directory, "grandchild.beat")];
    const handledFile = join(directory, "handled");
    const heartbeat = "const {appendFileSync}=await import('node:fs'); const {join}=await import('node:path'); setInterval(()=>appendFileSync(join(process.env.SEMCTX_FIXTURE_DIRECTORY,process.env.SEMCTX_FIXTURE_BEAT),'x'),25);";
    const leaf = [
      "const {spawn}=await import('node:child_process'); const {writeFileSync}=await import('node:fs'); const {join:joinPath}=await import('node:path');",
      `const child=spawn(process.execPath,['-e',${JSON.stringify(heartbeat)}],{stdio:'ignore',env:{...process.env,SEMCTX_FIXTURE_BEAT:'grandchild.beat'}});`,
      "writeFileSync(joinPath(process.env.SEMCTX_FIXTURE_DIRECTORY,'pids.json'),JSON.stringify([process.pid,child.pid]));",
      "process.env.SEMCTX_FIXTURE_BEAT='leaf.beat';",
      heartbeat,
    ].join("\n");
    const supervisorCode = [
      "const {runProcessWithinBudget}=await import(process.env.SEMCTX_FIXTURE_BUDGET_MODULE); const {appendFileSync}=await import('node:fs'); const {join}=await import('node:path');",
      "if(process.env.SEMCTX_FIXTURE_HANDLING!=='default') process.on(process.env.SEMCTX_FIXTURE_SIGNAL,()=>{appendFileSync(join(process.env.SEMCTX_FIXTURE_DIRECTORY,'handled'),'x'); if(process.env.SEMCTX_FIXTURE_HANDLING==='host-exit') process.exit(0);});",
      `await runProcessWithinBudget([process.execPath,'-e',${JSON.stringify(leaf)}],{cwd:process.env.SEMCTX_FIXTURE_DIRECTORY,budgetMs:20000});`,
    ].join("\n");
    const supervisor = spawn(process.execPath, ["-e", supervisorCode], {
      detached: true, stdio: "ignore", env: {
        ...process.env,
        SEMCTX_FIXTURE_DIRECTORY: directory,
        SEMCTX_FIXTURE_BUDGET_MODULE: pathToFileURL(join(import.meta.dir, "../../../plugins/shared/hooks/process-budget.mjs")).href,
        SEMCTX_FIXTURE_SIGNAL: signal,
        SEMCTX_FIXTURE_HANDLING: handling,
      },
    });
    const exited = new Promise<{code: number | null; signal: NodeJS.Signals | null}>((resolve, reject) => {
      supervisor.once("error", reject);
      supervisor.once("exit", (code, exitSignal) => resolve({ code, signal: exitSignal }));
    });
    let pids: number[] = [];
    try {
      const readyBy = performance.now() + 5000;
      while ((!existsSync(pidsFile) || beats.some((path) => !existsSync(path) || readFileSync(path).length < 2)) && performance.now() < readyBy) await Bun.sleep(25);
      expect(existsSync(pidsFile)).toBe(true);
      pids = JSON.parse(readFileSync(pidsFile, "utf8"));
      expect(beats.every((path) => existsSync(path) && readFileSync(path).length >= 2)).toBe(true);
      process.kill(-supervisor.pid!, signal);
      let timer: ReturnType<typeof setTimeout> | undefined;
      const outcome = await Promise.race([
        exited,
        new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error("supervisor did not stop")), 5000); }),
      ]).finally(() => clearTimeout(timer));
      if (handling === "default") expect(outcome.signal).toBe(signal);
      else {
        expect(outcome).toEqual({ code: 0, signal: null });
        expect(readFileSync(handledFile, "utf8")).toBe("x");
      }
      await Bun.sleep(250);
      const stopped = beats.map((path) => readFileSync(path, "utf8"));
      await Bun.sleep(200);
      expect(beats.map((path) => readFileSync(path, "utf8"))).toEqual(stopped);
    } finally {
      for (const pid of [supervisor.pid, ...pids]) {
        if (pid === undefined) continue;
        try { process.kill(-pid, "SIGKILL"); } catch { /* group already gone */ }
        try { process.kill(pid, "SIGKILL"); } catch { /* process already gone */ }
      }
      await exited;
      rmSync(directory, { recursive: true, force: true });
    }
  }, 15000,
);
