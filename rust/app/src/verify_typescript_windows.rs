use semctx_cli_args::parse_args;
use semctx_legacy_ts_observe::{WindowsStatusRoot, observation::verified_config};
use semctx_verify_diff::compute_legacy_diff;
use std::error::Error;
use std::ffi::OsString;
use std::path::Path;

use super::index_typescript_status::assess;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    if parsed.positionals() != ["verify", "diff"] {
        return None;
    }
    if !parsed.flag_bool("legacy-typescript-index-preview") {
        #[cfg(all(
            target_arch = "x86_64",
            feature = "typescript-v8-windows-flat-test-read-preview"
        ))]
        if let Some((output, warning, code)) =
            super::index_typescript_status::windows_flat::verify(&parsed)
        {
            if !output.is_empty() {
                println!("{output}");
            }
            if let Some(warning) = warning {
                eprintln!("{warning}");
            }
            return Some(code);
        }
        return None;
    }
    if !parsed.duplicate_flags().is_empty()
        || parsed.flag_string("format") != Some("json")
        || parsed.flags().iter().any(|(name, _)| {
            !matches!(*name, "format" | "root" | "legacy-typescript-index-preview")
        })
    {
        return Some(refuse(
            "requires clean working-tree verification with --format json",
        ));
    }
    let root = match parsed.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => root,
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => ".",
        _ => return Some(refuse("invalid root")),
    };
    let result = verify(Path::new(root));
    Some(match result {
        Ok((report, exit)) => {
            println!("{report}");
            exit
        }
        Err(error) => refuse(&error.to_string()),
    })
}

fn verify(requested_root: &Path) -> Result<(String, i32), Box<dyn Error>> {
    let anchor = WindowsStatusRoot::open(requested_root)?;
    if !anchor.has_database() {
        return Err("requires a checkpointed legacy v1 TypeScript index".into());
    }
    let root = anchor.path();
    let (status, verified) = assess(root)?;
    let index = verified
        .filter(|_| status["canRunHighRiskControl"] == true)
        .ok_or("requires a fresh legacy v1 TypeScript index")?;
    let config = verified_config(root)?;
    let verification = compute_legacy_diff(&[], index.rows(), &config, &[])?;
    let exit = match verification.report["verdict"].as_str() {
        Some("PASS" | "WARN") => 0,
        Some("BLOCK") => 3,
        _ => return Err("invalid verification verdict".into()),
    };
    let report = serde_json::to_string_pretty(&verification.report)?;
    index.revalidate(root)?;
    Ok((report, exit))
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED] {message}");
    1
}
