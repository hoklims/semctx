use rustix::fs::{
    MemfdFlags, Mode, OFlags, SealFlags, fchmod, fcntl_add_seals, memfd_create, open,
};
use semctx_git_observation::command_output_with_raw_request;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

const REQUEST_LIMIT: usize = 17 * 1024 * 1024;

pub(super) struct VerifiedMember<'a> {
    pub path: &'a Path,
    pub length: u64,
    pub sha256: [u8; 32],
}

fn retained_executable(member: VerifiedMember<'_>) -> io::Result<File> {
    if !member.path.is_absolute() || member.length == 0 {
        return Err(io::Error::other("invalid V8 package member identity"));
    }
    let source = File::from(open(
        member.path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let meta = source.metadata()?;
    if !meta.is_file() || meta.len() != member.length {
        return Err(io::Error::other("invalid V8 package member size or type"));
    }
    let mut source = source.take(member.length.saturating_add(1));
    let mut executable = File::from(memfd_create(
        "semctx-v8-worker",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?);
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        executable.write_all(&buffer[..count])?;
    }
    if source.limit() != 1 || <[u8; 32]>::from(hash.finalize()) != member.sha256 {
        return Err(io::Error::other("V8 package member digest mismatch"));
    }
    fchmod(&executable, Mode::RUSR | Mode::XUSR)?;
    fcntl_add_seals(
        &executable,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )?;
    File::open(format!("/proc/self/fd/{}", executable.as_raw_fd()))
}

pub(super) enum ObservationMode {
    #[cfg(target_arch = "aarch64")]
    Overlay,
    #[cfg(target_arch = "aarch64")]
    DependencyFreeClaimShadow,
    #[cfg(target_arch = "aarch64")]
    ClosedClaimless,
    #[cfg(target_arch = "aarch64")]
    ClosedDirectTypes,
    #[cfg(target_arch = "aarch64")]
    InstalledZod,
    #[cfg(all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    FlatDependencyDiagnostic,
    #[cfg(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    FlatDependencyProof,
    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-test-record-preview",
            target_arch = "x86_64"
        ),
        all(feature = "linux-arm64-flat-v8-test-witness", target_arch = "aarch64")
    ))]
    FlatTestCoverageProof,
}

pub(super) fn observe_publication(
    member: VerifiedMember<'_>,
    root: &Path,
    frozen_inputs: &Path,
    ledger_sha256: [u8; 32],
    request: Vec<u8>,
    mode: ObservationMode,
) -> io::Result<Output> {
    if !root.is_absolute() || !frozen_inputs.is_absolute() || request.len() > REQUEST_LIMIT {
        return Err(io::Error::other("invalid V8 publication request"));
    }
    let executable = retained_executable(member)?;
    let mut command = Command::new(format!("/proc/self/fd/{}", executable.as_raw_fd()));
    let ledger_pin: String = ledger_sha256
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    command
        .arg(ledger_pin)
        .arg(root)
        .arg(frozen_inputs)
        .arg(match mode {
            #[cfg(target_arch = "aarch64")]
            ObservationMode::Overlay => "--publication-dto",
            #[cfg(target_arch = "aarch64")]
            ObservationMode::DependencyFreeClaimShadow => "--dependency-free-claim-shadow",
            #[cfg(target_arch = "aarch64")]
            ObservationMode::ClosedClaimless => "--closed-claimless-proof",
            #[cfg(target_arch = "aarch64")]
            ObservationMode::ClosedDirectTypes => "--closed-direct-types-proof",
            #[cfg(target_arch = "aarch64")]
            ObservationMode::InstalledZod => "--installed-zod-claim-proof",
            #[cfg(all(
                feature = "linux-x64-flat-v8-witness",
                target_os = "linux",
                target_arch = "x86_64"
            ))]
            ObservationMode::FlatDependencyDiagnostic => "--flat-dependency-diagnostic",
            #[cfg(all(
                feature = "linux-x64-flat-v8-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ))]
            ObservationMode::FlatDependencyProof => "--flat-dependency-proof",
            #[cfg(any(
                all(
                    feature = "linux-x64-flat-v8-test-record-preview",
                    target_arch = "x86_64"
                ),
                all(feature = "linux-arm64-flat-v8-test-witness", target_arch = "aarch64")
            ))]
            ObservationMode::FlatTestCoverageProof => "--flat-test-coverage-diagnostic",
        })
        .current_dir("/")
        .env_clear()
        .env("PATH", "")
        .env("LC_ALL", "C")
        .env("TZ", "UTC");
    command_output_with_raw_request(
        &mut command,
        Duration::from_secs(30),
        REQUEST_LIMIT,
        request,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_different_same_length_member_and_retains_approved_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("worker");
        let bytes = b"original";
        let member = || VerifiedMember {
            path: &path,
            length: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        };
        std::fs::write(&path, bytes).unwrap();
        let mut approved = retained_executable(member()).unwrap();
        std::fs::write(&path, b"tampered").unwrap();
        assert_eq!(
            retained_executable(member()).unwrap_err().to_string(),
            "V8 package member digest mismatch"
        );
        let mut retained = Vec::new();
        approved.read_to_end(&mut retained).unwrap();
        assert_eq!(retained, bytes);
        assert!(
            rustix::fs::fcntl_get_seals(&approved)
                .unwrap()
                .contains(SealFlags::WRITE)
        );
    }
}
