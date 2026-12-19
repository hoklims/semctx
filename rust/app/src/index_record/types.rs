use std::error::Error;
use std::path::{Path, PathBuf};

use semctx_sql_index::{DocumentProjectionError, PreparedIndex};
use semctx_verification_state_native::publish_first;
use serde_json::{Map, Value, json};

use crate::index_v2_shared::{color_enabled, missing, paint as paint_with_color};

pub(crate) const APP_SERVICES: &str =
    include_str!("../../../../packages/app-services/package.json");
pub(crate) const STATE_PATH: &str = ".semctx/verification-state.json";
pub(crate) const DATABASE_PATH: &str = ".semctx/semctx.db";
pub(crate) const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) enum Outcome {
    Indexed {
        payload: Value,
        json: bool,
        stale_baseline: bool,
        default_base: String,
    },
    Recorded {
        payload: Value,
        destination: PathBuf,
        json: bool,
    },
    Rebuilt(String),
    #[cfg(all(unix, feature = "native-only"))]
    MarkdownIncumbentRefused(String),
    #[cfg(all(unix, feature = "sql-python-first-record-preview"))]
    MixedRefused(String),
    #[cfg(all(any(unix, windows), feature = "native-only"))]
    UntrackedInput(Vec<String>),
    ConflictingFacts(DocumentProjectionError),
}

pub(crate) enum Baseline {
    Absent,
    #[cfg(any(unix, windows))]
    Existing(semctx_verification_state_native::PriorBaseline),
}

impl Baseline {
    pub(crate) fn capture(root: &Path) -> Option<Self> {
        if missing(&root.join(STATE_PATH)) {
            return Some(Self::Absent);
        }
        #[cfg(any(unix, windows))]
        return semctx_verification_state_native::capture_baseline(root)
            .ok()
            .map(Self::Existing);
        #[cfg(not(any(unix, windows)))]
        None
    }

    pub(crate) fn capture_replaceable(root: &Path) -> Option<Self> {
        if missing(&root.join(STATE_PATH)) {
            return Some(Self::Absent);
        }
        #[cfg(any(unix, windows))]
        return semctx_verification_state_native::capture_replaceable_baseline(root)
            .ok()
            .map(Self::Existing);
        #[cfg(not(any(unix, windows)))]
        None
    }

    pub(crate) fn still_matches(&self, root: &Path) -> bool {
        match (self, Self::capture(root)) {
            (Self::Absent, Some(Self::Absent)) => true,
            #[cfg(any(unix, windows))]
            (Self::Existing(prior), Some(Self::Existing(current))) => {
                prior.bytes() == current.bytes()
            }
            _ => false,
        }
    }

    pub(crate) fn write(&self, root: &Path, input: &str) -> std::io::Result<()> {
        match self {
            Self::Absent => publish_first(root, input),
            #[cfg(any(unix, windows))]
            Self::Existing(prior) => {
                semctx_verification_state_native::replace_baseline(root, prior, input)
            }
        }
    }

    pub(crate) fn is_stale(&self, observed: &Value) -> bool {
        match self {
            Self::Absent => false,
            #[cfg(any(unix, windows))]
            Self::Existing(prior) => {
                serde_json::from_slice::<Value>(prior.bytes()).is_ok_and(|recorded| {
                    ["contentStateHash", "repositoryStateHash"]
                        .iter()
                        .any(|field| recorded[*field] != observed[*field])
                })
            }
        }
    }
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Indexed {
                payload,
                json,
                stale_baseline,
                default_base,
            } => {
                if stale_baseline {
                    eprintln!(
                        "{} The stale verification baseline was preserved. Run semctx index --record to rebuild, verify and record current evidence.",
                        paint("WARN", 33)
                    );
                }
                if json {
                    println!("{payload:#}");
                } else {
                    print_index_summary(&payload);
                    println!(
                        "\n{}",
                        paint(
                            &format!("Next: semctx verify diff --base {default_base}"),
                            2
                        )
                    );
                }
                0
            }
            Self::Recorded {
                payload,
                destination,
                json,
            } => {
                if json {
                    println!("{payload:#}");
                } else {
                    print_recovery(&payload, &destination);
                }
                if payload["verification"]["report"]["verdict"] == "BLOCK" {
                    3
                } else {
                    0
                }
            }
            #[cfg(all(any(unix, windows), feature = "native-only"))]
            Self::UntrackedInput(paths) => {
                eprintln!(
                    "{} [INVALID_TASK_INPUT] --record refuses non-ignored untracked files because working-tree verification cannot analyze them; add, remove, or ignore them first",
                    paint("ERROR", 31),
                );
                println!("{:#}", json!({"untrackedPaths": paths}));
                1
            }
            #[cfg(all(unix, feature = "native-only"))]
            Self::MarkdownIncumbentRefused(error) => {
                eprintln!("semctx: existing Markdown index refused: {error}");
                2
            }
            #[cfg(all(unix, feature = "sql-python-first-record-preview"))]
            Self::MixedRefused(error) => {
                eprintln!("semctx: {error}");
                2
            }
            Self::ConflictingFacts(error) => {
                eprintln!("{} {error}", paint("ERROR", 31));
                1
            }
            Self::Rebuilt(message) => {
                eprintln!(
                    "{} [STORE_ERROR] index rebuilt but evidence was not recorded: {message}",
                    paint("ERROR", 31)
                );
                println!(
                    "{:#}",
                    json!({"indexRebuilt": true, "evidenceRecorded": false, "cause": message})
                );
                1
            }
        }
    }
}

