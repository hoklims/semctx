use serde_json::Value;

pub(crate) enum FrameCommand {
    Binding(Value),
    Invalid,
    Unsupported,
}

pub(crate) fn project_command(command: &Value) -> FrameCommand {
    let Some(fields) = command.as_object() else {
        return FrameCommand::Invalid;
    };
    let mut binding = fields.clone();
    binding.shift_remove("taskFrameAdvisory");
    binding.shift_remove("targetSelection");
    let binding = Value::Object(binding);
    if !crate::mcp_dispatch::binding_input::valid(&binding) {
        return FrameCommand::Invalid;
    }
    let advisory = match fields.get("taskFrameAdvisory") {
        Some(advisory) => {
            let Some(advisory) = advisory.as_object() else {
                return FrameCommand::Invalid;
            };
            if advisory.iter().any(|(key, value)| match key.as_str() {
                "profileCandidate" => !matches!(
                    value.as_str(),
                    Some("local_patch" | "refactor" | "feature" | "redesign" | "migration")
                ),
                "altitudeCandidate" => value
                    .as_f64()
                    .is_none_or(|level| !(0.0..=6.0).contains(&level) || level.fract() != 0.0),
                _ => true,
            }) {
                return FrameCommand::Invalid;
            }
            !advisory.is_empty()
        }
        None => false,
    };
    if let Some(target) = fields.get("targetSelection") {
        if !valid_selection(target) {
            return FrameCommand::Invalid;
        }
        return FrameCommand::Unsupported;
    }
    if advisory {
        return FrameCommand::Unsupported;
    }
    FrameCommand::Binding(binding)
}

fn valid_selection(target: &Value) -> bool {
    let Some(selection) = target.as_object().filter(|selection| selection.len() == 1) else {
        return false;
    };
    let Some(reference) = selection
        .get("reference")
        .and_then(Value::as_object)
        .filter(|reference| reference.len() == 4)
    else {
        return false;
    };
    let valid_id = reference
        .get("targetId")
        .and_then(Value::as_str)
        .is_some_and(|id| {
            let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
            id.bytes().next().is_some_and(alphanumeric)
                && id.bytes().last().is_some_and(alphanumeric)
                && id
                    .bytes()
                    .all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'-'))
        });
    let valid_revision = reference
        .get("revision")
        .and_then(Value::as_f64)
        .is_some_and(|revision| {
            (1.0..=9_007_199_254_740_991.0).contains(&revision) && revision.fract() == 0.0
        });
    let valid_hash = reference
        .get("artifactHash")
        .and_then(Value::as_str)
        .and_then(|hash| hash.strip_prefix("sha256:"))
        .is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        });
    reference.get("schemaVersion").and_then(Value::as_f64) == Some(1.0)
        && valid_id
        && valid_revision
        && valid_hash
}
