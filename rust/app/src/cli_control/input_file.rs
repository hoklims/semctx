use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::control_explain_cli::{control_error, refuse};

pub(super) const INPUT_LIMIT: u64 = 1024 * 1024;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

pub(super) fn resolve_input_path(root: &Path, input: &Path) -> PathBuf {
    if input.is_absolute() {
        input.to_path_buf()
    } else {
        root.join(input)
    }
}

#[cfg(unix)]
fn open_regular_file(path: &Path, label: &str, display: &str) -> Result<File, i32> {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::io::Errno;

    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| match error {
        Errno::NOENT => control_error(
            "IO_ERROR",
            &format!("{label} file does not exist"),
            Some(&json!({"path": display})),
            1,
        ),
        Errno::LOOP | Errno::ISDIR => refuse(
            &format!("{label} must be a regular file"),
            Some(&json!({"path": display})),
        ),
        _ => control_error(
            "IO_ERROR",
            &format!("unable to open {label} file"),
            Some(&json!({"path": display})),
            1,
        ),
    })?;
    let file = File::from(fd);
    let opened_meta = file.metadata().map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to inspect {label} file"),
            Some(&json!({"path": display})),
            1,
        )
    })?;
    if !opened_meta.is_file() {
        return Err(refuse(
            &format!("{label} must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    if opened_meta.len() > INPUT_LIMIT {
        return Err(refuse(
            &format!("{label} exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_regular_file(path: &Path, label: &str, display: &str) -> Result<File, i32> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(control_error(
                "IO_ERROR",
                &format!("{label} file does not exist"),
                Some(&json!({"path": display})),
                1,
            ));
        }
        Err(_) => {
            return Err(control_error(
                "IO_ERROR",
                &format!("unable to read {label} file"),
                Some(&json!({"path": display})),
                1,
            ));
        }
    };
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(refuse(
            &format!("{label} must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| {
            control_error(
                "IO_ERROR",
                &format!("unable to open {label} file"),
                Some(&json!({"path": display})),
                1,
            )
        })?;
    let opened_meta = file.metadata().map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to inspect {label} file"),
            Some(&json!({"path": display})),
            1,
        )
    })?;
    if !opened_meta.is_file() || (opened_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(refuse(
            &format!("{label} must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    if opened_meta.len() > INPUT_LIMIT {
        return Err(refuse(
            &format!("{label} exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_regular_file(path: &Path, label: &str, display: &str) -> Result<File, i32> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to read {label} file"),
            Some(&json!({"path": display})),
            1,
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(refuse(
            &format!("{label} must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    if meta.len() > INPUT_LIMIT {
        return Err(refuse(
            &format!("{label} exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    File::open(path).map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to open {label} file"),
            Some(&json!({"path": display})),
            1,
        )
    })
}

pub(super) fn read_json_object(path: &Path, label: &str) -> Result<Value, i32> {
    let display = path.to_string_lossy();
    let file = open_regular_file(path, label, &display)?;
    let mut bytes = Vec::new();
    file.take(INPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            control_error(
                "IO_ERROR",
                &format!("unable to read {label} file"),
                Some(&json!({"path": display})),
                1,
            )
        })?;
    if bytes.len() as u64 > INPUT_LIMIT {
        return Err(refuse(
            &format!("{label} exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        refuse(
            &format!("{label} file is not valid JSON"),
            Some(&json!({"path": display, "cause": error.to_string()})),
        )
    })?;
    if !value.is_object() {
        return Err(refuse(
            &format!("{label} must be a JSON object"),
            Some(&json!({"path": display})),
        ));
    }
    Ok(value)
}
