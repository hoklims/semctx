use std::ffi::{CString, OsString, c_void};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::{ffi::OsStrExt, net::UnixStream};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

type Cf = *const c_void;

// Public CoreFoundation CFNumber.h and CFString.h ABI constants.
const CF_NUMBER_INT_TYPE: isize = 9;
const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFNumberCreate(a: Cf, ty: isize, value: Cf) -> Cf;
    fn CFStringCreateWithCString(a: Cf, value: *const libc::c_char, encoding: u32) -> Cf;
    fn CFDictionaryCreate(
        a: Cf,
        keys: *const Cf,
        values: *const Cf,
        n: isize,
        kc: Cf,
        vc: Cf,
    ) -> Cf;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    fn CFRelease(value: Cf);
}
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributePid: Cf;
    fn SecCodeCopyGuestWithAttributes(host: Cf, attributes: Cf, flags: u32, guest: *mut Cf) -> i32;
    fn SecRequirementCreateWithString(text: Cf, flags: u32, requirement: *mut Cf) -> i32;
    fn SecCodeCheckValidity(code: Cf, flags: u32, requirement: Cf) -> i32;
}

struct OwnedCf(Cf);
impl OwnedCf {
    fn new(raw: Cf) -> io::Result<Self> {
        (!raw.is_null())
            .then_some(Self(raw))
            .ok_or_else(|| io::Error::other("missing CoreFoundation value"))
    }
}
impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this wrapper owns one Create/Copy reference.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn verify(pid: libc::pid_t, pin: &str) -> io::Result<()> {
    if pin.len() != 40
        || !pin
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(io::Error::other("invalid loaded CodeDirectory pin"));
    }
    let text = CString::new(format!("cdhash H\"{pin}\""))?;
    // SAFETY: the PID pointer has the C int type required by CFNumber and lives through the call.
    // CoreFoundation retains the borrowed keys and values and the Security calls use nullable out pointers.
    unsafe {
        let pid = OwnedCf::new(CFNumberCreate(
            null(),
            CF_NUMBER_INT_TYPE,
            (&pid as *const libc::pid_t).cast(),
        ))?;
        let attrs = OwnedCf::new(CFDictionaryCreate(
            null(),
            &kSecGuestAttributePid,
            &pid.0,
            1,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast(),
        ))?;
        let text = OwnedCf::new(CFStringCreateWithCString(
            null(),
            text.as_ptr(),
            CF_STRING_ENCODING_UTF8,
        ))?;
        let mut requirement = OwnedCf(null());
        let mut guest = OwnedCf(null());
        let a = SecRequirementCreateWithString(text.0, 0, &mut requirement.0);
        let b = SecCodeCopyGuestWithAttributes(null(), attrs.0, 0, &mut guest.0);
        if a != 0 || b != 0 || requirement.0.is_null() || guest.0.is_null() {
            return Err(io::Error::other(format!(
                "cannot identify suspended worker: {a}/{b}"
            )));
        }
        let status = SecCodeCheckValidity(guest.0, 0, requirement.0);
        if status != 0 {
            return Err(io::Error::other(format!("loaded CDHash refused: {status}")));
        }
    }
    Ok(())
}

