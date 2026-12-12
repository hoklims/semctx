use crate::PackError;
use serde::Deserialize;
use serde_json::Value;

pub struct ContextPackArtifacts {
    pub file_stem: String,
    pub database_payload: String,
    pub json: String,
    pub markdown: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderInput<'a> {
    #[serde(borrow)]
    task_frame: Task<'a>,
    #[serde(borrow)]
    meta: Meta<'a>,
    generated_at: &'a str,
    #[serde(borrow)]
    hard_constraints: Vec<Claim<'a>>,
    #[serde(borrow)]
    authoritative_claims: Vec<Claim<'a>>,
    #[serde(borrow)]
    recommended_reads: Vec<Read<'a>>,
    #[serde(borrow)]
    impact_paths: Vec<ImpactPath<'a>>,
    #[serde(borrow)]
    relevant_tests: Vec<RelevantTest<'a>>,
    #[serde(borrow)]
    contradictions: Vec<Claim<'a>>,
    #[serde(borrow)]
    unknowns: Vec<&'a str>,
    #[serde(borrow)]
    verification_plan: Plan<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Task<'a> {
    id: &'a str,
    mode: &'a str,
    raw_task: &'a str,
    #[serde(borrow)]
    capabilities: Vec<&'a str>,
    #[serde(borrow)]
    bounded_contexts: Vec<&'a str>,
    #[serde(borrow)]
    hard_invariants: Vec<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta<'a> {
    task_id: &'a str,
    question_kind: &'a str,
    deterministic: bool,
    generator: &'a str,
    #[serde(borrow)]
    candidate_providers: Vec<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claim<'a> {
    kind: &'a str,
    verification_status: &'a str,
    authority: f64,
    statement: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Read<'a> {
    path: &'a str,
    reason: &'a str,
    priority: &'a str,
    #[serde(borrow)]
    evidence_ids: Vec<&'a str>,
}

#[derive(Deserialize)]
struct ImpactPath<'a> {
    description: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelevantTest<'a> {
    name: &'a str,
    file_path: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan<'a> {
    #[serde(borrow)]
    steps: Vec<Step<'a>>,
    #[serde(borrow)]
    required_tests: Vec<&'a str>,
}

#[derive(Deserialize)]
struct Step<'a> {
    kind: &'a str,
    description: &'a str,
    command: Option<&'a str>,
}

