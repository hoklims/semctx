from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile

cli, fixture, evidence = [Path(argument).resolve(strict=True) for argument in sys.argv[1:]]
assert sys.platform == 'darwin'
git = Path(shutil.which('git')).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix='closed-auto-root-', dir=evidence) as directory:
    work = Path(directory)
    active, replacement, moved, marker = (
        work / name for name in ('active', 'replacement', 'moved', 'marker')
    )
    for target in (active, replacement):
        shutil.copytree(fixture, target)
        assert sorted(path.name for path in (target / '.semctx').iterdir()) == ['config.json']
    assert active.stat().st_ino != replacement.stat().st_ino
    tools = work / 'git-only'
    tools.mkdir()
    wrapper = tools / 'git'
    quotes = {name: shlex.quote(str(path)) for name, path in (
        ('active', active), ('replacement', replacement), ('moved', moved),
        ('marker', marker), ('git', git),
    )}
    wrapper.write_text('''#!/bin/sh
case " $* " in
  *" ls-files --stage -z "*)
    if test ! -f {marker}; then
      /bin/mv {active} {moved} || exit 99
      /bin/mv {replacement} {active} || exit 99
      : > {marker}
    fi
    ;;
esac
exec {git} "$@"
'''.format(**quotes))
    wrapper.chmod(0o755)
    env = {'PATH': str(tools), 'HOME': str(work), 'LC_ALL': 'C', 'TZ': 'UTC'}
    result = subprocess.run(
        [cli, 'index', '--record', '--json', '--root', active],
        cwd=work, env=env, capture_output=True, timeout=90,
    )
    (evidence / 'root-custody.stdout').write_bytes(result.stdout)
    (evidence / 'root-custody.stderr').write_bytes(result.stderr)
    (evidence / 'root-custody.exit').write_text(f'{result.returncode}\n')
    assert marker.is_file(), 'root replacement did not run during the previous selector'
    assert all(
        sorted(path.name for path in (root / '.semctx').iterdir()) == ['config.json']
        for root in (active, moved)
    ), 'first index modified one of the retained and replacement workspaces'
    assert result.returncode == 1 and not result.stdout
    assert b'index workspace changed before publication' in result.stderr
