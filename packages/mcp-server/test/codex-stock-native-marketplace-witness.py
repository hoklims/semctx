import argparse
from importlib import import_module
import hashlib
import json
import re
from pathlib import Path
import shutil
import subprocess

parser = argparse.ArgumentParser()
for name in ("marketplace", "codex", "node", "archive-receipt", "out"):
    parser.add_argument("--" + name, type=Path, required=True)
parser.add_argument("--product-archive-sha256")
parser.add_argument("--product-receipt-sha256")
parser.add_argument("--installed-cli", type=Path)
args = parser.parse_args()
product = args.product_archive_sha256 is not None
if product and not re.fullmatch(r"[a-f0-9]{64}", args.product_archive_sha256):
    parser.error("invalid private product archive SHA-256")
monotar = args.product_receipt_sha256 is not None
if monotar and (not product or not re.fullmatch(r"[a-f0-9]{64}", args.product_receipt_sha256)):
    parser.error("invalid private product mono-tar input")
if args.installed_cli is not None and not monotar:
    parser.error("--installed-cli requires a private product mono-tar input")
assert __debug__
market = args.marketplace.resolve(strict=True)
plugin = market / "plugins/semctx-control"
host = args.codex.resolve(strict=True)
node = args.node.resolve(strict=True)
if monotar:
    assert args.archive_receipt.is_file() and not args.archive_receipt.is_symlink()
    with args.archive_receipt.open("rb") as stream:
        raw = stream.read(64 * 1024 + 1)
    assert len(raw) <= 64 * 1024 and hashlib.sha256(raw).hexdigest() == args.product_receipt_sha256
    archive_receipt = json.loads(raw)
    assert archive_receipt["archiveSha256"] == args.product_archive_sha256
else:
    archive_receipt = json.loads(args.archive_receipt.read_text(encoding="utf-8"))
witness = import_module("codex-installed-native-witness")
assert witness.digest(host) == "19c4f144c5226a9f17c58e6f0fa854843b0f77a6eb420f40e2745a12f10f5d37"
work = args.out.resolve()
temporary_root = Path("/private/tmp").resolve(strict=True)
assert all(path.is_relative_to(temporary_root) for path in (market, plugin.resolve(strict=True), host, node, work)), (
    market, plugin, host, node, work,
)
assert node.name == "node"
work.mkdir()
home=work/"home"
home.mkdir()
tmp=work/"tmp"
tmp.mkdir()
project=work/"project with spaces"
(project/".semctx").mkdir(parents=True)
(project/".semctx/config.json").write_bytes((market/"packages/core/src/config-defaults-v1.json").read_bytes())
environment={"PATH":f"{node.parent}:/usr/bin:/bin","HOME":str(home),"CODEX_HOME":str(home),"TMPDIR":str(tmp),
             "GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":"/dev/null","GIT_ALLOW_PROTOCOL":"","NO_COLOR":"1"}
assert shutil.which("bun",path=environment["PATH"]) is None
base_policy=work/"offline.sb"
base_policy.write_text('(version 1)\n(allow default)\n(deny network*)\n(deny file-read* (subpath "/Users"))\n'
                       f'(deny file-write*)\n(allow file-write* (subpath {json.dumps(str(work))}))\n'
                       '(allow file-write-data (literal "/dev/null"))\n')
def sandbox(policy):
    return ["/usr/bin/sandbox-exec","-f",str(policy)]
def run(program,*argv):
    result=subprocess.run([*sandbox(base_policy),str(program),*argv],env=environment,cwd=project,
                          capture_output=True,text=True,timeout=30)
    assert result.returncode==0,(argv,result.stdout,result.stderr)
    return result.stdout.strip()
assert run(host,"--version")=="codex-cli 0.147.0"
assert run(node,"--version")=="v22.12.0"
run("/usr/bin/git","init","-q")
added=json.loads(run(host,"plugin","marketplace","add",str(market),"--json"))
assert added=={"installedRoot":str(market),"marketplaceName":"semctx-stable","alreadyAdded":False}, added
installed=json.loads(run(host,"plugin","add","semctx-control@semctx-stable","--json"))
cache=Path(installed["installedPath"]).resolve(strict=True)
assert cache.is_relative_to(home/"plugins/cache") and cache.name=="0.4.5"
inventory=json.loads(run(host,"plugin","list","--json"))
item,=inventory["installed"]
assert item["installed"] and item["enabled"] and Path(item["source"]["path"]).samefile(plugin)
assert Path(item["marketplaceSource"]["source"]).samefile(market)
members = {path.relative_to(plugin).as_posix(): witness.digest(path) for path in (plugin/"dist/native").glob("*/*")}
notices = {}
if monotar:
    targets = {entry["path"]: entry["sha256"] for entry in archive_receipt["payloads"]}
    assert len(targets) == 5
    notices = {entry["noticePath"]: entry["noticeSha256"] for entry in archive_receipt["productInputs"]}
    assert len(notices) == 5
    notices.update({str(Path(path).with_name("LICENSE")): archive_receipt["licenseSha256"] for path in targets})
