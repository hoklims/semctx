use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use semantic_dsl_native::parse_semantic_source;
use semctx_canonical::canonical_json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::source_tree;

type Failure = Box<dyn std::error::Error>;

#[derive(Debug)]
pub(crate) struct SemanticReadError {
    pub(crate) reason: &'static str,
    pub(crate) code: Option<&'static str>,
    cause: Failure,
}

impl std::fmt::Display for SemanticReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(formatter)
    }
}

impl std::error::Error for SemanticReadError {}

fn classified(reason: &'static str, cause: Failure) -> Failure {
    if cause.is::<SemanticReadError>() {
        return cause;
    }
    Box::new(SemanticReadError {
        reason,
        code: None,
        cause,
    })
}

fn lifecycle_error(code: &'static str) -> Failure {
    Box::new(SemanticReadError {
        reason: "SEMANTIC_LIFECYCLE_INVALID",
        code: Some(code),
        cause: code.into(),
    })
}

pub(crate) struct IndexingSemantics {
    pub(crate) model_hash: String,
    pub(crate) stale_baseline: bool,
    inputs: source_tree::ModelInputs,
    baseline: Option<Vec<u8>>,
    lifecycle: Value,
}

impl IndexingSemantics {
    pub(crate) fn read(root: &Path) -> Result<Self, Failure> {
        Self::read_with_model(root).map(|(semantics, _)| semantics)
    }

    pub(crate) fn read_with_model(root: &Path) -> Result<(Self, Value), Failure> {
        let inputs = source_tree::capture(root).map_err(|error| {
            if error == source_tree::CaptureError::InvalidActiveEntry {
                return lifecycle_error("ACTIVE_CHANGE_POINTER_INVALID");
            }
            classified(
                "SEMANTIC_MODEL_INVALID",
                format!("invalid semantic tree: {error:?}").into(),
            )
        })?;
        let mut collections: [BTreeMap<String, Value>; 3] = Default::default();
        let mut seen = BTreeSet::new();
        for (file, source) in &inputs.versioned {
            let parsed = parse_semantic_source(source, file);
            valid_document(&parsed)
                .and_then(|()| merge_document(&parsed, &mut collections, &mut seen))
                .map_err(|error| classified("SEMANTIC_MODEL_INVALID", error))?;
        }
        let [nodes, changes, relations] = collections;
        let mut model = json!({
            "nodes": nodes.into_values().collect::<Vec<_>>(),
            "changes": changes.into_values().collect::<Vec<_>>(),
            "refinementRelations": relations.into_values().collect::<Vec<_>>(),
        });
        let baseline = source_tree::workspace_artifact(root, "verification-state.json")
            .map_err(|_| lifecycle_error("EVIDENCE_BASELINE_INVALID"))?;
        let lifecycle =
            inspect_lifecycle(root, &model, inputs.active.as_deref(), baseline.as_deref())
                .map_err(|error| classified("SEMANTIC_LIFECYCLE_INVALID", error))?;
        let semantics = Self {
            model_hash: model_hash(&mut model)?,
            stale_baseline: lifecycle["staleBaseline"] == true,
            inputs,
            baseline,
            lifecycle,
        };
        Ok((semantics, model))
    }

    pub(crate) fn require_current(&self, root: &Path) -> Result<(), Failure> {
        let current = Self::read(root)?;
        if self.inputs != current.inputs
            || self.baseline != current.baseline
            || self.lifecycle != current.lifecycle
        {
            return Err(
                "semantic or lifecycle inputs changed while the index was being built".into(),
            );
        }
        Ok(())
    }

    #[cfg(feature = "native-analysis-preview")]
    pub(crate) fn has_versioned_sources(&self) -> bool {
        !self.inputs.versioned.is_empty()
    }

    #[cfg(feature = "native-analysis-preview")]
    pub(crate) fn versioned_paths(&self) -> impl Iterator<Item = &str> {
        self.inputs.versioned.iter().map(|(path, _)| path.as_str())
    }

    #[cfg(feature = "native-analysis-preview")]
    pub(crate) fn authored_sql_capture(
        &self,
        root: &Path,
        model: &Value,
        head: Option<&str>,
    ) -> Option<Value> {
        if self.baseline.is_some() || !self.has_versioned_sources() {
            return None;
        }
        let ((git, _), capture) =
            super::verify::capture_authored_sql_inputs(root, &self.inputs, model)?;
        (git["headCommit"].as_str()? == head?).then_some(capture)
    }

