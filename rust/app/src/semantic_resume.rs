use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use crate::semantic_check::compare_semantic_text;
use crate::semantic_slice::{
    ObservedModel,
    source_tree::{HandoffReadError, read_handoff},
    string, strings, values,
};

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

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

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let [semantic, resume, options @ ..] = args else {
        return None;
    };
    if semantic != "semantic" || resume != "resume" {
        return None;
    }
    let (json, root) = match options {
        [] => (false, None),
        [json] if json == "--json" => (true, None),
        [flag, root] if flag == "--root" => (false, Some(root.to_str()?)),
        [json, flag, root] if json == "--json" && flag == "--root" => (true, Some(root.to_str()?)),
        [flag, root, json] if json == "--json" && flag == "--root" => (true, Some(root.to_str()?)),
        _ => return None,
    };
    let root = match root {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root)
            .components()
            .filter(|part| *part != std::path::Component::CurDir)
            .collect(),
        Some(_) => return None,
        None => std::env::current_dir().ok()?,
    };
    let root = root.as_path();
    let capsule = match read(root) {
        Ok(Some(capsule)) => capsule,
        Err(error) => return cli_refusal(error),
        Ok(None) => {
            let root = if root.as_os_str().is_empty() {
                Path::new(".")
            } else {
                root
            };
            let observed = ObservedModel::read(root).ok()?;
            if !observed.has_active_change() {
                if !inputs_still_match(root, &observed) {
                    return None;
                }
                let warning = crate::index_v2_shared::paint(
                    "WARN",
                    33,
                    crate::index_v2_shared::color_enabled(),
                );
                eprintln!("{warning} no handoff on record and no active change; nothing to resume");
                return Some(0);
            }
            rebuild_active_capsule(root, &observed)?
        }
    };
    let report = if json {
        serde_json::to_string_pretty(&capsule).ok()?
    } else {
        render(&capsule)?
    };
    println!("{report}");
    Some(0)
}

fn cli_refusal(error: HandoffReadError) -> Option<i32> {
    let (message, details) = match error {
        HandoffReadError::Linked(path) => (
            "semantic model symlinks are unsupported".to_owned(),
            json!({"path": path.to_str()?}),
        ),
        HandoffReadError::WrongType(path, expected) => (
            format!("semantic model entry must be a {expected}"),
            json!({"path": path.to_str()?, "expected": expected}),
        ),
        HandoffReadError::InvalidEntry | HandoffReadError::Unsupported => return None,
    };
    let color = crate::index_v2_shared::color_enabled();
    let marker = crate::index_v2_shared::paint("ERROR", 31, color);
    eprintln!("{marker} [CONFIG_INVALID] {message}");
    println!(
        "{}",
        crate::index_v2_shared::paint(&format!("{details:#}"), 2, color)
    );
    Some(1)
}

fn inputs_still_match(root: &Path, observed: &ObservedModel) -> bool {
    observed.still_matches(root) && matches!(read_handoff(root), Ok(None))
}

fn rebuild_active_capsule(root: &Path, observed: &ObservedModel) -> Option<Value> {
    let capsule = build_active_capsule(observed, "")?;
    if !inputs_still_match(root, observed) {
        return None;
    }
    Some(capsule)
}

pub(crate) fn build_active_capsule(observed: &ObservedModel, note: &str) -> Option<Value> {
    let change = observed.active_change()?;
    let nodes = &observed.model.nodes;
    let (obtained, pending): (Vec<_>, Vec<_>) =
        strings(change, "requiresEvidence").partition(|&id| {
            nodes.get(id).is_some_and(|node| {
                matches!(
                    string(node, "status"),
                    "tested" | "statically_verified" | "runtime_verified"
                )
            })
        });
    let invariants = sorted(strings(change, "preserves").collect());
    let next = pending
        .iter()
        .map(|id| format!("obtain proof: {id}"))
        .chain(
            invariants
                .iter()
                .map(|id| format!("re-verify invariant holds: {id}")),
        )
        .collect();
    let links = values(change, "repositoryLinks")
        .map(|link| {
            let reference = string(link, "ref");
            if string(link, "kind") == "file" {
                format!("file:{reference}")
            } else {
                reference.to_owned()
            }
        })
        .collect();
    let assumptions = nodes
        .values()
        .filter(|node| node["kind"] == "assumption")
        .map(|node| string(node, "id"))
        .collect();
    let now = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let mut capsule = json!({
        "version": 1,
        "createdAt": now,
        "touchedInvariants": invariants,
        "proofsObtained": sorted(obtained),
        "pendingProofs": sorted(pending),
        "activeAssumptions": sorted(assumptions),
        "exploredLinks": sorted(links),
        "openUnknowns": sorted(strings(change, "openUnknowns").collect()),
        "nextValidations": sorted(next),
        "activeChangeId": string(change, "id"),
        "changeLifecycle": string(change, "lifecycle"),
        "statement": string(change, "statement"),
    });
    if !note.is_empty() {
        capsule["note"] = json!(note);
    }
    Some(capsule)
}

pub(crate) fn build_assumptions_capsule(observed: &ObservedModel, note: &str) -> Option<Value> {
    let assumptions = observed
        .model
        .nodes
        .values()
        .filter(|node| node["kind"] == "assumption")
        .map(|node| string(node, "id"))
        .collect();
    let now = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let mut capsule = json!({
        "version": 1,
        "createdAt": now,
        "touchedInvariants": [],
        "proofsObtained": [],
        "pendingProofs": [],
        "activeAssumptions": sorted(assumptions),
        "exploredLinks": [],
        "openUnknowns": [],
        "nextValidations": [],
    });
    if !note.is_empty() {
        capsule["note"] = json!(note);
    }
    Some(capsule)
}

