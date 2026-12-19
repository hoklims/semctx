mod capture;

use std::io;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

pub use capture::{
    await_start_ack, await_start_request, command_output, command_output_with_raw_request,
    command_output_with_request_cancellable, command_output_with_start_ack,
    command_output_with_start_ack_cancellable,
};

#[cfg(unix)]
thread_local! {
    static INHERIT_PROCESS_GROUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Captures the current thread's isolated process-group inheritance mode so
/// scoped worker threads inherit the same setting without weakening leader
/// verification.
#[derive(Clone, Copy)]
pub struct ProcessGroupContext {
    #[cfg(unix)]
    inherit: bool,
}

impl ProcessGroupContext {
    pub fn current() -> Self {
        Self {
            #[cfg(unix)]
            inherit: INHERIT_PROCESS_GROUP.with(std::cell::Cell::get),
        }
    }

    pub fn run<T>(self, operation: impl FnOnce() -> T) -> T {
        #[cfg(unix)]
        {
            if !self.inherit {
                return operation();
            }
            struct Restore<'a>(&'a std::cell::Cell<bool>, bool);
            impl Drop for Restore<'_> {
                fn drop(&mut self) {
                    self.0.set(self.1);
                }
            }
            INHERIT_PROCESS_GROUP.with(|mode| {
                let _restore = Restore(mode, mode.replace(true));
                operation()
            })
        }
        #[cfg(windows)]
        {
            operation()
        }
    }
}

pub fn within_isolated_process_group<T>(operation: impl FnOnce() -> T) -> io::Result<T> {
    #[cfg(unix)]
    {
        if rustix::process::getpgrp() != rustix::process::getpid() {
            return Err(io::Error::other(
                "expected an isolated process-group leader",
            ));
        }
        struct Restore<'a>(&'a std::cell::Cell<bool>, bool);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        INHERIT_PROCESS_GROUP.with(|mode| {
            let _restore = Restore(mode, mode.replace(true));
            Ok(operation())
        })
    }
    #[cfg(windows)]
    {
        Ok(operation())
    }
}

pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(30);
const GIT_TIMEOUT: Duration = DEFAULT_GIT_TIMEOUT;

// A successful Git command can warn about a future checkout conversion.
// Callers still decide which commands and results may carry this warning.
pub fn stderr_is_only_crlf_conversion_warning(stderr: &[u8]) -> bool {
    stderr.is_empty()
        || std::str::from_utf8(stderr).is_ok_and(|text| {
            text.lines().all(|line| {
                let Some(path) = line.strip_prefix("warning: in the working copy of '") else {
                    return false;
                };
                path.strip_suffix("', LF will be replaced by CRLF the next time Git touches it")
                    .is_some_and(|path| !path.is_empty())
            })
        })
}

pub fn git_output(root: &Path, args: &[&str], max_stream_bytes: usize) -> io::Result<Output> {
    let offline: Vec<_> = ["--no-lazy-fetch"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = command_output(
        &mut git_command(root, &offline),
        GIT_TIMEOUT,
        max_stream_bytes.max(4096),
    )?;
    let unsupported = output.status.code() == Some(129)
        && output.stdout.is_empty()
        && [
            b"unknown option: --no-lazy-fetch\n".as_slice(),
            b"unknown option: --no-lazy-fetch\r\n",
        ]
        .iter()
        .any(|prefix| output.stderr.starts_with(prefix));
    if !unsupported {
        if output.stdout.len() >= max_stream_bytes || output.stderr.len() >= max_stream_bytes {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "Git reached its capture limit",
            ));
        }
        return Ok(output);
    }
    let config = command_output(
        &mut git_command(
            root,
            &[
                "config",
                "--includes",
                "--name-only",
                "--get-regexp",
                r"^(extensions[.]partialclone|remote[.].*[.]promisor)$",
            ],
        ),
        GIT_TIMEOUT,
        4096,
    )?;
    if config.status.code() != Some(1) || !config.stdout.is_empty() || !config.stderr.is_empty() {
        return Err(io::Error::other(
            "cannot establish local-only Git observation without --no-lazy-fetch",
        ));
    }
    command_output(&mut git_command(root, args), GIT_TIMEOUT, max_stream_bytes)
}

fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.pager=cat",
        ])
        .args(args);
    for (name, _) in std::env::vars_os() {
        let uppercase = name.to_string_lossy().to_ascii_uppercase();
        if uppercase == "GIT" || uppercase.starts_with("GIT_") || uppercase.starts_with("GCM_") {
            command.env_remove(name);
        }
    }
    command.env("LC_ALL", "C").env("GIT_ALLOW_PROTOCOL", "");
    command
}

