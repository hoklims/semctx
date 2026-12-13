//! The installed backend stays process-based. The private development CLI
//! links the Rust protocol and never searches for the old companion.
use semctx_typescript_index::{CapturedAnalysisInputs, ExtractedAnalysis};
use serde_json::Value;

#[cfg(not(feature = "native-analysis-preview"))]
mod selected {
    use super::*;
    use std::{path::Path, process::Command, time::Duration};
    const TIMEOUT: Duration = Duration::from_secs(300);

    fn extractor() -> Result<Command, String> {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        let executable = std::fs::canonicalize(&executable).unwrap_or(executable);
        let directory = executable
            .parent()
            .ok_or("cannot locate the TypeScript indexer")?;
        let mut command = Command::new(directory.join(format!(
            "semctx-typescript-indexer{}",
            std::env::consts::EXE_SUFFIX
        )));
        command.current_dir(directory);
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if upper == "NODE_OPTIONS" || upper == "BUN_CONFIG_FILE" || upper.starts_with("BUN_") {
                command.env_remove(name);
            }
        }
        Ok(command)
    }

    pub(crate) fn has_extractor() -> bool {
        extractor().is_ok_and(|command| Path::new(command.get_program()).is_file())
    }
    pub(crate) fn capture(request: &Value) -> Result<CapturedAnalysisInputs, String> {
        semctx_typescript_index::capture_native_analysis_inputs(&mut extractor()?, request, TIMEOUT)
    }
    pub(crate) fn extract(request: &Value) -> Result<ExtractedAnalysis, String> {
        semctx_typescript_index::extract_native_analysis(&mut extractor()?, request, TIMEOUT)
    }
    pub(crate) fn workspace(
        current: &CapturedAnalysisInputs,
        _rows: &Value,
    ) -> Result<Value, String> {
        Ok(extract(&current.request)?.workspace)
    }
}

#[cfg(feature = "native-analysis-preview")]
mod selected {
    use super::*;
    use semctx_typescript_index::PinnedPreview;

    pub(crate) fn pinned() -> Result<PinnedPreview, String> {
        let executable = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .map_err(|e| e.to_string())?;
        let dir = executable.parent().ok_or("missing native bundle")?;
        let pin = option_env!("SEMCTX_NATIVE_COMPILER_SHA256")
            .ok_or("private CLI was built without a native compiler pin")?;
        PinnedPreview::new(dir.to_owned(), pin)
    }
    pub(crate) fn has_extractor() -> bool {
        pinned().is_ok_and(|p| p.available())
    }
    pub(crate) fn capture(request: &Value) -> Result<CapturedAnalysisInputs, String> {
        pinned()?.capture(request)
    }
    pub(crate) fn extract(request: &Value) -> Result<ExtractedAnalysis, String> {
        pinned()?.extract(request)
    }
    pub(crate) fn workspace(
        current: &CapturedAnalysisInputs,
        rows: &Value,
    ) -> Result<Value, String> {
        pinned()?.reproject_workspace(current, rows)
    }
}

pub(crate) use selected::has_extractor;
#[cfg(feature = "native-analysis-preview")]
pub(super) use selected::pinned;
pub(super) use selected::{capture, extract, workspace};
