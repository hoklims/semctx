from contextlib import ExitStack, contextmanager
import ctypes
from ctypes import wintypes
from pathlib import Path
import time

TH32CS_SNAPPROCESS = 2
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
SYNCHRONIZE = 0x100000
WAIT_OBJECT_0 = 0
WAIT_TIMEOUT = 258
ERROR_NO_MORE_FILES = 18
ERROR_INVALID_PARAMETER = 87


class ProcessEntry(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
        ("heap_id", ctypes.c_size_t), ("module_id", wintypes.DWORD), ("threads", wintypes.DWORD),
        ("parent", wintypes.DWORD), ("priority", wintypes.LONG), ("flags", wintypes.DWORD),
        ("name", wintypes.WCHAR * 260),
    ]


def _bind(name, result, *arguments):
    function = getattr(ctypes.WinDLL("kernel32", use_last_error=True), name)
    function.restype = result
    function.argtypes = arguments
    return function


_dword, _handle, _bool = wintypes.DWORD, wintypes.HANDLE, wintypes.BOOL
_snapshot = _bind("CreateToolhelp32Snapshot", _handle, _dword, _dword)
_first = _bind("Process32FirstW", _bool, _handle, ctypes.POINTER(ProcessEntry))
_next = _bind("Process32NextW", _bool, _handle, ctypes.POINTER(ProcessEntry))
_close = _bind("CloseHandle", _bool, _handle)
_open = _bind("OpenProcess", _handle, _dword, _bool, _dword)
_wait = _bind("WaitForSingleObject", _dword, _handle, _dword)
_image = _bind("QueryFullProcessImageNameW", _bool, _handle, _dword, wintypes.LPWSTR, ctypes.POINTER(_dword))
_in_job = _bind("IsProcessInJob", _bool, _handle, _handle, ctypes.POINTER(_bool))
_times = _bind("GetProcessTimes", _bool, _handle, *([ctypes.POINTER(wintypes.FILETIME)] * 4))


def _processes():
    snapshot = _snapshot(TH32CS_SNAPPROCESS, 0)
    if snapshot == ctypes.c_void_p(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        row = ProcessEntry()
        row.size = ctypes.sizeof(row)
        if not _first(snapshot, ctypes.byref(row)):
            raise ctypes.WinError(ctypes.get_last_error())
        processes = {}
        while True:
            processes[row.pid] = (row.parent, row.name.casefold())
            if not _next(snapshot, ctypes.byref(row)):
                error = ctypes.get_last_error()
                if error != ERROR_NO_MORE_FILES:
                    raise ctypes.WinError(error)
                return processes
    finally:
        _close(snapshot)


class HeldProcess:
    def __init__(self, handle):
        self.handle = handle

    def matches(self, expected, require_job):
        path = ctypes.create_unicode_buffer(32768)
        capacity = _dword(len(path))
        if not _image(self.handle, 0, path, ctypes.byref(capacity)):
            raise ctypes.WinError(ctypes.get_last_error())
        member = _bool()
        if require_job and not _in_job(self.handle, None, ctypes.byref(member)):
            raise ctypes.WinError(ctypes.get_last_error())
        return (_wait(self.handle, 0) == WAIT_TIMEOUT and (not require_job or bool(member.value))
                and Path(path.value).samefile(expected))

    def creation_time(self):
        times = [wintypes.FILETIME() for _ in range(4)]
        if not _times(self.handle, *(ctypes.byref(value) for value in times)):
            raise ctypes.WinError(ctypes.get_last_error())
        return (times[0].dwHighDateTime << 32) | times[0].dwLowDateTime

    def require_exited(self):
        assert _wait(self.handle, 2000) == WAIT_OBJECT_0, "observed V8 job member did not exit"


@contextmanager
def observe_worker(shell_pid, cli, worker):
    expires = time.monotonic() + 14
    while time.monotonic() < expires:
        snapshot = _processes()
        for pid, (parent, name) in snapshot.items():
            if name != worker.name.casefold():
                continue
            server, parent_name = snapshot.get(parent, (0, ""))
            shell, server_name = snapshot.get(server, (0, ""))
            if shell != shell_pid or parent_name != cli.name.casefold() or server_name != parent_name:
                continue
            lineage = (server, parent, pid)
            with ExitStack() as lifetime:
                held = []
                for item in lineage:
                    handle = _open(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, False, item)
                    if not handle:
                        error = ctypes.get_last_error()
                        if error == ERROR_INVALID_PARAMETER:
                            break
                        raise ctypes.WinError(error)
                    lifetime.callback(_close, handle)
                    held.append(HeldProcess(handle))
                if len(held) != len(lineage):
                    continue
                unchanged = _processes()
                if any(unchanged.get(item) != snapshot[item] for item in lineage):
                    continue
                images = ((cli, False), (cli, True), (worker, True))
                if not all(process.matches(*image) for process, image in zip(held, images, strict=True)):
                    continue
                created = [process.creation_time() for process in held]
                assert created == sorted(created), "retained process lineage disagrees with creation times"
                yield held[1:]
                return
        time.sleep(0.02)
    raise AssertionError("no live retained V8 worker in the installed MCP process lineage")