pub fn git_object_output(
    root: &Path,
    args: &[&str],
    max_stream_bytes: usize,
) -> io::Result<Output> {
    let args: Vec<_> = ["--no-replace-objects"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    git_output(root, &args, max_stream_bytes)
}

pub fn git_object_output_with_stdin(
    root: &Path,
    args: &[&str],
    request: Vec<u8>,
    timeout: Duration,
    max_stream_bytes: usize,
) -> io::Result<Output> {
    let offline: Vec<_> = ["--no-lazy-fetch", "--no-replace-objects"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = command_output_with_raw_request(
        &mut git_command(root, &offline),
        timeout,
        max_stream_bytes.max(4096),
        request.clone(),
    )?;
    let unsupported = output.status.code() == Some(129)
        && output.stdout.is_empty()
        && [
            b"unknown option: --no-lazy-fetch\n".as_slice(),
            b"unknown option: --no-lazy-fetch\r\n",
        ]
        .iter()
        .any(|prefix| output.stderr.starts_with(prefix));
    if !unsupported {
        if output.stdout.len() >= max_stream_bytes || output.stderr.len() >= max_stream_bytes {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "Git reached its capture limit",
            ));
        }
        return Ok(output);
    }
    let config = command_output(
        &mut git_command(
            root,
            &[
                "config",
                "--includes",
                "--name-only",
                "--get-regexp",
                r"^(extensions[.]partialclone|remote[.].*[.]promisor)$",
            ],
        ),
        GIT_TIMEOUT,
        4096,
    )?;
    if config.status.code() != Some(1) || !config.stdout.is_empty() || !config.stderr.is_empty() {
        return Err(io::Error::other(
            "cannot establish local-only Git observation without --no-lazy-fetch",
        ));
    }
    let fallback: Vec<_> = ["--no-replace-objects"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    command_output_with_raw_request(
        &mut git_command(root, &fallback),
        timeout,
        max_stream_bytes,
        request,
    )
}

pub fn read_local_git_blob(
    root: &Path,
    object: &str,
    max_stream_bytes: usize,
) -> io::Result<Vec<u8>> {
    let output = git_object_output(root, &["cat-file", "blob", object], max_stream_bytes)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(io::Error::other("cannot read local Git blob"));
    }
    Ok(output.stdout)
}