struct Spawn {
    attrs: libc::posix_spawnattr_t,
    actions: libc::posix_spawn_file_actions_t,
}
impl Drop for Spawn {
    fn drop(&mut self) {
        // SAFETY: only successfully initialized spawn objects have non-null handles.
        unsafe {
            if !self.attrs.is_null() {
                libc::posix_spawnattr_destroy(&mut self.attrs);
            }
            if !self.actions.is_null() {
                libc::posix_spawn_file_actions_destroy(&mut self.actions);
            }
        }
    }
}
struct Child(Option<libc::pid_t>);
impl Child {
    fn status(&mut self) -> io::Result<Option<i32>> {
        let Some(pid) = self.0 else {
            return Ok(None);
        };
        let mut status = 0;
        // SAFETY: status is writable and the launcher is the sole waiter for the spawned child.
        match unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } {
            0 => Ok(None),
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => Ok(None),
            -1 => {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ECHILD) {
                    self.0 = None;
                }
                Err(error)
            }
            _ => {
                self.0 = None;
                Ok(Some(status))
            }
        }
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        if !matches!(self.status(), Ok(None)) {
            return;
        }
        if let Some(pid) = self.0.take() {
            // SAFETY: the owned PID remains unreaped and this launcher has the sole wait operation.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            loop {
                if unsafe { libc::waitpid(pid, null_mut(), 0) } != -1
                    || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
                {
                    break;
                }
            }
        }
    }
}
fn check(rc: i32) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}
fn read_bounded(socket: &mut UnixStream, output: &mut Vec<u8>) -> io::Result<bool> {
    let mut bytes = [0; 65536];
    match socket.read(&mut bytes) {
        Ok(0) => Ok(true),
        Ok(n) if output.len() + n <= 17 * 1024 * 1024 => {
            output.extend_from_slice(&bytes[..n]);
            Ok(false)
        }
        Ok(_) => Err(io::Error::other("worker output exceeded limit")),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}
fn worker_closed_input(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected
    )
}

struct WorkerExit {
    status: libc::c_int,
    stderr: Vec<u8>,
}

impl std::fmt::Display for WorkerExit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "worker status {}", self.status)
    }
}

impl std::fmt::Debug for WorkerExit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.to_string(), formatter)
    }
}

impl std::error::Error for WorkerExit {}

pub fn suspended_worker_exit_stderr(error: &io::Error) -> Option<&[u8]> {
    Some(&error.get_ref()?.downcast_ref::<WorkerExit>()?.stderr)
}