pub(crate) fn index_snapshot(
    prepared: &PreparedIndex,
) -> Result<semctx_index_write::IndexSnapshot, serde_json::Error> {
    let mut rows = prepared.rows.clone();
    rows["metadata"] = json!(prepared.metadata);
    serde_json::from_value(rows)
}

pub(crate) fn recorded_outcome(
    result: Result<Value, Box<dyn Error>>,
    mut payload: Value,
    destination: PathBuf,
    json: bool,
) -> Outcome {
    match result {
        Ok(report) => {
            payload["verification"] = json!({"recorded": true, "report": report});
            Outcome::Recorded {
                payload,
                destination,
                json,
            }
        }
        Err(error) => Outcome::Rebuilt(error.to_string()),
    }
}

fn paint(text: &str, code: u8) -> String {
    paint_with_color(text, code, color_enabled())
}

fn print_index_summary(payload: &Value) {
    let number = |name| paint(&payload[name].to_string(), 1);
    println!(
        "{} indexed {} nodes, {} edges, {} claims",
        paint("OK", 32),
        number("nodes"),
        number("edges"),
        number("claims")
    );
    let seal = payload["freshnessSeal"]["sealHash"]
        .as_str()
        .unwrap_or_default();
    println!("{}", paint(&format!("seal {seal}"), 2));
    println!("{}", paint("TypeScript analysis: 1 worker(s), single", 2));
    for (heading, field) in [
        ("Nodes by kind", "nodeKinds"),
        ("Claims by kind", "claimKinds"),
    ] {
        println!("\n{}", paint(heading, 1));
        if let Some(counts) = payload[field].as_object() {
            let sorted: std::collections::BTreeMap<_, _> = counts.iter().collect();
            for (kind, count) in sorted {
                println!("  {kind:18} {count}");
            }
        }
    }
    if let Some(references) = payload["unresolvedReferences"]
        .as_array()
        .filter(|references| !references.is_empty())
    {
        println!("\n{}", paint("Unresolved authored references", 1));
        eprintln!(
            "{}   {} declared reference(s) name a target this repository does not contain",
            paint("WARN", 33),
            references.len()
        );
        for reference in references {
            println!(
                "{}",
                paint(
                    &format!(
                        "  {} —{}→ {}",
                        reference["from"].as_str().unwrap_or_default(),
                        reference["kind"].as_str().unwrap_or_default(),
                        reference["missing"].as_str().unwrap_or_default()
                    ),
                    2
                )
            );
        }
    }
}

fn print_recovery(payload: &Value, destination: &Path) {
    print_index_summary(payload);
    let report = &payload["verification"]["report"];
    let (label, color, prefix, summary) = match report["verdict"].as_str() {
        Some("BLOCK") => ("BLOCK", 31, "ERROR", "blocking violations present"),
        Some("WARN") => ("WARN", 33, "WARN", "non-blocking warnings present"),
        _ => ("PASS", 32, "OK", "no blocking violations"),
    };
    println!(
        "\n{}\n  verdict: {}",
        paint("Recovery verification", 1),
        paint(label, color)
    );
    if let Some(unknowns) = report["unknowns"]
        .as_array()
        .filter(|entries| !entries.is_empty())
    {
        println!("\n{}", paint("Unknowns", 1));
        for unknown in unknowns.iter().filter_map(Value::as_str) {
            println!("  {} {unknown}", paint("?", 2));
        }
    }
    println!(
        "\n{}",
        paint(
            &format!("recorded verification state -> {}", destination.display()),
            2
        )
    );
    let message = format!("{} evidence recorded — {summary}", paint(prefix, color));
    if label == "PASS" {
        println!("{message}");
    } else {
        eprintln!("{message}");
    }
}

fn count_by_kind(entries: &[Value]) -> Result<Map<String, Value>, Box<dyn Error>> {
    let mut counts = Map::new();
    for entry in entries {
        let kind = entry["kind"]
            .as_str()
            .ok_or("invalid kind in indexed facts")?;
        let count = counts.entry(kind).or_insert(json!(0));
        *count = json!(count.as_u64().ok_or("invalid kind count")? + 1);
    }
    Ok(counts)
}

pub(crate) fn index_payload(
    prepared: &PreparedIndex,
    workers: Value,
) -> Result<Value, Box<dyn Error>> {
    let rows = &prepared.rows;
    let nodes = rows["graph"]["nodes"].as_array().ok_or("missing nodes")?;
    let claims = rows["claims"].as_array().ok_or("missing claims")?;
    let edges = rows["graph"]["edges"].as_array().ok_or("missing edges")?;
    let evidence = rows["evidence"].as_array().ok_or("missing evidence")?;
    Ok(json!({
        "indexed": true, "nodes": nodes.len(), "edges": edges.len(), "evidence": evidence.len(), "claims": claims.len(),
        "nodeKinds": count_by_kind(nodes)?, "claimKinds": count_by_kind(claims)?,
        "unresolvedReferences": rows.get("unresolvedReferences").cloned().unwrap_or_else(|| json!([])),
        "freshnessSeal": prepared.seal, "parallelism": {"requested": workers, "used": 1, "mode": "single"}
    }))
}
