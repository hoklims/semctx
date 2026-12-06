use semctx_git_observation::command_output_with_raw_request;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::mem::{MaybeUninit, size_of};
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Command, Output};
use std::time::Duration;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandleEx,
};

pub const REQUEST_LIMIT: usize = 17 * 1024 * 1024;
const MEMBER_LIMIT: u64 = 256 * 1024 * 1024;

pub struct VerifiedMember<'a> {
    pub path: &'a Path,
    pub length: u64,
    pub sha256: [u8; 32],
}

fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    let mut result = MaybeUninit::<FILE_ID_INFO>::uninit();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            result.as_mut_ptr().cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let identity = unsafe { result.assume_init() };
    Ok((identity.VolumeSerialNumber, identity.FileId.Identifier))
}

pub(super) fn open(path: &Path, directory: bool) -> io::Result<File> {
    let (share, flags) = if directory {
        (
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    } else {
        (FILE_SHARE_READ, 0)
    };
    let file = OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(flags | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(io::Error::other(
            "expected an ordinary V8 package member path",
        ));
    }
    Ok(file)
}

pub(super) fn member_directories(path: &Path) -> io::Result<Vec<File>> {
    if !path.is_absolute()
        || path.extension().and_then(|value| value.to_str()) != Some("exe")
        || !path.components().all(|part| match part {
            Component::Prefix(prefix) => {
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            }
            Component::RootDir => true,
            Component::Normal(name) => name.to_str().is_some_and(|name| {
                !name.ends_with(['.', ' '])
                    && !name.contains([':', '/', '\\'])
                    && !name.chars().any(char::is_control)
            }),
            _ => false,
        })
    {
        return Err(io::Error::other("invalid V8 package member path"));
    }
    let ancestors: Vec<_> = path.ancestors().skip(1).collect();
    ancestors
        .into_iter()
        .rev()
        .map(|directory| open(directory, true))
        .collect()
}

pub fn observe(
    member: VerifiedMember<'_>,
    assets: &Path,
    root: &Path,
    frozen: &Path,
    ledger: &str,
    request: Vec<u8>,
) -> io::Result<Output> {
    if request.len() > REQUEST_LIMIT
        || member.length == 0
        || member.length > MEMBER_LIMIT
        || [assets, root, frozen]
            .into_iter()
            .any(|path| !path.is_absolute())
        || ledger.len() != 64
        || !ledger.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(io::Error::other(
            "invalid retained Windows V8 observation input",
        ));
    }
    let directories = member_directories(member.path)?;
    let file = open(member.path, false)?;
    let held = identity(&file)?;
    if file.metadata()?.len() != member.length {
        return Err(io::Error::other("invalid V8 package member size"));
    }
    let mut input = (&file).take(member.length + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    if input.limit() != 1 || <[u8; 32]>::from(hash.finalize()) != member.sha256 {
        return Err(io::Error::other("V8 package member digest mismatch"));
    }
    let require_member = || -> io::Result<()> {
        if identity(&open(member.path, false)?)? != held {
            return Err(io::Error::other("V8 package member identity changed"));
        }
        Ok(())
    };
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::other("missing Windows SystemRoot"))?;
    let package_directory = member
        .path
        .parent()
        .ok_or_else(|| io::Error::other("missing retained Windows V8 package directory"))?;
    let mut command = Command::new(member.path);
    command
        .current_dir(package_directory)
        .args([
            assets.as_os_str(),
            ledger.as_ref(),
            root.as_os_str(),
            frozen.as_os_str(),
        ])
        .env_clear()
        .env("SystemRoot", system_root)
        .env("PATH", "")
        .env("SEMCTX_DIAGNOSTIC_ICU", "1");
    for name in ["SystemDrive", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    require_member()?;
    let output = command_output_with_raw_request(
        &mut command,
        Duration::from_secs(30),
        16 * 1024 * 1024,
        request,
    )?;
    require_member()?;
    drop((file, directories));
    Ok(output)
}
