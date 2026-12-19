use super::{compare_semantic_text, parse_document, source_tree, string, strings, values};
use crate::{
    control_explain_cli::control_error,
    index_v2_shared::{color_enabled, paint},
    readiness,
};
use semantic_dsl_native::scan_semantic_blocks;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::PathBuf;

const RELATION_ORDER: &[&str] = &[
    "implements",
    "preserves",
    "serves",
    "justifies",
    "depends_on",
    "requires_evidence",
    "proved_by",
    "risks",
    "contradicts",
    "supersedes",
];

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["semantic", "format"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "check"))
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) => {
            let path = PathBuf::from(root);
            let normalized: PathBuf = path.components().collect();
            if !path.is_absolute() || normalized.as_os_str() != path.as_os_str() {
                return None;
            }
            path
        }
        None => std::env::current_dir().ok()?,
    };
    if !readiness::ordinary_path(&root) || root.parent().is_none() {
        return None;
    }
    let root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    let sources = source_tree::capture_versioned(&root).ok()?;
    let mut outcomes = Vec::new();
    let mut invalid = Vec::new();
    for (file, before) in &sources {
        let Some(blocks) = parse_document(file, before) else {
            invalid.push(json!({"file": file, "diagnostic": unknown_header(file, before)?}));
            continue;
        };
        if blocks.iter().any(|(_, block)| super::has_empty_link(block)) {
            return None;
        }
        let skipped = blocks.is_empty();
        let changed = !skipped && canonical_source(blocks) != *before;
        outcomes.push(json!({"file":file, "changed":changed, "skipped":skipped}));
    }
    if source_tree::capture_versioned(&root).ok().as_ref() != Some(&sources) {
        return None;
    }
    if !invalid.is_empty() {
        return Some(control_error(
            "CONFIG_INVALID",
            "semantic source contains errors and cannot be formatted",
            Some(&json!({"invalid":invalid})),
            1,
        ));
    }
    if args.flag_bool("json") {
        println!("{:#}", json!({"write":false, "outcomes":outcomes}));
    } else {
        render(&outcomes);
    }
    Some(0)
}

fn unknown_header(file: &str, source: &str) -> Option<Value> {
    let header = source.strip_suffix('\n').unwrap_or(source);
    if header.is_empty()
        || !header.is_ascii()
        || header.contains(['\n', '\r', '\t'])
        || header.starts_with(' ')
    {
        return None;
    }
    let scanned = scan_semantic_blocks(&[header.to_owned()], file, &[]);
    let [diagnostic] = scanned["diagnostics"].as_array()?.as_slice() else {
        return None;
    };
    (diagnostic["severity"] == "error"
        && string(diagnostic, "message").starts_with("unknown block kind \"")
        && !header.starts_with("relation "))
    .then(|| diagnostic.clone())
}

pub(super) fn canonical_source(mut blocks: Vec<(bool, Value)>) -> String {
    blocks.sort_by(|(left_change, left), (right_change, right)| {
        left_change
            .cmp(right_change)
            .then_with(|| compare_semantic_text(string(left, "id"), string(right, "id")))
    });
    let text = blocks
        .iter()
        .map(|(change, block)| canonical_block(*change, block))
        .collect::<Vec<_>>()
        .join("\n\n");
    format!("{text}\n")
}

#[cfg(any(
    all(unix, feature = "unix-change-update-proof"),
    all(windows, feature = "windows-mcp-change-update-proof")
))]
pub(super) fn canonical_change_source(contract: &Value) -> String {
    format!("{}\n", canonical_block(true, contract))
}

fn canonical_block(change: bool, block: &Value) -> String {
    let kind = if change {
        "change"
    } else {
        string(block, "kind")
    };
    let mut lines = vec![
        format!("{kind} {}", string(block, "id")),
        format!("  statement: {}", string(block, "statement")),
        format!(
            "  status: {}",
            string(block, if change { "lifecycle" } else { "status" })
        ),
        format!("  provenance: {}", string(block, "provenance")),
    ];
    let mut append = |key, mut items: Vec<String>| {
        items.sort_by(|left, right| compare_semantic_text(left, right));
        lines.extend(items.into_iter().map(|item| format!("  {key}: {item}")));
    };
    if change {
        for (field, key) in [
            ("serves", "serves"),
            ("preserves", "preserves"),
            ("requiresEvidence", "requires_evidence"),
            ("openUnknowns", "unknown"),
        ] {
            append(key, strings(block, field).map(str::to_owned).collect());
        }
    } else {
        for &kind in RELATION_ORDER {
            append(
                kind,
                values(block, "relations")
                    .filter(|relation| relation["kind"] == kind)
                    .map(|relation| string(relation, "to").to_owned())
                    .collect(),
            );
        }
    }
    append(
        "link",
        values(block, "repositoryLinks")
            .map(|link| {
                let reference = string(link, "ref");
                if link["kind"] == "file" {
                    format!("file:{reference}")
                } else {
                    reference.to_owned()
                }
            })
            .collect(),
    );
    append("tag", strings(block, "tags").map(str::to_owned).collect());
    lines.join("\n")
}

fn render(outcomes: &[Value]) {
    let color = color_enabled();
    println!(
        "\n{}",
        paint(
            "semantic format — preview (pass --write to apply)",
            1,
            color
        )
    );
    for outcome in outcomes {
        let (mark, code) = if outcome["skipped"] == true {
            ("skip    ", 2)
        } else if outcome["changed"] == true {
            ("would fmt", 33)
        } else {
            ("ok      ", 2)
        };
        println!("  {} {}", paint(mark, code, color), string(outcome, "file"));
    }
    println!();
    let changed = outcomes
        .iter()
        .filter(|outcome| outcome["changed"] == true)
        .count();
    if changed == 0 {
        println!("{} already canonical", paint("OK", 32, color));
    } else {
        println!(
            "{}",
            paint(
                &format!(
                    "{changed} file(s) would change. Canonical form omits comments; comment-only files are left as-is."
                ),
                2,
                color
            )
        );
    }
}
