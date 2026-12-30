use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde_json::{Value, json};

#[cfg(unix)]
pub(crate) use crate::change_open::PreflightError;
#[cfg(unix)]
use crate::change_open::publish_first_handoff;
#[cfg(unix)]
use crate::context_artifacts::AbsentPublicationError;
#[cfg(windows)]
mod windows;
use crate::index_v2_shared::{color_enabled, paint};
use crate::semantic_resume::{build_active_capsule, build_assumptions_capsule, render};
use crate::semantic_slice::{ModelError, ObservedModel};
#[cfg(windows)]
pub(crate) use windows::PreflightError;
#[cfg(windows)]
use windows::publish_first_handoff;

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let [semantic, handoff, options @ ..] = args else {
        return None;
    };
    if semantic != "semantic" || handoff != "handoff" {
        return None;
    }
    let (note, output) = match options {
        [flag, note, output @ ..] if flag == "--note" => (note.to_str()?, output),
        _ => ("", options),
    };
    if note.starts_with('-') {
        return None;
    }
    let print_json = match output {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return None,
    };
    let root = std::env::current_dir().ok()?;
    let (capsule, observed) = build_capsule(&root, note).ok()?;
    let json = serde_json::to_string_pretty(&capsule).ok()?;
    let markdown = render(&capsule)?;
    let color = color_enabled();
    let result = match observed {
        Some(observed) => publish_model_handoff(&root, &observed, &format!("{json}\n"), &markdown),
        None => publish_first_handoff(&root, &format!("{json}\n"), &markdown),
    };
    match result {
        Ok(()) if print_json => println!("{json}"),
        Ok(()) => {
            println!("{markdown}");
            let path = root.join(".semctx").join("working").join("handoff.md");
            let completion = format!("written -> {}", path.display());
            println!("{}", paint(&completion, 2, color));
        }
        Err(PreflightError::Unsupported) => return None,
        Err(PreflightError::Named { message, details }) => {
            eprintln!("{} [CONFIG_INVALID] {message}", paint("ERROR", 31, color));
            println!("{}", paint(&format!("{details:#}"), 2, color));
            return Some(1);
        }
        Err(PreflightError::Publication(error)) => {
            let marker = paint("ERROR", 31, color);
            #[cfg(unix)]
            match error {
                AbsentPublicationError::Write(error)
                    if error.raw_os_error() == Some(rustix::io::Errno::FBIG.raw_os_error()) =>
                {
                    eprintln!("{marker} Error: EFBIG: file too large, write");
                }
                error => eprintln!("{marker} Error: {error}"),
            }
            #[cfg(windows)]
            eprintln!("{marker} Error: {error}");
            return Some(1);
        }
    }
    Some(0)
}

fn build_capsule(root: &Path, note: &str) -> Result<(Value, Option<ObservedModel>), PreflightError> {
    match ObservedModel::read(root) {
        Ok(observed) => {
            let is_empty = !observed.has_active_change()
                && observed.model.nodes.is_empty()
                && observed.model.changes.is_empty();
            if is_empty {
                Ok((capsule(note).ok_or(PreflightError::Unsupported)?, None))
            } else if observed.has_active_change() {
                let value = build_active_capsule(&observed, note)
                    .ok_or(PreflightError::Unsupported)?;
                Ok((value, Some(observed)))
            } else {
                let value = build_assumptions_capsule(&observed, note)
                    .ok_or(PreflightError::Unsupported)?;
                Ok((value, Some(observed)))
            }
        }
        Err(ModelError::InvalidActive) => Err(PreflightError::Named {
            message: "active change entry is invalid".to_owned(),
            details: json!({"path": ".semctx/working/active-change.sem"}),
        }),
        Err(ModelError::Unsupported) => {
            Ok((capsule(note).ok_or(PreflightError::Unsupported)?, None))
        }
    }
}

fn check_entry_no_link(path: &Path, expect_dir: bool) -> Result<bool, PreflightError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(PreflightError::Named {
                    message: "semantic model symlinks are unsupported".to_owned(),
                    details: json!({"path": path.to_string_lossy()}),
                });
            }
            let ok = if expect_dir {
                meta.is_dir()
            } else {
                meta.is_file()
            };
            if !ok {
                let expected = if expect_dir { "directory" } else { "file" };
                return Err(PreflightError::Named {
                    message: format!("semantic model entry must be a {expected}"),
                    details: json!({"path": path.to_string_lossy(), "expected": expected}),
                });
            }
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(PreflightError::Unsupported),
    }
}

fn publish_error(error: io::Error) -> PreflightError {
    #[cfg(unix)]
    {
        PreflightError::Publication(error.into())
    }
    #[cfg(windows)]
    {
        PreflightError::Publication(error)
    }
}

