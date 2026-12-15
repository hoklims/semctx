use semctx_index_snapshot::{checkpointed_database_path, decode_index_fact_rows};
use semctx_index_write::{capture_index_generation, save_index_task_frame};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read};
use std::path::{Component, Path, PathBuf};

const TASK_MODES: &[&str] = &[
    "bugfix",
    "feature",
    "refactor",
    "audit",
    "performance",
    "security",
    "migration",
];
const LIST_FIELDS: &[&str] = &[
    "capabilities",
    "observedBehavior",
    "expectedBehavior",
    "boundedContexts",
    "hardInvariants",
    "softConstraints",
    "acceptanceEvidence",
    "nonGoals",
    "riskSurfaces",
];
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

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
            .any(|(name, _)| !matches!(*name, "text" | "from-file" | "root" | "mode" | "json"))
    {
        return None;
    }
    let task = match read_task(args.flag_string("from-file"), args.flag_string("text")) {
        Ok(task) => task,
        Err(InputError::Declined) => return None,
        Err(InputError::Refused(message, details)) => {
            eprintln!("{} {message}", label("ERROR", 31));
            if !details.is_null() {
                println!("{}", label(&format!("{details:#}"), 2));
            }
            return Some(1);
        }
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
    let mode = args.flag_string("mode");
    let valid_mode = mode.filter(|mode| TASK_MODES.contains(mode));
    let now = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let make_frame = |names: &[&str]| extract(&task, valid_mode, names, &now);
    let existing = || {
        let rows = index.raw_repository_rows().ok()?;
        let decoded = decode_index_fact_rows(rows.nodes, rows.edges, rows.evidence, rows.claims);
        #[cfg(feature = "native-analysis-preview")]
        let mixed = decoded.is_err();
        let facts = match decoded {
            Ok(facts) => facts,
            #[cfg(feature = "native-analysis-preview")]
            Err(_) => crate::context_prepare::mixed_facts(root, &index)?,
            #[cfg(not(feature = "native-analysis-preview"))]
            Err(_) => return None,
        };
        let nodes = facts["graph"]["nodes"].as_array()?;
        #[cfg(feature = "native-analysis-preview")]
        if !mixed
            && (index.metadata().contains_key("plane_a_index_snapshot_v1")
                || nodes.iter().any(|node| {
                    !matches!(
                        node["kind"].as_str(),
                        Some("repository" | "migration" | "invariant")
                    )
                }))
        {
            crate::context_prepare::require_replayed_facts(root, &index, &facts)?;
        }
        let names = nodes
            .iter()
            .filter(|n| n["kind"] == "invariant")
            .filter_map(|n| n["name"].as_str())
            .collect::<Vec<_>>();
        let frame = make_frame(&names);
        #[cfg(feature = "native-analysis-preview")]
        if mixed {
            semctx_context_pack::build_mixed_context_pack(&facts, &frame, &now).ok()?;
        } else if nodes.iter().any(|node| node["kind"] == "function")
            && nodes
                .iter()
                .any(|node| matches!(node["kind"].as_str(), Some("document" | "migration")))
        {
            semctx_context_pack::build_typescript_context_pack(&facts, &frame, &now, "none")
                .ok()?;
        }
        Some(frame)
    };
    #[cfg(feature = "native-analysis-preview")]
    let frame = {
        use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
        let workspace = root.join(".semctx");
        let source = crate::cli_readiness_refusal::read_config(&workspace).ok()?;
        let ConfigProjection::Parsed(config) = project_config(&source) else {
            return None;
        };
        let version = config.version();
        let config = config.into_json();
        if config["semanticProvider"] != "none" {
            return None;
        }
        let frame = if version == ConfigVersion::V2 {
            crate::context_prepare::v2_context(root, &index, &config, &now, make_frame)?.0
        } else {
            existing()?
        };
        if crate::cli_readiness_refusal::read_config(&workspace).ok()? != source {
            return None;
        }
        frame
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let frame = existing()?;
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

#[derive(Default)]
struct TaskInput {
    raw_task: String,
    mode: Option<String>,
    lists: BTreeMap<&'static str, Vec<String>>,
}

impl TaskInput {
    fn members(&self, field: &str) -> &[String] {
        self.lists.get(field).map_or(&[], Vec::as_slice)
    }
}

enum InputError {
    Declined,
    Refused(String, Value),
}

fn read_task(from_file: Option<&str>, text: Option<&str>) -> Result<TaskInput, InputError> {
    let Some(from_file) = from_file else {
        return text
            .map(|raw_task| TaskInput {
                raw_task: raw_task.to_owned(),
                ..TaskInput::default()
            })
            .ok_or_else(|| {
                InputError::Refused(
                    "[INVALID_TASK_INPUT] provide --from-file <path> or --text \"...\"".to_owned(),
                    Value::Null,
                )
            });
    };
    let absolute = std::path::absolute(if from_file.is_empty() { "." } else { from_file })
        .map_err(|_| InputError::Declined)?;
    let mut path = PathBuf::new();
    for component in absolute.components() {
        if component == Component::ParentDir {
            path.pop();
        } else {
            path.push(component);
        }
    }
    if !crate::readiness::ordinary_path(&path) {
        return Err(InputError::Declined);
    }
    let display = path.to_str().ok_or(InputError::Declined)?;
    let error = |cause| {
        InputError::Refused(
            format!("[IO_ERROR] cannot read task file {display}"),
            json!({"cause": cause}),
        )
    };
    let metadata = fs::metadata(&path).map_err(|failure| {
        if failure.kind() == io::ErrorKind::NotFound {
            error(format!(
                "Error: ENOENT: no such file or directory, open '{display}'"
            ))
        } else {
            InputError::Declined
        }
    })?;
    if metadata.is_dir() {
        return Err(error(
            "Error: EISDIR: illegal operation on a directory, read".to_owned(),
        ));
    }
    if !metadata.is_file() || metadata.len() > FILE_LIMIT {
        return Err(InputError::Declined);
    }
    let file = open_task_file(&path).map_err(|_| InputError::Declined)?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(InputError::Declined);
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| InputError::Declined)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(InputError::Declined);
    }
    let raw = std::str::from_utf8(&bytes).map_err(|_| InputError::Declined)?;
    if from_file.ends_with(".json") {
        parse_json_task(raw)
    } else {
        Ok(parse_document(raw))
    }
}

