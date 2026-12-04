#![forbid(unsafe_code)]

use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigVersion {
    V1,
    V2,
}

pub enum ConfigProjection {
    Parsed(ParsedConfig),
    UseReference,
}

pub struct ParsedConfig {
    version: ConfigVersion,
    value: Value,
}

impl ParsedConfig {
    pub fn version(&self) -> ConfigVersion {
        self.version
    }

    pub fn into_json(self) -> Value {
        self.value
    }
}

pub fn project_config(source: &str) -> ConfigProjection {
    match parse_config(source) {
        Some(config) => ConfigProjection::Parsed(config),
        None => ConfigProjection::UseReference,
    }
}

const SEVERITY: &[&str] = &["warn", "block"];
const PROFILE: &str = "public-monorepo-static-v1";
const QUALIFIED: &str = "qualified-static-v1";

fn parse_config(source: &str) -> Option<ParsedConfig> {
    let input: Value = serde_json::from_str(source).ok()?;
    let input = input.as_object()?;
    let mut output = Map::new();
    optional(input, &mut output, "repositoryRoot", string)?;
    for key in [
        "include",
        "exclude",
        "docsDirs",
        "migrationsDirs",
        "testGlobs",
    ] {
        required(input, &mut output, key, |value| array(value, string))?;
    }
    required(input, &mut output, "semanticProvider", |value| {
        one_of(value, &["none", "cocoindex"])
    })?;
    required(input, &mut output, "blockingRules", |value| {
        array(value, rule)
    })?;
    optional(input, &mut output, "semantic", semantic)?;
    let version = match input.get("version")?.as_f64()? {
        1.0 if !input.contains_key("analysisProfile")
            && input.get("selectionMode").and_then(Value::as_str) != Some(QUALIFIED) =>
        {
            output.insert("version".into(), 1.into());
            ConfigVersion::V1
        }
        2.0 => {
            output.insert("version".into(), 2.into());
            optional(input, &mut output, "analysisProfile", |value| {
                one_of(value, &[PROFILE])
            })?;
            required(input, &mut output, "selectionMode", |value| {
                one_of(value, &["globs-v1", QUALIFIED])
            })?;
            if output.contains_key("analysisProfile")
                != (output.get("selectionMode").and_then(Value::as_str) == Some(QUALIFIED))
            {
                return None;
            }
            required(input, &mut output, "languages", languages)?;
            optional(input, &mut output, "rust", navigation)?;
            ConfigVersion::V2
        }
        _ => return None,
    };
    Some(ParsedConfig {
        version,
        value: output.into(),
    })
}

fn required(
    input: &Map<String, Value>,
    output: &mut Map<String, Value>,
    key: &str,
    check: impl FnOnce(&Value) -> Option<Value>,
) -> Option<()> {
    output.insert(key.into(), check(input.get(key)?)?);
    Some(())
}

fn optional(
    input: &Map<String, Value>,
    output: &mut Map<String, Value>,
    key: &str,
    check: impl FnOnce(&Value) -> Option<Value>,
) -> Option<()> {
    if let Some(value) = input.get(key) {
        output.insert(key.into(), check(value)?);
    }
    Some(())
}

fn string(value: &Value) -> Option<Value> {
    value.as_str().map(Value::from)
}

fn boolean(value: &Value) -> Option<Value> {
    value.as_bool().map(Value::from)
}

fn array(value: &Value, check: impl Fn(&Value) -> Option<Value>) -> Option<Value> {
    value
        .as_array()?
        .iter()
        .map(check)
        .collect::<Option<Vec<_>>>()
        .map(Value::from)
}

fn one_of(value: &Value, options: &[&str]) -> Option<Value> {
    let value = value.as_str()?;
    options.contains(&value).then(|| value.into())
}

pub fn blocking_condition(value: &str) -> Option<&'static str> {
    [
        "invariant_touched_without_test",
        "critical_contract_changed_without_test",
        "contract_changed_without_test",
        "contradiction_unresolved",
        "security_surface_without_verification",
        "analysis_scope_incomplete",
        "index_binding_stale",
    ]
    .into_iter()
    .find(|condition| *condition == value)
}

