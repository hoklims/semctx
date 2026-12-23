"""Rehearse the private Rust distribution with the product's CLI and MCP journeys."""

import argparse
import json
import os
import re
from pathlib import Path
import shutil
import subprocess

from compare_native import ROOT, SUFFIX, digest, environment, stage

TARGETS = {
    "linux-x64": ("linux", "x86_64", "ubuntu-latest"),
    "linux-arm64": ("linux", "aarch64", "ubuntu-24.04-arm"),
    "win32-x64": ("windows", "x86_64", "windows-latest"),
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
            or (report["host_os"], report["host_arch"], report["os"]) != TARGETS[target]):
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


def check_index_tests(target, listing, output):
    """Count only named private cases. The shipping profile runs separately."""
    expected = sorted([
        "an_exclusion_cannot_hide_active_typescript_from_the_compiler",
        "cli_and_mcp_observe_source_drift_without_rewriting_the_index",
        "excluded_python_requires_a_fresh_discovery_before_verification",
        "rust_risk_marker_keeps_partial_analysis_usable",
    ])
    roster = [line for line in listing.splitlines() if line.strip()]
    if not roster or roster[-1] != f"{len(roster) - 1} tests, 0 benchmarks":
        raise ValueError("invalid index_repository inventory")
    names = [line.removesuffix(": test") for line in roster[:-1]]
    if (len(names) != len(set(names))
            or not all(re.fullmatch(r"[a-zA-Z0-9_:]+: test", line) for line in roster[:-1])
            or sorted(n for n in names if "verify::native_preview::" in n)
            != ["verify::native_preview::" + n for n in expected]):
        raise ValueError("unexpected index_repository selection")
    lines = [line for line in output.splitlines() if line.strip()]
    if target not in TARGETS or len(lines) != len(expected) + 2 or lines[0] != f"running {len(expected)} tests":
        raise ValueError("unexpected index_repository execution")
    if sorted(lines[1:-1]) != [f"test verify::native_preview::{name} ... ok" for name in expected]:
        raise ValueError("missing, duplicate or unsuccessful preview test")
    summary = re.fullmatch(
        rf"test result: ok\. {len(expected)} passed; 0 failed; 0 ignored; 0 measured; "
        r"(\d+) filtered out; finished in \d+(?:\.\d+)?s", lines[-1])
    # Other repository tests exercise the published analyzer. Do not count
    # these as executed by this command or assume a fixed platform count.
    if not summary or len(names) <= len(expected) or int(summary[1]) != len(names) - len(expected):
        raise ValueError("incomplete index_repository test result")
    return expected


def check_rehearsed_index(target, folder):
    directory = folder / "bin"
    report = json.loads((folder / "observations/report.json").read_bytes())
    check_report(target, directory, inventory(directory), report)
    tests = check_index_tests(target, (folder / "index-repository.list").read_text(encoding="utf-8"),
                             (folder / "index-repository.log").read_text(encoding="utf-8"))
    print(target, "passed", len(tests), "private index_repository integration tests")


def rehearse(target, output):
    output = output.resolve()
    if output.is_relative_to(ROOT):
        raise ValueError("use a new rehearsal directory outside the checkout")
    output.mkdir(parents=True)
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    if target_dir:
        release = (ROOT / target_dir) / "release"
    elif (ROOT / "target.noindex/release").exists():
        release = ROOT / "target.noindex/release"
    else:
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
                    "--runtime", "native", "--os", TARGETS[target][2], "--out", reports],
                   env=env, cwd=output, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                   check=True, timeout=2700)
    report = json.loads((reports / "report.json").read_bytes())
    check_report(target, directory, expected, report)
    print(target, "passed all 13 native CLI and MCP cases. Host activation remains untested.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("output", type=Path)
    parser.add_argument("--check-index-tests", action="store_true",
                        help="check the repository test log and recheck the rehearsed files")
    args = parser.parse_args()
    if args.check_index_tests:
        check_rehearsed_index(args.target, args.output.resolve(strict=True))
    else:
        rehearse(args.target, args.output)