pub fn render_context_pack(pack: &Value) -> Result<ContextPackArtifacts, PackError> {
    let source = RenderInput::deserialize(pack).map_err(|_| PackError::UnsupportedPack)?;
    let hash = source
        .task_frame
        .id
        .strip_prefix("task:")
        .filter(|hash| {
            hash.len() == 8
                && hash
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or(PackError::UnsupportedPack)?;
    if source.meta.task_id != source.task_frame.id {
        return Err(PackError::UnsupportedPack);
    }
    let markdown = markdown(&source)?;
    let database_payload = serde_json::to_string(pack).map_err(|_| PackError::UnsupportedPack)?;
    let json = serde_json::to_string_pretty(pack).map_err(|_| PackError::UnsupportedPack)? + "\n";
    Ok(ContextPackArtifacts {
        file_stem: format!("task_{hash}"),
        database_payload,
        json,
        markdown,
    })
}

pub fn render_context_console(
    pack: &Value,
    file_stem: &str,
    json_path: &str,
    color: bool,
) -> Result<String, PackError> {
    let source = RenderInput::deserialize(pack).map_err(|_| PackError::UnsupportedPack)?;
    let mut lines = Vec::new();
    let paint = |text: &str, code| paint_console(text, code, color);
    let task = &source.task_frame;
    console_heading(
        &mut lines,
        &format!(
            "Context Pack for {}  ({}, mode={})",
            task.id, source.meta.question_kind, task.mode
        ),
        color,
    );
    console_section(
        &mut lines,
        "Hard constraints",
        source.hard_constraints.iter().map(|claim| {
            format!(
                "  {} {} {}",
                paint("!", 31),
                claim.statement,
                paint(&format!("[{}]", claim.verification_status), 2)
            )
        }),
        color,
    );
    console_section(
        &mut lines,
        "Recommended reads (justified)",
        source.recommended_reads.iter().flat_map(|read| {
            let priority_color = match read.priority {
                "critical" => 31,
                "high" => 33,
                _ => 2,
            };
            [
                format!(
                    "  {}  {}",
                    paint(read.priority, priority_color),
                    paint(read.path, 36)
                ),
                format!("      {}", paint(read.reason, 2)),
            ]
        }),
        color,
    );
    console_section(
        &mut lines,
        "Impact paths",
        source
            .impact_paths
            .iter()
            .map(|path| format!("  {}", path.description)),
        color,
    );
    console_section(
        &mut lines,
        "Relevant tests",
        source
            .relevant_tests
            .iter()
            .map(|test| format!("  {}", paint(test.file_path.unwrap_or(test.name), 32))),
        color,
    );
    console_section(
        &mut lines,
        "Contradictions (non-normative)",
        source.contradictions.iter().map(|claim| {
            format!(
                "  {} {} {}",
                paint("~", 33),
                claim.statement,
                paint(&format!("[{}]", claim.verification_status), 2)
            )
        }),
        color,
    );
    console_section(
        &mut lines,
        "Unknowns",
        source
            .unknowns
            .iter()
            .map(|unknown| format!("  {} {unknown}", paint("?", 2))),
        color,
    );

    console_heading(&mut lines, "Verification plan", color);
    lines.extend(source.verification_plan.steps.iter().map(|step| {
        let command = step
            .command
            .filter(|command| !command.is_empty())
            .map_or_else(String::new, |command| paint(&format!("  ({command})"), 2));
        format!("  {}: {}{command}", paint(step.kind, 34), step.description)
    }));
    lines.extend([
        String::new(),
        format!(
            "{} context pack written to .semctx/context-packs/{file_stem}.{{json,md}}",
            paint("OK", 32)
        ),
        paint(&format!("  {json_path}"), 2),
        String::new(),
    ]);
    Ok(lines.join("\n"))
}

fn paint_console(text: &str, code: u8, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn console_heading(lines: &mut Vec<String>, title: &str, color: bool) {
    lines.push(String::new());
    lines.push(paint_console(title, 1, color));
}

fn console_section(
    lines: &mut Vec<String>,
    title: &str,
    entries: impl Iterator<Item = String>,
    color: bool,
) {
    console_heading(lines, title, color);
    let before = lines.len();
    lines.extend(entries);
    if lines.len() == before {
        lines.push(paint_console("  none", 2, color));
    }
}

fn markdown(pack: &RenderInput<'_>) -> Result<String, PackError> {
    let task = &pack.task_frame;
    let first_task_line = task
        .raw_task
        .split_once('\n')
        .map_or(task.raw_task, |(line, _)| {
            line.strip_suffix('\r').unwrap_or(line)
        });
    let mut lines = vec![
        format!("# Context Pack — {}", task.id),
        String::new(),
        format!(
            "> Generated by {} at {}",
            pack.meta.generator, pack.generated_at
        ),
        format!(
            "> Question kind: **{}** · deterministic: {} · providers: [{}]",
            pack.meta.question_kind,
            pack.meta.deterministic,
            pack.meta.candidate_providers.join(", ")
        ),
        String::new(),
        "## Task".to_owned(),
        format!("- mode: **{}**", task.mode),
        format!("- rawTask: {first_task_line}"),
    ];
    for (name, values) in [
        ("capabilities", &task.capabilities),
        ("bounded contexts", &task.bounded_contexts),
        ("invariants", &task.hard_invariants),
    ] {
        if !values.is_empty() {
            lines.push(format!("- {name}: {}", values.join(", ")));
        }
    }
    lines.push(String::new());
    section(
        &mut lines,
        "Hard constraints (non-negotiable)",
        "_none identified_",
        claim_lines(&pack.hard_constraints)?,
    );
    section(
        &mut lines,
        "Authoritative claims",
        "_none_",
        claim_lines(&pack.authoritative_claims)?,
    );
    section(
        &mut lines,
        "Recommended reads",
        "_none_",
        pack.recommended_reads
            .iter()
            .map(|read| {
                let evidence = if read.evidence_ids.is_empty() {
                    "(none)".to_owned()
                } else {
                    read.evidence_ids.join(", ")
                };
                format!(
                    "- [{}] {}\n    why: {}\n    evidence: {evidence}",
                    read.priority, read.path, read.reason
                )
            })
            .collect(),
    );
    section(
        &mut lines,
        "Impact paths",
        "_no call paths found_",
        pack.impact_paths
            .iter()
            .map(|path| format!("- {}", path.description))
            .collect(),
    );
    section(
        &mut lines,
        "Relevant tests",
        "_none_",
        pack.relevant_tests
            .iter()
            .map(|test| format!("- {}", test.file_path.unwrap_or(test.name)))
            .collect(),
    );
    section(
        &mut lines,
        "Contradictions (NON-normative — do not treat as truth)",
        "_none detected_",
        claim_lines(&pack.contradictions)?,
    );
    section(
        &mut lines,
        "Unknowns",
        "_none_",
        pack.unknowns
            .iter()
            .map(|unknown| format!("- {unknown}"))
            .collect(),
    );

    lines.push("## Verification plan".to_owned());
    for step in &pack.verification_plan.steps {
        let command = step
            .command
            .filter(|command| !command.is_empty())
            .map_or_else(String::new, |command| format!("  `{command}`"));
        lines.push(format!("- ({}) {}{command}", step.kind, step.description));
    }
    if !pack.verification_plan.required_tests.is_empty() {
        lines.push(format!(
            "- required tests: {}",
            pack.verification_plan.required_tests.join(", ")
        ));
    }
    lines.push(String::new());
    Ok(lines.join("\n") + "\n")
}

fn section(lines: &mut Vec<String>, name: &str, empty: &str, items: Vec<String>) {
    lines.push(format!("## {name}"));
    if items.is_empty() {
        lines.push(empty.to_owned());
    } else {
        lines.extend(items);
    }
    lines.push(String::new());
}

fn claim_lines(claims: &[Claim<'_>]) -> Result<Vec<String>, PackError> {
    claims
        .iter()
        .map(|claim| {
            if !(0.0..=1.0).contains(&claim.authority) {
                return Err(PackError::UnsupportedPack);
            }
            let authority = if claim.authority == 0.0 {
                0.0
            } else if (claim.authority * 8.0) % 2.0 == 1.0 {
                claim.authority.next_up()
            } else {
                claim.authority
            };
            Ok(format!(
                "- ({}/{}, authority {authority:.2}) {}",
                claim.kind, claim.verification_status, claim.statement
            ))
        })
        .collect()
}
