use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::Value;

use crate::semantic_slice::source_tree::read_handoff;

const LISTS: [(&str, &str); 7] = [
    ("touchedInvariants", "Invariants to preserve"),
    ("proofsObtained", "Proofs obtained"),
    ("pendingProofs", "Pending proofs"),
    ("openUnknowns", "Open unknowns"),
    ("activeAssumptions", "Active assumptions"),
    ("exploredLinks", "Explored links"),
    ("nextValidations", "Next validations"),
];
const OPTIONAL_STRINGS: [&str; 4] = ["activeChangeId", "changeLifecycle", "statement", "note"];

pub(crate) fn run(args: &[OsString]) -> Option<String> {
    let [semantic, resume, options @ ..] = args else {
        return None;
    };
    if semantic != "semantic" || resume != "resume" {
        return None;
    }
    let (json, root) = match options {
        [] => (false, "."),
        [json] if json == "--json" => (true, "."),
        [flag, root] if flag == "--root" => (false, root.to_str()?),
        [json, flag, root] if json == "--json" && flag == "--root" => (true, root.to_str()?),
        [flag, root, json] if json == "--json" && flag == "--root" => (true, root.to_str()?),
        _ => return None,
    };
    if root.is_empty() || root.starts_with('-') {
        return None;
    }
    let capsule: Value = serde_json::from_str(&read_handoff(Path::new(root))?).ok()?;
    validate(&capsule)?;
    if json {
        return serde_json::to_string_pretty(&capsule).ok();
    }
    render(&capsule)
}

fn validate(capsule: &Value) -> Option<()> {
    let object = capsule.as_object()?;
    if capsule["version"].as_u64()? != 1 {
        return None;
    }
    capsule["createdAt"].as_str()?;
    for (field, _) in LISTS {
        if !capsule[field].as_array()?.iter().all(Value::is_string) {
            return None;
        }
    }
    for field in OPTIONAL_STRINGS {
        if let Some(value) = object.get(field) {
            value.as_str()?;
        }
    }
    let expected = 2
        + LISTS.len()
        + OPTIONAL_STRINGS
            .iter()
            .filter(|field| object.contains_key(**field))
            .count();
    (object.len() == expected).then_some(())
}

fn render(capsule: &Value) -> Option<String> {
    let mut output = format!(
        "# semctx handoff capsule\n\n- created: {}\n",
        capsule["createdAt"].as_str()?
    );
    if let Some(change) = capsule["activeChangeId"].as_str() {
        let lifecycle = capsule["changeLifecycle"].as_str().unwrap_or("undefined");
        writeln!(output, "- active change: **{change}** [{lifecycle}]").ok()?;
        if let Some(statement) = capsule["statement"].as_str() {
            writeln!(output, "- statement: {statement}").ok()?;
        }
    } else {
        writeln!(output, "- active change: (none)").ok()?;
    }
    for (field, title) in LISTS {
        writeln!(output, "\n## {title}").ok()?;
        let items = capsule[field].as_array()?;
        if items.is_empty() {
            writeln!(output, "- (none)").ok()?;
        }
        for item in items {
            writeln!(output, "- {}", item.as_str()?).ok()?;
        }
    }
    if let Some(note) = capsule["note"].as_str() {
        writeln!(output, "\n## Note\n- {note}").ok()?;
    }
    Some(output)
}
