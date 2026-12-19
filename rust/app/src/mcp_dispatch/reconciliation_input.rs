mod bundle;
mod declared_scope;
mod edit_scope;
mod refinement;
use super::schema_shape::SchemaShape;
use serde_json::{Value, json};

use super::binding_input::{canonical_path, coordinate, nonempty};

pub(crate) enum Admission {
    Invalid,
    Unsupported,
    CleanSql,
}

pub(crate) fn admit(input: &Value) -> Admission {
    use std::sync::OnceLock;
    static SHAPE: OnceLock<Option<SchemaShape>> = OnceLock::new();
    let schema = SHAPE.get_or_init(|| {
        let description: Value =
            serde_json::from_str(include_str!("reconcile_diff_tool.json")).ok()?;
        SchemaShape::from_schema(description["inputSchema"].clone()).ok()
    });
    let candidate = &input["planningBundle"];
    if schema
        .as_ref()
        .is_none_or(|shape| shape.validate(input, "/properties/input").is_err())
        || !bundle::valid(candidate)
    {
        return Admission::Invalid;
    }
    if narrow(candidate) {
        Admission::CleanSql
    } else {
        Admission::Unsupported
    }
}

fn narrow(bundle: &Value) -> bool {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let scope = &envelope["declaredReconciliationScope"];
    let frame = &envelope["taskFrameSnapshot"];
    let binding = &envelope["resolvedBindings"][0];
    let edit = &change_set["repositoryEditExpectations"][0];
    let commit = &bundle["planningCommit"];
    let address = &binding["coordinateId"];
    let path = &scope["path"];
    let profile = envelope["profile"].as_str();
    let expectations = change_set["semanticExpectations"].as_array();
    count(bundle, 9)
        && count(baseline, 11)
        && version(baseline)
        && baseline["kind"] == "workspace_baseline"
        && baseline["planningCommit"] == *commit
        && baseline.get("attestationSetHash") == Some(&Value::Null)
        && baseline["storeSchemaVersion"].as_f64() == Some(1.0)
        && nonempty(&baseline["toolVersion"])
        && [
            "analyzerConfigHash",
            "freshnessSealHash",
            "semanticModelHash",
            "workingDiffHash",
        ]
        .iter()
        .all(|key| sha256(&baseline[*key]))
        && count(envelope, 25)
        && version(envelope)
        && envelope["kind"] == "task_envelope"
        && envelope["executionAuthority"] == "none"
        && envelope["planningCommit"] == *commit
        && envelope["baselineFreshnessSeal"] == baseline["freshnessSealHash"]
        && matches!(envelope["risk"].as_str(), Some("R0" | "R1" | "R2" | "R3"))
        && envelope["requiredAltitude"]
            .as_f64()
            .is_some_and(|altitude| (0.0..=6.0).contains(&altitude) && altitude.fract() == 0.0)
        && ["envelopeId", "changeId"]
            .iter()
            .all(|key| nonempty(&envelope[*key]))
        && [
            "changeContractHash",
            "coordinateGraphSeal",
            "indexSeal",
            "taskFrameHash",
        ]
        .iter()
        .all(|key| sha256(&envelope[*key]))
        && empty_fields(
            envelope,
            &[
                "candidateAnchors",
                "nonGoals",
                "parentIntentIds",
                "preservedInvariantIds",
                "proofObligationIds",
            ],
        )
        && count(frame, 8)
        && version(frame)
        && matches!(
            frame["mode"].as_str(),
            Some("bugfix" | "feature" | "refactor" | "performance" | "migration" | "security")
        )
        && nonempty(&frame["taskFrameId"])
        && sha256(&frame["rawTaskDigest"])
        && frame["createdAt"]
            .as_str()
            .is_some_and(crate::index_v2_shared::canonical_recorded_time)
        && count(scope, 3)
        && canonical_path(path)
        && nonempty(&scope["bindingId"])
        && count(binding, 9)
        && version(binding)
        && binding["bindingId"] == scope["bindingId"]
        && binding["planningCommit"] == *commit
        && binding["graphSeal"] == envelope["coordinateGraphSeal"]
        && binding["provenance"] == "explicit_discovery"
        && nonempty(&binding["evidenceId"])
        && binding["repositoryPath"] == *path
        && coordinate(address)
        && binding["scope"] == json!({"kind":"file","path":path})
        && count(change_set, 17)
        && version(change_set)
        && change_set["kind"] == "semantic_change_set"
        && change_set["executionAuthority"] == "none"
        && change_set["planningCommit"] == *commit
        && matches!(
            profile,
            Some("local_patch" | "refactor" | "feature" | "redesign")
        )
        && change_set["envelopeId"] == envelope["envelopeId"]
        && change_set["envelopeHash"] == envelope["envelopeHash"]
        && change_set["declaredReconciliationScope"] == *scope
        && nonempty(&change_set["changeSetId"])
        && nonempty(&change_set["rollbackDescription"])
        && empty_fields(
            change_set,
            &[
                "acceptanceEvidenceIds",
                "proofObligationIds",
                "testReferences",
            ],
        )
        && expectations.is_some_and(|items| {
            items
                .iter()
                .all(|item| item["acceptanceEvidenceIds"] == json!([]))
        })
        && count(edit, 8)
        && version(edit)
        && nonempty(&edit["editId"])
        && edit["kind"] == "modify"
        && edit["required"] == true
        && edit["coordinateIds"] == json!([address])
        && edit["path"] == *path
        && empty_fields(edit, &["acceptanceEvidenceIds"])
        && steps_match(
            profile.unwrap_or_default(),
            expectations.map(Vec::as_slice).unwrap_or(&[]),
            edit,
            &change_set["refinementSteps"],
        )
}

fn steps_match(profile: &str, expectations: &[Value], edit: &Value, value: &Value) -> bool {
    crate::semantic_slice::control_profile::template_refinement_steps(
        profile,
        expectations,
        std::slice::from_ref(edit),
    )
    .is_some_and(|expected| value.as_array() == Some(&expected))
}

fn count(value: &Value, count: usize) -> bool {
    value
        .as_object()
        .is_some_and(|fields| fields.len() == count)
}

fn version(value: &Value) -> bool {
    value["schemaVersion"].as_f64() == Some(1.0)
}

fn empty_fields(value: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .all(|key| value[*key].as_array().is_some_and(Vec::is_empty))
}

fn sha256(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| matches!(byte,b'0'..=b'9'|b'a'..=b'f'))
        })
}
