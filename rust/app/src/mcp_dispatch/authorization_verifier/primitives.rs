use serde_json::{Value, json};
pub(crate) fn strict(value: &Value, required: &[&str], optional: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        required.iter().all(|key| object.contains_key(*key))
            && object
                .keys()
                .all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
    })
}

pub(crate) fn one(value: &Value) -> bool {
    value.as_f64() == Some(1.0)
}

pub(crate) fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.is_empty())
}

pub(crate) fn member(value: &Value, names: &[&str]) -> bool {
    value.as_str().is_some_and(|name| names.contains(&name))
}

pub(crate) fn hash(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

pub(crate) fn list(value: &Value, check: fn(&Value) -> bool) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.iter().all(check))
}

pub(crate) fn nonempty_list(value: &Value, check: fn(&Value) -> bool) -> bool {
    value
        .as_array()
        .is_some_and(|values| !values.is_empty() && values.iter().all(check))
}

pub(crate) fn optional(value: &Value, key: &str, check: fn(&Value) -> bool) -> bool {
    value.get(key).is_none_or(check)
}

pub(crate) fn coordinate(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("repo:"))
        .is_some_and(|name| {
            !name.is_empty() && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

pub(crate) fn repository_path(value: &Value) -> bool {
    value.as_str().is_some_and(|path| {
        !path.contains(['\0', '\\'])
            && !matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
            && path
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | ".."))
    })
}

pub(crate) fn target(value: &Value) -> bool {
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    strict(
        value,
        &["schemaVersion", "targetId", "revision", "artifactHash"],
        &[],
    ) && one(&value["schemaVersion"])
        && hash(&value["artifactHash"])
        && value["revision"]
            .as_f64()
            .is_some_and(|n| (1.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0)
        && value["targetId"].as_str().is_some_and(|id| {
            id.bytes().next().is_some_and(edge)
                && id.bytes().last().is_some_and(edge)
                && id.bytes().all(|b| edge(b) || matches!(b, b'.' | b'-'))
        })
}

pub(crate) fn declared_scope(value: &Value) -> bool {
    match value["kind"].as_str() {
        Some("exact_coordinate") => {
            strict(value, &["kind", "bindingId", "coordinateId"], &[])
                && nonempty(&value["bindingId"])
                && coordinate(&value["coordinateId"])
        }
        Some("file") => {
            strict(value, &["kind", "bindingId", "path"], &[])
                && nonempty(&value["bindingId"])
                && repository_path(&value["path"])
        }
        Some("coordinate_set") => {
            strict(
                value,
                &["kind", "bindingIds", "coordinateIds"],
                &["filePaths"],
            ) && nonempty_list(&value["bindingIds"], nonempty)
                && list(&value["coordinateIds"], coordinate)
                && optional(value, "filePaths", |v| list(v, repository_path))
        }
        _ => false,
    }
}

pub(crate) fn ordered_array(value: &Value, id: Option<&str>) -> bool {
    value.as_array().unwrap().windows(2).all(|pair| {
        let keys = [&pair[0], &pair[1]].map(|value| match id {
            Some(id) => value[id].as_str().unwrap(),
            None => value.as_str().unwrap(),
        });
        keys[0].encode_utf16().cmp(keys[1].encode_utf16()).is_lt()
    })
}

pub(crate) fn ordered_fields(value: &Value, fields: &[&str]) -> bool {
    fields.iter().all(|field| {
        value
            .get(field)
            .is_none_or(|value| ordered_array(value, None))
    })
}

pub(crate) fn domain_hash(domain: &str, value: &Value) -> Result<String, String> {
    semctx_canonical::digest_canonical(&json!({"domain": domain, "value": value}))
}
