use serde_json::{Value, json};
use url::Url;

include!(concat!(env!("OUT_DIR"), "/control_explorer.rs"));

fn metadata() -> Value {
    json!({"ui":{"csp":{"connectDomains":[],"resourceDomains":[],"frameDomains":[],"baseUriDomains":[]}}})
}

pub(super) fn catalogue() -> Value {
    json!({"resources":[{
        "uri":URI,
        "name":"semctx_control_explorer_app",
        "title":"Semctx Control Explorer",
        "description":"Self-contained read-only view of freshness, coordinate coverage, evidence, and authority.",
        "mimeType":MIME_TYPE,
        "_meta":metadata()
    }]})
}

pub(super) enum ReadError {
    InvalidUri,
    Missing,
}

pub(super) fn read(uri: &str) -> Result<Value, ReadError> {
    let canonical = Url::parse(uri).map_err(|_| ReadError::InvalidUri)?;
    if canonical.as_str() != URI {
        return Err(ReadError::Missing);
    }
    Ok(json!({"contents":[{"uri":URI,"mimeType":MIME_TYPE,"text":HTML,"_meta":metadata()}]}))
}
