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

    let relation = &observation.relation;
    let node_id = source.strip_prefix("semantic:")?;
    let source_level = if relation["source"]["nodeId"].as_str() == Some(node_id) {
        observation.high_level
    } else if relation["target"]["nodeId"].as_str() == Some(node_id) {
        observation.low_level
    } else {
        return None;
    };
    let direction_matches = match direction {
        "lower" => target <= source_level,
        "lift" => target >= source_level,
        _ => return None,
    };
    let (visited, paths, terminal, reason, consumed) = if target == source_level {
        (
            vec![source.to_owned()],
            json!([{"coordinates":[source],"steps":[]}]),
            "success",
            None,
            0,
        )
    } else if !direction_matches {
        (
            vec![source.to_owned()],
            json!([]),
            "empty",
            Some("REFINEMENT_DISCONNECTED"),
            0,
        )
    } else {
        adjacent_projection(&observation, source, target, direction, arguments)?
    };
    let mut payload = json!({
        "schemaVersion":2,"direction":direction,"sourceId":source,"targetLevel":target,
        "visitedCoordinateIds":visited,"paths":paths,"governingConstraints":[],
        "proofs":[],"advisoryRelations":[],"terminalStatus":terminal,
    });
    if let Some(reason) = reason {
        payload["reasonCode"] = json!(reason);
    }
    payload["budget"] = json!({"limit":10_000,"consumed":consumed,"remaining":10_000-consumed,"truncated":terminal == "budget_exhausted"});
    payload["compatibilityNormalization"] = json!([]);
    Some((
        json!({
            "schemaVersion":1,"kind":"traversal",
            "freshness":{"verdict":"FRESH","reasons":[],"seal":query_seal(&observation.seal)?},
            "terminalStatus":terminal,"reasonCodes":reason.into_iter().collect::<Vec<_>>(),
            "payload":payload,
        }),
        Some(source_level),
    ))
}

type PathProjection = (Vec<String>, Value, &'static str, Option<&'static str>, u64);

fn adjacent_projection(
    observation: &crate::semantic_slice::refinement::Observation,
    source: &str,
    target: u64,
    direction: &str,
    arguments: &Value,
) -> Option<PathProjection> {
    let relation = &observation.relation;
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
    if arguments["maxDepth"].as_f64() == Some(0.0) {
        return Some((
            vec![source.to_owned()],
            json!([]),
            "budget_exhausted",
            Some("BUDGET_EXHAUSTED"),
            1,
        ));
    }
    let destination = format!("semantic:{}", to["nodeId"].as_str()?);
    let mut visited = vec![source.to_owned(), destination.clone()];
    visited.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let paths = json!([{"coordinates":[source,destination],
        "steps":[{"relation":relation,"from":from,"to":to,"fromLevel":from_level,"toLevel":to_level}]}]);
    Some((visited, paths, "success", None, 1))
}
