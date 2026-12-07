use crate::darwin_suspended::observe_suspended_darwin_worker;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fchmod, fstat, open, openat, statat};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};
use std::time::Duration;

const MEMBER_LIMIT: u64 = 128 * 1024 * 1024;
const REQUEST_LIMIT: usize = 17 * 1024 * 1024;
const EMPTY_LEDGER: &[u8] = br#"{"directories":[],"files":{}}"#;
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

pub struct ClosedDarwinWorker<'a> {
    path: &'a Path,
    length: u64,
    image_sha256: [u8; 32],
    code_directory_hash: [u8; 20],
}

impl<'a> ClosedDarwinWorker<'a> {
    pub fn from_package_pins(
        path: &'a Path,
        length: u64,
        image_sha256: [u8; 32],
        code_directory_hash: [u8; 20],
    ) -> io::Result<Self> {
        if !path.is_absolute() || length == 0 || length > MEMBER_LIMIT {
            return Err(io::Error::other("invalid Darwin V8 package member"));
        }
        Ok(Self {
            path,
            length,
            image_sha256,
            code_directory_hash,
        })
    }

    pub fn observe(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(
            root,
            frozen,
            request,
            "--closed-claimless-proof",
            hex(&Sha256::digest(EMPTY_LEDGER)),
        )
    }

    pub(crate) fn observe_direct_types(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(
            root,
            frozen,
            request,
            "--closed-direct-types-proof",
            hex(&Sha256::digest(EMPTY_LEDGER)),
        )
    }

    pub(crate) fn observe_closed_auto(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(
            root,
            frozen,
            request,
            "--closed-auto-proof",
            hex(&Sha256::digest(EMPTY_LEDGER)),
        )
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn observe_installed_zod(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(
            root,
            frozen,
            request,
            "--installed-zod-claim-proof",
            crate::capture::v8_overlay::ZOD_INSTALLED_LEDGER_SHA256.to_owned(),
        )
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn observe_flat_dependencies(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
        digest: String,
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(
            root,
            frozen,
            request,
            "--flat-dependency-diagnostic",
            digest,
        )
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn prove_flat_dependency_claims(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
        digest: String,
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(root, frozen, request, "--flat-dependency-proof", digest)
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn prove_flat_test_coverage(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
        digest: String,
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        self.observe_pinned(
            root,
            frozen,
            request,
            "--flat-test-coverage-diagnostic",
            digest,
        )
    }

    fn observe_pinned(
        &self,
        root: &Path,
        frozen: &Path,
        request: &[u8],
        mode: &'static str,
        ledger_pin: String,
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        if !root.is_absolute() || !frozen.is_absolute() || request.len() > REQUEST_LIMIT {
            return Err(io::Error::other("invalid Darwin V8 publication request"));
        }
        let source_parent = directory_chain(self.path.parent().ok_or_else(invalid_path)?)?;
        let source_leaf = self.path.file_name().ok_or_else(invalid_path)?;
        let source = File::from(openat(
            source_parent.last().ok_or_else(invalid_path)?,
            source_leaf,
            READ,
            Mode::empty(),
        )?);
        let source_before = ordinary_file(&source, self.length)?;
        let scratch = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let stage_path = scratch.path().canonicalize()?;
        let stage_chain = directory_chain(&stage_path)?;
        let parent = stage_chain.last().ok_or_else(invalid_path)?;
        let parent_before = fstat(parent)?;
        if parent_before.st_uid != rustix::process::geteuid().as_raw()
            || parent_before.st_mode & 0o777 != 0o700
        {
            return Err(io::Error::other(
                "expected private Darwin staging directory",
            ));
        }

        let name = "worker";
        let mut stage = File::from(openat(
            parent,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let (size, digest) = measured(&source, self.length, Some(&mut stage))?;
        if size != self.length
            || digest != self.image_sha256
            || stamp(&source_before) != stamp(&ordinary_file(&source, self.length)?)
        {
            return Err(io::Error::other("Darwin V8 package member digest mismatch"));
        }
        fchmod(&stage, Mode::RUSR | Mode::XUSR)?;
        let written = ordinary_file(&stage, self.length)?;
        drop(stage);

        let held = File::from(openat(parent, name, READ, Mode::empty())?);
        let held_before = ordinary_file(&held, self.length)?;
        if stamp(&held_before) != stamp(&written)
            || held_before.st_nlink != 1
            || held_before.st_mode & 0o777 != 0o500
            || measured(&held, self.length, None)? != (self.length, self.image_sha256)
        {
            return Err(io::Error::other("Darwin V8 staged member mismatch"));
        }
        let check_staged = || -> io::Result<()> {
            let current = statat(rustix::fs::CWD, &stage_path, AtFlags::SYMLINK_NOFOLLOW)?;
            let named = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if (current.st_dev, current.st_ino) != (parent_before.st_dev, parent_before.st_ino)
                || stamp(&named) != stamp(&held_before)
                || stamp(&ordinary_file(&held, self.length)?) != stamp(&held_before)
            {
                return Err(io::Error::other("Darwin V8 staged member identity changed"));
            }
            Ok(())
        };
        let args = [
            OsString::from(ledger_pin),
            root.as_os_str().to_owned(),
            frozen.as_os_str().to_owned(),
            OsString::from(mode),
        ];
        check_staged()?;
        let result = observe_suspended_darwin_worker(
            &stage_path.join(name),
            &args,
            &hex(&self.code_directory_hash),
            request,
            Duration::from_secs(30),
        )?;
        check_staged()?;
        Ok(result)
    }
}

fn invalid_path() -> io::Error {
    io::Error::other("invalid Darwin V8 package path")
}

fn directory_chain(path: &Path) -> io::Result<Vec<File>> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid_path());
    }
    let mut chain = vec![File::from(open(
        "/",
        READ | OFlags::DIRECTORY,
        Mode::empty(),
    )?)];
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid_path());
        };
        chain.push(File::from(openat(
            chain.last().ok_or_else(invalid_path)?,
            name,
            READ | OFlags::DIRECTORY,
            Mode::empty(),
        )?));
    }
    Ok(chain)
}

fn ordinary_file(file: &File, length: u64) -> io::Result<Stat> {
    let stat = fstat(file)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || u64::try_from(stat.st_size).ok() != Some(length)
    {
        return Err(io::Error::other(
            "unexpected Darwin V8 package member type or size",
        ));
    }
    Ok(stat)
}

fn stamp(stat: &Stat) -> impl Eq + use<> {
    (
        stat.st_dev,
        stat.st_ino,
        stat.st_mode,
        stat.st_nlink,
        stat.st_size,
        stat.st_mtime,
        stat.st_mtime_nsec,
        stat.st_ctime,
        stat.st_ctime_nsec,
    )
}

fn measured(
    file: &File,
    length: u64,
    mut output: Option<&mut File>,
) -> io::Result<(u64, [u8; 32])> {
    let mut input = file.take(length + 1);
    let mut count = 0;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        hash.update(&buffer[..n]);
        if let Some(output) = output.as_mut() {
            output.write_all(&buffer[..n])?;
        }
    }
    Ok((count, hash.finalize().into()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}
