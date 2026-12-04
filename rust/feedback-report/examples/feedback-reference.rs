use semctx_feedback_report::{FeedbackAnswer, build_feedback_record};
use serde_json::Value;
use std::io::{self, Read};

fn main() -> Result<(), String> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|error| error.to_string())?;
    let input: Value = serde_json::from_str(&input).map_err(|error| error.to_string())?;
    let result = build_feedback_record(
        &input["report"],
        input["findingIndex"]
            .as_f64()
            .ok_or("missing finding index")?,
        FeedbackAnswer {
            outcome: input["outcome"].as_str().ok_or("missing outcome")?,
            reason: input["reason"].as_str(),
            note: input["note"].as_str(),
        },
        input["now"].as_str().ok_or("missing observation time")?,
    )?;
    println!("{}", semctx_canonical::canonical_json(&result)?);
    Ok(())
}
