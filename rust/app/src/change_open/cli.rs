use std::ffi::OsString;

use serde_json::json;

use super::{PreflightError, publish_first, refuse};
use crate::index_v2_shared::{color_enabled, paint};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let [change, open, id, rest @ ..] = args else {
        return None;
    };
    if change != "change" || open != "open" {
        return None;
    }
    let (explicit_root, remaining) = extract_root(rest)?;
    let rest = remaining.as_slice();
    let (statement, rest) = match rest {
        [flag, statement, rest @ ..] if flag == "--statement" => (Some(statement), rest),
        [] => (None, rest),
        [flag, ..] if cfg!(windows) && flag != "--statement" => (None, rest),
        _ => return None,
    };
    let (lifecycle, json_output) = match rest {
        [output] if output == "--json" => ("active", true),
        [draft, output] if draft == "--draft" && output == "--json" => ("draft", true),
        [] if cfg!(windows) => ("active", false),
        [draft] if cfg!(windows) && draft == "--draft" => ("draft", false),
        _ => return None,
    };
    let id = id.to_str()?;
    if [
        "goal.",
        "invariant.",
        "decision.",
        "assumption.",
        "unknown.",
        "evidence.",
        "proof.",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
    {
        return Some(refuse(
            "INVALID_TASK_INPUT",
            &format!("invalid change id: {id}"),
            None,
        ));
    }
    let slug = slug(id)?;
    let statement = match statement {
        Some(statement) => statement.to_str()?,
        None => "TODO: describe the change",
    };
    if !ordinary_statement(statement) {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    let root = match explicit_root {
        Some(root) if root.is_absolute() => root.to_path_buf(),
        Some(root) => cwd.join(root),
        None => cwd,
    };
    let id = format!("change.{slug}");
    let filename = format!("{id}.sem");
    let relative = format!(".semctx/semantic/changes/{filename}");
    let path = root
        .join(".semctx")
        .join("semantic")
        .join("changes")
        .join(&filename);
    let response = json!({
        "opened": id,
        "lifecycle": lifecycle,
        "file": path.to_str()?,
        "contract": {
            "id": id, "statement": statement, "lifecycle": lifecycle, "provenance": "author",
            "sourceRefs": [{"file": relative, "line": 1}],
            "serves": [], "preserves": [], "requiresEvidence": [], "openUnknowns": [],
            "repositoryLinks": [], "tags": [],
        },
    });
    let text = format!(
        "change {id}\n  statement: {statement}\n  status: {lifecycle}\n  provenance: author\n"
    );
    #[cfg(windows)]
    let published = publish_first(&root, &filename, &text, explicit_root);
    #[cfg(not(windows))]
    let published = publish_first(&root, &filename, &text);
    match published {
        Ok(()) => {
            if json_output {
                println!("{response:#}");
            } else {
                let color = color_enabled();
                println!(
                    "{} opened change {} [{lifecycle}]",
                    paint("OK", 32, color),
                    paint(&id, 1, color)
                );
                println!("Δ {id}  [{lifecycle}]\n  statement: {statement}");
                println!(
                    "{}",
                    paint(
                        &format!("\nNext: semctx semantic slice --change {id} --format agent"),
                        2,
                        color
                    ),
                );
            }
            Some(0)
        }
        Err(PreflightError::Unsupported) => None,
        Err(PreflightError::Named { message, details }) => {
            Some(refuse("CONFIG_INVALID", &message, Some(&details)))
        }
        Err(PreflightError::Publication(error)) => {
            eprintln!("{} Error: {error}", paint("ERROR", 31, color_enabled()));
            Some(1)
        }
    }
}

#[cfg(windows)]
fn extract_root(args: &[OsString]) -> Option<(Option<&std::path::Path>, Vec<OsString>)> {
    use std::path::{Component, Path, Prefix};

    let mut args = args.iter();
    let mut root = None;
    let mut remaining = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--root" {
            let path = Path::new(args.next()?);
            if root.is_some()
                || !path.is_absolute()
                || !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
            {
                return None;
            }
            root = Some(path);
        } else {
            remaining.push(arg.clone());
            if arg == "--statement" {
                remaining.push(args.next()?.clone());
            }
        }
    }
    Some((root, remaining))
}

#[cfg(not(windows))]
fn extract_root(args: &[OsString]) -> Option<(Option<&std::path::Path>, Vec<OsString>)> {
    use std::path::Path;

    let mut args = args.iter();
    let mut root = None;
    let mut remaining = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--root" {
            let raw = args.next()?;
            let text = raw.to_str()?;
            let path = Path::new(raw);
            if root.is_some()
                || text.is_empty()
                || text.starts_with('-')
                || !crate::readiness::ordinary_path(path)
            {
                return None;
            }
            root = Some(path);
        } else {
            remaining.push(arg.clone());
            if arg == "--statement" {
                remaining.push(args.next()?.clone());
            }
        }
    }
    Some((root, remaining))
}

pub(super) fn slug(id: &str) -> Option<&str> {
    let slug = id.strip_prefix("change.").unwrap_or(id);
    (slug.len() <= 80
        && slug
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-')))
    .then_some(slug)
}

pub(super) fn ordinary_statement(statement: &str) -> bool {
    !statement.is_empty()
        && statement == statement.trim()
        && !statement.starts_with('-')
        && !statement.chars().any(char::is_control)
}
