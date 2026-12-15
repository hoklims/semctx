"""Rehearse the private Rust distribution with the product's CLI and MCP journeys."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess

from compare_native import ROOT, SUFFIX, digest, environment, stage

TARGETS = {
    "linux-x64": ("linux", "x86_64"),
    "linux-arm64": ("linux", "aarch64"),
    "win32-x64": ("windows", "x86_64"),
}
FILES = {"semctx" + SUFFIX, "semctx-mcp" + SUFFIX, "semctx-r0-probe" + SUFFIX,
         "case-mode", "typescript-sdk/sdk-input.json"}


def inventory(directory):
    entries = {p.relative_to(directory).as_posix(): p for p in directory.rglob("*")}
    if set(entries) != FILES | {"typescript-sdk"} or any(p.is_symlink() for p in entries.values()):
        raise ValueError("unexpected private runtime inventory")
    return {key: digest(entries[key]) for key in sorted(FILES)}


def check_report(target, directory, expected, report):
    if (report["status"] != "qualified" or report["runtime"]["kind"] != "native"
            or report["host_activation"] != "not_observed" or len(report["cases"]) != 13
            or (report["host_os"], report["host_arch"]) != TARGETS[target]):
        raise ValueError("unexpected private runtime result or platform")
    if inventory(directory) != expected or len(report["artifacts"]) != len(expected):
        raise ValueError("private runtime inventory changed during rehearsal")
    for role, name in (("cli", "semctx" + SUFFIX), ("mcp", "semctx-mcp" + SUFFIX)):
        program = report["runtime"][role]
        if not (directory / name).samefile(program["path"]) or program["sha256"] != expected[name]:
            raise ValueError(f"unexpected {role} executable")
    for name, sha in expected.items():
        path = directory / name
        if not any(path.samefile(entry["path"]) and entry["sha256"] == sha for entry in report["artifacts"]):
            raise ValueError(f"unbound private runtime artifact: {name}")


def rehearse(target, output):
    output = output.resolve()
    if output.is_relative_to(ROOT):
        raise ValueError("use a new rehearsal directory outside the checkout")
    output.mkdir(parents=True)
    release = ROOT / "rust/app/target/release"
    directory = output / "bin"
    source = release / ("semctx" + SUFFIX)
    cli = stage(directory, source, source)
    mcp = directory / ("semctx-mcp" + SUFFIX)
    shutil.copy2(cli, mcp)
    expected = inventory(directory)
    if expected[cli.name] != digest(source) or expected[mcp.name] != expected[cli.name]:
        raise ValueError("CLI and MCP must use the same compiled executable")
    env = environment(output)
    if any(shutil.which(name, path=env["PATH"]) for name in ("python", "python3")):
        raise ValueError("Python may run the experiment but must be absent from the product path")
    reports = output / "observations"
    subprocess.run([release / ("semctx-qualification" + SUFFIX), "--cli", cli, "--mcp", mcp,
                    "--runtime", "native", "--out", reports],
                   env=env, cwd=output, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                   check=True, timeout=2700)
    report = json.loads((reports / "report.json").read_bytes())
    check_report(target, directory, expected, report)
    print(target, "passed all 13 native CLI and MCP cases. Host activation remains untested.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    rehearse(args.target, args.output)
