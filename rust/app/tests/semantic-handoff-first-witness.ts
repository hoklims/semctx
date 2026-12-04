import { existsSync, lstatSync, mkdtempSync, readFileSync, realpathSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { deepStrictEqual, equal, match, ok } from "node:assert/strict";

const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-first-handoff-")));
const cli = resolve("apps/cli/src/index.ts");
const [native] = process.argv.slice(2);
const workspace = join(root, ".semctx");
const working = join(workspace, "working");
const jsonPath = join(working, "handoff.json");
const markdownPath = join(working, "handoff.md");
const environment = { ...process.env, GIT_CONFIG_GLOBAL: join(root, ".git", "witness-global"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1" };
function command(args: string[], noBun = false, cap?: number) {
  const argv = cap === undefined ? args : [Bun.which("python3") ?? "python3", "-c",
    "import os, resource, signal, sys; signal.signal(signal.SIGXFSZ,signal.SIG_IGN); resource.setrlimit(resource.RLIMIT_FSIZE,(int(sys.argv[1]),int(sys.argv[1]))); os.execv(sys.argv[2],sys.argv[2:])",
    String(cap), ...args];
  const result = Bun.spawnSync(argv, { cwd: root, env: noBun ? {...environment, PATH: "/usr/bin:/bin"} : environment });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}
function good(args: string[]) {
  const result = command(args);
  equal(result.code, 0, result.err + result.out);
}
function git(...args: string[]) {
  good(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args]);
}
function clear() {
  rmSync(jsonPath, {force:true});
  rmSync(markdownPath, {force:true});
}
function capture() {
  const json = readFileSync(jsonPath, "utf8");
  const markdown = readFileSync(markdownPath, "utf8");
  const {createdAt} = JSON.parse(json) as {createdAt: string};
  match(createdAt, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
  const normalize = (text: string) => text.replaceAll(createdAt, "<createdAt>");
  return { json, markdown, normalize };
}
function snapshot() {
  const gitStatus = command(["git", "--no-optional-locks", "status", "--porcelain=v1", "--untracked-files=all"]);
  equal(gitStatus.code, 0, gitStatus.err);
  return [gitStatus.out, ...[".semctx/config.json",".semctx/semctx.db",".semctx/verification-state.json",".gitignore"].map(name => {
    const path = join(root, name);
    if (!existsSync(path)) return null;
    const stat = lstatSync(path);
    return [readFileSync(path),stat.ino,stat.mtimeMs];
  })];
}
try {
  git("init","-q");
  writeFileSync(environment.GIT_CONFIG_GLOBAL,"");
  git("config","core.excludesFile",environment.GIT_CONFIG_GLOBAL);
  writeFileSync(join(root,"schema.sql"),"CREATE TABLE account (id integer primary key);\n");
  good([process.execPath,cli,"semantic","init"]);
  git("add","-f",".gitignore","schema.sql",".semctx/semantic");
  git("commit","-qm","authored scaffold");
  for (const verified of [false,true]) {
    if (verified) {
      good([process.execPath,cli,"init"]);
      git("add","-f",".gitignore",".semctx/config.json");
      git("commit","-qm","configuration");
      good([process.execPath,cli,"index","--record","--json"]);
      equal(JSON.parse(readFileSync(join(workspace,"verification-state.json"),"utf8")).verdict,"PASS");
    }
    const before = snapshot();
    const gitIndex = join(root, ".git", "index");
    const variants = [[],["--note",""],["--note","café\nfollow-up"]];
    for (const flags of variants.flatMap(note => [[],["--json"]].map(output => ["semantic","handoff",...note,...output]))) {
      const jsonOutput = flags.includes("--json");
      const beforeReference = readFileSync(gitIndex);
      const reference = command([process.execPath,cli,...flags]);
      deepStrictEqual(readFileSync(gitIndex), beforeReference);
      equal(reference.code,0,reference.err);
      equal(reference.err,"");
      const expected = capture();
      const noteIndex = flags.indexOf("--note");
      const note = noteIndex === -1 ? undefined : flags[noteIndex + 1] || undefined;
      equal(JSON.parse(expected.json).note, note);
      equal(reference.out, jsonOutput ? expected.json : expected.markdown + "\nwritten -> " + markdownPath + "\n");
      clear();
      if (native !== undefined) {
        const beforeNative = readFileSync(gitIndex);
        const actual = command([native,...flags],true);
        deepStrictEqual(readFileSync(gitIndex), beforeNative);
        equal(actual.code,reference.code,actual.err);
        equal(actual.err,reference.err);
        const files = capture();
        equal(files.normalize(actual.out),expected.normalize(reference.out));
        equal(files.normalize(files.json),expected.normalize(expected.json));
        equal(files.normalize(files.markdown),expected.normalize(expected.markdown));
        const repeat = command([native,...flags],true);
        equal(repeat.code,2);
        equal(readFileSync(jsonPath,"utf8"),files.json);
        equal(readFileSync(markdownPath,"utf8"),files.markdown);
        clear();
      }
    }
    symlinkSync(join(root,"schema.sql"),markdownPath);
    const refusal = ["semantic","handoff","--json"];
    const expected = command([process.execPath,cli,...refusal]);
    equal(expected.code,1);
    match(expected.err,/ERROR \[CONFIG_INVALID\] semantic model symlinks are unsupported/);
    if (native !== undefined) deepStrictEqual(command([native,...refusal],true),expected);
    equal(existsSync(jsonPath),false);
    clear();
    deepStrictEqual(snapshot(),before);
  }
  const short = ["semantic","handoff","--note","short","--json"];
  equal(command([process.execPath,cli,...short]).code,0);
  const complete = capture();
  const cap = Buffer.byteLength(complete.json);
  ok(Buffer.byteLength(complete.markdown) > cap);
  clear();
  const prior = snapshot();
  const tooLarge = {code:1, out:"", err:"ERROR Error: EFBIG: file too large, write\n"};
  deepStrictEqual(command([process.execPath,cli,...short],false,cap-1),tooLarge);
  deepStrictEqual(readdirSync(working),[]);
  if (native !== undefined) {
    deepStrictEqual(command([native,...short],true,cap-1),tooLarge);
    deepStrictEqual(readdirSync(working),[]);
  }
  const partial = command([process.execPath,cli,...short],false,cap);
  deepStrictEqual(partial,tooLarge);
  const original = readFileSync(jsonPath,"utf8");
  const stamp = JSON.parse(original).createdAt;
  equal(existsSync(markdownPath),false);
  deepStrictEqual(readdirSync(working),["handoff.json"]);
  clear();
  if (native !== undefined) {
    const actual = command([native,...short],true,cap);
    deepStrictEqual(actual,partial);
    const payload = readFileSync(jsonPath,"utf8");
    equal(payload.replaceAll(JSON.parse(payload).createdAt,"<createdAt>"),original.replaceAll(stamp,"<createdAt>"));
    equal(existsSync(markdownPath),false);
    deepStrictEqual(readdirSync(working),["handoff.json"]);
  }
  deepStrictEqual(snapshot(),prior);
  console.log(JSON.stringify({scaffoldWithoutIndex:true,verifiedIndex:true,jsonMarkdown:true,namedRefusal:true,exactBeforeAndAfterJson:"EFBIG"}));
} finally { rmSync(root,{recursive:true,force:true}); }
