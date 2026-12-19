use crate::{
    control_explain_cli::control_error,
    index_v2_shared::{color_enabled, paint},
    init::{SemanticScaffoldOutcome, semantic_scaffold},
    readiness, setup_native,
};
use semctx_cli_args::parse_args;
use serde_json::json;
use std::ffi::OsString;
use std::path::{Component, PathBuf};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["semantic", "init"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "dry-run" | "json"))
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    #[cfg(unix)]
    let observed_root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    #[cfg(windows)]
    let observed_root = root.as_path();
    let templates = setup_native::templates()?;
    let dry_run = args.flag_bool("dry-run");
    #[cfg(unix)]
    let observed_root = observed_root.as_path();
    let action = match semantic_scaffold(observed_root, &templates, dry_run)? {
        SemanticScaffoldOutcome::LinkedWorkspace => {
            let path: PathBuf = root
                .join(".semctx")
                .components()
                .filter(|component| *component != Component::CurDir)
                .collect();
            return Some(control_error(
                "CONFIG_INVALID",
                "semantic model symlinks are unsupported",
                Some(&json!({"path": path.to_str()?})),
                1,
            ));
        }
        SemanticScaffoldOutcome::Failed(error) => {
            eprintln!("semctx: semantic scaffold publication failed: {error}");
            return Some(1);
        }
        SemanticScaffoldOutcome::Completed(action) => action,
    };
    if args.flag_bool("json") {
        let plan: Vec<_> = templates
            .iter()
            .map(|(name, _)| json!({"file": format!(".semctx/semantic/{name}"), "action":"create"}))
            .collect();
        println!(
            "{:#}",
            json!({"dryRun": dry_run, "plan": plan, "gitignore": {"path": ".gitignore", "action": action}})
        );
    } else {
        let color = color_enabled();
        let heading = if dry_run {
            "semantic init — preview (dry run)"
        } else {
            "semantic init"
        };
        println!("\n{}", paint(heading, 1, color));
        for (name, _) in templates {
            println!("  {} .semctx/semantic/{name}", paint("create ", 32, color));
        }
        println!(
            "  {} .gitignore  {}\n",
            paint(
                &format!("{action:<8}"),
                if action == "present" { 2 } else { 32 },
                color
            ),
            paint("(tracks .semctx/semantic/)", 2, color)
        );
        if dry_run {
            println!("{}", paint("Dry run — nothing written.", 2, color));
        } else {
            println!("{} semantic layer initialised", paint("OK", 32, color));
            println!(
                "{}",
                paint(
                    "Next: edit .semctx/semantic/*.sem, then run 'semctx semantic check'",
                    2,
                    color
                )
            );
        }
    }
    Some(0)
}