pub fn observe_suspended_darwin_worker(
    worker: &Path,
    args: &[OsString],
    pin: &str,
    request: &[u8],
    timeout: Duration,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let start = Instant::now();
    let elapsed = || start.elapsed() >= timeout;
    let deadline = || io::Error::new(io::ErrorKind::TimedOut, "worker deadline exceeded");
    let (mut input, worker_in) = UnixStream::pair()?;
    let (mut output, worker_out) = UnixStream::pair()?;
    let enabled: libc::c_int = 1;
    // SAFETY: Darwin SO_NOSIGPIPE accepts a C int and keeps broken-pipe errors local to this socket.
    if unsafe {
        libc::setsockopt(
            input.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            (&enabled as *const libc::c_int).cast(),
            std::mem::size_of_val(&enabled) as libc::socklen_t,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let (mut errors, worker_err) = UnixStream::pair()?;
    for socket in [&input, &output, &errors] {
        socket.set_nonblocking(true)?;
    }
    let mut setup = Spawn {
        attrs: null_mut(),
        actions: null_mut(),
    };
    let name = CString::new(worker.as_os_str().as_bytes())?;
    let strings = std::iter::once(Ok(name.clone()))
        .chain(args.iter().map(|arg| CString::new(arg.as_bytes())))
        .collect::<Result<Vec<_>, _>>()?;
    let mut argv: Vec<_> = strings.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    argv.push(null_mut());
    let mut env = [
        c"PATH=".as_ptr().cast_mut(),
        c"LC_ALL=C".as_ptr().cast_mut(),
        c"TZ=UTC".as_ptr().cast_mut(),
        null_mut(),
    ];
    let mut pid = 0;
    // SAFETY: spawn receives initialized objects, open sockets and null-terminated argv and envp.
    unsafe {
        check(libc::posix_spawnattr_init(&mut setup.attrs))?;
        check(libc::posix_spawn_file_actions_init(&mut setup.actions))?;
        check(libc::posix_spawn_file_actions_addchdir_np(
            &mut setup.actions,
            c"/".as_ptr(),
        ))?;
        check(libc::posix_spawnattr_setflags(
            &mut setup.attrs,
            (libc::POSIX_SPAWN_START_SUSPENDED | libc::POSIX_SPAWN_CLOEXEC_DEFAULT) as i16,
        ))?;
        for (index, socket) in [&worker_in, &worker_out, &worker_err]
            .into_iter()
            .enumerate()
        {
            check(libc::posix_spawn_file_actions_adddup2(
                &mut setup.actions,
                socket.as_raw_fd(),
                index as i32,
            ))?;
        }
        check(libc::posix_spawn(
            &mut pid,
            name.as_ptr(),
            &setup.actions,
            &setup.attrs,
            argv.as_mut_ptr(),
            env.as_mut_ptr(),
        ))?;
    }
    let mut child = Child(Some(pid));
    drop((worker_in, worker_out, worker_err, setup));
    if elapsed() {
        return Err(deadline());
    }
    verify(pid, pin)?;
    if elapsed() {
        return Err(deadline());
    }
    // SAFETY: the verified child is still owned and unreaped.
    if unsafe { libc::kill(pid, libc::SIGCONT) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut cursor = 0;
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (mut stdout_end, mut stderr_end, mut writer) = (false, false, true);
    let mut status = None;
    let mut request_sent = false;
    loop {
        if elapsed() {
            return Err(deadline());
        }
        if status.is_none() {
            status = child.status()?;
        }
        if writer {
            match input.write(&request[cursor..]) {
                Ok(n) => cursor += n,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) if worker_closed_input(&error) => writer = false,
                Err(error) => return Err(error),
            }
            if writer && cursor == request.len() {
                writer = false;
                match input.shutdown(std::net::Shutdown::Write) {
                    Ok(()) => request_sent = true,
                    Err(error) if worker_closed_input(&error) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        if !stdout_end {
            stdout_end = read_bounded(&mut output, &mut stdout)?;
        }
        if !stderr_end {
            stderr_end = read_bounded(&mut errors, &mut stderr)?;
        }
        if let Some(status) = status
            && stdout_end
            && stderr_end
        {
            if status != 0 {
                return Err(io::Error::other(WorkerExit { status, stderr }));
            }
            if !request_sent {
                return Err(io::Error::other(
                    "worker exited before full request was sent",
                ));
            }
            return Ok((stdout, stderr));
        }
        let mut poll = [
            libc::pollfd {
                fd: if writer { input.as_raw_fd() } else { -1 },
                events: libc::POLLOUT,
                revents: 0,
            },
            libc::pollfd {
                fd: if stdout_end { -1 } else { output.as_raw_fd() },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if stderr_end { -1 } else { errors.as_raw_fd() },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: poll borrows the initialized descriptor array for this call only.
        if unsafe { libc::poll(poll.as_mut_ptr(), poll.len() as _, 5) } < 0
            && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
        {
            return Err(io::Error::last_os_error());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn early_exit_preserves_nonzero_worker_status() {
        let error = early_exit(&[OsString::from("fail")]);
        assert_eq!(error.to_string(), "worker status 256");
        assert_eq!(
            suspended_worker_exit_stderr(&error).unwrap(),
            b"worker diagnostic"
        );
    }

    #[test]
    fn zero_exit_cannot_complete_an_unsent_request() {
        assert_eq!(
            early_exit(&[]).to_string(),
            "worker exited before full request was sent"
        );
    }

    fn early_exit(args: &[OsString]) -> io::Error {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("worker.c");
        let binary = directory.path().join("worker");
        std::fs::write(
            &source,
            "#include <stdio.h>\nint main(int argc, char **argv) { if (argc > 1) fputs(\"worker diagnostic\", stderr); return argc - 1; }",
        )
        .unwrap();
        assert!(
            Command::new("/usr/bin/cc")
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&binary)
                .output()
                .unwrap()
                .status
                .success()
        );
        let identity = Command::new("/usr/bin/codesign")
            .args(["-d", "--verbose=4"])
            .arg(&binary)
            .output()
            .unwrap();
        assert!(identity.status.success());
        let details = String::from_utf8(identity.stderr).unwrap();
        let cdhash = details
            .lines()
            .find_map(|line| line.strip_prefix("CDHash="))
            .unwrap();
        observe_suspended_darwin_worker(
            &binary,
            args,
            cdhash,
            &vec![0; 1024 * 1024],
            Duration::from_secs(5),
        )
        .unwrap_err()
    }
}
