use semctx_index_snapshot::{checkpointed_database_path, decode_sql_fact_rows};
use semctx_index_write::{capture_index_generation, save_index_task_frame};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::Path;

const MODES: [(&str, &[&str]); 7] = [
    (
        "security",
        &[
            "security",
            "vulnerab",
            "auth",
            "exploit",
            "injection",
            "xss",
            "csrf",
        ],
    ),
    (
        "performance",
        &[
            "performance",
            "slow",
            "latency",
            "throughput",
            "optimize",
            "optimise",
        ],
    ),
    (
        "migration",
        &["migrate", "migration", "upgrade", "port to", "move to"],
    ),
    (
        "refactor",
        &["refactor", "clean up", "restructure", "rename", "extract"],
    ),
    ("audit", &["audit", "review", "assess", "inventory"]),
    (
        "bugfix",
        &[
            "fix",
            "bug",
            "incorrect",
            "wrong",
            "broken",
            "regression",
            "race",
        ],
    ),
    (
        "feature",
        &[
            "add",
            "implement",
            "support",
            "introduce",
            "new feature",
            "enable",
        ],
    ),
];
const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = semctx_cli_args::parse_args(&tokens);
    if args.positionals() != ["task", "create"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "text" | "root" | "mode" | "json"))
    {
        return None;
    }
    let Some(text) = args.flag_string("text") else {
        eprintln!(
            "{} [INVALID_TASK_INPUT] provide --from-file <path> or --text \"...\"",
            label("ERROR", 31)
        );
        return Some(1);
    };
    let root = Path::new(
        args.flag_string("root")
            .filter(|root| !root.is_empty())
            .unwrap_or("."),
    );
    if !crate::readiness::ordinary_path(root) {
        return None;
    }
    let database = checkpointed_database_path(root).ok()?;
    let index = capture_index_generation(&database).ok()?;
    let rows = index.raw_repository_rows().ok()?;
    let facts = decode_sql_fact_rows(rows.nodes, rows.edges, rows.evidence, rows.claims).ok()?;
    let invariants: Vec<_> = facts["graph"]["nodes"]
        .as_array()?
        .iter()
        .filter(|node| node["kind"] == "invariant")
        .filter_map(|node| node["name"].as_str())
        .collect();
    let mode = args.flag_string("mode");
    let valid_mode = mode.filter(|mode| MODES.iter().any(|(known, _)| known == mode));
    let now = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let frame = extract(text, valid_mode, &invariants, &now);
    if let Some(invalid) = mode.filter(|_| valid_mode.is_none()) {
        eprintln!(
            "{} ignoring invalid --mode \"{invalid}\"",
            label("WARN", 33)
        );
    }
    if let Err(error) = save_index_task_frame(&database, &index, &frame) {
        eprintln!("{} could not save task frame: {error}", label("ERROR", 31));
        return Some(1);
    }
    if args.flag_bool("json") {
        println!("{frame:#}");
    } else {
        print_console(&frame);
    }
    Some(0)
}

fn print_console(frame: &Value) {
    let id = frame["id"].as_str().unwrap_or_default();
    let mode = frame["mode"].as_str().unwrap_or_default();
    println!(
        "{} created task {} (mode={mode})\n\n{}",
        label("OK", 32),
        label(id, 1),
        label("Resolved frame", 1),
    );
    for (name, field) in [
        ("capabilities", "capabilities"),
        ("invariants", "hardInvariants"),
        ("bounded ctx", "boundedContexts"),
    ] {
        let members = frame[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let display = if members.is_empty() {
            label("none", 2)
        } else {
            members
        };
        println!("  {name:15}: {display}");
    }
    let hypotheses = frame["hypotheses"].as_array().map_or(0, Vec::len);
    println!("  hypotheses     : {hypotheses}\n");
    println!(
        "{}",
        label(&format!("Next: semctx context prepare {id}"), 2)
    );
}

fn label(text: &str, color: u8) -> String {
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{color}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn extract(text: &str, mode: Option<&str>, invariants: &[&str], now: &str) -> Value {
    let lower = text.to_lowercase();
    let mode = mode.unwrap_or_else(|| {
        MODES
            .iter()
            .find(|(_, words)| words.iter().any(|word| lower.contains(word)))
            .map_or("feature", |(mode, _)| mode)
    });
    let tokenize = |character: char| !character.is_ascii_alphanumeric();
    let task_tokens: Vec<_> = lower
        .split(tokenize)
        .filter(|word| !word.is_empty())
        .collect();
    let mut matched = Vec::new();
    for name in invariants {
        if name
            .split(tokenize)
            .filter(|word| word.len() >= 4)
            .any(|word| task_tokens.iter().any(|token| token.starts_with(word)))
        {
            let name = name.trim_matches(|character| {
                matches!(character, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
            });
            if !matched.contains(&name) {
                matched.push(name);
            }
        }
    }
    let hash = text.encode_utf16().fold(0x811c9dc5u32, |hash, code| {
        (hash ^ u32::from(code)).wrapping_mul(0x01000193)
    });
    json!({
        "id": format!("task:{hash:08x}"), "rawTask": text, "mode": mode,
        "capabilities": [], "observedBehavior": [], "expectedBehavior": [], "boundedContexts": [],
        "hardInvariants": matched, "softConstraints": [], "acceptanceEvidence": [], "nonGoals": [],
        "riskSurfaces": [], "hypotheses": [], "createdAt": now,
    })
}
