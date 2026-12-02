use std::path::Path;

use serde_json::{Value, json};

use super::{control_explain::query_seal, control_trace::valid_arguments};

pub(crate) fn valid_request(arguments: &Value) -> bool {
    if arguments.get("targetLevel").is_none() || arguments.get("direction").is_none() {
        return false;
    }
    if valid_arguments(arguments) {
        return true;
    }
    if !valid_digest(&arguments["sourceId"]) {
        return false;
    }
    let mut coordinate = arguments.clone();
    coordinate["sourceId"] = json!("semantic:valid");
    valid_arguments(&coordinate)
}

pub(super) fn valid_digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|id| id.strip_prefix("sha256:"))
        .is_some_and(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    observed_report(root, arguments).map(|(report, _)| report)
}

pub(super) fn observed_report(root: &Path, arguments: &Value) -> Option<(Value, Option<u64>)> {
    if !valid_request(arguments) {
        return None;
    }
    project_observation(crate::semantic_slice::refinement::observe(root)?, arguments)
}

pub(super) fn project_observation(
    observation: crate::semantic_slice::refinement::Observation,
    arguments: &Value,
) -> Option<(Value, Option<u64>)> {
    let source = arguments["sourceId"].as_str()?;
    let target = arguments["targetLevel"].as_f64()? as u64;
    let direction = arguments["direction"].as_str()?;
    if observation.stale {
        return Some((
            json!({
                "schemaVersion":1,"kind":"traversal",
                "freshness":{"verdict":"STALE","reasons":["HEAD_MISMATCH"],"seal":query_seal(&observation.seal)?},
                "terminalStatus":"refused","reasonCodes":["INDEX_STALE"],"payload":null,
            }),
            None,
        ));
    }

    let relation = observation.relation;
    let (from, to, from_level, to_level) = match direction {
        "lower" => (
            &relation["source"],
            &relation["target"],
            observation.high_level,
            observation.low_level,
        ),
        "lift" => (
            &relation["target"],
            &relation["source"],
            observation.low_level,
            observation.high_level,
        ),
        _ => return None,
    };
    if source.strip_prefix("semantic:")? != from["nodeId"].as_str()? || target != to_level {
        return None;
    }
    let destination = format!("semantic:{}", to["nodeId"].as_str()?);
    let bounded = arguments["maxDepth"].as_f64() == Some(0.0);
    let terminal = if bounded {
        "budget_exhausted"
    } else {
        "success"
    };
    let (visited, paths) = if bounded {
        (vec![source], json!([]))
    } else {
        let mut visited = vec![source, destination.as_str()];
        visited.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
        (
            visited,
            json!([{"coordinates":[source,destination],
            "steps":[{"relation":relation,"from":from,"to":to,"fromLevel":from_level,"toLevel":to_level}]}]),
        )
    };
    let mut payload = json!({
        "schemaVersion":2,"direction":direction,"sourceId":source,"targetLevel":target,
        "visitedCoordinateIds":visited,"paths":paths,"governingConstraints":[],
        "proofs":[],"advisoryRelations":[],"terminalStatus":terminal,
    });
    if bounded {
        payload["reasonCode"] = json!("BUDGET_EXHAUSTED");
    }
    payload["budget"] = json!({"limit":10_000,"consumed":1,"remaining":9_999,"truncated":bounded});
    payload["compatibilityNormalization"] = json!([]);
    Some((
        json!({
            "schemaVersion":1,"kind":"traversal",
            "freshness":{"verdict":"FRESH","reasons":[],"seal":query_seal(&observation.seal)?},
            "terminalStatus":terminal,"reasonCodes":if bounded { vec!["BUDGET_EXHAUSTED"] } else { vec![] },
            "payload":payload,
        }),
        Some(from_level),
    ))
}
