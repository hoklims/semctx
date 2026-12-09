const NATIVE_SCOPE_REFUSAL: &str = "semctx: command or repository outside native preview scope";

#[cfg(all(not(any(unix, windows)), feature = "python-index-preview"))]
compile_error!("PYTHON_INDEX_PREVIEW_UNSUPPORTED_PLATFORM: requires anchored SQLite publication");

#[cfg(all(any(unix, windows), feature = "native-only"))]
mod anchored_local_read;
#[cfg(all(unix, feature = "native-only"))]
mod change_open;
#[cfg(all(windows, feature = "windows-change-open-preview"))]
#[path = "change_open/windows.rs"]
mod change_open;
mod cli_prelude;
mod cli_readiness_refusal;
#[cfg(all(unix, feature = "native-only"))]
mod config_migration_cli;
#[cfg(any(unix, windows))]
mod context_artifacts;
#[cfg(any(unix, windows))]
mod context_prepare;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-control-architecture-preview"))
))]
mod control_architecture_cli;
mod control_authority_cli;
#[cfg(all(unix, feature = "native-only"))]
mod control_bind_scope_cli;
#[cfg(all(windows, feature = "native-only"))]
#[path = "control_bind_scope_windows.rs"]
mod control_bind_scope_cli;
#[cfg(all(any(unix, windows), feature = "native-only"))]
mod control_coverage_cli;
mod control_explain_cli;
mod control_graph_cli;
#[cfg(any(
    all(unix, feature = "control-handoff-capture-cli-preview"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-control-handoff-capture-cli-preview"
    )
))]
mod control_handoff_capture_cli;
mod control_impact_cli;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-control-plan-preview"))
))]
mod control_plan_cli;
mod control_trace_cli;
mod control_traversal_cli;
#[cfg(all(feature = "native-only", any(unix, windows)))]
mod doctor;
#[cfg(all(any(unix, windows), feature = "native-only"))]
mod feedback_read;
mod impact_clean;
#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
mod index_python;
mod index_read;
mod index_record;
#[cfg(all(feature = "native-only", any(unix, windows)))]
mod index_repository;
#[cfg(all(
    any(unix, windows),
    feature = "native-only",
    feature = "rust-index-preview"
))]
mod index_rust_first;
#[cfg(all(
    feature = "native-only",
    any(
        all(feature = "legacy-typescript-windows-first-preview", windows),
        all(
            feature = "legacy-typescript-index-preview",
            any(target_os = "macos", target_os = "linux")
        )
    )
))]
mod index_typescript_first;
#[cfg(any(
    all(
        feature = "native-only",
        feature = "legacy-typescript-windows-status-preview",
        windows
    ),
    all(
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    )
))]
mod index_typescript_status;
#[cfg(any(unix, windows))]
mod init;
mod inspect_sql;
#[cfg(all(any(unix, windows), feature = "native-only"))]
mod install_preview;
mod mcp_dispatch;
mod mcp_prepare_task;
mod mcp_read_only;
#[cfg(all(any(unix, windows), feature = "native-only"))]
mod plugin_status;
#[cfg(all(feature = "native-only", any(unix, windows)))]
mod pre_commit;
#[cfg(any(unix, windows))]
mod pre_push;
mod readiness;
mod report_output;
mod semantic_check;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-semantic-handoff-preview"))
))]
mod semantic_handoff;
mod semantic_inspect;
#[cfg(any(unix, windows))]
mod semantic_resume;
mod semantic_slice;
mod setup_native;
mod status_budget;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-support-preview"))
))]
mod support_native;
mod task_create;
mod verify_clean;
mod verify_preflight;
#[cfg(all(
    feature = "native-only",
    feature = "legacy-typescript-index-preview",
    any(target_os = "macos", target_os = "linux")
))]
mod verify_typescript_clean;
#[cfg(all(
    feature = "native-only",
    feature = "legacy-typescript-windows-verify-preview",
    windows
))]
mod verify_typescript_windows;

use std::path::Path;
use std::process;

