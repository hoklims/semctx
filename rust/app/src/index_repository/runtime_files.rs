//! Runtime files for a clone which received a v2 config but no local setup.
//! Keep the Git capture and the freshness checks identical for all projects.
use semctx_git_observation::git_output;
use semctx_index_write::FirstIndexWorkspace;
use std::io;
use std::path::Path;

fn rules() -> String {
    let mut text = String::from("# Local Semctx database and generated context packs\n");
    let task = format!("context-packs/task_{}", "[0-9a-f]".repeat(8));
    for name in [
        ".gitignore",
        "semctx.db",
        "semctx.db-wal",
        "semctx.db-shm",
        "semctx.db-journal",
        &format!("{task}.json"),
        &format!("{task}.md"),
    ] {
        // A directory with the same name must not hide a subtree.
        text.push_str(&format!("/{name}\n!/{name}/\n"));
    }
    text
}

fn unmanaged(root: &Path) -> bool {
    let git = |args: &[&str], code, bytes: &[u8]| {
        git_output(root, args, 4096).is_ok_and(|out| {
            out.status.code() == Some(code) && out.stderr.is_empty() && out.stdout == bytes
        })
    };
    // A tracked but deleted policy (including a staged deletion) is still
    // owned by the user. An ignored database already has a project policy.
    git(
        &["ls-files", "-z", "--", ".semctx"],
        0,
        b".semctx/config.json\0",
    ) && git(
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".semctx",
        ],
        0,
        b"?? .semctx/semctx.db\0",
    ) && git(
        &[
            "check-ignore",
            "--no-index",
            "-v",
            "--",
            ".semctx/.gitignore",
            ".semctx/semctx.db",
            ".semctx/semctx.db-wal",
            ".semctx/semctx.db-shm",
            ".semctx/semctx.db-journal",
            ".semctx/context-packs",
            ".semctx/context-packs/task_00000000.json",
            ".semctx/context-packs/task_00000000.md",
        ],
        1,
        b"",
    ) && std::fs::read_dir(root.join(".semctx")).is_ok_and(|mut entries| {
        entries.all(|entry| {
            entry.is_ok_and(|e| e.file_name() == "semctx.db" || e.file_name() == "config.json")
        })
    })
}

pub(super) fn initialize(anchor: &FirstIndexWorkspace) {
    if unmanaged(anchor.root_path())
        && let Err(error) = create(anchor, rules().as_bytes())
    {
        // The index was already published. A concurrent file must win.
        eprintln!("Could not create local Semctx runtime exclusions: {error}");
    }
}

#[cfg(windows)]
fn create(anchor: &FirstIndexWorkspace, body: &[u8]) -> io::Result<()> {
    // The Windows anchor holds the workspace and its ancestors open.
    crate::init::publish_new_windows_file(&anchor.root_path().join(".semctx"), ".gitignore", body)
}

#[cfg(unix)]
fn create(anchor: &FirstIndexWorkspace, body: &[u8]) -> io::Result<()> {
    let workspace = anchor.current_workspace()?.try_clone_to_owned()?;
    crate::context_artifacts::publish_absent(&workspace, ".gitignore", body)
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn first_index_respects_existing_or_deleted_rules_and_workspace_entries() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join(".semctx"))?;
        let anchor = FirstIndexWorkspace::from_root(temp.path())?;
        let root = anchor.root_path();
        let git = |args: &[&str]| {
            let result = git_output(root, args, 4096).unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        git(&["init", "-q"]);
        fs::write(root.join(".semctx/config.json"), "{}")?;
        git(&["add", ".semctx/config.json"]);
        let commit = [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "test",
        ];
        git(&commit);
        fs::write(root.join(".semctx/semctx.db"), "db")?;
        let local = root.join(".semctx/.gitignore");
        assert!(unmanaged(root));
        fs::create_dir(root.join(".semctx/context-packs"))?;
        assert!(!unmanaged(root));
        fs::remove_dir(root.join(".semctx/context-packs"))?;
        fs::write(root.join(".gitignore"), "!.semctx/context-packs/*.json\n")?;
        assert!(!unmanaged(root));
        fs::remove_file(root.join(".gitignore"))?;
        fs::write(&local, "/custom\n")?;
        initialize(&anchor);
        assert!(create(&anchor, b"racing writer").is_err());
        assert_eq!(fs::read_to_string(&local)?, "/custom\n");
        git(&["add", ".semctx/.gitignore"]);
        git(&commit);
        fs::remove_file(&local)?;
        assert!(!unmanaged(root));
        git(&["add", "-u", ".semctx"]);
        initialize(&anchor);
        assert!(!local.exists());
        Ok(())
    }
}
