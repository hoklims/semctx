mod change_verify_cli;
mod cli_prelude;
mod cli_readiness_refusal;
mod config_migration_plan;
mod context_prepare;
mod control_authorize_cli;
mod control_graph_cli;
mod control_impact_cli;
mod control_plan_cli;
mod control_target_propose_cli;
mod control_verify_authorization;
mod deprecated_markdown_record;
mod doctor;
mod feedback_read;
mod feedback_read_windows;
mod help;
mod index_read;
mod index_record;
mod init;
mod init_gitignore;
mod init_windows;
mod install_hosts_cli;
mod install_preview_windows_cli;
mod launcher;
mod mcp_change_open;
mod mcp_python_provided_verify;
mod mcp_read_only;
mod plugin_status_cli;
mod plugin_status_windows_cli;
mod pre_commit;
mod pre_push;
mod python_dirty_impact;
mod python_dirty_read;
mod python_dirty_recovery;
mod python_inspect;
mod python_multihunk_verify;
mod python_two_file_verify;
mod readiness;
mod rust_index_first;
mod semantic_check;
mod semantic_format_cli;
mod semantic_init_cli;
mod semantic_inspect_cli;
mod semantic_render_cli;
mod semantic_resume;
mod semantic_slice;
mod setup_native;
mod support_native;
mod verify_formats;
mod verify_mixed_markdown;
mod verify_preflight;
mod version;
mod windows_sql_v2_first_record;

pub(crate) fn native_bin_dir() -> &'static std::path::Path {
    static PAYLOAD: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    PAYLOAD
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap();
            let built = std::process::Command::new("bun")
                .current_dir(&repo_root)
                .arg(repo_root.join("scripts/build-typescript-indexer.ts"))
                .arg(dir.path())
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "build-typescript-indexer.ts failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            let final_path = dir
                .path()
                .join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
            let tmp_path = dir
                .path()
                .join(format!("semctx.tmp{}", std::env::consts::EXE_SUFFIX));
            std::fs::copy(env!("CARGO_BIN_EXE_semctx"), &tmp_path).unwrap();
            std::fs::rename(&tmp_path, &final_path).unwrap();
            dir
        })
        .path()
}
