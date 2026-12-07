import ctypes
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import time

root, alias, git_only, evidence = map(Path, sys.argv[1:])


def receive(proc, request):
    assert select.select([proc.stdout], [], [], 20)[0], request
    frame = json.loads(proc.stdout.readline())
    assert frame['id'] == request, frame.get('id')
    return frame['result']


def worker_in(directory):
    workers = set(directory.rglob('worker'))
    if workers:
        output = subprocess.check_output(['/bin/ps', '-ax', '-o', 'pid=,state=,comm='], text=True, timeout=2)
        for row in output.splitlines():
            pid, state, command = row.split(maxsplit=2)
            worker = Path(command)
            if worker in workers and not state.startswith(('T', 'Z')):
                return int(pid), worker.stat().st_size
    return None


def proc_children(pid):
    children = set()
    for task in Path(f'/proc/{pid}/task').glob('*/children'):
        try:
            children.update(map(int, task.read_text().split()))
        except FileNotFoundError:
            continue
    return children


def proc_coordinates(pid):
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    return fields[0], int(fields[1]), int(fields[2]), int(fields[19])


def memfd_worker_in(server):
    for leader in proc_children(server):
        for pid in proc_children(leader):
            try:
                state, parent, group, started = proc_coordinates(pid)
                executable = Path(f'/proc/{pid}/exe')
                if (
                    state not in ('T', 't', 'X', 'Z')
                    and parent == group == leader
                    and os.getpgid(leader) == leader
                    and executable.readlink().as_posix() == '/memfd:semctx-v8-worker (deleted)'
                ):
                    return pid, executable.stat().st_size, (parent, group, started)
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                continue
    return None


def x64_pidfd_syscall(number, *arguments):
    assert os.uname().machine == 'x86_64'
    syscall = ctypes.CDLL(None, use_errno=True).syscall
    syscall.restype = ctypes.c_long
    result = syscall(ctypes.c_long(number), *arguments)
    if result < 0:
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))
    return result


# The pinned manylinux2014 CPython 3.11 lacks the Python pidfd wrappers.
linux_pidfd_open = 434
linux_pidfd_send_signal = 424


linux = sys.platform == 'linux'


for mode in ('timeout', 'cancel'):
    with tempfile.TemporaryDirectory(dir=evidence) as directory:
        temporary = Path(directory).resolve(strict=True)
        env = {'PATH': str(git_only), 'HOME': str(evidence), 'SEMCTX_ROOT': str(root), 'TMPDIR': str(temporary)}
        with subprocess.Popen(
            [alias], cwd=root, env=env, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        ) as proc:
            def send(message):
                proc.stdin.write(json.dumps({'jsonrpc': '2.0', **message}).encode() + b'\n')
                proc.stdin.flush()

            worker_handle = None
            try:
                send({'id': 1, 'method': 'initialize', 'params': {
                    'protocolVersion': '2025-03-26', 'capabilities': {},
                    'clientInfo': {'name': 'typescript-status-cleanup', 'version': '1'},
                }})
                receive(proc, 1)
                send({'method': 'notifications/initialized'})
                send({'id': 2, 'method': 'tools/call', 'params': {
                    'name': 'semctx_index_health' if mode == 'timeout' else 'semctx_control_status',
                    'arguments': {'repositoryRoot': str(root)},
                }})
                deadline = time.monotonic() + 14
                observed = None
                while time.monotonic() < deadline:
                    observed = memfd_worker_in(proc.pid) if linux else worker_in(temporary)
                    if observed is not None:
                        break
                    time.sleep(0.01)
                assert observed is not None, 'expected a running retained V8 worker'
                pid, worker_bytes, *coordinates = observed
                assert worker_bytes > 0
                if linux:
                    worker_handle = x64_pidfd_syscall(linux_pidfd_open, pid, 0)
                    state, *current = proc_coordinates(pid)
                    assert state not in ('T', 't', 'X', 'Z') and tuple(current) == coordinates[0]
                    assert Path(f'/proc/{pid}/exe').readlink().as_posix() == '/memfd:semctx-v8-worker (deleted)'
                if mode == 'timeout':
                    if worker_handle is None:
                        os.kill(pid, signal.SIGSTOP)
                    else:
                        x64_pidfd_syscall(linux_pidfd_send_signal, worker_handle, signal.SIGSTOP, None, 0)
                    report = receive(proc, 2)['structuredContent']
                    assert report['status'] == 'timeout' and report['budget']['budgetMs'] == 15000
                else:
                    send({'method': 'notifications/cancelled', 'params': {'requestId': 2}})
                send({'id': 3, 'method': 'tools/call', 'params': {
                    'name': 'semctx_control_authority',
                    'arguments': {'repositoryRoot': str(root), 'requiredAltitude': 1},
                }})
                assert receive(proc, 3)['isError'] is True
                assert not list(temporary.iterdir()), 'staged V8 worker outlived its MCP request'
                if worker_handle is not None:
                    assert select.select([worker_handle], [], [], 2)[0], 'memfd worker did not exit'
                else:
                    deadline = time.monotonic() + 2
                    while subprocess.run(['/bin/ps', '-p', str(pid)], capture_output=True, timeout=2).returncode == 0:
                        assert time.monotonic() < deadline, 'staged V8 worker outlived process-group reap'
                        time.sleep(0.01)
            finally:
                if worker_handle is not None:
                    os.close(worker_handle)
                proc.stdin.close()
                if proc.poll() is None:
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait(timeout=5)
            assert proc.returncode == 0 and not proc.stdout.read(), mode
        print(json.dumps({'case': mode, 'workerBytes': worker_bytes, 'cleanAfterReply': True}))
