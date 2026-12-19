use std::ffi::OsString;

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
use crate::semantic_resume::render;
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
    let capsule = capsule(note)?;
    let json = serde_json::to_string_pretty(&capsule).ok()?;
    let markdown = render(&capsule)?;
    let color = color_enabled();
    match publish_first_handoff(&root, &format!("{json}\n"), &markdown) {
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
    use std::io;
    let capsule = capsule(note).ok_or(PreflightError::Unsupported)?;
    let json = serde_json::to_string_pretty(&capsule).map_err(|_| PreflightError::Unsupported)?;
    let markdown = render(&capsule).ok_or(PreflightError::Unsupported)?;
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