fn open_task_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(io::Error::from)
    }
    #[cfg(not(unix))]
    File::open(path)
}

fn javascript_space(character: char) -> bool {
    matches!(character, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' |
        '\u{3000}' | '\u{feff}')
}

fn unique(members: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
    let mut found = Vec::new();
    for member in members {
        let member = member.as_ref().trim_matches(javascript_space);
        if !member.is_empty() && !found.iter().any(|value| value == member) {
            found.push(member.to_owned());
        }
    }
    found
}

fn label_field(label: &str) -> Option<&'static str> {
    Some(match label {
        "mode" => "mode",
        "capability" | "capabilities" => "capabilities",
        "invariant" | "invariants" | "hard invariant" => "hardInvariants",
        "observed" | "observed behavior" => "observedBehavior",
        "expected" | "expected behavior" => "expectedBehavior",
        "bounded context" | "boundedcontext" | "context" => "boundedContexts",
        "non-goal" | "non goal" | "nongoal" => "nonGoals",
        "risk" | "risks" => "riskSurfaces",
        "soft constraint" => "softConstraints",
        "acceptance" => "acceptanceEvidence",
        _ => return None,
    })
}

fn label_line(line: &str) -> Option<(&'static str, &str)> {
    let line = line.trim_start_matches(|character| {
        javascript_space(character) || matches!(character, '>' | '*' | '-')
    });
    let (label, value) = line.split_once(':')?;
    let label = label.trim_end_matches(javascript_space);
    if !label
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        || !label
            .bytes()
            .all(|byte| byte.is_ascii_alphabetic() || matches!(byte, b' ' | b'-'))
    {
        return None;
    }
    let value = value.trim_start_matches(javascript_space);
    if value.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let value = value.trim_end_matches(javascript_space);
    (!value.is_empty()).then_some((label_field(&label.to_ascii_lowercase())?, value))
}

