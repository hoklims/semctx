use semctx_observed_diff::observe_diff;
use serde_json::{Value, json};

#[test]
fn replays_typed_recordings() -> Result<(), serde_json::Error> {
    let mut replayed = 0;
    for (index, line) in include_str!("recordings.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line)?;
        let args = &case["args"][0];
        let Some(repository) = args["repositoryIdentity"].as_str() else {
            continue;
        };
        let input = &args["diffBytes"];
        let Some(bytes) = input["$bytes"]
            .as_array()
            .or_else(|| input["$buffer"].as_array())
        else {
            continue;
        };
        let bytes: Vec<u8> = bytes
            .iter()
            .map(|byte| serde_json::from_value(byte.clone()))
            .collect::<Result<_, _>>()?;
        let actual = observe_diff(repository, &bytes);
        if let Some(expected) = case["error"].as_str() {
            let error = actual.expect_err("recorded refusal");
            let (kind, message) = error.split_once(": ").expect("named refusal");
            assert_eq!(case["error_type"], kind, "case {}", index + 1);
            assert_eq!(message, expected, "case {}", index + 1);
        } else {
            let actual: Vec<_> = actual.expect("recorded success").into_iter().map(|hunk| {
                json!({
                    "schemaVersion": 1,
                    "repositoryIdentity": repository,
                    "normalizedPath": hunk.path,
                    "oldRange": { "start": hunk.range.old.start, "lines": hunk.range.old.lines },
                    "newRange": { "start": hunk.range.new.start, "lines": hunk.range.new.lines },
                    "oldBlobId": hunk.old_blob,
                    "newBlobId": hunk.new_blob,
                    "rawHunkBytes": { "$bytes": hunk.raw_bytes },
                    "identity": hunk.identity
                })
            }).collect();
            assert_eq!(json!(actual), case["ok"], "case {}", index + 1);
        }
        replayed += 1;
    }
    assert_eq!(replayed, 29);
    Ok(())
}
