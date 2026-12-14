use super::{
    ArtifactScopes, Coordinates, Result, SidecarParts, append_batch, array, canonical_facts, text,
};
use semctx_python_extract::{
    PythonGraphFile, PythonGraphInput, PythonGraphRole, python_ordinary_graph_facts,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn append(
    parts: &mut SidecarParts,
    input: &mut BTreeMap<String, Value>,
    artifacts: &ArtifactScopes<'_>,
    coords: &Coordinates,
    discovery: &Value,
    _capture: &crate::CapturedSources,
) -> Result<()> {
    let mut files = Vec::new();
    for file in array(discovery, "files")? {
        let path = text(file, "relPath")?;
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
        }
    }
    #[cfg(feature = "partial-rust")]
    super::rust::append(parts, input, artifacts, coords, discovery, _capture)?;
    if files.is_empty() {
        return Ok(());
    }
    let request = PythonGraphInput {
        repository_identity: artifacts.repository.into(),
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
        let selected = artifacts.for_file(path, &source, "python", Some("<=3.12"))?;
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
