use super::{Coordinates, Result, SidecarParts, append_batch, array, canonical_facts, scope, text};
use semctx_python_extract::{
    PythonGraphFile, PythonGraphInput, PythonGraphRole, python_ordinary_graph_facts,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn append(
    parts: &mut SidecarParts,
    input: &mut BTreeMap<String, Value>,
    repository: &str,
    coords: &Coordinates,
    discovery: &Value,
) -> Result<()> {
    let mut files = Vec::new();
    for file in array(discovery, "files")? {
        let path = text(file, "relPath")?;
        let source = json!({"relPath":path,"role":file["role"],"language":file["language"],
            "content":text(file,"content")?.replace("\r\n","\n")});
        if file["language"] == "python" {
            files.push(PythonGraphFile {
                rel_path: path.into(),
                content: text(file, "content")?.into(),
                role: match text(file, "role")? {
                    "source" => PythonGraphRole::Source,
                    "test" => PythonGraphRole::Test,
                    _ => return Err(format!("invalid Python role for {path}")),
                },
            });
        } else if file["language"] == "typescript"
            && [".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|s| path.ends_with(s))
        {
            let selected = scope(
                repository,
                &[path],
                &source,
                "typescript",
                Some("7.1.0-dev"),
            )?;
            parts.ledger.push(json!({"candidateIdentity":format!("typescript:{path}"),"scope":selected,
                "selectionDecision":"selected","analysisOutcome":"unsupported","selectionReasons":[],
                "analysisReasons":["SOURCE_DECLARATION_FILE_UNSUPPORTED"],"selectedProducer":coords.producer}));
            if input.insert(path.to_owned(), source).is_some() {
                return Err("duplicate declaration".into());
            }
        }
    }
    if files.is_empty() {
        return Ok(());
    }
    let request = PythonGraphInput {
        repository_identity: repository.into(),
        files,
    };
    let mut report = python_ordinary_graph_facts(&request)
        .map_err(|e| format!("native Python analysis: {e}"))?;
    let producer = Coordinates {
        producer: json!({"identity":"@semantic-context/python-extract/experimental-native","version":env!("CARGO_PKG_VERSION")}),
        config: coords.config.clone(),
        schema: coords.schema.clone(),
    };
    for file in &request.files {
        let path = file.rel_path.as_ref();
        let source = json!({"relPath":path,"role":file.role,"language":"python","content":file.content.replace("\r\n","\n")});
        let selected = scope(repository, &[path], &source, "python", Some("<=3.12"))?;
        let mut facts = report["factsByPath"]
            .get_mut(path)
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .ok_or("missing native Python facts")?;
        for fact in &mut facts {
            fact["ordinal"] = json!(0);
        }
        let reasons = report["reasonsByPath"]
            .get(path)
            .cloned()
            .unwrap_or(json!([]));
        let offset = parts.profiles.len();
        append_batch(parts, &producer, selected.clone(), canonical_facts(facts)?)?;
        for profile in &mut parts.profiles[offset..] {
            profile["resolutionSemantics"] = json!("python-static-local-imports-v1");
            if reasons != json!([]) {
                profile["completenessClaim"] = json!("partial");
            }
        }
        parts.ledger.push(
            json!({"candidateIdentity":format!("python:{path}"),"scope":selected,
            "selectionDecision":"selected","analysisOutcome":"analyzed","selectionReasons":[],
            "analysisReasons":reasons,"selectedProducer":producer.producer}),
        );
        if input.insert(path.to_owned(), source).is_some() {
            return Err("duplicate Python source".into());
        }
    }
    Ok(())
}
