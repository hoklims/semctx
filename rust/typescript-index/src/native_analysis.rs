use crate::build_claims;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Response {
    schema_version: u32,
    analysis: Analysis,
    sidecar: Value,
    discovery_ledger: Vec<Value>,
    workspace_projection: Value,
    parallelism: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Analysis {
    graph: Value,
    evidence: Vec<Value>,
    unresolved_references: Vec<Value>,
}

pub struct ExtractedAnalysis {
    pub rows: Value,
    pub sidecar: Value,
    pub workspace: Value,
    pub references: Vec<Value>,
    pub discovery_ledger: Vec<Value>,
    pub parallelism: Value,
}

pub fn extract_native_analysis(
    command: &mut Command,
    request: &Value,
    timeout: Duration,
) -> Result<ExtractedAnalysis, String> {
    let mut input = tempfile::tempfile().map_err(|error| error.to_string())?;
    serde_json::to_writer(&input, request).map_err(|error| error.to_string())?;
    input.rewind().map_err(|error| error.to_string())?;
    let mut output = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut diagnostic = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut child = command
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(
            output.try_clone().map_err(|error| error.to_string())?,
        ))
        .stderr(Stdio::from(
            diagnostic.try_clone().map_err(|error| error.to_string())?,
        ))
        .spawn()
        .map_err(|error| format!("unable to start TypeScript extractor: {error}"))?;
    let status = wait(&mut child, &output, &diagnostic, timeout)?;
    let output = read(&mut output)?;
    let diagnostic = read(&mut diagnostic)?;
    if !status.success() || !diagnostic.is_empty() {
        return Err(format!(
            "TypeScript extractor refused ({status}): {}",
            String::from_utf8_lossy(&diagnostic)
        ));
    }
    let response: Response = serde_json::from_slice(&output)
        .map_err(|error| format!("invalid extractor response: {error}"))?;
    if response.schema_version != 1 {
        return Err("invalid extractor response: schema version".into());
    }
    let claims = build_claims(&response.analysis.graph)?;
    Ok(ExtractedAnalysis {
        rows: json!({
            "graph": response.analysis.graph,
            "evidence": response.analysis.evidence,
            "claims": claims,
        }),
        sidecar: response.sidecar,
        workspace: response.workspace_projection,
        references: response.analysis.unresolved_references,
        discovery_ledger: response.discovery_ledger,
        parallelism: response.parallelism,
    })
}

fn read(file: &mut File) -> Result<Vec<u8>, String> {
    file.rewind().map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(OUTPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > OUTPUT_LIMIT {
        return Err("TypeScript extractor exceeded the output limit".into());
    }
    Ok(bytes)
}

fn wait(
    child: &mut Child,
    output: &File,
    diagnostic: &File,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    let started = Instant::now();
    let error = loop {
        match (output.metadata(), diagnostic.metadata()) {
            (Ok(output), Ok(diagnostic))
                if output.len() <= OUTPUT_LIMIT && diagnostic.len() <= OUTPUT_LIMIT => {}
            (Ok(_), Ok(_)) => break "TypeScript extractor exceeded the output limit".to_owned(),
            _ => break "unable to inspect TypeScript extractor output".to_owned(),
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Err(error) => break format!("unable to wait for TypeScript extractor: {error}"),
            Ok(None) if started.elapsed() >= timeout => {
                break "TypeScript extractor timed out".to_owned();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    if let Err(cleanup) = child.kill() {
        return Err(format!("{error}; unable to terminate extractor: {cleanup}"));
    }
    if let Err(cleanup) = child.wait() {
        return Err(format!("{error}; unable to reap extractor: {cleanup}"));
    }
    Err(error)
}