fn rule(value: &Value) -> Option<Value> {
    let input = value.as_object()?;
    let mut output = Map::new();
    required(input, &mut output, "id", string)?;
    required(input, &mut output, "description", string)?;
    required(input, &mut output, "when", |value| {
        blocking_condition(value.as_str()?).map(|condition| Value::String(condition.into()))
    })?;
    required(input, &mut output, "severity", |value| {
        one_of(value, SEVERITY)
    })?;
    optional(input, &mut output, "tier", |value| {
        one_of(value, &["strict", "advisory"])
    })?;
    Some(output.into())
}

fn semantic(value: &Value) -> Option<Value> {
    let input = value.as_object()?;
    let mut output = Map::new();
    required(input, &mut output, "enabled", boolean)?;
    required(input, &mut output, "criticalInvariantTags", |value| {
        array(value, string)
    })?;
    for key in ["openUnknownSeverity", "supersededDecisionSeverity"] {
        required(input, &mut output, key, |value| one_of(value, SEVERITY))?;
    }
    required(input, &mut output, "requireProofForActiveChange", boolean)?;
    Some(output.into())
}

fn language_index(key: &str) -> Option<u32> {
    let index = key.parse::<u32>().ok()?;
    (index < u32::MAX && index.to_string() == key).then_some(index)
}

fn languages(value: &Value) -> Option<Value> {
    let mut entries: Vec<_> = value.as_object()?.iter().collect();
    entries.sort_by_key(|(name, _)| language_index(name).unwrap_or(u32::MAX));
    let mut output = Map::new();
    for (name, setting) in entries {
        let setting = one_of(setting, &["on", "off"])?;
        if name != "__proto__" {
            output.insert(name.clone(), setting);
        }
    }
    Some(output.into())
}

fn ascii_name(value: &Value, slash: bool) -> Option<Value> {
    let text = value.as_str()?;
    (!text.is_empty()
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-') || (slash && byte == b'/')
        }))
    .then(|| text.into())
}

fn navigation(value: &Value) -> Option<Value> {
    let input = value.as_object()?;
    let mut output = Map::new();
    required(input, &mut output, "mode", |value| {
        one_of(value, &["navigation"])
    })?;
    required(input, &mut output, "trusted", |value| {
        value.as_bool()?.then_some(true.into())
    })?;
    required(input, &mut output, "rustAnalyzerPath", |value| {
        value
            .as_str()
            .filter(|value| !value.is_empty())
            .map(Value::from)
    })?;
    required(input, &mut output, "rustAnalyzerSha256", |value| {
        let text = value.as_str()?;
        (text.len() == 64
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
        .then(|| text.into())
    })?;
    required(input, &mut output, "toolchainRoot", |value| {
        value
            .as_str()
            .filter(|value| !value.is_empty())
            .map(Value::from)
    })?;
    required(input, &mut output, "target", |value| {
        ascii_name(value, false)
    })?;
    required(input, &mut output, "features", |value| {
        array(value, |value| ascii_name(value, true))
    })?;
    required(input, &mut output, "budgetMs", |value| {
        let budget = value.as_f64()?;
        ((1000.0..=600000.0).contains(&budget) && budget.fract() == 0.0)
            .then(|| (budget as u32).into())
    })?;
    (input.len() == output.len()).then(|| output.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discards_unknown_fields_and_leaves_root_to_the_caller() {
        let source = r#"{"version":1,"include":[],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[],"legacyField":7}"#;
        let ConfigProjection::Parsed(parsed) = project_config(source) else {
            panic!("expected a config projection");
        };
        assert_eq!(parsed.version(), ConfigVersion::V1);
        let value = parsed.into_json();
        assert!(value.get("legacyField").is_none());
        assert!(value.get("repositoryRoot").is_none());
    }

    #[test]
    fn refuses_wrong_profile_pair_and_malformed_config() {
        let source = r#"{"version":2,"include":[],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[],"selectionMode":"qualified-static-v1","languages":{}}"#;
        assert!(matches!(
            project_config(source),
            ConfigProjection::UseReference
        ));
        assert!(matches!(
            project_config("{"),
            ConfigProjection::UseReference
        ));
    }
}