fn main() {
    let started = std::time::Instant::now();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(code) = status_budget::worker(&args) {
        process::exit(code);
    }
    if matches!(args.as_slice(), [name] if name == "--semctx-mcp-native-preview")
        || cfg!(feature = "native-only")
            && args.is_empty()
            && std::env::args_os().next().is_some_and(|name| {
                Path::new(&name)
                    .file_stem()
                    .is_some_and(|stem| stem == "semctx-mcp")
            })
    {
        process::exit(mcp_dispatch::serve());
    }
    if let [flag, operation, root, request] = args.as_slice()
        && flag == "--semctx-mcp-native-worker"
    {
        process::exit(mcp_read_only::preview_worker(
            operation,
            Path::new(root),
            request,
        ));
    }
    if let [flag, operation, root, request] = args.as_slice()
        && flag == "--semctx-mcp-read-only"
    {
        println!(
            "{}",
            mcp_read_only::dispatch(operation, Path::new(root), request)
        );
        return;
    }
    if let Some(code) = cli_prelude::run(&args) {
        process::exit(code);
    }

    #[cfg(all(
        any(unix, windows),
        feature = "native-only",
        feature = "rust-index-preview"
    ))]
    if let Some(code) = index_rust_first::run(&args) {
        process::exit(code);
    }

    if let Some(code) = status_budget::run(&args, started) {
        process::exit(code);
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = pre_commit::run(&args) {
        process::exit(code);
    }

    #[cfg(any(unix, windows))]
    if let Some(code) = pre_push::run(&args) {
        process::exit(code);
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = doctor::run(&args) {
        process::exit(code);
    }

    #[cfg(any(
        all(
            feature = "native-only",
            feature = "legacy-typescript-windows-status-preview",
            windows
        ),
        all(
            feature = "legacy-typescript-index-preview",
            any(target_os = "macos", target_os = "linux")
        )
    ))]
    if let Some((report, warning, exit_code)) = index_typescript_status::run(&args) {
        if !report.is_empty() {
            println!("{report}");
        }
        if let Some(warning) = warning {
            eprintln!("{warning}");
        }
        process::exit(exit_code);
    }

    #[cfg(all(
        feature = "native-only",
        any(
            all(feature = "legacy-typescript-windows-first-preview", windows),
            all(
                feature = "legacy-typescript-index-preview",
                any(target_os = "macos", target_os = "linux")
            )
        )
    ))]
    if let Some(code) = index_typescript_first::run(&args) {
        process::exit(code);
    }

    #[cfg(all(
        feature = "native-only",
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    ))]
    if let Some(code) = verify_typescript_clean::run(&args) {
        process::exit(code);
    }

    #[cfg(all(
        feature = "native-only",
        feature = "legacy-typescript-windows-verify-preview",
        windows
    ))]
    if let Some(code) = verify_typescript_windows::run(&args) {
        process::exit(code);
    }

    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-support-preview"))
    ))]
    if let Some(code) = support_native::run(&args) {
        process::exit(code);
    }
    if let Some(report) = readiness::unavailable_report(&args) {
        println!("{report}");
        process::exit(3);
    }

    if let Some((report, warning, exit_code)) = index_read::run(&args) {
        if let Some(warning) = warning {
            eprintln!("{warning}");
        }
        if !report.is_empty() {
            println!("{report}");
        }
        process::exit(exit_code);
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = index_repository::run_status(&args) {
        process::exit(code);
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = index_repository::run_health(&args) {
        process::exit(code);
    }

    if let Some(code) = control_explain_cli::run(&args) {
        process::exit(code);
    }

    if let Some(code) = control_impact_cli::run(&args) {
        process::exit(code);
    }

    if let Some(code) = control_trace_cli::run(&args) {
        process::exit(code);
    }

    if let Some(code) = control_traversal_cli::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = control_coverage_cli::run(&args) {
        process::exit(code);
    }
    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-control-architecture-preview"))
    ))]
    if let Some(code) = control_architecture_cli::run(&args) {
        process::exit(code);
    }
    #[cfg(any(
        all(unix, feature = "control-handoff-capture-cli-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-control-handoff-capture-cli-preview"
        )
    ))]
    if let Some(code) = control_handoff_capture_cli::run(&args) {
        process::exit(code);
    }
    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-control-plan-preview"))
    ))]
    if let Some(code) = control_plan_cli::run(&args) {
        process::exit(code);
    }
    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = control_bind_scope_cli::run(&args) {
        process::exit(code);
    }
    if let Some(code) = control_authority_cli::run(&args) {
        process::exit(code);
    }
    if let Some(report) = control_graph_cli::run(&args) {
        println!("{report}");
        return;
    }

    #[cfg(all(unix, feature = "native-only"))]
    if let Some(code) = config_migration_cli::run(&args) {
        process::exit(code);
    }
    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(result) = feedback_read::run(&args) {
        if let Some(stdout) = result.stdout {
            println!("{stdout}");
        }
        if let Some(stderr) = result.stderr {
            eprintln!("{stderr}");
        }
        process::exit(result.code);
    }

    if let Some(report) = inspect_sql::run(&args) {
        println!("{report}");
        return;
    }

    #[cfg(any(unix, windows))]
    if let Some(code) = semantic_resume::run(&args) {
        process::exit(code);
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(outcome) = semantic_inspect::cli::run(&args) {
        if let Some(stdout) = outcome.stdout {
            println!("{stdout}");
        }
        if let Some(stderr) = outcome.stderr {
            eprintln!("{stderr}");
        }
        process::exit(outcome.exit_code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = semantic_slice::change_inspect::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = semantic_slice::render_cli::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = semantic_slice::init_cli::run(&args) {
        process::exit(code);
    }

    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-change-verify-preview"))
    ))]
    if let Some(code) = semantic_slice::change_verify_cli::run(&args) {
        process::exit(code);
    }

    #[cfg(any(
        all(unix, feature = "unix-change-update-proof"),
        all(windows, feature = "windows-mcp-change-update-proof")
    ))]
    if let Some(code) = semantic_slice::change_update::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = semantic_slice::format_cli::run(&args) {
        process::exit(code);
    }

    #[cfg(any(
        all(unix, feature = "native-only"),
        all(windows, feature = "windows-change-open-preview")
    ))]
    if let Some(code) = change_open::run(&args) {
        process::exit(code);
    }

    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-semantic-handoff-preview"))
    ))]
    if let Some(code) = semantic_handoff::run(&args) {
        process::exit(code);
    }

    if let Some(report) = semantic_slice::run(&args) {
        println!("{report}");
        return;
    }

    if let Some((report, exit_code)) = semantic_check::simple_check(&args) {
        println!("{report}");
        process::exit(exit_code);
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = semantic_check::general::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = plugin_status::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(exit_code) = install_preview::run(&args) {
        process::exit(exit_code);
    }

    if let Some(exit_code) = setup_native::run(&args) {
        process::exit(exit_code);
    }

    if let Some(outcome) = verify_preflight::evaluate(&args) {
        process::exit(outcome.write());
    }

    if let Some(code) = cli_readiness_refusal::run(&args) {
        process::exit(code);
    }

    if let Some(outcome) = verify_clean::run(&args) {
        process::exit(outcome.write());
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = index_repository::run_verify(&args) {
        process::exit(code);
    }

    if let Some(outcome) = impact_clean::run(&args) {
        process::exit(outcome.write());
    }

    if let Some(code) = task_create::run(&args) {
        process::exit(code);
    }

    #[cfg(any(unix, windows))]
    if let Some(code) = context_prepare::run(&args) {
        process::exit(code);
    }

    #[cfg(all(any(unix, windows), feature = "python-index-preview"))]
    if let Some(code) = index_python::run(&args) {
        process::exit(code);
    }
    if let Some(outcome) = index_record::run(&args) {
        process::exit(outcome.write());
    }

    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = index_repository::run(&args) {
        process::exit(code);
    }

    #[cfg(any(unix, windows))]
    if let Some(outcome) = init::run(&args) {
        process::exit(outcome.write());
    }

    eprintln!("{NATIVE_SCOPE_REFUSAL}");
    process::exit(2);
}
