use semctx_cli_args::parse_args;
use serde_json::{Value, json};

#[test]
fn replays_the_recorded_typescript_argument_contract() {
    for (index, line) in include_str!("cases.jsonl").lines().enumerate() {
        let record: Value = serde_json::from_str(line).unwrap();
        assert_eq!(record["fn"], "parseArgumentSnapshot");
        let argv: Vec<String> = serde_json::from_value(record["args"][0].clone()).unwrap();
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        let arguments = parse_args(&argv);
        let flags: Vec<_> = arguments
            .flags()
            .iter()
            .map(|(name, value)| (name, value.as_str().map_or(Value::Bool(true), Value::from)))
            .collect();
        let reads: Vec<_> = flags
            .iter()
            .map(|(name, _)| json!([arguments.flag_string(name), arguments.flag_bool(name)]))
            .chain(std::iter::once(json!([
                arguments.flag_string("missing"),
                arguments.flag_bool("missing")
            ])))
            .collect();
        let actual = json!([
            arguments.positionals(),
            flags,
            arguments.duplicate_flags(),
            reads
        ]);
        let expected: Value = serde_json::from_str(record["ok"].as_str().unwrap()).unwrap();
        assert_eq!(actual, expected, "record {}", index + 1);
    }
}
