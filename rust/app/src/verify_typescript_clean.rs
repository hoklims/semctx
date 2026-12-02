use semctx_cli_args::parse_args;
use semctx_index_publication::canonical_repository_path;
use semctx_legacy_ts_observe::observation::verified_config;
use semctx_verify_diff::compute_legacy_diff;
use std::ffi::OsString;
use std::path::Path;

use super::verify_clean::{render_github, render_text};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&tokens);
    if parsed.positionals() != ["verify", "diff"]
        || !parsed.flag_bool("legacy-typescript-index-preview")
    {
        return None;
    }
    if !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "json"
                    | "root"
                    | "format"
                    | "strict"
                    | "fail-on"
                    | "legacy-typescript-index-preview"
            )
        })
    {
        return Some(refuse("requires clean working-tree verification"));
    }
    let format = match parsed.flag_string("format") {
        Some(format @ ("text" | "json" | "github")) => format,
        None if parsed.flag_bool("json") => "json",
        None => "text",
        _ => return Some(refuse("unsupported verification format")),
    };
    let fail_on = if parsed.flag_bool("strict") {
        "warn"
    } else {
        parsed.flag_string("fail-on").unwrap_or("block")
    };
    if !matches!(fail_on, "block" | "warn" | "none") {
        return Some(refuse("unsupported verification failure policy"));
    }
    let display_root = match parsed.flag_string("root") {
        Some(path) if !path.is_empty() && !path.starts_with('-') => path,
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => ".",
        _ => return Some(refuse("invalid root")),
    };
    let Ok(root) = canonical_repository_path(Path::new(display_root)) else {
        return Some(refuse("unsupported repository root"));
    };
    let Ok((status, verified)) = super::index_typescript_status::assess(&root) else {
        return Some(refuse(
            "requires a verified clean legacy v1 TypeScript index",
        ));
    };
    let Some(verified) = verified else {
        if status["reasons"] == serde_json::json!(["REPOSITORY_NOT_INDEXED"]) {
            let mut reference_args = ["verify", "diff", "--json"].map(OsString::from).to_vec();
            if display_root != "." || parsed.flag_string("root").is_some() {
                reference_args.extend(["--root", display_root].map(OsString::from));
            }
            if let Some(code) = super::cli_readiness_refusal::run(&reference_args) {
                return Some(code);
            }
        }
        return Some(refuse(
            "requires a verified clean legacy v1 TypeScript index",
        ));
    };
    let Ok(config) = verified_config(&root) else {
        return Some(refuse("could not recover the verified legacy v1 rules"));
    };
    let Ok(verification) = compute_legacy_diff(&[], verified.rows(), &config, &[]) else {
        return Some(refuse("could not evaluate the verified index"));
    };
    let report = &verification.report;
    let rendered = match format {
        "github" => render_github(report).map(|stdout| (stdout, None)),
        "text" => render_text(
            report,
            verification.impacted_nodes,
            super::index_read::color_enabled(),
        ),
        _ => serde_json::to_string_pretty(report)
            .ok()
            .map(|stdout| (stdout, None)),
    };
    let Some((stdout, stderr)) = rendered else {
        return Some(refuse("could not render the verification report"));
    };
    let failed = (report["verdict"] == "BLOCK" && fail_on != "none")
        || (report["verdict"] == "WARN" && fail_on == "warn");
    if verified.revalidate(&root).is_err() {
        return Some(refuse("verified index inputs changed during evaluation"));
    }
    println!("{stdout}");
    if let Some(stderr) = stderr {
        eprintln!("{stderr}");
    }
    Some(if failed { 3 } else { 0 })
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED] {message}");
    1
}
