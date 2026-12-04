use semctx_co_change::{GitCapture, HistoryFailure, historical_co_changes};
use serde_json::{Value, json};

#[test]
fn real_git_capture_replays_the_original_history_boundary() {
    for (input, expected) in [
        (
            include_str!("history/success.json"),
            json!([{"file": "subject.ts", "coChanged": [{"file":"companion.ts", "commits":2}]}]),
        ),
        (include_str!("history/both-paths.json"), json!([])),
    ] {
        let sample: Value = serde_json::from_str(input).unwrap();
        let paths = paths(&sample);
        let rows = historical_co_changes(&paths, sample["head"].as_str().unwrap(), || {
            let capture = &sample["capture"];
            Ok::<_, ()>(GitCapture {
                success: capture["success"].as_bool().unwrap(),
                stdout: serde_json::from_value(capture["stdout"].clone()).unwrap(),
                stderr: serde_json::from_value(capture["stderr"].clone()).unwrap(),
            })
        })
        .unwrap();
        let output: Vec<_> = rows
            .into_iter()
            .map(|row| {
                let companions: Vec<_> = row
                    .co_changed
                    .into_iter()
                    .map(|pair| json!({"file": pair.file, "commits": pair.commits}))
                    .collect();
                json!({"file": row.file, "coChanged": companions})
            })
            .collect();
        assert_eq!(json!(output), expected);
    }
}

#[test]
fn empty_paths_skip_git_observation() {
    let sample: Value = serde_json::from_str(include_str!("history/no-paths.json")).unwrap();
    let result =
        historical_co_changes::<()>(&paths(&sample), sample["head"].as_str().unwrap(), || {
            panic!("must skip the capture")
        });
    assert!(result.unwrap().is_empty());
}

#[test]
fn observation_failure_is_preserved_while_git_exit_keeps_head_and_detail() {
    let sample: Value = serde_json::from_str(include_str!("history/invalid-head.json")).unwrap();
    let paths = paths(&sample);
    let head = sample["head"].as_str().unwrap();
    let failure = historical_co_changes(&paths, head, || Err::<GitCapture, _>("timed out"));
    assert!(matches!(failure, Err(HistoryFailure::Capture("timed out"))));

    let stderr: Vec<u8> = serde_json::from_value(sample["capture"]["stderr"].clone()).unwrap();
    let result = historical_co_changes(&paths, head, || {
        Ok::<_, ()>(GitCapture {
            success: false,
            stdout: Vec::new(),
            stderr,
        })
    });
    let Err(HistoryFailure::GitExit(error)) = result else {
        panic!("expected a Git failure");
    };
    assert_eq!(error.head, head);
    assert_eq!(error.stderr, "fatal: bad revision 'missing-commit'");
}

fn paths(sample: &Value) -> Vec<String> {
    serde_json::from_value(sample["paths"].clone()).unwrap()
}
