import argparse
from importlib import import_module
import json
from pathlib import Path
import shutil
import subprocess

parser = argparse.ArgumentParser()
for name in ("marketplace", "codex", "node", "archive-receipt", "out"):
    parser.add_argument("--" + name, type=Path, required=True)
args = parser.parse_args()
assert __debug__
market = args.marketplace.resolve(strict=True)
plugin = market / "plugins/semctx-control"
host = args.codex.resolve(strict=True)
node = args.node.resolve(strict=True)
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
targets={path.relative_to(plugin).as_posix():witness.digest(path) for path in (plugin/"dist/native").glob("*/*")}
assert targets == {entry["path"]:entry["sha256"] for entry in archive_receipt["payloads"]}
assert len(targets) == 5
for name,hash_value in targets.items():
    assert not (plugin/name).samefile(cache/name) and witness.digest(cache/name)==hash_value
for name in (".mcp.json","dist/semctx-native-mcp.mjs","dist/launch.mjs","dist/native-payloads.json","hooks/hooks.json"):
    assert not (plugin/name).samefile(cache/name) and witness.digest(cache/name)==witness.digest(plugin/name)
server,=json.loads(run(host,"mcp","list","--json"))
transport=server["transport"]
assert server["name"]=="semctx" and server["enabled"] and Path(transport["cwd"]).samefile(cache),server
assert transport["command"]=="node" and transport["args"]==["./dist/semctx-native-mcp.mjs"],server
assert not (project/".mcp.json").exists()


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
])
server,=status[2]["data"]
assert server["name"]=="semctx" and len(server["tools"])==26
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
report={"host":"codex-cli 0.147.0","hostSha256":witness.digest(host),"platform":"darwin-arm64","node":"22.12.0",
        "sourceHead":archive_receipt["payloadHead"],"lockSha256":archive_receipt["selectorLockSha256"],
        "archiveSha256":archive_receipt["archiveSha256"],
        "source":str(plugin),"cache":str(cache),"manifestSha256":witness.digest(cache/".mcp.json"),
        "launcherSha256":witness.digest(cache/"dist/semctx-native-mcp.mjs"),"targets":targets,
        "installedOutOfSource":True,"networkDenied":True,"sourceDistReadDeniedDuringRpc":True,
        "bunOnPath":False,"tools":26,"status":"UNSEALED","missingCacheTools":0,"fixtureUnchanged":True,"qualification":"private-stock-mcp-manifest-only"}
(work/"receipt.json").write_text(json.dumps(report,indent=2)+"\n")
assert cache.is_relative_to(home/"plugins/cache") and witness.digest(selected)==targets["dist/native/darwin-arm64/semctx"]
shutil.rmtree(cache)
