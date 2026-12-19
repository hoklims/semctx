use crate::verify_clean::range;
use semctx_cli_args::{FlagValue, parse_args};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::Path;

pub enum Preflight {
    Plan {
        base: String,
        head: String,
        merge_base: String,
        source: String,
        format: String,
        fail_on: String,
    },
    GitRefusal(range::Refusal),
    Refusal {
        code: &'static str,
        message: String,
        detail: (&'static str, String),
    },
}

impl Preflight {
    pub fn write(self) -> i32 {
        match self {
            Self::Plan {
                base,
                head,
                merge_base,
                source,
                format,
                fail_on,
            } => {
                print!(
                    "\nDry run — no analysis, no artifact, no state change\n  base      : {base}\n  head      : {head}\n  mergeBase : {merge_base}\n  range     : {source}\n  format    : {format}\n  fail-on   : {fail_on}\n"
                );
                0
            }
            Self::GitRefusal(refusal) => refusal.outcome().write(),
            Self::Refusal {
                code,
                message,
                detail: (key, value),
            } => {
                eprintln!("ERROR [{code}] {message}");
                println!("{:#}", serde_json::json!({key: value}));
                1
            }
        }
    }

    fn invalid_input(message: impl Into<String>, key: &'static str, value: &str) -> Self {
        Self::Refusal {
            code: "INVALID_TASK_INPUT",
            message: message.into(),
            detail: (key, value.to_owned()),
        }
    }
}

pub fn evaluate(args: &[OsString]) -> Option<Preflight> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if !matches!(args.positionals(), ["verify", "diff", ..])
        || args.flag_bool("help")
        || (io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none())
    {
        return None;
    }

    let format = args
        .flag_string("format")
        .unwrap_or(if args.flag_bool("json") {
            "json"
        } else {
            "text"
        });
    if !matches!(format, "text" | "json" | "github") {
        return Some(Preflight::invalid_input(
            format!("--format must be text|json|github, got \"{format}\""),
            "format",
            format,
        ));
    }
    let fail_on = if args.flag_bool("strict") {
        "warn"
    } else {
        args.flag_string("fail-on").unwrap_or("block")
    };
    if !matches!(fail_on, "block" | "warn" | "none") {
        return Some(Preflight::invalid_input(
            format!("--fail-on must be block|warn|none, got \"{fail_on}\""),
            "failOn",
            fail_on,
        ));
    }

    let base = args.flag_string("base");
    let (source_kind, source_label, default_head) = if base.is_some() {
        ("range", "", "HEAD")
    } else if args.flag_string("from-file").is_some() {
        ("file", "from-file", "(from-file)")
    } else if args.flag_bool("staged") {
        ("staged", "staged changes", "HEAD")
    } else {
        ("working-tree", "working tree", "HEAD")
    };

    let output = args.flag_string("output");
    if args.flag_bool("record") {
        if source_kind != "working-tree" {
            return Some(Preflight::invalid_input(
                "--record is only valid for the current working tree; range, staged, and file inputs cannot authorize it",
                "sourceKind",
                source_kind,
            ));
        }
        if let Some(output) = output {
            return Some(Preflight::invalid_input(
                "--record cannot be combined with --output because writing the report would change the verified working state",
                "outputPath",
                output,
            ));
        }
    }
    if !args.flag_bool("dry-run") {
        return None;
    }

    let head = args.flag_string("head");
    for (role, reference) in [("head", head), ("base", base)] {
        if let Some(reference) = reference.filter(|reference| reference.starts_with('-')) {
            return Some(Preflight::Refusal {
                code: "GIT_ERROR",
                message: format!(
                    "invalid {role} ref \"{reference}\": refs must not start with \"-\""
                ),
                detail: (role, reference.to_owned()),
            });
        }
    }
    if output.is_some() {
        return None;
    }
    let (base, head, merge_base, source) = if base.is_some() || head.is_some() {
        if !matches!(args.positionals(), ["verify", "diff"])
            || !args.duplicate_flags().is_empty()
            || args.flags().iter().any(|(name, value)| match *name {
                "dry-run" | "staged" | "json" | "strict" | "record" => *value != FlagValue::Present,
                "base" | "head" | "format" | "fail-on" | "root" => args.flag_string(name).is_none(),
                _ => true,
            })
            || crate::index_v2_shared::color_enabled()
        {
            return None;
        }
        let root = Path::new(args.flag_string("root").unwrap_or("."));
        if !root.is_dir() || !crate::readiness::ordinary_path(root) {
            return None;
        }
        let head = head.unwrap_or("HEAD");
        if !ordinary_ref(head) || base.is_some_and(|base| !ordinary_ref(base)) {
            return None;
        }
        range::require_local_history(root)?;
        if let Some(base) = base {
            match range::resolve_anchors(root, base, head)? {
                Ok(anchors) => {
                    let source = format!("{}..{}", &anchors.merge_base[..12], &anchors.head[..12]);
                    (base.to_owned(), head.to_owned(), anchors.merge_base, source)
                }
                Err(refusal) => return Some(Preflight::GitRefusal(refusal)),
            }
        } else {
            if let Err(refusal) = range::resolve(root, head, "head")? {
                return Some(Preflight::GitRefusal(refusal));
            }
            (
                "(none)".to_owned(),
                head.to_owned(),
                "(n/a)".to_owned(),
                source_label.to_owned(),
            )
        }
    } else {
        (
            "(none)".to_owned(),
            default_head.to_owned(),
            "(n/a)".to_owned(),
            source_label.to_owned(),
        )
    };

    Some(Preflight::Plan {
        base,
        head,
        merge_base,
        source,
        format: format.to_owned(),
        fail_on: fail_on.to_owned(),
    })
}

pub(crate) fn ordinary_ref(reference: &str) -> bool {
    !reference.is_empty()
        && reference.len() <= 1024
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-' | b'.'))
}
