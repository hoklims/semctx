use std::io::{self, Read, Write};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(5);
const REAP_GRACE: Duration = Duration::from_millis(100);

const START_ACK: u8 = b'!';

enum Startup {
    ClosedStdin,
    Acknowledged(Option<Vec<u8>>),
    RawRequest(Vec<u8>),
}

pub fn command_output(
    command: &mut Command,
    timeout: Duration,
    max_stream_bytes: usize,
) -> io::Result<Output> {
    capture_command(
        command,
        timeout,
        max_stream_bytes,
        Startup::ClosedStdin,
        None,
    )
}

pub fn command_output_with_start_ack(
    command: &mut Command,
    timeout: Duration,
    max_stream_bytes: usize,
) -> io::Result<Output> {
    capture_command(
        command,
        timeout,
        max_stream_bytes,
        Startup::Acknowledged(None),
        None,
    )
}

pub fn command_output_with_start_ack_cancellable(
    command: &mut Command,
    timeout: Duration,
    max_stream_bytes: usize,
    should_cancel: impl Fn() -> bool,
) -> io::Result<Output> {
    capture_command(
        command,
        timeout,
        max_stream_bytes,
        Startup::Acknowledged(None),
        Some(&should_cancel),
    )
}

pub fn command_output_with_request_cancellable(
    command: &mut Command,
    timeout: Duration,
    max_stream_bytes: usize,
    request: Vec<u8>,
    should_cancel: impl Fn() -> bool,
) -> io::Result<Output> {
    capture_command(
        command,
        timeout,
        max_stream_bytes,
        Startup::Acknowledged(Some(request)),
        Some(&should_cancel),
    )
}

pub fn command_output_with_raw_request(
    command: &mut Command,
    timeout: Duration,
    max_stream_bytes: usize,
    request: Vec<u8>,
) -> io::Result<Output> {
    capture_command(
        command,
        timeout,
        max_stream_bytes,
        Startup::RawRequest(request),
        None,
    )
}

fn check_cancellation(should_cancel: Option<&dyn Fn() -> bool>) -> io::Result<()> {
    if should_cancel.is_some_and(|check| check()) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "subprocess capture cancelled",
        ))
    } else {
        Ok(())
    }
}

pub fn await_start_ack() -> io::Result<()> {
    read_start_ack(&mut io::stdin().lock())
}

pub fn await_start_request(max_request_bytes: usize) -> io::Result<Vec<u8>> {
    let mut input = io::stdin().lock();
    read_start_ack(&mut input)?;
    let mut request = Vec::new();
    input
        .take((max_request_bytes as u64).saturating_add(1))
        .read_to_end(&mut request)?;
    if request.len() > max_request_bytes {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    Ok(request)
}

fn read_start_ack(input: &mut impl Read) -> io::Result<()> {
    let mut byte = [0];
    input.read_exact(&mut byte)?;
    if byte == [START_ACK] {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid subprocess start acknowledgement",
        ))
    }
}

fn capture_command(
    command: &mut Command,
    timeout: Duration,
    max_stream_bytes: usize,
    startup: Startup,
    should_cancel: Option<&dyn Fn() -> bool>,
) -> io::Result<Output> {
    if timeout.is_zero() || max_stream_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Git capture budget",
        ));
    }
    check_cancellation(should_cancel)?;
    let started = Instant::now();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let group = if owns_process_group() {
            0
        } else {
            rustix::process::getpgrp().as_raw_nonzero().get()
        };
        command.process_group(group);
    }
    let stdin = match startup {
        Startup::ClosedStdin => Stdio::null(),
        Startup::Acknowledged(_) | Startup::RawRequest(_) => Stdio::piped(),
    };
    let child = command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut owned = OwnedChild::attach(child)?;
    let (ack, request) = match startup {
        Startup::ClosedStdin => (false, None),
        Startup::Acknowledged(request) => (true, request),
        Startup::RawRequest(request) => (false, Some(request)),
    };
    let request_writer = if ack || request.is_some() {
        check_cancellation(should_cancel)?;
        if started.elapsed() >= timeout {
            return Err(timed_out());
        }
        let mut stdin = owned
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing subprocess start pipe"))?;
        if ack {
            stdin.write_all(&[START_ACK])?;
        }
        if let Some(request) = request {
            let (finished, result) = mpsc::channel();
            thread::Builder::new()
                .name("git-request".to_owned())
                .spawn(move || {
                    let _ = finished.send(stdin.write_all(&request));
                    drop(stdin);
                })?;
            Some(result)
        } else {
            None
        }
    } else {
        None
    };
    let output = capture(
        &mut owned.child,
        started,
        timeout,
        max_stream_bytes,
        should_cancel,
    );
    drop(owned);
    if output.as_ref().is_ok_and(|output| output.status.success())
        && let Some(result) = request_writer
    {
        result
            .recv_timeout(REAP_GRACE)
            .map_err(|_| io::Error::other("subprocess exited before request completion"))??;
    }
    output
}

#[derive(Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    fn name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

