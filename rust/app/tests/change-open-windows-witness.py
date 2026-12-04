import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

POLICY = b".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n"
CONTRACT = ".semctx/semantic/changes/change.account.sem"
ACTIVE = ".semctx/working/active-change.sem"
CONFIG = ".semctx/config.json"
V3 = ".semctx/verification-state.json"
DATABASE = ".semctx/semctx.db"
DURABLE = [".git/index", ".gitignore", CONFIG, V3, DATABASE]
MARKER = "Account identity: café"
TIMEOUT = 25

parser = argparse.ArgumentParser()
parser.add_argument("--bun", type=Path, required=True)
parser.add_argument("--repository", type=Path, required=True)
parser.add_argument("--out", type=Path, required=True)
parser.add_argument("--native", type=Path)
parser.add_argument("--diagnose-admission", action="store_true")
options = parser.parse_args()
bun = str(options.bun.resolve(strict=True))
cli = str((options.repository / "apps/cli/src/index.ts").resolve(strict=True))
assert not options.out.exists(), options.out
git = shutil.which("git")
assert git is not None
environment = {k: v for k, v in os.environ.items() if not k.upper().startswith(("GIT_", "SEMCTX_", "GCM_"))}
environment.update(NO_COLOR="1")
windows = os.name == "nt"

native_environment = {k: v for k, v in environment.items() if k.upper() != "PATH"}
native_environment["PATH"] = str(Path(git).parent)
assert shutil.which("bun", path=native_environment["PATH"]) is None

def run(args, cwd, ok=True, env=environment, restricted=False):
    if restricted:
        from change_open_windows_token import run_restricted

        allowed = {"SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "TEMP", "TMP", "USERPROFILE",
                   "LOCALAPPDATA", "APPDATA", "PATH", "PATHEXT", "HOME", "HOMEDRIVE", "HOMEPATH", "NO_COLOR"}
        allowed.add("SEMCTX_CHANGE_OPEN_PROOF_TRACE")
        native_env = {key: value for key, value in env.items() if key.upper() in allowed}
        output = run_restricted(args, cwd, native_env, TIMEOUT)
    else:
        output = subprocess.run(args, cwd=cwd, env=env, capture_output=True, timeout=TIMEOUT)
    if ok:
        assert output.returncode == 0, (args, output.stdout, output.stderr)
    return output

def snap(root):
    return {
        leaf.relative_to(root).as_posix(): hashlib.sha256(leaf.read_bytes()).hexdigest()
        for leaf in sorted(root.rglob("*"))
        if leaf.is_file()
    }

def contract_bytes(statement=MARKER, lifecycle="active"):
    return f"change change.account\n  statement: {statement}\n  status: {lifecycle}\n  provenance: author\n".encode()

def fixture(root, work):
    root.mkdir()
    def g(*args):
        return run([git, *args], root).stdout
    empty = work / "empty-git-config"
    empty.touch()
    g("init", "-qb", "main")
    for key, value in {
        "core.autocrlf": "false", "core.excludesFile": str(empty), "core.hooksPath": str(work),
        "user.name": "Fixture", "user.email": "fixture@example.test", "commit.gpgsign": "false",
        "gc.auto": "0", "maintenance.auto": "false",
    }.items():
        g("config", "--local", key, value)
    (root / ".gitignore").write_bytes(POLICY)
    (root / "schema.sql").write_bytes(b"CREATE TABLE account (id integer primary key);\n")
    g("add", "-f", ".gitignore", "schema.sql")
    g("commit", "-qm", "seed")
    run([bun, cli, "setup", "--json"], root)
    (root / ".gitignore").write_bytes(POLICY)
    g("add", "-f", ".gitignore", CONFIG, ".semctx/semantic")
    g("commit", "-qm", "scaffold")
    run([bun, cli, "index", "--record", "--json"], root)
    assert not g("status", "--porcelain", "--untracked-files=all")
    assert all((root / p).is_file() for p in DURABLE)
    assert json.loads((root / V3).read_bytes())["version"] == 3
    assert (root / ACTIVE).parent.is_dir()
    assert not (root / CONTRACT).exists() and not (root / ACTIVE).exists()

