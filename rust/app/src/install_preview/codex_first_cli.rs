use super::codex_first::{FirstInventory, Install};
use super::codex_first_observation::Observation;
use super::host_error::redact_error;
use super::ordinary_directory;
use rustix::fs::{Access, access};
use semctx_git_observation::command_output;
use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub(super) fn plan(
    root: &Path,
    paths: &[PathBuf],
    workspace: &Value,
    version: &str,
    selection: &str,
) -> Option<Value> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if !ordinary_directory(&home) || home.starts_with(root) {
        return None;
    }
    let profile = std::env::var_os("CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map_or_else(|| home.join(".codex"), PathBuf::from);
    if root.starts_with(&profile) || profile.starts_with(root) {
        return None;
    }
    let input = discover_codex(paths)?;
    let executable = fs::canonicalize(&input).ok()?;
    let identity = host_identity(&executable)?;
    let observation = Observation::new(root, &home, &profile);
    if !observation.empty_plan()
        || discover_codex(paths).as_ref() != Some(&input)
        || fs::canonicalize(&input).ok().as_ref() != Some(&executable)
        || host_identity(&executable) != Some(identity)
        || selection == "auto" && !super::absent_on_path(paths, "claude")?
    {
        return None;
    }
    let mut report = Install {
        root,
        workspace: workspace.clone(),
        version,
        host: &executable,
        dry_run: true,
    }
    .plan();
    if selection == "auto" {
        report["selection"] = serde_json::json!("auto");
        report["hosts"]["claude"]["requested"] = serde_json::json!(true);
        report["hosts"]["claude"]["status"] = serde_json::json!("not-detected");
    }
    Some(report)
}

pub(super) fn run(
    root: &Path,
    paths: &[PathBuf],
    workspace: Value,
    version: &str,
    dry_run: bool,
    json_output: bool,
) -> Option<i32> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let profile = PathBuf::from(std::env::var_os("CODEX_HOME")?);
    let temporary = PathBuf::from(std::env::var_os("TMPDIR")?);
    let sandbox_root = home.parent()?;
    let allowed_root = if cfg!(target_os = "macos") {
        Path::new("/private/tmp")
    } else {
        Path::new("/tmp")
    };
    if sandbox_root == allowed_root
        || !sandbox_root.starts_with(allowed_root)
        || profile.parent()? != sandbox_root
        || temporary.parent()? != sandbox_root
        || home == profile
        || home == temporary
        || profile == temporary
        || [root, &home, &profile, &temporary]
            .iter()
            .any(|path| !ordinary_directory(path))
        || [home.as_path(), profile.as_path(), temporary.as_path()]
            .iter()
            .any(|path| root.starts_with(path) || path.starts_with(root))
    {
        return None;
    }
    let input = discover_codex(paths)?;
    let executable = fs::canonicalize(&input).ok()?;
    let identity = host_identity(&executable)?;
    let version_info: Value =
        serde_json::from_str(include_str!("../../../assets/host-compatibility.json")).ok()?;
    let expected = version_info["hosts"]["codex"]["version"].as_str()?;
    let version_probe = tempfile::tempdir_in(&temporary).ok()?;
    let probe_home = version_probe.path().join("home");
    let probe_profile = version_probe.path().join("profile");
    let probe_temp = version_probe.path().join("tmp");
    for path in [&probe_home, &probe_profile, &probe_temp] {
        fs::create_dir(path).ok()?;
    }
    let response = command_output(
        Command::new(&executable)
            .current_dir(probe_home.as_path())
            .arg("--version")
            .env("HOME", &probe_home)
            .env("CODEX_HOME", &probe_profile)
            .env("TMPDIR", &probe_temp),
        Duration::from_secs(5),
        1024,
    )
    .ok()?;
    version_probe.close().ok()?;
    if !response.status.success()
        || !response.stderr.is_empty()
        || response.stdout != format!("codex-cli {expected}\n").as_bytes()
    {
        return None;
    }
    let directories = [root, home.as_path(), profile.as_path(), temporary.as_path()];
    let identities = directories.map(directory_identity);
    if identities.iter().any(Option::is_none) {
        return None;
    }
    let same_inputs = || {
        directories.map(directory_identity) == identities
            && discover_codex(paths).as_ref() == Some(&input)
            && fs::canonicalize(&input).ok().as_ref() == Some(&executable)
            && host_identity(&executable) == Some(identity)
    };
    let observation = RefCell::new(Observation::new(root, &home, &profile));
    let report = Install {
        root,
        workspace,
        version,
        host: &executable,
        dry_run,
    }
    .run(
        || {
            if same_inputs() {
                observation.borrow_mut().inventory()
            } else {
                FirstInventory::Unreadable
            }
        },
        |source, reference| {
            same_inputs()
                && observation.borrow().added_marketplace(source, reference)
                && same_inputs()
        },
        |source, reference, version| {
            if same_inputs() {
                observation.borrow().after(source, reference, version)
            } else {
                Some(
                    "cannot re-read Codex declarative plugin metadata safely after installation"
                        .to_owned(),
                )
            }
        },
        redact_error,
    )?;
    if json_output {
        println!("{report:#}");
    } else {
        super::render_text(&report);
    }
    Some(i32::from(report["ok"] != true))
}

fn discover_codex(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .map(|directory| directory.join("codex"))
        .find(|candidate| {
            fs::metadata(candidate).is_ok_and(|entry| entry.is_file())
                && access(candidate, Access::EXEC_OK).is_ok()
        })
}

fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    if !ordinary_directory(path) {
        return None;
    }
    let metadata = fs::symlink_metadata(path).ok()?;
    metadata.is_dir().then(|| (metadata.dev(), metadata.ino()))
}

fn host_identity(path: &Path) -> Option<(u64, u64, u64, i64, i64)> {
    let entry = fs::symlink_metadata(path).ok()?;
    entry.is_file().then(|| {
        (
            entry.dev(),
            entry.ino(),
            entry.size(),
            entry.mtime(),
            entry.mtime_nsec(),
        )
    })
}
