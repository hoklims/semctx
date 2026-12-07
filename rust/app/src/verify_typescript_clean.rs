use semctx_cli_args::parse_args;
use semctx_index_publication::canonical_repository_path;
use semctx_legacy_ts_observe::observation::verified_config;
use semctx_verify_diff::{
    compute_legacy_additive_range, compute_legacy_diff, legacy_changed_files,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;

use super::index_typescript_status::{ReadProfile, VerifiedIndex, assess_prior, assess_read};
use super::verify_clean::{range, render_github, render_text};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&tokens);
    if parsed.positionals() != ["verify", "diff"] {
        return None;
    }
    let legacy_profile = ReadProfile::from_args(&parsed);
    let signed_flat = cfg!(all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    )) && parsed.flags().iter().all(|(name, value)| match *name {
        "record" => *value == semctx_cli_args::FlagValue::Present,
        "root" | "json" | "format" | "strict" | "fail-on" => true,
        _ => false,
    });
    let profile = legacy_profile.or(signed_flat.then_some(ReadProfile::Ordinary))?;
    let record = profile == ReadProfile::Ordinary && parsed.flag_bool("record");
    let early_refusal = |message| (profile == ReadProfile::Explicit).then(|| refuse(message));
    let has_range_options = parsed
        .flags()
        .iter()
        .any(|(name, _)| matches!(*name, "base" | "head"));
    if profile == ReadProfile::Ordinary && !record && has_range_options {
        return None;
    }
    if !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, value)| {
            if *name == "record" {
                return !record || *value != semctx_cli_args::FlagValue::Present;
            }
            !matches!(
                *name,
                "json"
                    | "root"
                    | "base"
                    | "head"
                    | "format"
                    | "strict"
                    | "fail-on"
                    | "legacy-typescript-index-preview"
            )
        })
    {
        return early_refusal("requires clean working-tree verification");
    }
    let format = match parsed.flag_string("format") {
        Some(format @ ("text" | "json" | "github")) => format,
        None if parsed.flag_bool("json") => "json",
        None => "text",
        _ => return early_refusal("unsupported verification format"),
    };
    let fail_on = if parsed.flag_bool("strict") {
        "warn"
    } else {
        parsed.flag_string("fail-on").unwrap_or("block")
    };
    if !matches!(fail_on, "block" | "warn" | "none") {
        return early_refusal("unsupported verification failure policy");
    }
    let endpoints = match (
        record,
        parsed.flag_string("base"),
        parsed.flag_string("head"),
    ) {
        (true, _, _) => None,
        (false, Some(base), head) if format == "json" => Some((base, head.unwrap_or("HEAD"))),
        (false, None, None) if !has_range_options => None,
        _ => {
            return Some(refuse(
                "requires a committed additive TypeScript range with JSON output",
            ));
        }
    };
    let display_root = match parsed.flag_string("root") {
        Some(path) if !path.is_empty() && !path.starts_with('-') => path,
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => ".",
        _ => return early_refusal("invalid root"),
    };
    let Ok(root) = canonical_repository_path(Path::new(display_root)) else {
        return early_refusal("unsupported repository root");
    };
    if profile == ReadProfile::Ordinary
        && !super::index_typescript_status::ordinary_index_candidate(&root)
    {
        return None;
    }
    if record && has_range_options {
        if parsed.flags().iter().any(|(name, _)| *name == "base") {
            eprintln!(
                "ERROR [INVALID_TASK_INPUT] --record is only valid for the current working tree; range, staged, and file inputs cannot authorize it"
            );
            println!("{:#}", json!({"sourceKind": "range"}));
            return Some(1);
        }
        if parsed.flag_string("head") != Some("HEAD") {
            return Some(refuse("recording with an explicit head requires HEAD"));
        }
    }
    #[cfg(all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    let output_root = parsed.flag_string("root").map_or(root.as_path(), Path::new);
    #[cfg(all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    if legacy_profile.is_none() {
        return verify_signed_flat(&root, output_root, format, fail_on, record);
    }
    let assess_recorded = || {
        assess_prior(&root, profile).map(|(status, verified)| {
            let verified = (status["verdict"] == "FRESH"
                && status["canRunHighRiskControl"] == true)
                .then_some(verified);
            (status, verified)
        })
    };
    let assessment = if record {
        assess_recorded()
    } else {
        assess_read(&root, profile).or_else(|_| assess_recorded())
    };
    #[cfg(all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    if signed_flat
        && profile == ReadProfile::Ordinary
        && !matches!(&assessment, Ok((_, Some(_))))
        && let Some(exit) = verify_signed_flat(&root, output_root, format, fail_on, record)
    {
        return Some(exit);
    }
    let (status, verified) = match assessment {
        Ok(outcome) => outcome,
        Err(error) if record => {
            return Some(refuse(&format!(
                "could not renew verification evidence: {error}"
            )));
        }
        Err(_) => return early_refusal("requires a verified clean legacy v1 TypeScript index"),
    };
    let Some(verified) = verified else {
        if endpoints.is_none() && status["reasons"] == json!(["REPOSITORY_NOT_INDEXED"]) {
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
    let config = if record {
        verified.retained_config().map_err(Into::into)
    } else {
        verified_config(&root)
    };
    let Ok(config) = config else {
        return Some(refuse("could not recover the verified legacy v1 rules"));
    };
    if let Some((base, head)) = endpoints {
        return Some(verify_range(
            &root,
            (base, head),
            &status,
            &verified,
            &config,
            fail_on,
        ));
    }
    let Ok(verification) = compute_legacy_diff(&[], verified.rows(), &config, &[]) else {
        return Some(refuse("could not evaluate the verified index"));
    };
    let report = &verification.report;
    let Some((stdout, stderr)) = render_verification(&verification, format) else {
        return Some(refuse("could not render the verification report"));
    };
    let exit = verification_exit(report, fail_on);
    if record {
        if let Err(error) = verified.renew_baseline(&root, &report["verdict"]) {
            return Some(refuse(&format!(
                "could not renew verification evidence: {error}"
            )));
        }
    } else if verified.revalidate(&root).is_err() {
        return Some(refuse("verified index inputs changed during evaluation"));
    }
    println!("{stdout}");
    if let Some(stderr) = stderr {
        eprintln!("{stderr}");
    }
    if record && format == "text" {
        println!(
            "{}",
            super::index_read::paint(
                &format!(
                    "recorded verification state -> {}",
                    root.join(".semctx/verification-state.json").display()
                ),
                2,
                super::index_read::color_enabled()
            )
        );
    }
    Some(exit)
}

#[cfg(all(
    feature = "typescript-v8-darwin-flat-test-record-preview",
    target_os = "macos",
    target_arch = "aarch64"
))]
fn verify_signed_flat(
    root: &Path,
    output_root: &Path,
    format: &str,
    fail_on: &str,
    record: bool,
) -> Option<i32> {
    use super::index_typescript_status::{
        FlatBaselineReplacement, FlatVerification, verify_flat_test,
    };
    let operation = if record {
        FlatVerification::Renew
    } else {
        FlatVerification::Read
    };
    let recorded_path = if record && format == "text" {
        Some(super::verify_clean::recorded_state_output_path(
            output_root,
        )?)
    } else {
        None
    };
    let (stdout, stderr, exit) = match verify_flat_test(root, operation, |verification| {
        let (stdout, stderr) = render_verification(verification, format)
            .ok_or("could not render the verification report")?;
        Ok((
            stdout,
            stderr,
            verification_exit(&verification.report, fail_on),
        ))
    }) {
        Ok(rendered) => rendered,
        Err(error) if error.is::<FlatBaselineReplacement>() => {
            return Some(refuse(&format!(
                "could not renew verification evidence: {error}"
            )));
        }
        Err(_) => return None,
    };
    println!("{stdout}");
    if let Some(stderr) = stderr {
        eprintln!("{stderr}");
    }
    if let Some(path) = recorded_path {
        println!(
            "{}",
            super::index_read::paint(
                &format!("recorded verification state -> {}", path.display()),
                2,
                super::index_read::color_enabled()
            )
        );
    }
    Some(exit)
}

