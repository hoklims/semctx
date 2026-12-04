use serde_json::{Value, json};

pub fn parse_target_binding_value(value: &str) -> Value {
    let mut tokens = value.split(js_whitespace).peekable();
    let mut fields = Vec::with_capacity(3);
    if let Some(first) = tokens.next() {
        fields.push(first);
    }
    while let Some(token) = tokens.next() {
        if !token.is_empty() || tokens.peek().is_none() {
            fields.push(token);
        }
        if fields.len() > 3 {
            break;
        }
    }
    let [target_id, revision_text, artifact_hash] = fields.as_slice() else {
        return diagnostic(
            "CHANGE_TARGET_INVALID",
            "target binding must use \"target <safe-id> <positive revision> <sha256:...>\"",
        );
    };

    if !valid_target_id(target_id) {
        return diagnostic(
            "CHANGE_TARGET_ID_INVALID",
            format!("invalid target id \"{target_id}\" (expected a safe lowercase id)"),
        );
    }
    let Some(revision) = parse_revision(revision_text) else {
        return diagnostic(
            "CHANGE_TARGET_REVISION_INVALID",
            format!(
                "invalid target revision \"{revision_text}\" (expected a positive decimal integer)"
            ),
        );
    };
    if !artifact_hash.strip_prefix("sha256:").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        return diagnostic(
            "CHANGE_TARGET_HASH_INVALID",
            format!(
                "invalid target artifact hash \"{artifact_hash}\" (expected sha256:<64 lowercase hex>)"
            ),
        );
    }

    json!({
        "schemaVersion": 1,
        "targetId": target_id,
        "revision": revision,
        "artifactHash": artifact_hash
    })
}

fn diagnostic(code: &str, message: impl AsRef<str>) -> Value {
    json!({ "code": code, "message": message.as_ref() })
}

fn parse_revision(value: &str) -> Option<u64> {
    if !matches!(value.as_bytes().first(), Some(b'1'..=b'9'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    value
        .parse()
        .ok()
        .filter(|revision| *revision <= 9_007_199_254_740_991)
}

fn valid_target_id(value: &str) -> bool {
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = value.as_bytes();
    bytes.first().copied().is_some_and(alphanumeric)
        && bytes.last().copied().is_some_and(alphanumeric)
        && value
            .bytes()
            .all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'-'))
}

pub(crate) fn js_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character.is_whitespace() && character != '\u{0085}')
}
