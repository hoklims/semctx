"""Public differential experiment. No installation, qualification or publication."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
SUFFIX = ".exe" if os.name == "nt" else ""
TS = "export function value() { return 1; }\n"
ALIAS = '{"compilerOptions":{"paths":{"@app/*":["src/*"]}}}'
CASES = {
    "payment": (1, "src/pay.ts", {"src/pay.ts": "export interface Payment { amount: number }\n"}),
    "call": (1, "src/value.ts", {
        "src/value.ts": TS, "src/index.ts": 'import { value } from "./value";\nexport function run(){return value();}\n',
    }),
    "coverage": (1, "src/value.ts", {
        "src/value.ts": TS, "test/value.test.ts": 'import { value } from "../src/value";\nvalue();\n',
    }),
    "marker": (1, "src/value.ts", {"src/value.ts": "/** @invariant limit: keep values positive */\n" + TS}),
    "javascript": (2, "src/value.js", {"src/value.js": TS}),
    "mixed": (2, "src/value.mjs", {
        "src/value.mjs": TS, "src/use.ts": 'import { value } from "./value.mjs";\nexport function main(){return value();}\n',
    }),
    "paths": (2, "src/value.ts", {
        "src/value.ts": TS, "tsconfig.json": ALIAS,
        "src/use.ts": 'import { value } from "@app/value";\nexport function main(){return value();}\n',
    }),
    "missing": (1, "src/use.ts", {"src/use.ts": 'import { value } from "./absent";\nexport function main(){return value();}\n'}),
    "syntax": (1, "src/broken.ts", {"src/broken.ts": "export function broken( {\n"}),
}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def checker_hashes(*names):
    """Bind the on-disk producer modules separately from the runtime under test."""
    return {name: digest(Path(__file__).with_name(name)) for name in ("compare_native.py", *names)}


def volume_case():
    files = {}
    for i in range(120):
        name, prior = f"m{i:03d}", f"m{i - 1:03d}"
        prefix = "" if i % 10 == 0 else f'import {{ {prior} }} from "./{prior}";\n'
        arg = "value" if i % 10 == 0 else prior + "(value)"
        files[f"src/{name}.ts"] = prefix + f"export function {name}(value:number) {{ return {arg} + {i}; }}\n"
        if i % 4 == 0:
            files[f"test/{name}.test.ts"] = f'import {{ {name} }} from "../src/{name}";\n{name}(10);\n'
    return 1, "src/m040.ts", files


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data if isinstance(data, str) else json.dumps(data, indent=2), encoding="utf-8", newline="\n")


def git(directory, *args):
    return subprocess.check_output(
        ["git", "-c", "user.name=Semctx Comparison", "-c", "user.email=fixture@example.invalid",
         "-c", "core.autocrlf=false", *args], cwd=directory, timeout=30, stdin=subprocess.DEVNULL,
    ).decode().strip()


def fixture(root, version, path, files):
    root.mkdir(parents=True)
    config = json.loads((ROOT / "packages/core/src/config-defaults-v1.json").read_bytes())
    if version == 2:
        config.update(version=2, selectionMode="globs-v1", languages={"typescript": "on", "javascript": "on"},
                      include=["**/*.{ts,js,mjs}"], exclude=[])
    write(root / ".semctx/config.json", config)
    write(root / ".gitignore", ".semctx/\n")
    for name, source in files.items():
        write(root / name, source)
    git(root, "init", "-q")
    git(root, "add", ".")
    git(root, "commit", "-qm", "base")
    base = git(root, "rev-parse", "HEAD")
    source = files[path]
    edit = source.replace("amount: number", "amount: number; tax: number")
    edit = edit.replace("return 1;", "return 2;").replace("return value();", "return value()+1;")
    if path == "src/m040.ts":
        edit = source.replace("value + 40;", "value + 400;")
    write(root / path, edit if source != edit else source + "\n")
    git(root, "add", ".")
    git(root, "commit", "-qm", "one edit")
    return base, git(root, "rev-parse", "HEAD")


def environment(root):
    git_exe = shutil.which("git")
    if git_exe is None:
        raise RuntimeError("git is required")
    if os.name == "nt":
        path = os.pathsep.join([str(Path(git_exe).parent), str(Path(os.environ["SystemRoot"]) / "System32")])
    else:
        directory = root / "path"
        directory.mkdir()
        (directory / "git").symlink_to(git_exe)
        path = str(directory)
    if any(shutil.which(name, path=path) for name in ("npm", "node", "bun")):
        raise RuntimeError("test requires a Git directory without Bun, npm or Node")
    env = {k: v for k, v in os.environ.items()
           if k.upper() != "PATH" and not k.upper().startswith(("GIT_", "SEMCTX_", "NODE_", "BUN_"))}
    return {**env, "PATH": path}


def stage(directory, cli, native_cli=None):
    """Keep the original adapter experiment separate from the integrated private CLI."""
    directory.mkdir()
    assets = ROOT / "tools/rust-ts-r0"
    shutil.copyfile(native_cli or cli, directory / cli.name)
    shutil.copyfile(assets / "target/release" / ("semctx-r0-probe" + SUFFIX),
                    directory / ("semctx-r0-probe" + SUFFIX))
    if native_cli is None:
        shutil.copyfile(ROOT / "rust/typescript-index/target/release/examples" / ("native_companion" + SUFFIX),
                        directory / ("semctx-typescript-indexer" + SUFFIX))
    for file in directory.iterdir():
        file.chmod(0o755)
    sdk = directory / "typescript-sdk"
    sdk.mkdir()
    shutil.copyfile(assets / "sdk/sdk-input.json", sdk / "sdk-input.json")
    mode = "case-insensitive" if (directory / "Typescript-SDK").is_dir() else "case-sensitive"
    write(directory / "case-mode", mode)
    return directory / cli.name


def inspect_analysis(cli, root, env, output, integrated):
    """Keep the original producer identities. Compare data separately from eligibility."""
    config = json.loads((root / ".semctx/config.json").read_bytes())
    config["repositoryRoot"] = str(root)
    request = {"schemaVersion": 1, "operation": "capture", "config": config, "workers": 1}
    command = [cli, "--inspect-native-analysis-request"] if integrated else [
        cli.with_name("semctx-typescript-indexer" + SUFFIX)]
    observed = {}
    for phase in ("capture", "extract"):
        child = subprocess.run(command, cwd=cli.parent, env=env, capture_output=True,
                               input=json.dumps(request).encode(), timeout=300)
        (output / (phase + ".stdout")).write_bytes(child.stdout)
        (output / (phase + ".stderr")).write_bytes(child.stderr)
        if child.returncode != 0:
            return observed
        response = json.loads(child.stdout)
        if phase == "capture":
            request = response["request"]
            observed["discovery"] = request["discovery"]
        else:
            observed["analysis"] = response["analysis"]
            observed["workspace"] = response["workspaceProjection"]
            observed["ledger"] = [{k: entry[k] for k in (
                "candidateIdentity", "selectionDecision", "analysisOutcome", "selectionReasons", "analysisReasons"
            )} for entry in response["discoveryLedger"]]
    return observed


def run(cli, root, env, base, head, output, integrated=False):
    result = {}
    for step, args in [
        ("index", ["index", "--json", "--workers", "1"]),
        ("status", ["status", "--json"]),
        ("verify", ["verify", "diff", "--base", base, "--head", head, "--format", "json"]),
    ]:
        started = time.monotonic()
        child = subprocess.run([cli, *args], cwd=root, env=env, capture_output=True,
                               timeout=300, stdin=subprocess.DEVNULL)
        elapsed = round(time.monotonic() - started, 3)
        (output / (step + ".stdout")).write_bytes(child.stdout)
        (output / (step + ".stderr")).write_bytes(child.stderr)
        result[step] = {"exit": child.returncode, "seconds": elapsed,
                        "report": json.loads(child.stdout) if child.stdout.strip() else None}
        if child.returncode != 0:
            break
    result["observed"] = inspect_analysis(cli, root, env, output, integrated)
    return result


def compare(name, path, base, head, reference, native):
    def summary(arm):
        index = arm["index"]["report"] or {}
        status = arm.get("status", {}).get("report") or {}
        report = arm.get("verify", {}).get("report") or {}
        if report and (report.get("base") != base or report.get("head") != head
                       or report.get("mergeBase") != base or report.get("changedFiles") != [path]):
            raise RuntimeError("unexpected Git range or paths in " + name)
        if name.startswith("volume-") and not any(
                symbol.get("name") == "m040" for symbol in report.get("changedSymbols", [])):
            raise RuntimeError("volume change was not located")
        return {
            "graph": index.get("freshnessSeal", {}).get("repositoryGraphHash"),
            "status": status.get("verdict"), "verdict": report.get("verdict"),
            "exits": [arm.get(s, {}).get("exit") for s in ("index", "status", "verify")],
            "seconds": {k: v["seconds"] for k, v in arm.items() if k != "observed"},
        }
    a, b = summary(reference), summary(native)
    graph = a["graph"] is not None and a["graph"] == b["graph"]
    report = bool(reference.get("verify", {}).get("report")) and (
        reference["verify"]["report"] == native.get("verify", {}).get("report")
    )
    details = {key: key in reference["observed"] and
               reference["observed"][key] == native["observed"].get(key)
               for key in ("discovery", "analysis", "workspace", "ledger")}
    indexes = [arm["index"]["report"] or {} for arm in (reference, native)]
    details["unresolvedReferences"] = ("unresolvedReferences" in indexes[0] and
                                       indexes[0]["unresolvedReferences"] == indexes[1].get("unresolvedReferences"))
    return {"case": name, "reference": a, "candidate": b, "sameGraph": graph,
            "sameReport": report, "equal": details,
            "match": graph and report and all(details.values()) and a["exits"] == b["exits"]
            and a["status"] == b["status"] == "FRESH"}


def measure():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native-cli", type=Path, help="pinned private CLI, without an external indexer")
    parser.add_argument("--volume", action="store_true", help="also measure four alternating 150-file pairs")
    parser.add_argument("reference", type=Path, help="published semctx executable, with its normal assets")
    parser.add_argument("output", type=Path, help="new directory outside the checkout")
    args = parser.parse_args()
    cli = args.reference.resolve(strict=True)
    output = args.output.resolve()
    if output.is_relative_to(ROOT) or cli.name != "semctx" + SUFFIX:
        raise ValueError("use a dedicated external output and the unpacked semctx executable")
    output.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir=output) as temp:
        sandbox = Path(temp)
        integrated = args.native_cli is not None
        candidate = stage(sandbox / "native", cli, args.native_cli)
        baseline = cli.with_name("semctx-typescript-indexer" + SUFFIX)
        if integrated:
            if candidate.with_name(baseline.name).exists() or digest(candidate) == digest(cli):
                raise RuntimeError("expected an independent Rust CLI without the analysis companion")
        elif digest(candidate) != digest(cli) or digest(baseline) == digest(candidate.with_name(baseline.name)):
            raise RuntimeError("the arms must share only the CLI")
        env = environment(sandbox)
        report = {"source": git(ROOT, "rev-parse", "HEAD"), "dirty": bool(git(ROOT, "status", "--porcelain")),
                  "referenceCli": digest(cli), "integrated": integrated,
                  "referenceIndexer": digest(baseline),
                  "candidateArtifacts": {p.relative_to(candidate.parent).as_posix(): digest(p)
                                         for p in candidate.parent.rglob("*") if p.is_file()},
                  "cases": []}
        experiments = list(CASES.items())
        if args.volume:
            experiments.extend((f"volume-{index}", volume_case()) for index in range(1, 5))
        for name, inputs in experiments:
            root = sandbox / ("library" if name.startswith("volume-") else name)
            if not root.exists():
                base, head = fixture(root, *inputs)
            else:
                base, head = git(root, "rev-parse", "HEAD^"), git(root, "rev-parse", "HEAD")
            responses = {}
            arms = [("reference", cli), ("native", candidate)]
            if name in ("volume-2", "volume-4"):
                arms.reverse()
            for label, executable in arms:
                destination = output / name / label
                destination.mkdir(parents=True)
                responses[label] = run(executable, root, env, base, head, destination, integrated and label == "native")
                if git(root, "diff", "--stat", "HEAD"):
                    raise RuntimeError("tracked fixture changed during analysis")
                # Each run gets an empty index at the same absolute path.
                (root / ".semctx").rename(destination / "state")
                write(root / ".semctx/config.json", (destination / "state/config.json").read_text(encoding="utf-8"))
            row = compare(name, inputs[1], base, head, **responses)
            report["cases"].append(row)
            write(output / "comparison.json", report)
            print(name, row["match"], row["reference"]["verdict"], row["candidate"]["verdict"], flush=True)
    return report, output, args.native_cli, cli


if __name__ == "__main__":
    report, _, _, _ = measure()
    raise SystemExit(0 if all(case["match"] for case in report["cases"]) else 1)
