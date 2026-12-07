use serde_json::{Map, Value};

pub(super) fn compiler_readable(
    manifest: &Map<String, Value>,
    paths: impl IntoIterator<Item = impl AsRef<str>>,
) -> bool {
    let Some(exports) = manifest.get("exports").and_then(Value::as_object) else {
        return false;
    };
    let Some((output, stem)) = exports
        .get("default")
        .and_then(Value::as_str)
        .and_then(|path| path.strip_prefix("./"))
        .and_then(|path| path.strip_suffix(".js"))
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    if !file_component(output)
        || !file_component(stem)
        || output.eq_ignore_ascii_case("node_modules")
        || exports.len() != 2
        || exports.get("types") != Some(&Value::String(format!("./{output}/{stem}.d.ts")))
        || manifest.get("files") != Some(&serde_json::json!([output]))
        || manifest.get("type").and_then(Value::as_str) != Some("module")
        || paths.into_iter().any(|path| {
            path.as_ref()
                .split('/')
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case(output))
        })
    {
        return false;
    }
    manifest.iter().all(|(key, value)| match key.as_str() {
        "name" | "version" | "description" | "license" | "funding" | "author" | "repository" => {
            value.is_string()
        }
        "private" | "sideEffects" => value.is_boolean(),
        "type" | "exports" | "files" => true,
        "keywords" => value
            .as_array()
            .is_some_and(|entries| entries.iter().all(Value::is_string)),
        "scripts" | "dependencies" | "devDependencies" | "engines" => value
            .as_object()
            .is_some_and(|entries| entries.values().all(Value::is_string)),
        "xo" => value
            .as_array()
            .is_some_and(|entries| entries.iter().all(Value::is_object)),
        _ => false,
    })
}

fn file_component(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn distribution_exports_present_as_compiler_data_only_when_the_namespace_is_absent() {
        let manifest = json!({
            "name": "test-kit", "type": "module",
            "exports": {"types": "./output/entry.d.ts", "default": "./output/entry.js"},
            "files": ["output"], "scripts": {"prepack": "unknown lifecycle"},
            "dependencies": {"other-kit": "^1"}, "xo": [{"rules": {"ignored": "off"}}],
        });
        let value = manifest.as_object().unwrap();
        assert!(compiler_readable(
            value,
            ["package.json", "source/entry.ts"]
        ));
        assert!(!compiler_readable(value, ["output"]));
        assert!(!compiler_readable(value, ["output/entry.js"]));
        assert!(!compiler_readable(value, ["OUTPUT/entry.d.ts"]));
        for (key, changed) in [
            ("imports", json!({"#private": "./source/entry.ts"})),
            ("typesVersions", json!({"*": {"*": ["*"]}})),
            (
                "exports",
                json!({"types": "./output/entry.d.ts", "default": "./output/../entry.js"}),
            ),
            (
                "exports",
                json!({"types": "./output/other.d.ts", "default": "./output/entry.js"}),
            ),
            ("files", json!(["output", "source"])),
            (
                "exports",
                json!({"types": "./output/entry.d.ts", "default": "./node_modules/entry.js"}),
            ),
        ] {
            let mut active = value.clone();
            active.insert(key.into(), changed);
            assert!(!compiler_readable(&active, ["package.json"]));
        }
    }
}