    pub(crate) fn semantic_input_hash(&self) -> Result<String, Failure> {
        let mut digest = Sha256::new();
        digest.update(b"semctx:semantic-recovery-input:v1\0");
        digest.update(canonical_json(&json!({
            "modelHash": self.model_hash,
            "lifecycle": self.lifecycle,
            "baselinePresent": self.baseline.is_some(),
        }))?);
        Ok(format!("sha256:{:x}", digest.finalize()))
    }
}

fn merge_document(
    parsed: &Value,
    collections: &mut [BTreeMap<String, Value>; 3],
    seen: &mut BTreeSet<String>,
) -> Result<(), Failure> {
    for (index, key) in ["nodes", "changes", "refinementRelations"]
        .into_iter()
        .enumerate()
    {
        for item in parsed["model"][key]
            .as_array()
            .ok_or("invalid parsed semantic model")?
        {
            let id = item["id"].as_str().ok_or("missing semantic identity")?;
            if index < 2 && !seen.insert(id.to_owned()) {
                return Err(format!("duplicate semantic declaration: {id}").into());
            }
            collections[index].insert(id.to_owned(), item.clone());
        }
    }
    Ok(())
}

fn valid_document(parsed: &Value) -> Result<(), Failure> {
    let diagnostics = parsed["diagnostics"]
        .as_array()
        .ok_or("missing semantic diagnostics")?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic["severity"] == "error")
    {
        return Err(
            format!("semantic model cannot be sealed during indexing: {diagnostics:?}").into(),
        );
    }
    Ok(())
}

fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn sort_fields(item: &mut Value, field: &str, keys: &[&str]) -> Result<(), Failure> {
    let Some(values) = item.get_mut(field) else {
        return Ok(());
    };
    let values = values.as_array_mut().ok_or("invalid semantic array")?;
    values.sort_by(|left, right| {
        if keys.is_empty() {
            return compare_text(
                left.as_str().unwrap_or_default(),
                right.as_str().unwrap_or_default(),
            );
        }
        for key in keys {
            let order = if *key == "line" {
                left[*key].as_u64().cmp(&right[*key].as_u64())
            } else {
                compare_text(
                    left[*key].as_str().unwrap_or_default(),
                    right[*key].as_str().unwrap_or_default(),
                )
            };
            if !order.is_eq() {
                return order;
            }
        }
        std::cmp::Ordering::Equal
    });
    Ok(())
}

pub(crate) fn normalize_item(item: &mut Value) -> Result<(), Failure> {
    if let Some(references) = item.get_mut("sourceRefs") {
        for reference in references
            .as_array_mut()
            .ok_or("invalid semantic sources")?
        {
            let path = reference["file"]
                .as_str()
                .ok_or("invalid semantic source path")?;
            reference["file"] = json!(path.replace('\\', "/"));
        }
    }
    sort_fields(item, "sourceRefs", &["file", "line"])?;
    sort_fields(item, "repositoryLinks", &["kind", "ref"])?;
    sort_fields(item, "relations", &["kind", "to"])?;
    for field in [
        "tags",
        "serves",
        "preserves",
        "requiresEvidence",
        "openUnknowns",
    ] {
        sort_fields(item, field, &[])?;
    }
    Ok(())
}

fn model_hash(model: &mut Value) -> Result<String, Failure> {
    for field in ["nodes", "changes"] {
        for item in model[field]
            .as_array_mut()
            .ok_or("missing semantic collection")?
        {
            normalize_item(item)?;
        }
        sort_fields(model, field, &["id"])?;
    }
    for relation in model["refinementRelations"]
        .as_array_mut()
        .ok_or("missing refinements")?
    {
        let evidence = relation["evidenceRefs"]
            .as_array_mut()
            .ok_or("missing refinement evidence")?;
        evidence.sort_by(|left, right| {
            ["kind", "locator"]
                .into_iter()
                .map(|key| {
                    compare_text(
                        left[key].as_str().unwrap_or_default(),
                        right[key].as_str().unwrap_or_default(),
                    )
                })
                .find(|order| !order.is_eq())
                .unwrap_or_else(|| {
                    compare_text(
                        left["digest"]["value"].as_str().unwrap_or_default(),
                        right["digest"]["value"].as_str().unwrap_or_default(),
                    )
                })
        });
    }
    sort_fields(model, "refinementRelations", &["id"])?;
    let mut digest = Sha256::new();
    digest.update(b"semctx:semantic-model:v1\0");
    digest.update(canonical_json(model)?);
    Ok(format!("sha256:{:x}", digest.finalize()))
}

