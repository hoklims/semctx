import ctypes as c
from ctypes import wintypes as w
import msvcrt
import os
from pathlib import Path
import subprocess
import tempfile

kernel = c.WinDLL("kernel32", use_last_error=True)
security = c.WinDLL("advapi32", use_last_error=True)
handle_ptr = c.POINTER(w.HANDLE)


def winapi(library, name, returns, *args):
    function = getattr(library, name)
    function.argtypes = args
    function.restype = returns
    return function


class SidAttributes(c.Structure):
    _fields_ = [("sid", w.LPVOID), ("attributes", w.DWORD)]


class StartupInfo(c.Structure):
    _fields_ = [
        ("size", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR),
        ("x", w.DWORD), ("y", w.DWORD), ("xsize", w.DWORD), ("ysize", w.DWORD),
        ("xchars", w.DWORD), ("ychars", w.DWORD), ("fill", w.DWORD), ("flags", w.DWORD),
        ("show", w.WORD), ("reserved_size", w.WORD), ("reserved_bytes", w.LPVOID),
        ("stdin", w.HANDLE), ("stdout", w.HANDLE), ("stderr", w.HANDLE),
    ]


class StartupInfoEx(c.Structure):
    _fields_ = [("startup", StartupInfo), ("attributes", w.LPVOID)]


