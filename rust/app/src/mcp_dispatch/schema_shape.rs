#![forbid(unsafe_code)]

use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeError {
    UnsupportedSchema,
    InvalidRecordShape,
}

pub struct SchemaShape {
    schema: Value,
    patterns: BTreeMap<String, Regex>,
}

impl SchemaShape {
    pub fn from_schema(schema: Value) -> Result<Self, ShapeError> {
        let mut patterns = BTreeMap::new();
        inspect_schema(&schema, &schema, &mut patterns)?;
        Ok(Self { schema, patterns })
    }

    pub fn validate(&self, value: &Value, pointer: &str) -> Result<(), ShapeError> {
        if self
            .schema
            .pointer(pointer)
            .is_some_and(|schema| self.accepts(value, schema, 0))
        {
            Ok(())
        } else {
            Err(ShapeError::InvalidRecordShape)
        }
    }

    fn accepts(&self, value: &Value, schema: &Value, depth: usize) -> bool {
        if depth > 128 {
            return false;
        }
        let accepts = |value, schema| self.accepts(value, schema, depth + 1);
        if let Some(reference) = schema["$ref"].as_str() {
            return self
                .schema
                .pointer(&reference[1..])
                .is_some_and(|schema| accepts(value, schema));
        }
        if let Some(variants) = schema["anyOf"].as_array() {
            return variants.iter().any(|variant| accepts(value, variant));
        }
        if let Some(expected) = schema.get("const")
            && !same_primitive(value, expected)
        {
            return false;
        }
        if let Some(variants) = schema["enum"].as_array()
            && !variants
                .iter()
                .any(|variant| same_primitive(value, variant))
        {
            return false;
        }
        match schema["type"].as_str() {
            Some("object") => {
                let Some(fields) = value.as_object() else {
                    return false;
                };
                let Some(properties) = schema["properties"].as_object() else {
                    return false;
                };
                if schema["required"].as_array().is_some_and(|keys| {
                    keys.iter()
                        .any(|key| key.as_str().is_none_or(|key| !fields.contains_key(key)))
                }) {
                    return false;
                }
                fields.iter().all(|(key, field)| match properties.get(key) {
                    Some(schema) => accepts(field, schema),
                    None => schema["additionalProperties"] != false,
                })
            }
            Some("array") => value.as_array().is_some_and(|items| {
                schema["minItems"]
                    .as_u64()
                    .is_none_or(|minimum| items.len() as u64 >= minimum)
                    && items.iter().all(|item| accepts(item, &schema["items"]))
            }),
            Some("string") => value.as_str().is_some_and(|value| {
                schema["minLength"]
                    .as_u64()
                    .is_none_or(|minimum| value.encode_utf16().count() as u64 >= minimum)
                    && schema["pattern"]
                        .as_str()
                        .is_none_or(|pattern| self.patterns[pattern].is_match(value))
            }),
            Some("number" | "integer") => value.as_f64().is_some_and(|number| {
                (schema["type"] != "integer" || number.fract() == 0.0)
                    && schema["minimum"]
                        .as_f64()
                        .is_none_or(|minimum| number >= minimum)
                    && schema["maximum"]
                        .as_f64()
                        .is_none_or(|maximum| number <= maximum)
                    && schema["exclusiveMinimum"]
                        .as_f64()
                        .is_none_or(|minimum| number > minimum)
            }),
            Some("boolean") => value.is_boolean(),
            Some("null") => value.is_null(),
            None => true,
            _ => false,
        }
    }
}

fn same_primitive(left: &Value, right: &Value) -> bool {
    if let (Some(left), Some(right)) = (left.as_f64(), right.as_f64()) {
        left == right
    } else {
        left == right
    }
}

fn inspect_schema(
    node: &Value,
    root: &Value,
    patterns: &mut BTreeMap<String, Regex>,
) -> Result<(), ShapeError> {
    let fields = node.as_object().ok_or(ShapeError::UnsupportedSchema)?;
    for (field, value) in fields {
        match field.as_str() {
            "$ref" => {
                let pointer = value
                    .as_str()
                    .and_then(|reference| reference.strip_prefix("#/"))
                    .ok_or(ShapeError::UnsupportedSchema)?;
                if root.pointer(&format!("/{pointer}")).is_none() {
                    return Err(ShapeError::UnsupportedSchema);
                }
            }
            "pattern" => {
                let pattern = value.as_str().ok_or(ShapeError::UnsupportedSchema)?;
                if !patterns.contains_key(pattern) {
                    let expression = pattern
                        .replace("\\d", "[0-9]")
                        .replace(".+", "[^\\r\\n\\u{2028}\\u{2029}]+");
                    let compiled =
                        Regex::new(&expression).map_err(|_| ShapeError::UnsupportedSchema)?;
                    patterns.insert(pattern.into(), compiled);
                }
            }
            "properties" => {
                for child in value
                    .as_object()
                    .ok_or(ShapeError::UnsupportedSchema)?
                    .values()
                {
                    inspect_schema(child, root, patterns)?;
                }
            }
            "anyOf" => {
                for child in value.as_array().ok_or(ShapeError::UnsupportedSchema)? {
                    inspect_schema(child, root, patterns)?;
                }
            }
            "items" => inspect_schema(value, root, patterns)?,
            "format" if value == "date-time" && node["pattern"].is_string() => {}
            "$schema"
            | "description"
            | "type"
            | "const"
            | "required"
            | "additionalProperties"
            | "enum"
            | "minItems"
            | "minLength"
            | "minimum"
            | "maximum"
            | "exclusiveMinimum" => {}
            _ => return Err(ShapeError::UnsupportedSchema),
        }
    }
    Ok(())
}