fn parse_document(raw: &str) -> TaskInput {
    let mut input = TaskInput {
        raw_task: raw.trim_matches(javascript_space).to_owned(),
        ..TaskInput::default()
    };
    for (field, value) in raw.lines().filter_map(label_line) {
        if field == "mode" {
            let mode = value.to_lowercase();
            if TASK_MODES.contains(&mode.as_str()) {
                input.mode = Some(mode);
            }
        } else {
            input
                .lists
                .entry(field)
                .or_default()
                .extend(value.split(',').map(str::to_owned));
        }
    }
    for values in input.lists.values_mut() {
        *values = unique(std::mem::take(values));
    }
    input
}

fn json_type(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn type_issue(expected: &str, observed: Option<&Value>, path: Value) -> Value {
    let received = json_type(observed);
    let message = if observed.is_none() {
        "Required".to_owned()
    } else {
        format!("Expected {expected}, received {received}")
    };
    json!({"code":"invalid_type","expected":expected,"received":received,"path":path,"message":message})
}

fn schema_error(issues: Vec<Value>) -> InputError {
    InputError::Refused(
        "[INVALID_TASK_INPUT] task JSON failed schema validation".to_owned(),
        json!({"issues": issues}),
    )
}

fn parse_json_task(raw: &str) -> Result<TaskInput, InputError> {
    let value: Value = serde_json::from_str(raw).map_err(|failure| {
        let message = failure.to_string();
        let trimmed = raw.trim_matches([' ', '\n', '\r', '\t']);
        let kind = if failure.is_eof()
            && (matches!(trimmed, "" | "[")
                || trimmed.ends_with(':') && message.starts_with("EOF while parsing a value"))
        {
            "Unexpected EOF"
        } else if trimmed == "{" {
            "Expected '}'"
        } else if message.starts_with("EOF while parsing a string") && !raw.contains('\\') {
            "Unterminated string"
        } else {
            return InputError::Declined;
        };
        InputError::Refused(
            format!("SyntaxError: JSON Parse error: {kind}"),
            Value::Null,
        )
    })?;
    let fields = value
        .as_object()
        .ok_or_else(|| schema_error(vec![type_issue("object", Some(&value), json!([]))]))?;
    let mut issues = Vec::new();
    let task = fields.get("rawTask");
    match task.and_then(Value::as_str) {
        Some("") => issues.push(
            json!({"code":"too_small","minimum":1,"type":"string","inclusive":true,"exact":false,
            "message":"rawTask must not be empty","path":["rawTask"]}),
        ),
        Some(_) => (),
        None => issues.push(type_issue("string", task, json!(["rawTask"]))),
    }
    if let Some(mode) = fields.get("mode")
        && !mode.as_str().is_some_and(|mode| TASK_MODES.contains(&mode))
    {
        issues.push(mode_issue(mode));
    }
    let mut lists = BTreeMap::new();
    for field in LIST_FIELDS.iter().copied() {
        if let Some(value) = fields.get(field)
            && let Some(strings) = parse_task_list(field, value, &mut issues)
        {
            lists.insert(field, strings);
        }
    }
    let mut other: Vec<_> = fields
        .keys()
        .map(String::as_str)
        .filter(|field| !matches!(*field, "rawTask" | "mode") && !LIST_FIELDS.contains(field))
        .collect();
    other.sort_by_key(|key| {
        key.parse::<u32>()
            .ok()
            .filter(|index| *index != u32::MAX && index.to_string() == *key)
            .unwrap_or(u32::MAX)
    });
    if !other.is_empty() {
        let keys = other
            .iter()
            .map(|key| format!("'{key}'"))
            .collect::<Vec<_>>()
            .join(", ");
        issues.push(json!({"code":"unrecognized_keys","keys": other,"path": [],
            "message": format!("Unrecognized key(s) in object: {keys}")}));
    }
    if !issues.is_empty() {
        return Err(schema_error(issues));
    }
    Ok(TaskInput {
        raw_task: task.and_then(Value::as_str).unwrap_or_default().to_owned(),
        mode: fields
            .get("mode")
            .and_then(Value::as_str)
            .map(str::to_owned),
        lists,
    })
}

fn parse_task_list(field: &str, value: &Value, issues: &mut Vec<Value>) -> Option<Vec<String>> {
    let Some(values) = value.as_array() else {
        issues.push(type_issue("array", Some(value), json!([field])));
        return None;
    };
    let mut strings = Vec::new();
    for (index, value) in values.iter().enumerate() {
        if let Some(text) = value.as_str() {
            strings.push(text.to_owned());
        } else {
            issues.push(type_issue("string", Some(value), json!([field, index])));
        }
    }
    Some(strings)
}

fn mode_issue(mode: &Value) -> Value {
    let expected = TASK_MODES
        .iter()
        .map(|mode| format!("'{mode}'"))
        .collect::<Vec<_>>()
        .join(" | ");
    if let Some(given) = mode.as_str() {
        json!({"received": given,"code":"invalid_enum_value","options":TASK_MODES,"path":["mode"],
            "message": format!("Invalid enum value. Expected {expected}, received '{given}'")})
    } else {
        let received = json_type(Some(mode));
        json!({"expected": expected,"received":received,"code":"invalid_type","path":["mode"],
            "message": format!("Expected {expected}, received {received}")})
    }
}

fn fnv1a(text: &str) -> u32 {
    text.encode_utf16().fold(0x811c9dc5u32, |hash, code| {
        (hash ^ u32::from(code)).wrapping_mul(0x01000193)
    })
}

fn hypotheses(
    id: &str,
    mode: &str,
    capability: Option<&String>,
    invariant: Option<&String>,
    risk: Option<&String>,
) -> Vec<Value> {
    let mut result = Vec::new();
    let build = |statement: String, confidence: f64| {
        let hash = fnv1a(&format!("{id}::{statement}"));
        json!({"id":format!("hyp:{hash:08x}"),"statement":statement,"confidence":confidence,"evidenceIds":[],"status":"unverified"})
    };
    if mode == "bugfix"
        && let (Some(capability), Some(invariant)) = (capability, invariant)
    {
        result.push(build(format!("The \"{capability}\" path can violate invariant \"{invariant}\" under the reported conditions."), 0.5));
    }
    if let Some(risk) = risk {
        result.push(build(format!("Risk surface: {risk}."), 0.4));
    }
    if result.is_empty()
        && let Some(capability) = capability
    {
        result.push(build(
            format!("The change primarily affects the \"{capability}\" capability."),
            0.5,
        ));
    }
    result
}

pub(crate) fn valid_mode(mode: &str) -> bool {
    TASK_MODES.contains(&mode)
}

pub(crate) fn extract_raw_task(
    raw_task: &str,
    mode: Option<&str>,
    invariants: &[&str],
    now: &str,
) -> Value {
    extract(
        &TaskInput {
            raw_task: raw_task.to_owned(),
            ..TaskInput::default()
        },
        mode,
        invariants,
        now,
    )
}

fn extract(input: &TaskInput, mode: Option<&str>, invariants: &[&str], now: &str) -> Value {
    let text = &input.raw_task;
    let lower = text.to_lowercase();
    let mode = mode.or(input.mode.as_deref()).unwrap_or_else(|| {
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
    let matched = invariants.iter().copied().filter(|name| {
        name.split(tokenize)
            .filter(|word| word.len() >= 4)
            .any(|word| task_tokens.iter().any(|token| token.starts_with(word)))
    });
    let invariants = unique(
        input
            .members("hardInvariants")
            .iter()
            .map(String::as_str)
            .chain(matched),
    );
    let capabilities = unique(input.members("capabilities"));
    let contexts = unique(input.members("boundedContexts"));
    let id = format!("task:{:08x}", fnv1a(text));
    let hypotheses = hypotheses(
        &id,
        mode,
        capabilities.first(),
        invariants.first(),
        input.members("riskSurfaces").first(),
    );
    json!({
        "id": id, "rawTask": text, "mode": mode,
        "capabilities": capabilities, "observedBehavior": input.members("observedBehavior"),
        "expectedBehavior": input.members("expectedBehavior"), "boundedContexts": contexts,
        "hardInvariants": invariants, "softConstraints": input.members("softConstraints"),
        "acceptanceEvidence": input.members("acceptanceEvidence"), "nonGoals": input.members("nonGoals"),
        "riskSurfaces": input.members("riskSurfaces"), "hypotheses": hypotheses, "createdAt": now,
    })
}