pub fn require_no_replacement_refs(root: &Path) -> io::Result<()> {
    let output = git_object_output(
        root,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "refs/replace/",
        ],
        4096,
    )?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(io::Error::other("cannot inspect Git replacement refs"));
    }
    if !output.stdout.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Git replacement refs are outside native verification scope",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Instant;

    #[cfg(unix)]
    #[test]
    fn missing_promisor_object_is_refused_without_transport() {
        use std::{fs, os::unix::fs::PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = command_output(&mut git_command(root, args), GIT_TIMEOUT, 4096).unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "--object-format=sha1"]);
        fs::write(root.join("README.md"), "# Committed\n").unwrap();
        let blob = git(&["hash-object", "-w", "README.md"]);
        assert_eq!(
            read_local_git_blob(root, &blob, 13).unwrap(),
            b"# Committed\n"
        );
        assert!(read_local_git_blob(root, &blob, 12).is_err());
        let object = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
        fs::remove_file(&object).unwrap();

        let transport = root.join("transport");
        let attempted = root.join("attempted");
        fs::write(
            &transport,
            "#!/bin/sh\ntouch \"$(dirname \"$0\")/attempted\"\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&transport, fs::Permissions::from_mode(0o755)).unwrap();
        git(&["config", "core.repositoryformatversion", "1"]);
        git(&["config", "extensions.partialclone", "origin"]);
        git(&["config", "remote.origin.promisor", "true"]);
        git(&[
            "config",
            "remote.origin.url",
            &format!("ext::{}", transport.display()),
        ]);
        git(&["config", "protocol.ext.allow", "always"]);

        let args = ["cat-file", "blob", &blob];
        let git_dir = root.join(".git");
        let before_config = fs::read(git_dir.join("config")).unwrap();
        let fetch_head = git_dir.join("FETCH_HEAD");
        fs::write(&fetch_head, b"sentinel\n").unwrap();
        let offline = read_local_git_blob(root, &blob, 4096);
        assert!(offline.is_err());
        assert!(!attempted.exists());
        assert!(!object.exists());
        assert!(
            fs::read_dir(git_dir.join("objects/pack"))
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(fs::read(git_dir.join("config")).unwrap(), before_config);
        assert_eq!(fs::read(fetch_head).unwrap(), b"sentinel\n");

        let mut control = git_command(root, &args);
        control.env_remove("GIT_ALLOW_PROTOCOL");
        let control = command_output(&mut control, GIT_TIMEOUT, 4096).unwrap();
        assert!(!control.status.success());
        assert!(attempted.is_file());
    }

    #[test]
    fn child_fixture() {
        let Ok(marker) = std::env::var("SEMCTX_OBSERVATION_CHILD_TEST") else {
            return;
        };
        match marker.as_str() {
            "both" => {
                io::stdout().write_all(&[255; 128 * 1024]).unwrap();
                io::stderr().write_all(&[254; 128 * 1024]).unwrap();
                std::process::exit(7);
            }
            "stdout" | "stderr" => {
                let mut stream: Box<dyn Write> = if marker == "stdout" {
                    Box::new(io::stdout())
                } else {
                    Box::new(io::stderr())
                };
                stream.write_all(&[0; 128 * 1024]).unwrap();
                stream.flush().unwrap();
            }
            "sleep" => {}
            "descendant" => {
                let child = fixture_command("sleep").spawn().unwrap();
                assert_ne!(child.id(), 0);
                std::process::exit(0);
            }
            #[cfg(unix)]
            "scoped" => {
                let leader = rustix::process::getpgrp().as_raw_nonzero();
                let inner = within_isolated_process_group(|| {
                    observe_fixture("group", Duration::from_secs(5), 1024)
                })
                .unwrap()
                .unwrap();
                assert!(inner.status.success());
                let report = String::from_utf8_lossy(&inner.stdout);
                assert!(
                    report
                        .split_whitespace()
                        .any(|token| token == format!("pgid={leader}"))
                );
                assert!(
                    !report
                        .split_whitespace()
                        .any(|token| token == format!("pid={leader}"))
                );
                let separate = observe_fixture("group", Duration::from_secs(5), 1024).unwrap();
                assert!(separate.status.success());
                assert!(
                    !String::from_utf8_lossy(&separate.stdout)
                        .split_whitespace()
                        .any(|token| token == format!("pgid={leader}"))
                );
                return;
            }
            #[cfg(unix)]
            "group" => {
                let pid = rustix::process::getpid().as_raw_nonzero();
                let leader = rustix::process::getpgrp().as_raw_nonzero();
                if pid != leader {
                    assert!(within_isolated_process_group(|| ()).is_err());
                }
                println!("pgid={leader} pid={pid}");
                return;
            }
            "ack" => {
                if await_start_ack().is_err() {
                    std::process::exit(8);
                }
                println!("ack-started");
                return;
            }
            "request" => {
                let request = await_start_request(128 * 1024).unwrap();
                assert_eq!(request, vec![b'x'; 128 * 1024]);
                println!("request received");
                return;
            }
            "raw-request" => {
                let mut request = Vec::new();
                std::io::Read::read_to_end(&mut io::stdin().lock(), &mut request).unwrap();
                assert_eq!(request, vec![b'x'; 128 * 1024]);
                println!("raw request received");
                return;
            }
            "request-limit" => {
                let error = await_start_request(4096).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
                std::process::exit(9);
            }
            "request-stall" => {
                await_start_ack().unwrap();
                let _lock = cancellation_lock("parent.lock");
                let root = std::env::var_os("SEMCTX_OBSERVATION_CANCEL_DIR").unwrap();
                std::fs::write(Path::new(&root).join("running"), "").unwrap();
                std::thread::sleep(Duration::from_secs(30));
                return;
            }
            "cancel-parent" => {
                await_start_ack().unwrap();
                let _lock = cancellation_lock("parent.lock");
                let mut descendant = fixture_command("cancel-descendant").spawn().unwrap();
                descendant.wait().unwrap();
                return;
            }
            "cancel-descendant" => {
                let _lock = cancellation_lock("descendant.lock");
                let root = std::env::var_os("SEMCTX_OBSERVATION_CANCEL_DIR").unwrap();
                std::fs::write(Path::new(&root).join("running"), "").unwrap();
                std::thread::sleep(Duration::from_secs(30));
                return;
            }
            "stdin" => {
                let mut bytes = Vec::new();
                io::stdin().read_to_end(&mut bytes).unwrap();
                assert!(bytes.is_empty());
                return;
            }
            "environment" => {
                let raw = Command::new("git")
                    .current_dir(std::env::temp_dir())
                    .args(["config", "--get", "semctx.observationInjection"])
                    .output()
                    .unwrap();
                assert!(raw.status.success());
                assert_eq!(String::from_utf8_lossy(&raw.stdout).trim(), "injected");
                let output = git_output(
                    &std::env::temp_dir(),
                    &["config", "--get", "semctx.observationInjection"],
                    1024,
                )
                .unwrap();
                assert_eq!(output.status.code(), Some(1));
                assert!(output.stdout.is_empty());
                return;
            }
            _ => panic!("unknown child fixture"),
        }
        std::thread::sleep(Duration::from_secs(30));
    }

    fn cancellation_lock(name: &str) -> std::fs::File {
        let root = std::env::var_os("SEMCTX_OBSERVATION_CANCEL_DIR").unwrap();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(Path::new(&root).join(name))
            .unwrap();
        file.lock().unwrap();
        file
    }

    fn fixture_command(name: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tests::child_fixture", "--nocapture"])
            .env("SEMCTX_OBSERVATION_CHILD_TEST", name);
        command
    }

    fn observe_fixture(name: &str, timeout: Duration, cap: usize) -> io::Result<Output> {
        command_output(&mut fixture_command(name), timeout, cap)
    }

    #[test]
    fn returns_raw_pipes_and_exit_status_for_a_finished_process() {
        let output = observe_fixture("both", Duration::from_secs(5), 256 * 1024).unwrap();
        assert_eq!(output.status.code(), Some(7));
        assert!(output.stdout.ends_with(&[255; 128 * 1024]));
        assert_eq!(output.stderr, &[254; 128 * 1024]);
    }

    #[test]
    fn refuses_stdout_and_stderr_overflow_before_process_exit() {
        for stream in ["stdout", "stderr"] {
            let error = observe_fixture(stream, Duration::from_secs(5), 1024).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
            assert!(error.to_string().contains(stream));
        }
    }

    #[test]
    fn refuses_a_process_that_outlasts_the_deadline() {
        let started = Instant::now();
        let error = observe_fixture("sleep", Duration::from_millis(100), 1024).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn observes_the_deadline_when_a_descendant_holds_both_pipes() {
        let started = Instant::now();
        let error = observe_fixture("descendant", Duration::from_millis(100), 1024).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn strips_git_configuration_environment() {
        let mut fixture = fixture_command("environment");
        fixture
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "semctx.observationInjection")
            .env("GIT_CONFIG_VALUE_0", "injected");
        let output = command_output(&mut fixture, Duration::from_secs(10), 4096).unwrap();
        assert!(output.status.success(), "{:?}", output);
    }
    #[test]
    fn bounded_body_reaches_worker_after_start_ack() {
        let output = command_output_with_request_cancellable(
            &mut fixture_command("request"),
            Duration::from_secs(5),
            4096,
            vec![b'x'; 128 * 1024],
            || false,
        )
        .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("request received"));
        let refusal = command_output_with_request_cancellable(
            &mut fixture_command("request-limit"),
            Duration::from_secs(5),
            4096,
            vec![b'x'; 4097],
            || false,
        )
        .unwrap();
        assert_eq!(refusal.status.code(), Some(9));
    }

    #[test]
    fn raw_body_reaches_worker_without_start_ack() {
        let output = command_output_with_raw_request(
            &mut fixture_command("raw-request"),
            Duration::from_secs(5),
            4096,
            vec![b'x'; 128 * 1024],
        )
        .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("raw request received"));
    }

    #[test]
    fn stalled_request_body_does_not_block_cancellation_or_deadline() {
        for cancel in [true, false] {
            let temporary = tempfile::tempdir().unwrap();
            let running = temporary.path().join("running");
            let mut command = fixture_command("request-stall");
            command.env("SEMCTX_OBSERVATION_CANCEL_DIR", temporary.path());
            let started = Instant::now();
            let error = command_output_with_request_cancellable(
                &mut command,
                if cancel {
                    Duration::from_secs(5)
                } else {
                    Duration::from_secs(2)
                },
                4096,
                vec![b'x'; 4 * 1024 * 1024],
                || cancel && running.is_file(),
            )
            .unwrap_err();
            assert!(running.is_file());
            assert!(started.elapsed() < Duration::from_secs(5));
            assert_eq!(
                error.kind(),
                if cancel {
                    io::ErrorKind::Interrupted
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(temporary.path().join("parent.lock"))
                .unwrap();
            lock.try_lock().expect("stalled child releases its lock");
        }
    }

    #[test]
    fn closes_stdin_even_when_the_caller_requests_a_pipe() {
        let mut fixture = fixture_command("stdin");
        fixture.stdin(std::process::Stdio::piped());
        let output = command_output(&mut fixture, Duration::from_secs(5), 4096).unwrap();
        assert!(output.status.success(), "{:?}", output);
    }
    #[cfg(unix)]
    #[test]
    fn nested_scope_inherits_only_the_verified_leaders_group() {
        let output = observe_fixture("scoped", Duration::from_secs(10), 4096).unwrap();
        assert!(output.status.success(), "{:?}", output);
    }
    #[test]
    fn only_a_supervised_acknowledgement_releases_the_waiting_process() {
        let no_ack = observe_fixture("ack", Duration::from_secs(5), 4096).unwrap();
        assert_eq!(no_ack.status.code(), Some(8));
        assert!(!String::from_utf8_lossy(&no_ack.stdout).contains("ack-started"));

        let ack = command_output_with_start_ack(
            &mut fixture_command("ack"),
            Duration::from_secs(5),
            4096,
        )
        .unwrap();
        assert!(ack.status.success(), "{ack:?}");
        assert!(String::from_utf8_lossy(&ack.stdout).contains("ack-started"));
    }
    #[test]
    fn observing_status_keeps_the_git_index_bytes_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join(".git/nonexistent-config"))
                .env("GIT_OPTIONAL_LOCKS", "1")
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?} {output:?}");
            output.stdout
        };
        git(&["init", "-q", "--object-format=sha1", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("core.fsmonitor", "false"),
            ("core.splitIndex", "false"),
        ] {
            git(&["config", key, value]);
        }
        let path = root.join("001.sql");
        std::fs::write(&path, "create table alpha(id int);\n").unwrap();
        git(&["add", "-f", "--", "001.sql"]);
        git(&["commit", "-qm", "fixture"]);
        let index = root.join(".git/index");
        let before = std::fs::read(&index).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(946_684_800)),
            )
            .unwrap();

        let observation = git_output(root, &["status", "--porcelain"], 4096).unwrap();
        assert!(observation.status.success(), "{observation:?}");
        assert!(observation.stdout.is_empty(), "{observation:?}");
        assert_eq!(std::fs::read(&index).unwrap(), before);
        assert!(git(&["status", "--porcelain"]).is_empty());
        assert_ne!(std::fs::read(&index).unwrap(), before);
    }
    #[test]
    fn cancellation_stops_an_acknowledged_process_and_its_live_descendant() {
        let work = tempfile::tempdir().unwrap();
        let mut fixture = fixture_command("cancel-parent");
        fixture.env("SEMCTX_OBSERVATION_CANCEL_DIR", work.path());
        let running = work.path().join("running");
        let started = Instant::now();
        let error = command_output_with_start_ack_cancellable(
            &mut fixture,
            Duration::from_secs(20),
            4096,
            || running.is_file(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(15));

        let parent = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(work.path().join("parent.lock"))
            .unwrap();
        let descendant = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(work.path().join("descendant.lock"))
            .unwrap();
        let terminated = Instant::now();
        parent
            .try_lock()
            .expect("direct child released its lock before returning");
        loop {
            if descendant.try_lock().is_ok() {
                break;
            }
            assert!(
                terminated.elapsed() < Duration::from_secs(2),
                "descendant retained its lock"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn already_cancelled_refuses_before_launching_the_program() {
        let mut nonexistent = Command::new("semctx-cancellation-nonexistent-fixture-c234");
        let error = command_output_with_start_ack_cancellable(
            &mut nonexistent,
            Duration::from_secs(5),
            1024,
            || true,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn process_group_context_propagates_across_scoped_threads() {
        let context = ProcessGroupContext::current();
        let observed = std::thread::scope(|scope| {
            scope
                .spawn(|| context.run(ProcessGroupContext::current))
                .join()
                .unwrap()
        });
        #[cfg(unix)]
        {
            assert_eq!(observed.inherit, context.inherit);
            let inherited = ProcessGroupContext { inherit: true };
            let (inside, after) = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let inside =
                            inherited.run(|| INHERIT_PROCESS_GROUP.with(std::cell::Cell::get));
                        let after = INHERIT_PROCESS_GROUP.with(std::cell::Cell::get);
                        (inside, after)
                    })
                    .join()
                    .unwrap()
            });
            assert!(inside);
            assert!(!after);
        }
        #[cfg(windows)]
        {
            let _ = observed;
        }
    }
}
