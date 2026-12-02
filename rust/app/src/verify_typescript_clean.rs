use semctx_cli_args::parse_args;
use semctx_index_publication::canonical_repository_path;
use semctx_legacy_ts_observe::observation::verified_config;
use semctx_verify_diff::compute_legacy_diff;
use std::ffi::OsString;
use std::path::Path;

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
    if !parsed.flag_bool("json")
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "json" | "root" | "legacy-typescript-index-preview"))
    {
        return Some(refuse("requires clean working-tree JSON verification"));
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
    let Ok(report) = serde_json::to_string_pretty(&verification.report) else {
        return Some(refuse("could not render the verification report"));
    };
    let exit = if verification.report["verdict"] == "BLOCK" {
        3
    } else {
        0
    };
    if verified.revalidate(&root).is_err() {
        return Some(refuse("verified index inputs changed during evaluation"));
    }
    println!("{report}");
    Some(exit)
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [LEGACY_TYPESCRIPT_VERIFY_PREVIEW_REFUSED] {message}");
    1
}