fn drain(
    pipe: impl Read + Send + 'static,
    stream: Stream,
    max_stream_bytes: usize,
    captured: mpsc::Sender<io::Result<(Stream, Vec<u8>)>>,
) -> io::Result<()> {
    thread::Builder::new()
        .name(format!("git-{}", stream.name()))
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe
                .take(max_stream_bytes as u64)
                .read_to_end(&mut bytes)
                .and_then(|length| {
                    if length == max_stream_bytes {
                        return Err(io::Error::new(
                            io::ErrorKind::FileTooLarge,
                            format!("Git {} reached its capture limit", stream.name()),
                        ));
                    }
                    Ok((stream, bytes))
                });
            let _ = captured.send(result);
        })?;
    Ok(())
}

#[cfg(unix)]
fn capture_pipe<P: Read + Send + std::os::fd::AsFd>(
    pipe: P,
    started: Instant,
    timeout: Duration,
) -> io::Result<impl Read + Send> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    let flags = fcntl_getfl(&pipe)?;
    fcntl_setfl(&pipe, flags | OFlags::NONBLOCK)?;
    Ok(TimedPipe {
        pipe,
        started,
        timeout,
    })
}

#[cfg(windows)]
fn capture_pipe<P: Read>(pipe: P, _started: Instant, _timeout: Duration) -> io::Result<P> {
    Ok(pipe)
}

#[cfg(unix)]
struct TimedPipe<P> {
    pipe: P,
    started: Instant,
    timeout: Duration,
}

#[cfg(unix)]
impl<P: Read + std::os::fd::AsFd> Read for TimedPipe<P> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};

        loop {
            let remaining = self.timeout.saturating_sub(self.started.elapsed());
            if remaining.is_zero() {
                return Err(timed_out());
            }
            match self.pipe.read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let timeout = Timespec {
                        tv_sec: 0,
                        tv_nsec: POLL.min(remaining).subsec_nanos().into(),
                    };
                    let mut pipes = [PollFd::new(&self.pipe, PollFlags::IN)];
                    match poll(&mut pipes, Some(&timeout)) {
                        Ok(_) | Err(rustix::io::Errno::INTR) => (),
                        Err(error) => return Err(error.into()),
                    }
                }
                result => return result,
            }
        }
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Git capture deadline exceeded")
}

fn capture(
    child: &mut Child,
    started: Instant,
    timeout: Duration,
    max_stream_bytes: usize,
    should_cancel: Option<&dyn Fn() -> bool>,
) -> io::Result<Output> {
    let (writer, reader) = mpsc::channel();
    drain(
        capture_pipe(
            child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("missing Git stdout"))?,
            started,
            timeout,
        )?,
        Stream::Stdout,
        max_stream_bytes,
        writer.clone(),
    )?;
    drain(
        capture_pipe(
            child
                .stderr
                .take()
                .ok_or_else(|| io::Error::other("missing Git stderr"))?,
            started,
            timeout,
        )?,
        Stream::Stderr,
        max_stream_bytes,
        writer,
    )?;

    let mut stdout = None;
    let mut stderr = None;
    loop {
        check_cancellation(should_cancel)?;
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(timed_out());
        }
        match (&mut stdout, &mut stderr) {
            (Some(stdout), Some(stderr)) => match child.try_wait()? {
                Some(status) => {
                    check_cancellation(should_cancel)?;
                    return Ok(Output {
                        status,
                        stdout: std::mem::take(stdout),
                        stderr: std::mem::take(stderr),
                    });
                }
                None => thread::sleep(POLL.min(remaining)),
            },
            _ => match reader.recv_timeout(if should_cancel.is_some() {
                POLL.min(remaining)
            } else {
                remaining
            }) {
                Ok(result) => match result? {
                    (Stream::Stdout, bytes) => stdout = Some(bytes),
                    (Stream::Stderr, bytes) => stderr = Some(bytes),
                },
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Git capture ended without both streams"));
                }
                Err(RecvTimeoutError::Timeout) => (),
            },
        }
    }
}

#[cfg(unix)]
fn owns_process_group() -> bool {
    !super::INHERIT_PROCESS_GROUP.with(std::cell::Cell::get)
}

struct OwnedChild {
    child: Child,
    #[cfg(unix)]
    owns_process_group: bool,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl OwnedChild {
    fn attach(child: Child) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let mut child = child;
            let job = match windows_job(&child) {
                Ok(job) => Some(job),
                Err(_) if child.try_wait().is_ok_and(|status| status.is_some()) => None,
                Err(error) => {
                    terminate_and_reap(&mut child);
                    return Err(error);
                }
            };
            Ok(Self { child, job })
        }
        #[cfg(unix)]
        {
            Ok(Self {
                child,
                owns_process_group: owns_process_group(),
            })
        }
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.owns_process_group
            && let Some(pid) = rustix::process::Pid::from_raw(self.child.id() as i32)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        #[cfg(windows)]
        drop(self.job.take());
        terminate_and_reap(&mut self.child);
    }
}

fn terminate_and_reap(child: &mut Child) {
    if child.try_wait().is_ok_and(|status| status.is_some()) {
        return;
    }
    let _ = child.kill();
    let started = Instant::now();
    while matches!(child.try_wait(), Ok(None)) && started.elapsed() < REAP_GRACE {
        thread::sleep(POLL);
    }
}

#[cfg(windows)]
fn windows_job(child: &Child) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::null;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    // Win32 returns a uniquely owned job handle and reads the initialized job structure only during the call.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(job);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}
