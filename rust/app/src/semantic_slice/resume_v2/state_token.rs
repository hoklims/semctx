use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub(super) fn observe(root: &Path) -> Option<String> {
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
    (super::super::verify::reconciliation::capture(root).as_ref() == Some(&capture))
        .then_some(token)
}