def probe_windows_directory(directory, python=False):
    sibling = directory / "acl-create-probe.tmp"
    rename_source = directory.parent / "acl-rename-probe.tmp"
    rename_destination = directory / "acl-rename-probe.tmp"
    rename_source.write_bytes(b"fixture")
    script = """import { closeSync, openSync, renameSync, writeFileSync } from "node:fs";
const [sibling, source, destination] = process.argv.slice(1);
const result = {};
try {
  const descriptor = openSync(sibling, "wx", 0o644);
  try { writeFileSync(descriptor, "fixture", "utf8"); } finally { closeSync(descriptor); }
  result.stage = "succeeded";
} catch (error) { result.stage = error.code; }
try { renameSync(source, destination); result.rename = "succeeded"; }
catch (error) { result.rename = error.code; }
console.log(JSON.stringify(result));
"""
    paths = [str(sibling), str(rename_source), str(rename_destination)]
    if python:
        script = """import errno, json, os, sys
sibling, source, destination = sys.argv[1:]
result = {}
try:
    with open(sibling, "xb") as file:
        file.write(b"fixture")
    result["stage"] = "succeeded"
except OSError as error:
    result["stage"] = errno.errorcode[error.errno]
try:
    os.rename(source, destination)
    result["rename"] = "succeeded"
except OSError as error:
    result["rename"] = errno.errorcode[error.errno]
print(json.dumps(result))
"""
        command = [sys.executable, "-c", script, *paths]
    else:
        command = [bun, "-e", script, "--", *paths]
    result = run(command, directory.parent, restricted=True)
    return json.loads(result.stdout)

@contextmanager
def protected_working(directory):
    if not windows:
        previous_mode = directory.stat().st_mode & 0o777
        directory.chmod(0o555)
        try:
            yield None
        finally:
            directory.chmod(previous_mode)
        return

    system = Path(os.environ["SystemRoot"]) / "System32"
    powershell = system / "WindowsPowerShell/v1.0/powershell.exe"
    acl_env = {**environment, "SEMCTX_ACL_WORKING": str(directory)}
    read_acl = "(Get-Acl -LiteralPath $env:SEMCTX_ACL_WORKING).Sddl"
    set_read_only = """
      $path = $env:SEMCTX_ACL_WORKING
      $security = Get-Acl -LiteralPath $path
      $security.SetAccessRuleProtection($true, $false)
      $sidType = [System.Security.Principal.SecurityIdentifier]
      foreach ($ace in $security.GetAccessRules($true, $true, $sidType)) {
        $security.RemoveAccessRuleSpecific($ace)
      }
      $everyone = $sidType::new('S-1-1-0')
      $rule = [System.Security.AccessControl.FileSystemAccessRule]::new(
        $everyone, 'ReadAndExecute', 'ContainerInherit, ObjectInherit', 'None', 'Allow')
      $security.AddAccessRule($rule)
      Set-Acl -LiteralPath $path -AclObject $security
    """
    restore_acl = """
      $path = $env:SEMCTX_ACL_WORKING
      $security = Get-Acl -LiteralPath $path
      $security.SetSecurityDescriptorSddlForm($env:SEMCTX_ACL_SDDL,
        [System.Security.AccessControl.AccessControlSections]::Access)
      Set-Acl -LiteralPath $path -AclObject $security
    """

    def change(script):
        command = [str(powershell), "-NoProfile", "-NonInteractive", "-Command",
                   "$ErrorActionPreference = 'Stop'; " + script]
        return run(command, directory.parent, env=acl_env).stdout.decode(errors="replace").strip()

    before = change(read_acl)
    acl_env["SEMCTX_ACL_SDDL"] = before
    probes = [
        directory / "acl-create-probe.tmp",
        directory.parent / "acl-rename-probe.tmp",
        directory / "acl-rename-probe.tmp",
    ]

    def clean_probes():
        for path in probes:
            path.unlink(missing_ok=True)

    for python in (False, True):
        try:
            allowed = probe_windows_directory(directory, python)
            assert allowed == {"stage": "succeeded", "rename": "succeeded"}, (before, python, allowed)
            assert probes[0].read_bytes() == probes[2].read_bytes() == b"fixture"
        finally:
            clean_probes()

    try:
        change(set_read_only)
        shown = change(read_acl)
        acl = {"before": before, "restricted": shown}
        assert shown != before, acl
        observed = {}
        for runtime in ("python", "bun"):
            observation = probe_windows_directory(directory, python=runtime == "python")
            observed[runtime] = observation
            denial = {"EACCES", "EPERM"}
            assert observation["stage"] in denial and observation["rename"] in denial, (acl, observed)
            assert not probes[0].exists() and not probes[2].exists()
            assert probes[1].read_bytes() == b"fixture"
            probes[1].unlink()
        yield observed
    finally:
        change(restore_acl)
        clean_probes()


