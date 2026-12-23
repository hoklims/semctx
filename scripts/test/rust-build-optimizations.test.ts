import { afterEach, describe, expect, test } from "bun:test";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const REPO_ROOT = resolve(import.meta.dir, "../..");
const WRAPPER = join(REPO_ROOT, "scripts/rustc-wrapper");
const SEED_SCRIPT = join(REPO_ROOT, "scripts/seed-rust-target.py");
const PRUNE_SCRIPT = join(REPO_ROOT, "scripts/prune-rust-target.py");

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

describe("scripts/seed-rust-target.py and scripts/prune-rust-target.py", () => {
  const darwinOnly = process.platform === "darwin" ? test : test.skip;
  const unixOnly = process.platform === "win32" ? test.skip : test;

  darwinOnly("seeds a second APFS worktree in CoW, aligns mtimes, and skips locked or disabled runs without failing", () => {
    const base = makeTempDir("semctx-seed-");
    const repoA = join(base, "wt-a");
    const repoB = join(base, "wt-b");
    mkdirSync(join(repoA, "src"), { recursive: true });

    const git = (cwd: string, args: string[]) => {
      const res = Bun.spawnSync(["git", ...args], {
        cwd,
        env: cleanEnv({
          GIT_CONFIG_GLOBAL: "/dev/null",
          GIT_CONFIG_NOSYSTEM: "1",
          GIT_AUTHOR_NAME: "Test",
          GIT_AUTHOR_EMAIL: "test@example.invalid",
          GIT_COMMITTER_NAME: "Test",
          GIT_COMMITTER_EMAIL: "test@example.invalid",
        }),
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(res.exitCode, `git ${args.join(" ")}: ${res.stderr.toString()}`).toBe(0);
    };

    writeFileSync(join(repoA, "rust-toolchain.toml"), '[toolchain]\nchannel = "1.95.0"\n');
    writeFileSync(
      join(repoA, "Cargo.toml"),
      '[package]\nname = "semctx"\nversion = "0.1.0"\nedition = "2024"\n',
    );
    writeFileSync(join(repoA, "src/lib.rs"), "pub fn untouched() -> i32 { 1 }\npub mod changed;\n");
    writeFileSync(join(repoA, "src/changed.rs"), "pub fn value() -> i32 { 1 }\n");
    writeFileSync(join(repoA, ".gitignore"), "target.noindex/\ntarget.noindex.seeding/\n");

    git(repoA, ["init", "-q"]);
    git(repoA, ["add", "."]);
    git(repoA, ["commit", "-qm", "init"]);

    const pastSeconds = Math.floor(Date.now() / 1000) - 3600;
    utimesSync(join(repoA, "src/lib.rs"), pastSeconds, pastSeconds);
    utimesSync(join(repoA, "src/changed.rs"), pastSeconds, pastSeconds);

    const buildA = Bun.spawnSync(["cargo", "check", "--target-dir", "target.noindex"], {
      cwd: repoA,
      env: cleanEnv({ RUSTUP_TOOLCHAIN: "1.95.0", RUSTC_WRAPPER: "" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(buildA.exitCode, buildA.stderr.toString()).toBe(0);

    git(repoA, ["worktree", "add", "-q", "-b", "branch-b", repoB]);
    writeFileSync(join(repoB, "src/changed.rs"), "pub fn value() -> i32 { 2 }\n");
    git(repoB, ["add", "src/changed.rs"]);
    git(repoB, ["commit", "-qm", "change one file"]);

    const ciSkip = Bun.spawnSync(["python3", SEED_SCRIPT, "--root", repoB], {
      cwd: repoB,
      env: cleanEnv({ CI: "1", GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(ciSkip.exitCode).toBe(0);
    expect(existsSync(join(repoB, "target.noindex/debug"))).toBe(false);

    const disabledSkip = Bun.spawnSync(["python3", SEED_SCRIPT, "--root", repoB], {
      cwd: repoB,
      env: cleanEnv({
        SEMCTX_SEED_TARGET: "0",
        GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_CONFIG_NOSYSTEM: "1",
      }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(disabledSkip.exitCode).toBe(0);
    expect(existsSync(join(repoB, "target.noindex/debug"))).toBe(false);

    const lockPath = join(repoA, "target.noindex/debug/.cargo-lock");
    const lockedSeed = Bun.spawnSync(
      [
        "python3",
        "-c",
        `import fcntl, os, subprocess, sys
fd = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT, 0o644)
fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
try:
    res = subprocess.run(["python3", sys.argv[2], "--root", sys.argv[3]], capture_output=True, text=True)
    sys.stderr.write(res.stderr)
    raise SystemExit(res.returncode)
finally:
    os.close(fd)
`,
        lockPath,
        SEED_SCRIPT,
        repoB,
      ],
      {
        cwd: repoB,
        env: cleanEnv({ GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" }),
        stdout: "pipe",
        stderr: "pipe",
      },
    );
    expect(lockedSeed.exitCode).toBe(0);
    expect(lockedSeed.stderr.toString()).toContain("active build holds .cargo-lock");
    expect(existsSync(join(repoB, "target.noindex/debug"))).toBe(false);

    const seeded = Bun.spawnSync(["python3", SEED_SCRIPT, "--root", repoB], {
      cwd: repoB,
      env: cleanEnv({ GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(seeded.exitCode, seeded.stderr.toString()).toBe(0);
    expect(existsSync(join(repoB, "target.noindex/debug/.fingerprint"))).toBe(true);

    const mtimeA = lstatSync(join(repoA, "src/lib.rs")).mtimeMs;
    const mtimeB = lstatSync(join(repoB, "src/lib.rs")).mtimeMs;
    expect(Math.abs(mtimeA - mtimeB)).toBeLessThan(10);

    const changedMtimeB = lstatSync(join(repoB, "src/changed.rs")).mtimeMs;
    expect(changedMtimeB).toBeGreaterThan(mtimeB + 1000);

    const buildB = Bun.spawnSync(["cargo", "check", "--target-dir", "target.noindex"], {
      cwd: repoB,
      env: cleanEnv({ RUSTUP_TOOLCHAIN: "1.95.0", RUSTC_WRAPPER: "" }),
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(buildB.exitCode, buildB.stderr.toString()).toBe(0);
    expect(buildB.stderr.toString()).toContain("Checking semctx");
  }, 30_000);

  unixOnly("prunes stale fingerprints and caps incremental cache LRU while preserving live artifacts", () => {
    const base = makeTempDir("semctx-prune-");
    const crateDir = join(base, "rust/demo");
    mkdirSync(join(crateDir, "src"), { recursive: true });
    writeFileSync(
      join(crateDir, "Cargo.toml"),
      '[package]\nname = "semctx-demo"\nversion = "0.1.0"\nedition = "2024"\n',
    );
    writeFileSync(join(crateDir, "src/lib.rs"), "pub fn demo() -> i32 { 42 }\n");

    const build = Bun.spawnSync(
      ["cargo", "build", "--manifest-path", "rust/demo/Cargo.toml", "--target-dir", "target.noindex"],
      {
        cwd: base,
        env: cleanEnv({ RUSTUP_TOOLCHAIN: "1.95.0", RUSTC_WRAPPER: "" }),
        stdout: "pipe",
        stderr: "pipe",
      },
    );
    expect(build.exitCode, build.stderr.toString()).toBe(0);

    const debugDir = join(base, "target.noindex/debug");
    const staleHash = "0123456789abcdef";
    const staleFp = join(debugDir, ".fingerprint", `stale-dep-${staleHash}`);
    mkdirSync(staleFp, { recursive: true });
    writeFileSync(join(staleFp, "lib-stale_dep.json"), '{"deps":[]}');
    const staleDep = join(debugDir, "deps", `libstale_dep-${staleHash}.rlib`);
    writeFileSync(staleDep, "stale");
    const staleBuild = join(debugDir, "build", `stale-dep-${staleHash}`);
    mkdirSync(staleBuild, { recursive: true });
    writeFileSync(join(staleBuild, "output"), "stale");

    const incOld = join(debugDir, "incremental", "old-session");
    const incNew = join(debugDir, "incremental", "new-session");
    mkdirSync(incOld, { recursive: true });
    mkdirSync(incNew, { recursive: true });
    writeFileSync(join(incOld, "blob"), Buffer.alloc(128 * 1024, 1));
    writeFileSync(join(incNew, "blob"), Buffer.alloc(128 * 1024, 2));
    const oldTime = Math.floor(Date.now() / 1000) - 7200;
    utimesSync(join(incOld, "blob"), oldTime, oldTime);
    utimesSync(incOld, oldTime, oldTime);

    const dryRun = Bun.spawnSync(
      ["python3", PRUNE_SCRIPT, "--root", base, "--keep-newest", "--cap-gb", "0.0002", "--dry-run"],
      { cwd: base, stdout: "pipe", stderr: "pipe" },
    );
    expect(dryRun.exitCode, dryRun.stderr.toString()).toBe(0);
    expect(dryRun.stdout.toString()).toContain("would remove");
    expect(existsSync(staleFp)).toBe(true);
    expect(existsSync(incOld)).toBe(true);

    const realPrune = Bun.spawnSync(
      ["python3", PRUNE_SCRIPT, "--root", base, "--keep-newest", "--cap-gb", "0.0002"],
      { cwd: base, stdout: "pipe", stderr: "pipe" },
    );
    expect(realPrune.exitCode, realPrune.stderr.toString()).toBe(0);
    expect(existsSync(staleFp)).toBe(false);
    expect(existsSync(staleDep)).toBe(false);
    expect(existsSync(staleBuild)).toBe(false);
    expect(existsSync(incOld)).toBe(false);
    expect(existsSync(incNew)).toBe(true);

    const liveFpEntries = readdirSync(join(debugDir, ".fingerprint")).filter((name) =>
      name.startsWith("semctx-demo-"),
    );
    expect(liveFpEntries.length).toBeGreaterThan(0);

    const rebuild = Bun.spawnSync(
      ["cargo", "build", "--manifest-path", "rust/demo/Cargo.toml", "--target-dir", "target.noindex"],
      {
        cwd: base,
        env: cleanEnv({ RUSTUP_TOOLCHAIN: "1.95.0", RUSTC_WRAPPER: "" }),
        stdout: "pipe",
        stderr: "pipe",
      },
    );
    expect(rebuild.exitCode, rebuild.stderr.toString()).toBe(0);
    expect(rebuild.stderr.toString()).not.toContain("Compiling semctx-demo");
  }, 30_000);
});