fn sorted<T: AsRef<str>>(mut values: Vec<T>) -> Vec<T> {
    values.sort_by(|left, right| compare_semantic_text(left.as_ref(), right.as_ref()));
    values.dedup_by(|left, right| left.as_ref() == right.as_ref());
    values
}

pub(crate) fn mcp_report(root: &Path) -> Option<Value> {
    match read(root) {
        Ok(Some(capsule)) => Some(capsule),
        Ok(None) => {
            let observed = match ObservedModel::read(root) {
                Ok(model) => model,
                Err(crate::semantic_slice::ModelError::Unsupported) => {
                    crate::semantic_slice::refinement::observe(root)?;
                    return matches!(read_handoff(root), Ok(None)).then(empty_resume);
                }
                Err(error) => return error.report(),
            };
            if observed.has_active_change() {
                return rebuild_active_capsule(root, &observed);
            }
            inputs_still_match(root, &observed).then(empty_resume)
        }
        Err(
            HandoffReadError::InvalidEntry
            | HandoffReadError::Linked(_)
            | HandoffReadError::WrongType(..),
        ) => Some(json!({"readinessError":"CONFIG_INVALID"})),
        Err(HandoffReadError::Unsupported) => None,
    }
}

fn empty_resume() -> Value {
    json!({"message":"no handoff on record and no active change to resume"})
}

fn read(root: &Path) -> Result<Option<Value>, HandoffReadError> {
    read_handoff(root)?
        .map(|source| {
            let mut capsule =
                serde_json::from_str(&source).map_err(|_| HandoffReadError::InvalidEntry)?;
            validate(&capsule).ok_or(HandoffReadError::InvalidEntry)?;
            capsule["version"] = json!(1);
            Ok(capsule)
        })
        .transpose()
}

fn validate(capsule: &Value) -> Option<()> {
    let object = capsule.as_object()?;
    if capsule["version"].as_f64()? != 1.0 {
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

pub(crate) fn render(capsule: &Value) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn active_capsule_preserves_rust_anchors_unknowns_and_proof_split() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let semantic = root.join(".semctx/semantic");
        let working = root.join(".semctx/working");
        fs::create_dir_all(semantic.join("changes")).unwrap();
        fs::create_dir_all(&working).unwrap();
        fs::write(
            semantic.join("invariants.sem"),
            "invariant inv.rust-capacity\n  statement: Confirmed count never exceeds capacity\n  status: declared\n  provenance: author\n  link: sym:function:domain/src/reservation.rs:confirm\n",
        )
        .unwrap();
        fs::write(
            semantic.join("unknowns.sem"),
            "unknown unknown.rust-outcome\n  statement: Runtime outcome not observed\n  status: declared\n  provenance: author\n",
        )
        .unwrap();
        fs::write(
            semantic.join("assumptions.sem"),
            "assumption assumption.rust-single\n  statement: Single writer\n  status: assumed\n  provenance: author\n",
        )
        .unwrap();
        fs::write(
            semantic.join("evidence.sem"),
            "evidence ev.rust-tested\n  statement: Unit test passed\n  status: tested\n  provenance: author\nevidence ev.rust-pending\n  statement: Integration test pending\n  status: declared\n  provenance: author\n",
        )
        .unwrap();
        let change = "change change.rust-impact\n  statement: Check Rust impact\n  status: active\n  provenance: author\n  preserves: inv.rust-capacity\n  requires: ev.rust-tested\n  requires: ev.rust-pending\n  unknown: unknown.rust-outcome\n  link: sym:function:domain/src/reservation.rs:confirm\n  file: domain/src/reservation.rs\n";
        fs::write(semantic.join("changes/change.rust-impact.sem"), change).unwrap();
        fs::write(working.join("active-change.sem"), change).unwrap();

        let observed = ObservedModel::read(&root).unwrap();
        let capsule = build_active_capsule(&observed, "rust handoff").unwrap();
        assert!(validate(&capsule).is_some());
        assert_eq!(capsule["activeChangeId"], "change.rust-impact");
        assert_eq!(capsule["touchedInvariants"], json!(["inv.rust-capacity"]));
        assert_eq!(capsule["proofsObtained"], json!(["ev.rust-tested"]));
        assert_eq!(capsule["pendingProofs"], json!(["ev.rust-pending"]));
        assert_eq!(
            capsule["activeAssumptions"],
            json!(["assumption.rust-single"])
        );
        assert_eq!(
            capsule["exploredLinks"],
            json!([
                "file:domain/src/reservation.rs",
                "sym:function:domain/src/reservation.rs:confirm"
            ])
        );
        assert_eq!(capsule["openUnknowns"], json!(["unknown.rust-outcome"]));
        assert_eq!(
            capsule["nextValidations"],
            json!([
                "obtain proof: ev.rust-pending",
                "re-verify invariant holds: inv.rust-capacity"
            ])
        );
        assert_eq!(capsule["note"], "rust handoff");
        let md = render(&capsule).unwrap();
        assert!(md.contains("sym:function:domain/src/reservation.rs:confirm"));
        assert!(md.contains("unknown.rust-outcome"));
    }
}