fn render_verification(
    verification: &semctx_verify_diff::LegacyVerification,
    format: &str,
) -> Option<(String, Option<String>)> {
    let report = &verification.report;
    match format {
        "github" => render_github(report).map(|stdout| (stdout, None)),
        "text" => render_text(
            report,
            verification.impacted_nodes,
            super::index_read::color_enabled(),
        ),
        _ => serde_json::to_string_pretty(report)
            .ok()
            .map(|stdout| (stdout, None)),
    }
}

fn verify_range(
    root: &Path,
    endpoints: (&str, &str),
    status: &Value,
    verified: &VerifiedIndex,
    config: &Value,
    fail_on: &str,
) -> i32 {
    let (base, head) = endpoints;
    if range::require_local_history(root).is_none() {
        return refuse("requires complete local Git history");
    }
    let before = match range::observe(root, base, head) {
        Some(Ok(observed)) => observed,
        Some(Err(refusal)) => return refusal.outcome().write(),
        None => return refuse("could not observe the TypeScript verification range"),
    };
    let seal = &status["freshnessSeal"];
    if seal["headAtCapture"] != before.head || seal["indexedHeadCommit"] != before.head {
        return refuse("range destination must be the verified current TypeScript index");
    }
    let Ok(paths) = legacy_changed_files(&before.diff) else {
        return refuse("unsupported additive TypeScript verification range");
    };
    if !matches!(paths.as_slice(), [path] if verified.contains_selected_typescript_path(path)) {
        return refuse("range requires one selected TypeScript path");
    }
    let Some(co_changes) = range::co_changes(root, &paths, &before.head) else {
        return refuse("could not observe TypeScript co-change history");
    };
    let Ok(verification) =
        compute_legacy_additive_range(&before.diff, verified.rows(), config, &co_changes)
    else {
        return refuse("unsupported additive TypeScript verification range");
    };
    let mut report = verification.report;
    report["base"] = json!(base);
    report["head"] = json!(head);
    report["mergeBase"] = json!(before.merge_base);
    report["range"] = json!(format!(
        "{}..{}",
        &before.merge_base[..12],
        &before.head[..12]
    ));
    let Ok(stdout) = serde_json::to_string_pretty(&report) else {
        return refuse("could not render the verification report");
    };
    if range::require_local_history(root).is_none()
        || range::observe(root, base, head)
            .and_then(Result::ok)
            .as_ref()
            != Some(&before)
        || verified.revalidate(root).is_err()
    {
        return refuse("verified range inputs changed during evaluation");
    }
    println!("{stdout}");
    verification_exit(&report, fail_on)
}

fn verification_exit(report: &Value, fail_on: &str) -> i32 {
    let failed = (report["verdict"] == "BLOCK" && fail_on != "none")
        || (report["verdict"] == "WARN" && fail_on == "warn");
    if failed { 3 } else { 0 }
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED] {message}");
    1
}
