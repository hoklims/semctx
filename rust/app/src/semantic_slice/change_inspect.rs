use super::{ModelError, ObservedModel, source_tree, values};
use crate::{
    control_explain_cli::{control_error, refuse},
    index_v2_shared, readiness,
};
use semctx_cli_args::parse_args;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

const ACTIVE: &str = ".semctx/working/active-change.sem";

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["change", "inspect", rest @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let Some(raw) = rest.first() else {
        return Some(refuse("usage: semctx change inspect <id>", None));
    };
    let id = change_id(raw)?;
    let Some(id) = id else {
        return Some(refuse(&format!("invalid change id: {raw}"), None));
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    let observed_root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    let observed = match ObservedModel::read(&observed_root) {
        Ok(model) => model,
        Err(ModelError::InvalidActive) => return invalid_active(&root, &observed_root),
        Err(ModelError::Unsupported) => return None,
    };
    let change = observed.model.changes.get(&id);
    if !observed.still_matches(&observed_root) {
        return None;
    }
    let Some(change) = change else {
        let label = index_v2_shared::paint("ERROR", 31, index_v2_shared::color_enabled());
        eprintln!("{label} no change contract \"{id}\"");
        return Some(1);
    };
    if args.flag_bool("json") {
        println!("{change:#}");
    } else {
        let rendered = render(change)?;
        println!(
            "\n{}\n{rendered}",
            index_v2_shared::paint(&id, 1, index_v2_shared::color_enabled())
        );
    }
    Some(0)
}

pub(crate) fn change_id(raw: &str) -> Option<Option<String>> {
    let id = if [
        "change.",
        "goal.",
        "invariant.",
        "decision.",
        "assumption.",
        "unknown.",
        "evidence.",
        "proof.",
    ]
    .iter()
    .any(|prefix| raw.starts_with(prefix))
    {
        raw.to_owned()
    } else {
        if !raw.is_ascii() {
            return None;
        }
        let body = raw
            .split('.')
            .map(|segment| {
                segment
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("-")
                    .to_ascii_lowercase()
                    .chars()
                    .take(60)
                    .collect::<String>()
            })
            .filter(|segment| !segment.is_empty() && segment != "empty")
            .collect::<Vec<_>>()
            .join(".");
        format!("change.{}", if body.is_empty() { "unnamed" } else { &body })
    };
    let valid = id.strip_prefix("change.").is_some_and(|body| {
        let endpoint = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        body.as_bytes().first().is_some_and(endpoint)
            && body.as_bytes().last().is_some_and(endpoint)
            && body
                .bytes()
                .all(|byte| endpoint(&byte) || matches!(byte, b'-' | b'.'))
    });
    Some(valid.then_some(id))
}

pub(super) fn invalid_active(root: &Path, observed_root: &Path) -> Option<i32> {
    let inputs = source_tree::capture(observed_root).ok()?;
    if !inputs.active.as_deref()?.lines().all(|line| {
        let line = line.trim();
        line.is_empty() || line.starts_with('#')
    }) || source_tree::capture(observed_root).ok().as_ref() != Some(&inputs)
    {
        return None;
    }
    let path: PathBuf = root
        .join(ACTIVE)
        .components()
        .filter(|component| *component != Component::CurDir)
        .collect();
    Some(control_error(
        "CONFIG_INVALID",
        "active-change pointer is malformed",
        Some(&json!({"path": path.to_str()?, "state": "invalid", "diagnostics": []})),
        1,
    ))
}

pub(super) fn render(change: &Value) -> Option<String> {
    let mut output = format!(
        "Δ {}  [{}]\n  statement: {}",
        change["id"].as_str()?,
        change["lifecycle"].as_str()?,
        change["statement"].as_str()?
    );
    for (field, label) in [
        ("serves", "→ serves"),
        ("preserves", "→ preserves"),
        ("requiresEvidence", "→ requires_evidence"),
        ("openUnknowns", "?"),
    ] {
        for value in sorted(super::strings(change, field).collect()) {
            write!(output, "\n  {label} {value}").ok()?;
        }
    }
    let links = values(change, "repositoryLinks")
        .map(|link| {
            let reference = link["ref"].as_str()?;
            Some(if link["kind"] == "file" {
                format!("file:{reference}")
            } else {
                reference.to_owned()
            })
        })
        .collect::<Option<Vec<_>>>()?;
    for link in sorted(links) {
        write!(output, "\n  ↳ link {link}").ok()?;
    }
    let tags = sorted(super::strings(change, "tags").collect());
    if !tags.is_empty() {
        write!(output, "\n  # {}", tags.join(", ")).ok()?;
    }
    Some(output)
}

fn sorted<T: AsRef<str>>(mut values: Vec<T>) -> Vec<T> {
    values.sort_by(|left, right| super::compare_semantic_text(left.as_ref(), right.as_ref()));
    values
}
