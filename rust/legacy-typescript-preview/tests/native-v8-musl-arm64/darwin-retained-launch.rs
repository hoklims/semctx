#[cfg(all(
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use rustix::fs::{AtFlags, Mode, OFlags, Stat, fchmod, fstat, open, openat, renameat, statat};
    use semctx_git_observation::command_output_with_raw_request;
    use semctx_legacy_ts_observe::observe_suspended_darwin_worker;
    use sha2::{Digest, Sha256};
    use std::fs::{File, Permissions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    fn stamp(stat: Stat) -> impl Eq {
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

    let [member, digest, ledger, fixture, frozen, mode]: [_; 6] = std::env::args_os()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected Darwin V8 witness coordinates")?;
    if ![&member, &fixture, &frozen]
        .into_iter()
        .all(|path| Path::new(path).is_absolute())
    {
        return Err("expected absolute Darwin V8 witness inputs".into());
    }
    let limit = 128 * 1024 * 1024;
    let read = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let source = File::from(open(&member, read, Mode::empty())?);
    let initial = fstat(&source)?;
    if !source.metadata()?.is_file() || initial.st_size <= 0 || initial.st_size as u64 > limit {
        return Err("unexpected Mach-O package member type or size".into());
    }
    let mut image = Vec::new();
    (&source).take(limit + 1).read_to_end(&mut image)?;
    if initial.st_size as usize != image.len()
        || stamp(initial) != stamp(fstat(&source)?)
        || Some(format!("{:x}", Sha256::digest(&image)).as_str()) != digest.to_str()
    {
        return Err("Mach-O package member digest mismatch".into());
    }
    let scratch = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let directory = scratch.path().canonicalize()?;
    let anchor = open(&directory, read | OFlags::DIRECTORY, Mode::empty())?;
    let root = fstat(&anchor)?;
    if root.st_uid != rustix::process::geteuid().as_raw() || root.st_mode & 0o777 != 0o700 {
        return Err("expected private Mach-O staging directory".into());
    }
    let stage = |name| -> io::Result<()> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut file = File::from(openat(&anchor, name, flags, Mode::RUSR | Mode::WUSR)?);
        file.write_all(&image)?;
        fchmod(&file, Mode::RUSR | Mode::XUSR)?;
        Ok(())
    };
    stage("worker")?;
    let held = File::from(openat(&anchor, "worker", read, Mode::empty())?);
    let initial = fstat(&held)?;
    let mut staged = Vec::new();
    (&held)
        .take(image.len() as u64 + 1)
        .read_to_end(&mut staged)?;
    if staged != image
        || initial.st_mode & 0o777 != 0o500
        || initial.st_nlink != 1
        || stamp(initial) != stamp(fstat(&held)?)
    {
        return Err("unexpected staged Mach-O bytes or type".into());
    }
    if mode == "--replace-staged" {
        stage("replacement")?;
        renameat(&anchor, "replacement", &anchor, "worker")?;
    }
    let mut request = Vec::new();
    let request_limit = 17 * 1024 * 1024;
    io::stdin()
        .lock()
        .take(request_limit + 1)
        .read_to_end(&mut request)?;
    if request.len() as u64 > request_limit {
        return Err("oversized Mach-O witness request".into());
    }
    let named_root = statat(rustix::fs::CWD, &directory, AtFlags::SYMLINK_NOFOLLOW)?;
    if (root.st_dev, root.st_ino) != (named_root.st_dev, named_root.st_ino)
        || stamp(initial) != stamp(statat(&anchor, "worker", AtFlags::SYMLINK_NOFOLLOW)?)
    {
        return Err("staged Mach-O identity changed before spawn".into());
    }
    let worker = directory.join("worker");
    let args = [ledger, fixture, frozen, mode];
    let (stdout, stderr, success) =
        if let Some(pin) = std::env::var_os("SEMCTX_DARWIN_WITNESS_CDHASH") {
            let (stdout, stderr) = observe_suspended_darwin_worker(
                &worker,
                &args,
                pin.to_str().ok_or("invalid Darwin CodeDirectory pin")?,
                &request,
                Duration::from_secs(30),
            )?;
            (stdout, stderr, true)
        } else {
            let output = command_output_with_raw_request(
                Command::new(&worker)
                    .args(args)
                    .current_dir("/")
                    .env_clear()
                    .env("PATH", "")
                    .env("LC_ALL", "C")
                    .env("TZ", "UTC"),
                Duration::from_secs(30),
                16 * 1024 * 1024,
                request,
            )?;
            (output.stdout, output.stderr, output.status.success())
        };
    drop((held, anchor));
    io::stdout().lock().write_all(&stdout)?;
    io::stderr().lock().write_all(&stderr)?;
    if !success {
        return Err("Darwin V8 worker exited unsuccessfully".into());
    }
    Ok(())
}

#[cfg(not(all(
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
fn main() {
    std::process::exit(1);
}
