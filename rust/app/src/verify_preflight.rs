use semctx_cli_args::parse_args;
use std::ffi::OsString;
use std::io::{self, IsTerminal};

pub enum Preflight {
    Plan {
        head: &'static str,
        source: &'static str,
        format: String,
        fail_on: String,
    },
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
                head,
                source,
                format,
                fail_on,
            } => {
                print!(
                    "\nDry run — no analysis, no artifact, no state change\n  base      : (none)\n  head      : {head}\n  mergeBase : (n/a)\n  range     : {source}\n  format    : {format}\n  fail-on   : {fail_on}\n"
                );
                0
            }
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
    if base.is_some() || head.is_some() || output.is_some() {
        return None;
    }

    Some(Preflight::Plan {
        head: default_head,
        source: source_label,
        format: format.to_owned(),
        fail_on: fail_on.to_owned(),
    })
}