cases = ["active", "draft", "incumbent", "config-drift", "second-file-denied"]
if windows:
    cases += ["text", "text-draft", "default-text", "default-text-draft", "default-json", "default-json-draft", "explicit-root-json"]
report = {}
with tempfile.TemporaryDirectory(prefix="semctx-change-open-oracle-") as directory:
    work = Path(directory).resolve()
    assert run([bun, "--version"], work).stdout.strip() == b"1.4.3"
    for case in cases:
        root = work / case
        fixture(root, work)
        if case == "incumbent":
            run([bun, cli, "change", "open", "account", "--statement", "Prior statement", "--json"], root)
            assert (root / CONTRACT).read_bytes() == contract_bytes("Prior statement")
            assert (root / ACTIVE).read_bytes() == contract_bytes("Prior statement")
        before = snap(root)
        old_config = (root / CONFIG).read_bytes()
        args = [bun]
        if case == "config-drift":
            args += ["--preload", str(Path(__file__).with_name("config-drift.ts").resolve(strict=True))]
        draft = case == "draft" or case.endswith("-draft")
        explicit_statement = not case.startswith("default-")
        as_json = "text" not in case
        statement = MARKER if explicit_statement else "TODO: describe the change"
        arguments = ["change", "open", "account"]
        if explicit_statement:
            arguments += ["--statement", statement]
        if draft:
            arguments.append("--draft")
        if as_json:
            arguments.append("--json")
        explicit_root = case == "explicit-root-json"
        caller = work / "separate-caller" if explicit_root else root
        if explicit_root:
            fixture(caller, work)
            caller_before = snap(caller)
        args += [cli, *arguments]
        if explicit_root:
            args += ["--root", str(root)]
        permission_probe = None
        if case == "second-file-denied":
            if not windows:
                assert os.geteuid() != 0, "POSIX read-only-directory control needs an ordinary account"
            with protected_working((root / ACTIVE).parent) as permission_probe:
                output = run(args, root, ok=False, restricted=windows)
        else:
            output = run(args, caller, ok=False)
        if explicit_root:
            assert snap(caller) == caller_before, "Bun wrote to the caller"
        after = snap(root)
        changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
        expected = [CONTRACT] if case == "second-file-denied" else [CONTRACT, ACTIVE]
        if case == "config-drift":
            expected.append(CONFIG)
            assert (root / CONFIG).read_bytes() == old_config + b"\n"
        assert changed == sorted(expected), (case, changed)
        lifecycle = "draft" if draft else "active"
        assert (root / CONTRACT).read_bytes() == contract_bytes(statement, lifecycle)
        if case == "second-file-denied":
            assert output.returncode == 1 and not output.stdout and not (root / ACTIVE).exists()
            assert b"active-change.sem" in output.stderr, output.stderr
        else:
            assert output.returncode == 0 and not output.stderr, (output.returncode, output.stdout, output.stderr)
            assert (root / ACTIVE).read_bytes() == (root / CONTRACT).read_bytes()
            if as_json:
                response = json.loads(output.stdout)
                assert response["opened"] == "change.account" and response["lifecycle"] == lifecycle
                assert Path(response["file"]).samefile(root / CONTRACT)
                assert response["contract"]["provenance"] == "author"
        report[case] = {"exitCode": output.returncode, "stdout": output.stdout.decode(),
                        "stderr": output.stderr.decode(), "changed": changed,
                        "before": before, "after": after}
        if permission_probe is not None:
            report[case]["permissionProbe"] = permission_probe
        if options.native is None or case == "config-drift":
            continue
        native_root = work / f"{case}-native"
        fixture(native_root, work)
        if case == "incumbent":
            run([bun, cli, "change", "open", "account", "--statement", "Prior statement", "--json"], native_root)
        native_before = snap(native_root)
        native = str(options.native.resolve(strict=True))
        command = [native, *arguments]
        if explicit_root:
            command = [native, *arguments[:3], "--root", str(native_root), *arguments[3:]]
        if case == "second-file-denied":
            traced_native_env = native_environment
            if options.diagnose_admission:
                assert windows, "Admission diagnostics require a Windows runner"
                traced_native_env = {**native_environment, "SEMCTX_CHANGE_OPEN_PROOF_TRACE": "1"}
                ordinary = work / "restricted-native-unprotected"
                fixture(ordinary, work)
                ordinary_before = snap(ordinary)
                config_probe_script = """import hashlib, json, os, sys
from pathlib import Path
config = Path(sys.argv[1])
result = {}
for key, action in (
    ("stat", lambda: config.stat().st_size),
    ("workspaceList", lambda: config.name in os.listdir(config.parent)),
    ("bytesMatch", lambda: hashlib.sha256(config.read_bytes()).hexdigest() == sys.argv[2]),
):
    try:
        result[key] = action()
    except OSError as error:
        result[key] = {"winerror": error.winerror, "errno": error.errno}
print(json.dumps(result))
"""
                config_file = ordinary / CONFIG
                expected_config = hashlib.sha256(config_file.read_bytes()).hexdigest()
                config_probe = run([sys.executable, "-c", config_probe_script, str(config_file), expected_config],
                                   ordinary, env=traced_native_env, restricted=True)
                observed_config = json.loads(config_probe.stdout)
                baseline = run(command, ordinary, ok=False, env=traced_native_env, restricted=True)
                assert baseline.returncode == 0 and not baseline.stderr, ("restricted native before denial", observed_config, baseline)
                assert (ordinary / CONTRACT).read_bytes() == (ordinary / ACTIVE).read_bytes() == contract_bytes()
                ordinary_after = snap(ordinary)
                ordinary_changed = sorted(name for name in ordinary_before.keys() | ordinary_after.keys()
                                          if ordinary_before.get(name) != ordinary_after.get(name))
                assert ordinary_changed == sorted([ACTIVE, CONTRACT]), ordinary_changed
            with protected_working((native_root / ACTIVE).parent) as native_permission_probe:
                candidate = run(command, native_root, ok=False, env=traced_native_env, restricted=windows)
            if native_permission_probe is not None:
                report[case]["nativePermissionProbe"] = native_permission_probe
        else:
            candidate = run(command, caller if explicit_root else native_root, ok=False, env=native_environment)
        if explicit_root:
            assert snap(caller) == caller_before, "Rust wrote to the caller"
        native_after = snap(native_root)
        native_changed = sorted(name for name in native_before.keys() | native_after.keys()
                                if native_before.get(name) != native_after.get(name))
        if case == "incumbent":
            assert candidate.returncode == 2 and not candidate.stdout and not native_changed, (candidate, native_changed)
        elif case == "second-file-denied":
            assert candidate.returncode == 1 and not candidate.stdout and candidate.stderr, candidate
            assert native_changed == [CONTRACT] and not (native_root / ACTIVE).exists(), native_changed
            assert (native_root / CONTRACT).read_bytes() == (root / CONTRACT).read_bytes()
        else:
            assert candidate.returncode == 0 and not candidate.stderr, candidate
            assert native_changed == changed and all(native_after[name] == after[name] for name in changed), native_changed
            if as_json:
                actual = json.loads(candidate.stdout)
                assert Path(actual.pop("file")).samefile(native_root / CONTRACT)
                del response["file"]
                assert actual == response, (actual, response)
            else:
                assert candidate.stdout == output.stdout and candidate.stderr == output.stderr, (output, candidate)
        report[case]["native"] = {"exitCode": candidate.returncode, "stdout": candidate.stdout.decode(),
                                  "stderr": candidate.stderr.decode(), "changed": native_changed,
                                  "before": native_before, "after": native_after}
options.out.write_text(json.dumps({"platform": os.name, "cases": report}, indent=2, ensure_ascii=False) + "\n", encoding="utf8")
