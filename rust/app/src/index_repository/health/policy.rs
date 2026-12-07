use serde_json::{Value, json};

const TYPESCRIPT: &[&str] = &[
    "module",
    "test",
    "function",
    "class",
    "interface",
    "type",
    "enum",
    "migration",
    "capability",
    "invariant",
    "contract",
    "risk",
    "bounded_context",
    "belongs_to",
    "declares",
    "imports",
    "calls",
    "tested_by",
    "covers",
    "implements_capability",
    "constrained_by",
    "related_to",
];
const PYTHON: &[&str] = &[
    "module",
    "test",
    "function",
    "class",
    "capability",
    "invariant",
    "contract",
    "risk",
    "bounded_context",
    "belongs_to",
    "declares",
    "imports",
    "implements_capability",
    "constrained_by",
    "related_to",
];
const RUST: &[&str] = &[
    "module",
    "test",
    "function",
    "type",
    "enum",
    "symbol",
    "capability",
    "invariant",
    "contract",
    "risk",
    "bounded_context",
    "belongs_to",
    "declares",
    "implements_capability",
    "constrained_by",
    "related_to",
    "imports",
    "references",
    "calls",
    "tested_by",
    "covers",
];
const MARKDOWN: &[&str] = &[
    "document",
    "capability",
    "invariant",
    "decision",
    "bounded_context",
    "belongs_to",
    "documents",
    "decides",
    "contradicts",
];
const SQL: &[&str] = &["migration", "invariant", "belongs_to", "related_to"];

pub(super) fn admitted(version: &Value, scope: &Value, kind: &str) -> bool {
    let dialect = &scope["dialectVersion"];
    if version != 1 && version != 2 {
        return false;
    }
    match scope["language"].as_str() {
        Some("typescript") => dialect == "5.9.3" && TYPESCRIPT.contains(&kind),
        Some("javascript") => version == 2 && dialect == "5.9.3" && TYPESCRIPT.contains(&kind),
        Some("python") => version == 2 && dialect == "<=3.12" && PYTHON.contains(&kind),
        Some("rust") => {
            version == 2
                && matches!(dialect.as_str(), Some("2018" | "2021" | "2024"))
                && RUST.contains(&kind)
        }
        Some("markdown") => dialect.is_null() && MARKDOWN.contains(&kind),
        Some("sql") => dialect.is_null() && SQL.contains(&kind),
        _ => false,
    }
}

pub(super) fn requirement(
    version: &Value,
    config_digest: &str,
    scope: &Value,
    kind: &str,
    completeness: &Value,
) -> Option<Value> {
    if !admitted(version, scope, kind) {
        return None;
    }
    let (identity, resolution, claims): (&str, &str, &[&str]) = match scope["language"].as_str()? {
        "typescript" => (
            "@semantic-context/ts-analyzer",
            "typescript-static-v1",
            &["producer-declared"],
        ),
        "javascript" => (
            "@semantic-context/ts-analyzer/javascript",
            "javascript-static-esm-v1",
            &["producer-declared"],
        ),
        "python" => (
            "@semantic-context/python-analyzer",
            "python-static-local-imports-v1",
            &["producer-declared", "partial"],
        ),
        "rust" => (
            "@semantic-context/rust-analyzer",
            match kind {
                "imports" => "rust-module-imports-partial-v1",
                "references" | "calls" | "tested_by" | "covers" => "rust-navigation-test-v1",
                _ => "rust-source-structure-v1",
            },
            &["partial"],
        ),
        "markdown" | "sql" => (
            "@semantic-context/ts-analyzer",
            "structural-source-v1",
            &["producer-declared"],
        ),
        _ => return None,
    };
    if !claims.contains(&completeness.as_str()?) {
        return None;
    }
    let mut schema =
        json!({"schemaVersion":1, "facts":["node", "edge"], "evidence":"source-lines-v1"});
    if version == 2 {
        schema["languages"] = json!(["typescript", "python", "rust", "markdown", "sql"]);
    }
    Some(json!({
        "language":scope["language"], "dialectVersion":scope["dialectVersion"],
        "producer":{"identity":identity, "version":"0.1.0"},
        "producerConfigurationDigest":config_digest,
        "factSchemaDigest":semctx_canonical::digest_canonical(&schema).ok()?,
        "evidenceContract":"source-lines-v1", "resolutionSemantics":resolution,
        "soundnessClaim":"best-effort-static", "completenessClaim":completeness,
    }))
}