fn inspect_lifecycle(
    root: &Path,
    model: &Value,
    active: Option<&str>,
    baseline: Option<&[u8]>,
) -> Result<Value, Failure> {
    let changes = model["changes"].as_array().ok_or("missing changes")?;
    let selected = match active {
        None => None,
        Some(source) => {
            let parsed = parse_semantic_source(source, "working/active-change.sem");
            valid_document(&parsed)
                .map_err(|_| lifecycle_error("ACTIVE_CHANGE_POINTER_INVALID"))?;
            let pointer = &parsed["model"];
            let [change] = pointer["changes"]
                .as_array()
                .ok_or("invalid active change pointer")?
                .as_slice()
            else {
                return Err(lifecycle_error("ACTIVE_CHANGE_POINTER_INVALID"));
            };
            if pointer["nodes"]
                .as_array()
                .is_none_or(|nodes| !nodes.is_empty())
            {
                return Err(lifecycle_error("ACTIVE_CHANGE_POINTER_INVALID"));
            }
            let versioned = changes
                .iter()
                .find(|candidate| candidate["id"] == change["id"])
                .ok_or_else(|| lifecycle_error("ACTIVE_CHANGE_POINTER_INVALID"))?;
            if matches!(
                versioned["lifecycle"].as_str(),
                Some("verified" | "superseded")
            ) {
                return Err(lifecycle_error("ACTIVE_CHANGE_OBSOLETE"));
            }
            let content = |item: &Value| -> Result<Value, Failure> {
                let mut item = item.clone();
                normalize_item(&mut item)?;
                item.as_object_mut()
                    .ok_or("invalid change")?
                    .remove("sourceRefs");
                Ok(item)
            };
            if content(change)? != content(versioned)? {
                return Err(lifecycle_error("ACTIVE_CHANGE_POINTER_MISMATCH"));
            }
            Some(change["id"].clone())
        }
    };
    if selected.is_some()
        && changes.iter().any(|change| {
            matches!(
                change["lifecycle"].as_str(),
                Some("active" | "partial" | "blocked" | "stale")
            ) && Some(&change["id"]) != selected.as_ref()
        })
    {
        return Err(lifecycle_error("ACTIVE_CHANGE_OBSOLETE"));
    }
    let status = match baseline {
        None => "missing",
        Some(bytes) => {
            let baseline: Value = serde_json::from_slice(bytes)
                .map_err(|_| lifecycle_error("EVIDENCE_BASELINE_INVALID"))?;
            if !valid_baseline(&baseline) {
                return Err(lifecycle_error("EVIDENCE_BASELINE_INVALID"));
            }
            if baseline_version(&baseline) != Some(3) {
                "superseded"
            } else {
                let observed =
                    semctx_verification_state_native::capture_verification_git_state(root)
                        .map_err(|_| lifecycle_error("EVIDENCE_BASELINE_INVALID"))?;
                if observed["contentStateHash"] == baseline["contentStateHash"]
                    && observed["repositoryStateHash"] == baseline["repositoryStateHash"]
                {
                    "valid"
                } else {
                    "stale"
                }
            }
        }
    };
    Ok(json!({"selected": selected, "baseline": status, "staleBaseline": status == "stale"}))
}

fn digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        })
}

pub(crate) fn valid_baseline(value: &Value) -> bool {
    let timestamp = value["recordedAt"].as_str().is_some_and(|value| {
        time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).is_ok()
            || time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc2822)
                .is_ok()
            || time::Date::parse(
                value,
                time::macros::format_description!("[year]-[month]-[day]"),
            )
            .is_ok()
    });
    if !timestamp || !matches!(value["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK")) {
        return false;
    }
    if baseline_version(value) == Some(1) {
        return digest(&value["diffHash"]);
    }
    if !value["headCommit"].as_str().is_some_and(|head| {
        (40..=64).contains(&head.len())
            && head
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    }) {
        return false;
    }
    match baseline_version(value) {
        Some(2) => digest(&value["workingStateHash"]),
        Some(3) => [
            "analyzedSourceHash",
            "workingStateHash",
            "contentStateHash",
            "repositoryStateHash",
            "indexStateHash",
            "headTreeHash",
        ]
        .into_iter()
        .all(|key| digest(&value[key])),
        _ => false,
    }
}

pub(crate) fn baseline_version(value: &Value) -> Option<u8> {
    match value["version"].as_f64()? {
        1.0 => Some(1),
        2.0 => Some(2),
        3.0 => Some(3),
        _ => None,
    }
}