elif product:
    assert archive_receipt["target"] == "aarch64-apple-darwin"
    targets = {"dist/native/darwin-arm64/semctx": archive_receipt["artifactSha256"]}
else:
    targets = {entry["path"]: entry["sha256"] for entry in archive_receipt["payloads"]}
    assert len(targets) == 5
assert members == targets | notices
for name, hash_value in members.items():
    assert not (plugin/name).samefile(cache/name) and witness.digest(cache/name) == hash_value
for name in (".mcp.json","dist/semctx-native-mcp.mjs","dist/launch.mjs","dist/native-payloads.json","hooks/hooks.json"):
    assert not (plugin/name).samefile(cache/name) and witness.digest(cache/name)==witness.digest(plugin/name)
server,=json.loads(run(host,"mcp","list","--json"))
transport=server["transport"]
assert server["name"]=="semctx" and server["enabled"] and Path(transport["cwd"]).samefile(cache),server
assert transport["command"]=="node" and transport["args"]==["./dist/semctx-native-mcp.mjs"],server
assert not (project/".mcp.json").exists()

skill_identity = None
if args.installed_cli is not None:
    alias = args.installed_cli
    modules = alias.parent.parent
    npm_package = modules / "semctx"
    assert alias.is_absolute() and alias.is_relative_to(temporary_root) and alias.is_symlink()
    assert alias == modules / ".bin/semctx" and alias.resolve(strict=True) == npm_package / "dist/index.js"
    installed_manifest = json.loads((npm_package / "package.json").read_text())
    lock = json.loads((modules.parent / "package-lock.json").read_text())
    assert installed_manifest["name"] == "semctx" and installed_manifest["private"] is True
    assert installed_manifest["gitHead"] == archive_receipt["payloadHead"] and installed_manifest["version"] == cache.name
    assert installed_manifest["bin"]["semctx"] == "./dist/index.js"
    assert lock["packages"]["node_modules/semctx"]["integrity"] == archive_receipt["integrity"]
    native = "dist/native/darwin-arm64/semctx"
    assert witness.digest(npm_package / native) == targets[native]
    assert witness.digest(npm_package / "dist/launch.mjs") == archive_receipt["launcherSha256"]
    assert shutil.which("semctx", path=environment["PATH"]) is None
    consumer_path = {**environment, "PATH": f"{alias.parent}:{environment['PATH']}"}
    assert Path(shutil.which("semctx", path=consumer_path["PATH"])) == alias
    result = subprocess.run([*sandbox(base_policy), "semctx", "--version"], env=consumer_path, cwd=project,
                            capture_output=True, timeout=30)
    assert (result.returncode, result.stdout, result.stderr) == (0, f"{cache.name}\n".encode(), b""), result
    skill = Path("skills/semctx-control/SKILL.md")
    assert not (plugin / skill).samefile(cache / skill)
    assert witness.digest(cache / skill) == witness.digest(plugin / skill)
    assert not re.search(r"\bbun(?:x)?\b|dist/semctx\.js", (cache / skill).read_text(), re.IGNORECASE)
    skill_identity = {"cachedSkillSha256": witness.digest(cache / skill), "globalCliVersion": installed_manifest["version"],
                      "globalCliPayloadSha256": targets[native]}


cache_only=work/"cache-only.sb"
cache_only.write_text(base_policy.read_text()+f'(deny file-read* (subpath {json.dumps(str(plugin/"dist"))}))\n')
client={"name":"semctx-stock-catalogue","version":"1"}
start=[
    {"id":1,"method":"initialize","params":{"clientInfo":client}},
    {"method":"initialized"},
]
def snapshot():
    return {
        path.relative_to(project).as_posix(): (
            ("symlink", str(path.readlink())) if path.is_symlink() else
            ("file", witness.digest(path)) if path.is_file() else ("directory", None)
        )
        for path in project.rglob("*")
    }

