mod capture;

use std::io;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

pub use capture::command_output;

#[cfg(unix)]
thread_local! {
    static INHERIT_PROCESS_GROUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

const GIT_TIMEOUT: Duration = Duration::from_secs(5);

pub fn git_output(root: &Path, args: &[&str], max_stream_bytes: usize) -> io::Result<Output> {
    let mut command = Command::new("git");
    command.current_dir(root).args(args);
    for (name, _) in std::env::vars_os() {
        let uppercase = name.to_string_lossy().to_ascii_uppercase();
        if uppercase == "GIT" || uppercase.starts_with("GIT_") || uppercase.starts_with("GCM_") {
            command.env_remove(name);
        }
    }
    command_output(&mut command, GIT_TIMEOUT, max_stream_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Instant;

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
}
