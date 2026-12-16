use crate::claims::projected_claims;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CaptureResponse {
    schema_version: u32,
    analysis_inputs: AnalysisInputs,
    request: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalysisInputs {
    domain: String,
    manifest: Value,
}

pub struct CapturedAnalysisInputs {
    pub request: Value,
    pub input_hash: String,
    /// Includes inherited configuration reads even when discovery excludes the path.
    pub manifest: Value,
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
    let output = invoke(command, request, timeout)?;
    let response: Response = serde_json::from_slice(&output)
        .map_err(|error| format!("invalid extractor response: {error}"))?;
    decoded_analysis(response, false)
}

fn decoded_analysis(response: Response, bound_sources: bool) -> Result<ExtractedAnalysis, String> {
    if response.schema_version != 1 {
        return Err("invalid extractor response: schema version".into());
    }
    let claims = projected_claims(&response.analysis.graph, bound_sources)?;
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

pub fn capture_native_analysis_inputs(
    command: &mut Command,
    request: &Value,
    timeout: Duration,
) -> Result<CapturedAnalysisInputs, String> {
    let output = invoke(command, request, timeout)?;
    let response: CaptureResponse = serde_json::from_slice(&output)
        .map_err(|error| format!("invalid input capture response: {error}"))?;
    decoded_capture(response, request)
}

fn decoded_capture(
    response: CaptureResponse,
    request: &Value,
) -> Result<CapturedAnalysisInputs, String> {
    let inputs = response.analysis_inputs;
    let expected_domain = if request["config"]["version"] == 2
        && request["config"]["selectionMode"] == "qualified-static-v1"
    {
        "qualified-analysis-input-v1"
    } else {
        "analysis-input-manifest"
    };
    if response.schema_version != 1
        || inputs.domain != expected_domain
        || !inputs.manifest.is_object()
        || inputs.manifest["config"] != request["config"]
        || !inputs.manifest["files"].is_array()
        || response.request["schemaVersion"] != 1
        || response.request["config"] != request["config"]
        || response.request["workers"] != request["workers"]
        || !response.request["discovery"]["files"].is_array()
        || !response.request["discovery"]["candidates"].is_array()
        || expected_domain == "qualified-analysis-input-v1"
            && !response.request["compilerInputs"].is_array()
    {
        return Err("invalid input capture response: unsupported manifest".into());
    }
    let manifest = semctx_canonical::canonical_json(&inputs.manifest)?;
    let mut hash = Sha256::new();
    hash.update(format!("semctx:{}:v1\0", inputs.domain));
    hash.update(manifest.as_bytes());
    Ok(CapturedAnalysisInputs {
        request: response.request,
        input_hash: format!("sha256:{:x}", hash.finalize()),
        manifest: inputs.manifest,
    })
}

/// Private in-process adapter. The caller supplies the compiler identity
/// embedded in its own build, never a value read from the index.
pub struct PinnedPreview {
    bundle: std::path::PathBuf,
    compiler: String,
}

impl PinnedPreview {
    pub fn new(bundle: std::path::PathBuf, sha256: &str) -> Result<Self, String> {
        if sha256.len() != 64 || !sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("expected a build-time native compiler SHA-256".into());
        }
        Ok(Self {
            bundle,
            compiler: format!("sha256:{}", sha256.to_ascii_lowercase()),
        })
    }

    pub fn identity(&self) -> &str {
        &self.compiler
    }

    pub fn available(&self) -> bool {
        crate::preview::preview_assets(&self.bundle)
            .and_then(|assets| crate::preview::compiler_digest(&assets.compiler))
            .is_ok_and(|digest| digest == self.compiler)
    }

    pub fn serve(&self, request: &Value) -> Result<Value, String> {
        crate::protocol::process(request, &self.bundle, Some(self.identity()))
    }

    pub fn capture(&self, request: &Value) -> Result<CapturedAnalysisInputs, String> {
        let response = serde_json::from_value(self.serve(request)?).map_err(|e| e.to_string())?;
        decoded_capture(response, request)
    }

    pub fn extract(&self, request: &Value) -> Result<ExtractedAnalysis, String> {
        let response = serde_json::from_value(self.serve(request)?).map_err(|e| e.to_string())?;
        decoded_analysis(response, true)
    }

    /// Capture and extract an already-isolated private snapshot (such as a
    /// materialized Git merge-base checkout) in a single pinned transaction.
    /// Must never be called on a live working tree because post-extraction
    /// re-verification re-reads the discovered inputs rather than repeating
    /// compiler discovery. `before_extract` runs before compilation starts.
    pub fn capture_and_extract_immutable(
        &self,
        request: &Value,
        before_extract: impl FnOnce(&CapturedAnalysisInputs) -> Result<(), String>,
    ) -> Result<(CapturedAnalysisInputs, ExtractedAnalysis), String> {
        let mut decoded = None;
        let (_, analysis) = crate::protocol::process_immutable_extract(
            request,
            &self.bundle,
            self.identity(),
            |observed| {
                let response =
                    serde_json::from_value(observed.clone()).map_err(|e| e.to_string())?;
                let captured = decoded_capture(response, request)?;
                before_extract(&captured)?;
                decoded = Some(captured);
                Ok(())
            },
        )?;
        let captured = decoded.ok_or("missing captured immutable inputs")?;
        let response = serde_json::from_value(analysis).map_err(|e| e.to_string())?;
        Ok((captured, decoded_analysis(response, true)?))
    }

    /// Revalidate a previously captured ordinary pinned snapshot directly from
    /// physical files on disk (including Git-ignored sources) without spawning
    /// the compiler or re-hashing the compiler binary.
    pub fn revalidate_capture(&self, captured: &CapturedAnalysisInputs) -> Result<(), String> {
        crate::protocol::revalidate_captured(
            &captured.request,
            &captured.manifest,
            &self.bundle,
            self.identity(),
        )
    }

    pub fn reproject_workspace(
        &self,
        current: &CapturedAnalysisInputs,
        rows: &Value,
    ) -> Result<Value, String> {
        let binding = &current.manifest["nativePreview"];
        if binding["compiler"] != self.compiler || current.request["nativePreview"] != *binding {
            return Err("native workspace binding changed".into());
        }
        let package = match binding.get("package") {
            Some(Value::Null) => None,
            Some(Value::String(name)) => Some(name.as_str()),
            _ => return Err("missing native package identity".into()),
        };
        let nodes = rows["graph"]["nodes"]
            .as_array()
            .ok_or("missing native graph")?;
        let mut repos = nodes.iter().filter(|n| n["kind"] == "repository");
        let id = repos
            .next()
            .and_then(|n| n["id"].as_str())
            .ok_or("missing repository identity")?;
        if repos.next().is_some() {
            return Err("ambiguous repository identity".into());
        }
        if binding["partial"] == true || binding["mixed"] == true {
            return crate::protocol::workspace::project(id, &binding["layout"], rows);
        }
        crate::preview::workspace_projection(id, package, rows)
    }
}

fn invoke(command: &mut Command, request: &Value, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut input = tempfile::tempfile().map_err(|error| error.to_string())?;
    {
        let mut writer = BufWriter::new(&input);
        serde_json::to_writer(&mut writer, request).map_err(|error| error.to_string())?;
        writer.flush().map_err(|error| error.to_string())?;
    }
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
    Ok(output)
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
