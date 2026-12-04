use semantic_dsl_native::{parse_target_binding_value, scan_semantic_blocks};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case<T> {
    args: T,
    ok: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RecordedNumber {
    Finite(f64),
    Special {
        #[serde(rename = "$num")]
        value: SpecialNumber,
    },
}

#[derive(Deserialize)]
enum SpecialNumber {
    #[serde(rename = "-0")]
    NegativeZero,
    NaN,
    Infinity,
    #[serde(rename = "-Infinity")]
    NegativeInfinity,
}

impl RecordedNumber {
    fn as_f64(&self) -> f64 {
        match self {
            Self::Finite(value) => *value,
            Self::Special { value } => match value {
                SpecialNumber::NegativeZero => -0.0,
                SpecialNumber::NaN => f64::NAN,
                SpecialNumber::Infinity => f64::INFINITY,
                SpecialNumber::NegativeInfinity => f64::NEG_INFINITY,
            },
        }
    }
}

#[test]
fn scans_recorded_semantic_blocks() {
    let mut count = 0;
    for line in include_str!("fixtures/scan-blocks.jsonl").lines() {
        let Case {
            args: (lines, file, consumed),
            ok,
        } = serde_json::from_str::<Case<(Vec<String>, String, Vec<RecordedNumber>)>>(line).unwrap();
        let consumed: Vec<_> = consumed
            .iter()
            .map(RecordedNumber::as_f64)
            .filter(|index| *index >= 0.0 && *index < lines.len() as f64 && index.fract() == 0.0)
            .map(|index| index as usize)
            .collect();
        let actual = scan_semantic_blocks(&lines, &file, &consumed);
        assert_eq!(
            actual.to_string(),
            ok.to_string(),
            "recording case {}",
            count + 1
        );
        count += 1;
    }
    assert_eq!(count, 390);
}

#[test]
fn parses_recorded_target_bindings() {
    let mut count = 0;
    for line in include_str!("fixtures/target-binding.jsonl").lines() {
        let Case { args: (value,), ok } = serde_json::from_str::<Case<(String,)>>(line).unwrap();
        assert_eq!(
            parse_target_binding_value(&value).to_string(),
            ok.to_string(),
            "recording case {}",
            count + 1
        );
        count += 1;
    }
    assert_eq!(count, 250);
}