fn write_atomic_no_follow(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), PreflightError> {
    let target = dir.join(name);
    check_entry_no_link(&target, false)?;
    let tmp_name = format!(".{name}.tmp.{}", std::process::id());
    let tmp_path = dir.join(&tmp_name);
    let _ = fs::remove_file(&tmp_path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let write_result = (|| -> io::Result<()> {
        let mut file = options.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, &target)
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(publish_error(error));
    }
    Ok(())
}

fn publish_model_handoff(
    root: &Path,
    observed: &ObservedModel,
    json: &str,
    markdown: &str,
) -> Result<(), PreflightError> {
    let semctx = root.join(".semctx");
    check_entry_no_link(&semctx, true)?;
    let semantic = semctx.join("semantic");
    check_entry_no_link(&semantic, true)?;
    let working = semctx.join("working");
    if !check_entry_no_link(&working, true)? {
        fs::create_dir_all(&working).map_err(publish_error)?;
    }
    check_entry_no_link(&working.join("handoff.json"), false)?;
    check_entry_no_link(&working.join("handoff.md"), false)?;
    if !observed.still_matches(root) {
        return Err(publish_error(io::Error::other(
            "handoff inputs changed before publication",
        )));
    }
    write_atomic_no_follow(&working, "handoff.json", json.as_bytes())?;
    if !observed.still_matches(root) {
        return Err(publish_error(io::Error::other(
            "handoff inputs changed before markdown publication",
        )));
    }
    write_atomic_no_follow(&working, "handoff.md", markdown.as_bytes())
}

fn capsule(note: &str) -> Option<Value> {
    let now = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let mut capsule = json!({
        "version": 1,
        "createdAt": now,
        "touchedInvariants": [],
        "proofsObtained": [],
        "pendingProofs": [],
        "activeAssumptions": [],
        "exploredLinks": [],
        "openUnknowns": [],
        "nextValidations": [],
    });
    if !note.is_empty() {
        capsule["note"] = json!(note);
    }
    Some(capsule)
}

#[cfg(any(
    all(unix, feature = "unix-mcp-legacy-handoff-proof"),
    all(windows, feature = "windows-mcp-legacy-handoff-proof")
))]
pub(crate) fn capture_mcp(
    root: &std::path::Path,
    note: &str,
    cancellation: &semctx_mcp_stdio::Cancellation,
) -> Result<Value, PreflightError> {
    let (capsule, observed) = build_capsule(root, note)?;
    let json = serde_json::to_string_pretty(&capsule).map_err(|_| PreflightError::Unsupported)?;
    let markdown = render(&capsule).ok_or(PreflightError::Unsupported)?;
    if let Some(observed) = observed {
        let mut published = false;
        let mut captured_err: Option<PreflightError> = None;
        let outcome = cancellation.publish_if_active(&mut || {
            match publish_model_handoff(root, &observed, &format!("{json}\n"), &markdown) {
                Ok(()) => {
                    published = true;
                    Ok(())
                }
                Err(error) => {
                    captured_err = Some(error);
                    Err(io::Error::other("handoff publication failed"))
                }
            }
        });
        if let Some(error) = captured_err {
            return Err(error);
        }
        match outcome {
            Some(Ok(())) if published => return Ok(capsule),
            Some(Err(error)) => return Err(publish_error(error)),
            _ => return Err(publish_error(io::Error::from(io::ErrorKind::Interrupted))),
        }
    }
    #[cfg(unix)]
    use crate::change_open::publish_first_handoff_cutoff;
    #[cfg(windows)]
    use windows::publish_first_handoff_cutoff;
    publish_first_handoff_cutoff(root, &format!("{json}\n"), &markdown, |publish| {
        cancellation
            .publish_if_active(publish)
            .unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::Interrupted)))
    })?;
    Ok(capsule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_preserves_rust_anchor_and_open_unknown_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let semantic = root.join(".semctx/semantic");
        let working = root.join(".semctx/working");
        fs::create_dir_all(semantic.join("changes")).unwrap();
        fs::create_dir_all(&working).unwrap();
        let anchor = "sym:function:domain/src/reservation.rs:confirm";
        fs::write(
            semantic.join("unknowns.sem"),
            "unknown unknown.rust-impact\n  statement: Unobserved\n  status: declared\n  provenance: author\n",
        )
        .unwrap();
        let change = format!(
            "change change.rust-impact\n  statement: Rust handoff\n  status: active\n  provenance: author\n  unknown: unknown.rust-impact\n  link: {anchor}\n"
        );
        fs::write(semantic.join("changes/change.rust-impact.sem"), &change).unwrap();
        fs::write(working.join("active-change.sem"), &change).unwrap();

        let (capsule, observed) = build_capsule(&root, "check").ok().unwrap();
        let observed = observed.expect("non-empty model must retain observed handle");
        assert_eq!(capsule["activeChangeId"], "change.rust-impact");
        assert_eq!(capsule["exploredLinks"], json!([anchor]));
        assert_eq!(capsule["openUnknowns"], json!(["unknown.rust-impact"]));
        assert_eq!(capsule["note"], "check");
        let json_text = serde_json::to_string_pretty(&capsule).unwrap();
        let markdown = render(&capsule).unwrap();
        assert!(
            publish_model_handoff(&root, &observed, &format!("{json_text}\n"), &markdown)
                .is_ok()
        );
        let resumed = crate::semantic_resume::mcp_report(&root).unwrap();
        assert_eq!(resumed["exploredLinks"], json!([anchor]));
        assert_eq!(resumed["openUnknowns"], json!(["unknown.rust-impact"]));

        #[cfg(unix)]
        {
            fs::remove_file(working.join("handoff.json")).unwrap();
            std::os::unix::fs::symlink(
                root.join("outside.json"),
                working.join("handoff.json"),
            )
            .unwrap();
            assert!(matches!(
                publish_model_handoff(&root, &observed, "{}\n", "# h\n"),
                Err(PreflightError::Named { .. })
            ));
        }
    }
}