class ProcessInfo(c.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


current_process = winapi(kernel, "GetCurrentProcess", w.HANDLE)
close_handle = winapi(kernel, "CloseHandle", w.BOOL, w.HANDLE)
local_free = winapi(kernel, "LocalFree", w.LPVOID, w.LPVOID)
wait = winapi(kernel, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
terminate = winapi(kernel, "TerminateProcess", w.BOOL, w.HANDLE, w.UINT)
exit_code = winapi(kernel, "GetExitCodeProcess", w.BOOL, w.HANDLE, c.POINTER(w.DWORD))
open_token = winapi(security, "OpenProcessToken", w.BOOL, w.HANDLE, w.DWORD, handle_ptr)
parse_sid = winapi(security, "ConvertStringSidToSidW", w.BOOL, w.LPCWSTR, c.POINTER(w.LPVOID))
restrict = winapi(security, "CreateRestrictedToken", w.BOOL, w.HANDLE, w.DWORD, w.DWORD,
                  c.POINTER(SidAttributes), w.DWORD, w.LPVOID, w.DWORD, w.LPVOID, handle_ptr)
start = winapi(security, "CreateProcessAsUserW", w.BOOL, w.HANDLE, w.LPCWSTR, w.LPWSTR,
               w.LPVOID, w.LPVOID, w.BOOL, w.DWORD, w.LPVOID, w.LPCWSTR,
               c.POINTER(StartupInfoEx), c.POINTER(ProcessInfo))
initialize_attributes = winapi(kernel, "InitializeProcThreadAttributeList", w.BOOL, w.LPVOID,
                               w.DWORD, w.DWORD, c.POINTER(c.c_size_t))
update_attribute = winapi(kernel, "UpdateProcThreadAttribute", w.BOOL, w.LPVOID, w.DWORD,
                          c.c_size_t, w.LPVOID, c.c_size_t, w.LPVOID, w.LPVOID)
delete_attributes = winapi(kernel, "DeleteProcThreadAttributeList", None, w.LPVOID)


def checked(result, operation):
    if not result:
        error = c.get_last_error()
        failure = OSError(error, f"{operation}: {c.FormatError(error).strip()}")
        if operation == "CreateProcessAsUserW" and error == 1314:
            failure.add_note("A restricted caller token is exempt from SeAssignPrimaryTokenPrivilege, but process creation may still require SeIncreaseQuotaPrivilege in the caller.")
        raise failure


WAIT_OBJECT_0 = 0
WAIT_TIMEOUT = 258
WAIT_FAILED = 0xFFFFFFFF
OUTPUT_LIMIT = 64 * 1024


def stop_owned_process(process):
    if wait(process, 0) == WAIT_OBJECT_0:
        return
    terminated = terminate(process, 1)
    terminate_error = None if terminated else c.get_last_error()
    waited = wait(process, 3_000)
    if waited != WAIT_OBJECT_0:
        wait_error = c.get_last_error() if waited == WAIT_FAILED else None
        raise RuntimeError(f"owned child stop unconfirmed: termination error {terminate_error}, wait {waited}, error {wait_error}")


def bounded_output(stream):
    stream.seek(0)
    return stream.read(OUTPUT_LIMIT + 1)


def run_restricted(args, cwd, env, timeout):
    executable = str(Path(args[0]).resolve(strict=True))
    command = c.create_unicode_buffer(subprocess.list2cmdline([executable, *args[1:]]))
    entries = [f"{key}={value}\0" for key, value in sorted(env.items(), key=lambda entry: entry[0].upper())]
    environment = c.create_unicode_buffer("".join(entries) + "\0")
    original, restricted = w.HANDLE(), w.HANDLE()
    admin = w.LPVOID()
    process = ProcessInfo()
    TOKEN_ASSIGN_PRIMARY_DUPLICATE_QUERY = 0x000B
    DISABLE_MAX_PRIVILEGE = 0x0001
    CREATE_UNICODE_ENVIRONMENT_EXTENDED_STARTUPINFO = 0x00080400
    STARTF_USESTDHANDLES = 0x0100
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST = 0x00020002
    try:
        checked(open_token(current_process(), TOKEN_ASSIGN_PRIMARY_DUPLICATE_QUERY, c.byref(original)), "OpenProcessToken")
        checked(parse_sid("S-1-5-32-544", c.byref(admin)), "ConvertStringSidToSidW")
        deny_only = SidAttributes(admin, 0)
        checked(restrict(original, DISABLE_MAX_PRIVILEGE, 1, c.byref(deny_only), 0, None, 0, None, c.byref(restricted)),
                "CreateRestrictedToken")
        with open(os.devnull, "rb") as stdin, tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
            handles = (w.HANDLE * 3)(*(msvcrt.get_osfhandle(file.fileno()) for file in (stdin, stdout, stderr)))
            try:
                size = c.c_size_t()
                initialize_attributes(None, 1, 0, c.byref(size))
                if not size.value:
                    checked(False, "InitializeProcThreadAttributeList size")
                attributes = c.create_string_buffer(size.value)
                checked(initialize_attributes(attributes, 1, 0, c.byref(size)), "InitializeProcThreadAttributeList")
                try:
                    for handle in handles:
                        os.set_handle_inheritable(handle, True)
                    checked(update_attribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles,
                                             c.sizeof(handles), None, None), "UpdateProcThreadAttribute")
                    info = StartupInfoEx(StartupInfo(size=c.sizeof(StartupInfoEx), flags=STARTF_USESTDHANDLES,
                                                     stdin=handles[0], stdout=handles[1], stderr=handles[2]),
                                         c.cast(attributes, w.LPVOID))
                    checked(start(restricted, executable, command, None, None, True,
                                  CREATE_UNICODE_ENVIRONMENT_EXTENDED_STARTUPINFO, environment, str(cwd),
                                  c.byref(info), c.byref(process)), "CreateProcessAsUserW")
                finally:
                    for handle in handles:
                        os.set_handle_inheritable(handle, False)
                    delete_attributes(attributes)
                state = wait(process.process, timeout * 1000)
                if state == WAIT_TIMEOUT:
                    raise subprocess.TimeoutExpired(args, timeout)
                if state == WAIT_FAILED:
                    checked(False, "WaitForSingleObject")
                if state != WAIT_OBJECT_0:
                    raise RuntimeError(f"Unexpected child wait result {state}")
                code = w.DWORD()
                checked(exit_code(process.process, c.byref(code)), "GetExitCodeProcess")
                out, err = bounded_output(stdout), bounded_output(stderr)
                if len(out) > OUTPUT_LIMIT or len(err) > OUTPUT_LIMIT:
                    raise RuntimeError("Restricted child output exceeded the fixture budget")
                return subprocess.CompletedProcess(args, code.value, out, err)
            except BaseException as error:
                if process.process:
                    try:
                        stop_owned_process(process.process)
                    except (OSError, RuntimeError) as cleanup:
                        error.add_note(str(cleanup))
                    try:
                        out, err = bounded_output(stdout), bounded_output(stderr)
                    except OSError as diagnostics:
                        error.add_note(f"child diagnostic capture failed: {diagnostics}")
                    else:
                        if isinstance(error, subprocess.TimeoutExpired):
                            error.output, error.stderr = out[:OUTPUT_LIMIT], err[:OUTPUT_LIMIT]
                        else:
                            error.add_note(f"child stdout {out[:OUTPUT_LIMIT]!r}; child stderr {err[:OUTPUT_LIMIT]!r}")
                raise
    finally:
        for handle in (process.thread, process.process, restricted, original):
            if handle:
                close_handle(handle)
        if admin:
            local_free(admin)
