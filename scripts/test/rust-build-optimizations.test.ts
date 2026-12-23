import { afterEach, describe, expect, test } from "bun:test";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const REPO_ROOT = resolve(import.meta.dir, "../..");
const WRAPPER = join(REPO_ROOT, "scripts/rustc-wrapper");

const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    try {
      chmodSync(dir, 0o755);
    } catch {
      /* noop */
    }
    rmSync(dir, { recursive: true, force: true });
  }
});

function cleanEnv(extra: Record<string, string | undefined>): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value === undefined) continue;
    if (key === "CI" || key.startsWith("SEMCTX_") || key === "RUSTC_WRAPPER") continue;
    env[key] = value;
  }
  for (const [key, value] of Object.entries(extra)) {
    if (value === undefined) {
      delete env[key];
    } else {
      env[key] = value;
    }
  }
  return env;
}

function writeExecutable(path: string, content: string): void {
  writeFileSync(path, content, { mode: 0o755 });
  chmodSync(path, 0o755);
}

describe("scripts/rustc-wrapper", () => {
  const unixOnly = process.platform === "win32" ? test.skip : test;

  unixOnly("passes probes through, invokes sccache only on non-incremental builds, and stays inert under CI", () => {
    const dir = makeTempDir("semctx-wrapper-");
    const binDir = join(dir, "bin");
    const stateDir = join(dir, "state");
    mkdirSync(binDir, { recursive: true });

    const fakeSccache = join(binDir, "sccache");
    writeExecutable(fakeSccache, "#!/bin/sh\necho \"SCCACHE:$*\"\n");
    const fakeRustc = join(binDir, "fake-rustc");
    writeExecutable(fakeRustc, "#!/bin/sh\necho \"RUSTC:$*\"\n");

    const pathWithMock = `${binDir}:${process.env.PATH ?? ""}`;

    const depRun = Bun.spawnSync([WRAPPER, fakeRustc, "--crate-name", "serde", "lib.rs"], {
      env: cleanEnv({ PATH: pathWithMock, SEMCTX_STATE_DIR: stateDir }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(depRun.exitCode).toBe(0);
    expect(depRun.stdout.toString().trim()).toBe(`SCCACHE:${fakeRustc} --crate-name serde lib.rs`);
    expect(existsSync(join(stateDir, "rustc-slots", "queue.lock"))).toBe(true);

    const incRun = Bun.spawnSync(
      [WRAPPER, fakeRustc, "--crate-name", "semctx", "-C", "incremental=/tmp/inc"],
      {
        env: cleanEnv({ PATH: pathWithMock, SEMCTX_STATE_DIR: stateDir }),
        stdout: "pipe",
        stderr: "pipe",
      },
    );
    expect(incRun.exitCode).toBe(0);
    expect(incRun.stdout.toString().trim()).toBe("RUSTC:--crate-name semctx -C incremental=/tmp/inc");

    const disabledSccache = Bun.spawnSync([WRAPPER, fakeRustc, "--crate-name", "serde"], {
      env: cleanEnv({ PATH: pathWithMock, SEMCTX_STATE_DIR: stateDir, SEMCTX_SCCACHE: "0" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(disabledSccache.exitCode).toBe(0);
    expect(disabledSccache.stdout.toString().trim()).toBe("RUSTC:--crate-name serde");

    const probeState = join(dir, "probe-state");
    const probeRun = Bun.spawnSync([WRAPPER, fakeRustc, "-vV"], {
      env: cleanEnv({ PATH: pathWithMock, SEMCTX_STATE_DIR: probeState, SEMCTX_SCCACHE: "0" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(probeRun.exitCode).toBe(0);
    expect(probeRun.stdout.toString().trim()).toBe("RUSTC:-vV");
    expect(existsSync(join(probeState, "rustc-slots"))).toBe(false);

    const ciState = join(dir, "ci-state");
    const ciRun = Bun.spawnSync([WRAPPER, fakeRustc, "--crate-name", "serde"], {
      env: cleanEnv({ PATH: pathWithMock, SEMCTX_STATE_DIR: ciState, CI: "1" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(ciRun.exitCode).toBe(0);
    expect(ciRun.stdout.toString().trim()).toBe("RUSTC:--crate-name serde");
    expect(existsSync(join(ciState, "rustc-slots"))).toBe(false);

    const unwritableRun = Bun.spawnSync([WRAPPER, fakeRustc, "--crate-name", "serde"], {
      env: cleanEnv({
        PATH: pathWithMock,
        SEMCTX_STATE_DIR: "/dev/null/semctx-cannot-create",
        SEMCTX_SCCACHE: "0",
      }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(unwritableRun.exitCode).toBe(0);
    expect(unwritableRun.stdout.toString().trim()).toBe("RUSTC:--crate-name serde");
  });

  unixOnly("enforces SEMCTX_RUSTC_SLOTS concurrency cap and releases slot on SIGKILL", async () => {
    const dir = makeTempDir("semctx-slots-");
    const stateDir = join(dir, "state");
    const logFile = join(dir, "events.log");
    const slowRustc = join(dir, "slow-rustc");
    writeExecutable(
      slowRustc,
      `#!/bin/sh
echo "START $$" >> "${logFile}"
sleep 0.25
echo "END $$" >> "${logFile}"
`,
    );

    const env = cleanEnv({
      SEMCTX_STATE_DIR: stateDir,
      SEMCTX_RUSTC_SLOTS: "2",
      SEMCTX_SCCACHE: "0",
    });

    const children = [1, 2, 3, 4].map((n) =>
      Bun.spawn([WRAPPER, slowRustc, "--crate-name", `crate_${n}`], {
        env,
        stdout: "pipe",
        stderr: "pipe",
      }),
    );
    const codes = await Promise.all(children.map((child) => child.exited));
    expect(codes).toEqual([0, 0, 0, 0]);

    const lines = readFileSync(logFile, "utf8").trim().split("\n");
    let active = 0;
    let maxActive = 0;
    for (const line of lines) {
      if (line.startsWith("START ")) active += 1;
      if (line.startsWith("END ")) active -= 1;
      if (active > maxActive) maxActive = active;
    }
    expect(maxActive).toBeLessThanOrEqual(2);
    expect(active).toBe(0);

    const killerState = join(dir, "kill-state");
    const startedFile = join(dir, "holder-started");
    const hangRustc = join(dir, "hang-rustc");
    writeExecutable(hangRustc, `#!/bin/sh\ntouch "${startedFile}"\nexec sleep 30\n`);
    const fastRustc = join(dir, "fast-rustc");
    writeExecutable(fastRustc, "#!/bin/sh\necho DONE\n");

    const oneSlotEnv = cleanEnv({
      SEMCTX_STATE_DIR: killerState,
      SEMCTX_RUSTC_SLOTS: "1",
      SEMCTX_SCCACHE: "0",
    });

    const holder = Bun.spawn([WRAPPER, hangRustc, "--crate-name", "holder"], {
      env: oneSlotEnv,
      stdout: "pipe",
      stderr: "pipe",
    });
    const deadline = Date.now() + 5000;
    while (!existsSync(startedFile) && Date.now() < deadline) {
      await Bun.sleep(20);
    }
    expect(existsSync(startedFile)).toBe(true);

    const waiter = Bun.spawn([WRAPPER, fastRustc, "--crate-name", "waiter"], {
      env: oneSlotEnv,
      stdout: "pipe",
      stderr: "pipe",
    });
    await Bun.sleep(100);
    expect(waiter.exitCode).toBeNull();

    holder.kill("SIGKILL");
    await holder.exited;
    const waiterCode = await waiter.exited;
    expect(waiterCode).toBe(0);
    expect((await new Response(waiter.stdout).text()).trim()).toBe("DONE");
  }, 15_000);
});
