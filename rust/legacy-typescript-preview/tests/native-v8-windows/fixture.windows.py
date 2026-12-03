from pathlib import Path
import hashlib,json,os,stat,subprocess,sys
root=Path(sys.argv[1])
legacy=Path(sys.argv[2])/'packages/core/src/config-defaults-v1.json'
sdk=Path(sys.argv[3])/'sdk.json'
assert os.name=='nt' and root.drive and root.is_absolute() and not str(root).startswith(chr(92))
def reject_reparse(path):
    assert not (getattr(path.lstat(),"st_file_attributes",0) & 0x400), path
for part in [root,*root.parents]: reject_reparse(part)
for part in [root/'.git',root/'.semctx']: reject_reparse(part)
git_executable=os.environ['SEMCTX_FIXTURE_GIT']
head='3ad702542b620506aef816470dda55973d222e3d'
env={k:v for k,v in os.environ.items() if not k.startswith('GIT_')}
env.update(GIT_OPTIONAL_LOCKS='0',GIT_CONFIG_GLOBAL='NUL',GIT_CONFIG_NOSYSTEM='1')
git=lambda *args: subprocess.check_output([git_executable,*args],cwd=root,env=env)
assert git('rev-parse','HEAD').decode().strip()==head
assert not git('status','--porcelain=v1','--untracked-files=all')
assert not (root/'node_modules').exists()
assert root==root.resolve()
declared=git('ls-tree','-r','-z',head).rstrip(b'\0').split(b'\0')
files, fixture_reads, inventory_only, inventory=[], {}, {}, []
opaque={'.editorconfig','.npmrc','.gitattributes','.github/workflows/main.yml','.npmignore','LICENSE','license','pnpm-lock.yaml'}
for row in declared:
    facts,raw_path=row.split(b'\t',1)
    mode,kind,oid=facts.decode().split()
    path=raw_path.decode()
    item=root/path
    assert kind=='blob' and mode=='100644' and stat.S_ISREG(item.lstat().st_mode) and item==item.resolve()
    reject_reparse(item)
    for part in item.parents:
        if part==root: break
        reject_reparse(part)
    data=item.read_bytes()
    assert len(data)<=1024*1024 and hashlib.sha1(f'blob {len(data)}\0'.encode()+data).hexdigest()==oid
    absolute=str(item)
    inventory.append(absolute)
    if path in opaque or path.endswith('.jpg'):
        inventory_only[absolute]=hashlib.sha256(data).hexdigest()
    elif path.endswith('.ts'):
        files.append({'absPath':absolute,'content':data.decode(),'relPath':path})
    else:
        fixture_reads[absolute]=data.decode()
cfg=root/'.semctx/config.json'
reject_reparse(cfg)
config=cfg.read_bytes()
assert config==legacy.read_bytes() and cfg.resolve()==cfg
inventory.append(str(cfg))
fixture_reads[str(cfg)]=config.decode()
libraries=sdk.read_bytes()
assert hashlib.sha256(libraries).hexdigest()=='93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc'
overlay=json.load(sys.stdin)
metadata=json.loads(overlay['metadata'])
sdk_volume=root.drive
virtual_libs={sdk_volume+key.replace('/',chr(92)):value for key,value in json.loads(libraries).items()}
sdk_path=sdk_volume+chr(92)+chr(92).join(("__semctx_sdk","typescript","lib"))
capture={'root':str(root), 'config':{'repositoryRoot':str(root)}, 'sdk':sdk_path,
         'files':files, 'fixtureReads':fixture_reads, 'libraries':virtual_libs,
         'opaqueDirectories':[str(root/'.git')], 'capturedAt':'2026-12-03T14:51:28.238Z', 'repositoryInventory':inventory,'inventoryOnly':inventory_only,
         'bareObservationWitness':True, 'retainedDependencyInventory':{'files':sorted(metadata['files']), 'dirs':metadata['directories']}}
sys.stdout.buffer.write(json.dumps({'capture':capture,'overlay':overlay},ensure_ascii=True,separators=(',',':')).encode('ascii'))
