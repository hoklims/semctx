#![forbid(unsafe_code)]

use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn canonical_json(value: &Value) -> Result<String, String> {
    let mut output = String::new();
    write_value(value, &mut output)?;
    Ok(output)
}

pub fn digest_canonical(value: &Value) -> Result<String, String> {
    Ok(format!(
        "sha256:{:x}",
        Sha256::digest(canonical_json(value)?.as_bytes())
    ))
}

fn write_value(value: &Value, output: &mut String) -> Result<(), String> {
    match value {
        Value::Number(number) => {
            let number = number
                .as_f64()
                .filter(|number| number.is_finite())
                .ok_or_else(nonfinite)?;
            let mut buffer = ryu_js::Buffer::new();
            output.push_str(buffer.format_finite(if number == 0.0 { 0.0 } else { number }));
        }
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_value(item, output)?;
            }
            output.push(']');
        }
        Value::Object(object) => {
            let mut keys: Vec<_> = object.keys().collect();
            keys.sort_unstable_by(
                |left, right| match (array_index(left), array_index(right)) {
                    (Some(left), Some(right)) => left.cmp(&right),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => left.encode_utf16().cmp(right.encode_utf16()),
                },
            );
            output.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push_str(&Value::String(key.clone()).to_string());
                output.push(':');
                write_value(&object[key], output)?;
            }
            output.push('}');
        }
        _ => output.push_str(&value.to_string()),
    }
    Ok(())
}

fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

fn nonfinite() -> String {
    "TypeError: canonical values require finite numbers".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_str, json};

    #[test]
    fn orders_integer_keys_and_unicode_and_preserves_literal_marker_objects() {
        let value = from_str(r#"{"01":null,"10":10,"2":2,"4294967295":5,"":false,"😀":true,"$object":{"$num":"NaN"},"__proto__":{"z":3,"a":1}}"#)
            .expect("valid fixture");
        assert_eq!(
            canonical_json(&value).as_deref(),
            Ok(
                r#"{"2":2,"10":10,"$object":{"$num":"NaN"},"01":null,"4294967295":5,"__proto__":{"a":1,"z":3},"😀":true,"":false}"#
            )
        );
    }

    #[test]
    fn uses_ecmascript_number_boundaries() {
        let value =
            from_str("[5e-324,1e-7,1e-6,1e20,1e21,-0,9007199254740993]").expect("valid fixture");
        assert_eq!(
            canonical_json(&value).as_deref(),
            Ok("[5e-324,1e-7,0.000001,100000000000000000000,1e+21,0,9007199254740992]")
        );
    }

    #[test]
    fn hashes_canonical_bytes() {
        assert_eq!(
            digest_canonical(&json!({})).as_deref(),
            Ok("sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a")
        );
    }
}
