use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub(super) fn observe(root: &Path) -> Option<String> {
    observe_with_local_validation(root, |_, _| true)
}

pub(super) fn observe_with_local_validation(
    root: &Path,
    validate_local: impl FnOnce(&Value, &super::super::source_tree::ModelInputs) -> bool,
) -> Option<String> {
    let capture = super::super::verify::reconciliation::capture(root)?;
    let baseline = &capture["baseline"];
    let indexed: Value =
        serde_json::from_str(capture["indexMetadata"]["control_index_snapshot_v1"].as_str()?)
            .ok()?;
    let token = digest_canonical(&json!({
        "domain":"SEMCTX_RECONCILIATION_STATE_V1",
        "capture":{
            "git":{"headCommit":baseline["planningCommit"],"workingDiffHash":baseline["workingDiffHash"]},
            "graphSeal":capture["coordinateGraphSeal"],
            "indexSeal":capture["indexSeal"],
            "semanticModelHash":baseline["semanticModelHash"],
            "analysisInputHash":indexed["analysisInputHash"],
            "analyzerConfigHash":baseline["analyzerConfigHash"],
            "indexedSnapshot":indexed,
        },
    })).ok()?;
    let mut valid = false;
    let observed = super::super::verify::reconciliation::capture_with_inputs(root, |sql, model| {
        valid = validate_local(sql, model);
    });
    (valid && observed.as_ref() == Some(&capture)).then_some(token)
}