before = snapshot()

def rpc(messages):
    return witness.rpc([*sandbox(cache_only),str(host),"app-server","--stdio"],project,environment,messages)
status=rpc([
    *start,
    {"id":2,"method":"mcpServerStatus/list","params":{}},
    {"id":3,"method":"thread/start","params":{"cwd":str(project),"ephemeral":True}},
    lambda results: {"id":4,"method":"mcpServer/tool/call","params":{
        "threadId":results[3]["thread"]["id"],"server":"semctx","tool":"semctx_control_status",
        "arguments":{"repositoryRoot":str(project)}}},
    *([lambda results: {"id":5,"method":"mcpServer/tool/call","params":{
        "threadId":results[3]["thread"]["id"],"server":"semctx","tool":"semctx_change_update",
        "arguments":{"repositoryRoot":str(project),"id":"","statement":"Qualification fixture"}}}] if product else []),
    *([{"id":6,"method":"skills/list","params":{"cwds":[str(project)],"forceReload":True}}]
      if skill_identity is not None else []),
])
server,=status[2]["data"]
tool_count = 39 if product else 26
assert server["name"]=="semctx" and len(server["tools"])==tool_count
if product:
    assert set(server["tools"]) >= {"semctx_handoff", "semctx_change_update", "semctx_change_close", "semctx_control_handoff"}
    assert status[5]["isError"] and "INVALID_ARGUMENTS" in json.dumps(status[5]), status[5]
if skill_identity is not None:
    listed, = status[6]["data"]
    assert Path(listed["cwd"]).samefile(project)
    advertised, = [skill for skill in listed["skills"] if skill["name"] == "semctx-control:semctx-control"]
    assert advertised["enabled"] and Path(advertised["path"]).samefile(cache / "skills/semctx-control/SKILL.md")
    skill_identity["stockSkillName"] = advertised["name"]
assert not status[4].get("isError") and status[4]["structuredContent"]["verdict"]=="UNSEALED",status[4]
selected=cache/"dist/native/darwin-arm64/semctx"
backup=selected.with_suffix(".backup")
selected.rename(backup)
try:
    missing=rpc([*start,{"id":2,"method":"mcpServerStatus/list","params":{}}])
    assert not any(entry.get("tools") for entry in missing[2]["data"]), missing
finally:
    backup.rename(selected)
assert snapshot() == before
assert sorted(path.name for path in (project / ".semctx").iterdir()) == ["config.json"]
if monotar:
    identity = {"sourceHead": archive_receipt["payloadHead"], "productReceiptSha256": args.product_receipt_sha256}
else:
    identity = {"sourceHead": archive_receipt["head" if product else "payloadHead"],
                "lockSha256": archive_receipt["npmLockSha256" if product else "selectorLockSha256"]}
report={"host":"codex-cli 0.147.0","hostSha256":witness.digest(host),"platform":"darwin-arm64","node":"22.12.0",
        **identity,
        "archiveSha256":args.product_archive_sha256 if product else archive_receipt["archiveSha256"],
        "source":str(plugin),"cache":str(cache),"manifestSha256":witness.digest(cache/".mcp.json"),
        "launcherSha256":witness.digest(cache/"dist/semctx-native-mcp.mjs"),"targets":targets,
        "installedOutOfSource":True,"networkDenied":True,"sourceDistReadDeniedDuringRpc":True,
        "bunOnPath":False,"tools":tool_count,"status":"UNSEALED","missingCacheTools":0,"fixtureUnchanged":True,"qualification":"private-stock-mcp-manifest-only"}
if monotar:
    report.update(qualification="private-stock-product-monotar-mcp-manifest-only", productInputs=archive_receipt["productInputs"],
                  updateRefusal="INVALID_ARGUMENTS")
elif product:
    report.update(qualification="private-stock-product-mcp-manifest-only", productFeatures=archive_receipt["features"],
                  productNpmIntegrity=archive_receipt["npmIntegrity"], updateRefusal="INVALID_ARGUMENTS")
if skill_identity is not None:
    report.update(qualification="private-stock-product-monotar-mcp-skill-global-cli-version", **skill_identity)
(work/"receipt.json").write_text(json.dumps(report,indent=2)+"\n")
assert cache.is_relative_to(home/"plugins/cache") and witness.digest(selected)==targets["dist/native/darwin-arm64/semctx"]
shutil.rmtree(cache)
