use std::path::Path;

use serde_json::{Value, json};

use super::{
    control_explain::query_seal,
    control_traversal::{project_observation, valid_digest},
};

pub(crate) fn valid_request(arguments: &Value) -> bool {
    super::control_traversal::valid_request(arguments)
        && ["sourceSeal", "indexSeal"]
            .iter()
            .all(|key| arguments.get(*key).is_none_or(valid_digest))
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !valid_request(arguments) {
        return None;
    }
    let observation = crate::semantic_slice::refinement::observe(root)?;
    if !observation.stale
        && ["sourceSeal", "indexSeal"]
            .iter()
            .any(|key| arguments.get(*key).is_some())
    {
        let seal = query_seal(&observation.seal)?;
        if ["sourceSeal", "indexSeal"].iter().any(|key| {
            arguments
                .get(*key)
                .is_some_and(|supplied| supplied != &seal["sealHash"])
        }) {
            return Some(json!({
                "schemaVersion":1,"kind":"refinement_coverage",
                "freshness":{"verdict":"FRESH","reasons":[],"seal":seal},
                "terminalStatus":"refused","reasonCodes":["INDEX_STALE"],"payload":null,
            }));
        }
    }
    let (mut envelope, source_level) = project_observation(observation, arguments)?;
    envelope["kind"] = json!("refinement_coverage");
    if envelope["terminalStatus"] == "refused" {
        return Some(envelope);
    }
    let seal = envelope["freshness"]["seal"]["sealHash"].as_str()?;
    let traversal = &envelope["payload"];
    let source_level = source_level?;
    let target_level = traversal["targetLevel"].as_u64()?;
    let levels =
        (source_level.min(target_level)..=source_level.max(target_level)).collect::<Vec<_>>();
    let (steps, evidence, covered, missing) = match traversal["paths"].as_array()?.as_slice() {
        [] => (json!([]), json!([]), Vec::new(), levels),
        [path] => {
            let evidence = match path["steps"].as_array()?.as_slice() {
                [] if source_level == target_level => json!([]),
                [step] => step["relation"]["evidenceRefs"].clone(),
                _ => return None,
            };
            (path["steps"].clone(), evidence, levels, Vec::new())
        }
        _ => return None,
    };
    let mut projection = json!({
        "schemaVersion":1,"rootCoordinate":traversal["sourceId"],
        "sourceSeal":seal,"indexSeal":seal,"direction":traversal["direction"],
        "levelSpan":{"from":source_level,"to":target_level},
        "visitedCoordinates":traversal["visitedCoordinateIds"],"loadBearingSteps":steps,
        "advisorySteps":[],"governingConstraints":traversal["governingConstraints"],"proofs":traversal["proofs"],
        "coveredLevels":covered,"missingLevels":missing,"loadBearingEvidence":evidence,
        "proofReferences":[],"terminalStatus":traversal["terminalStatus"],
    });
    if let Some(reason) = traversal.get("reasonCode") {
        projection["reasonCode"] = reason.clone();
    }
    projection["budget"] = traversal["budget"].clone();
    projection["compatibilityNormalization"] = traversal["compatibilityNormalization"].clone();
    envelope["payload"] = projection;
    Some(envelope)
}
