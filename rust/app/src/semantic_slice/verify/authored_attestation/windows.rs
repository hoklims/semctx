use std::path::Path;

use serde_json::Value;

use crate::anchored_local_read::windows::{HeldRegular, read_bounded};
use crate::semantic_slice::source_tree::ModelInputs;

const WORKSPACE: &[&str] = &[".semctx"];
const LIMIT: u64 = 1024 * 1024;

pub(super) struct Workspace<'a> {
    root: &'a Path,
    config: HeldRegular,
    database: HeldRegular,
    pub(super) config_bytes: Vec<u8>,
}

pub(super) struct HeldSource<'a> {
    parts: Vec<&'a str>,
    contents: &'a str,
    handle: HeldRegular,
}

impl<'a> Workspace<'a> {
    pub(super) fn hold(root: &'a Path) -> Option<Self> {
        semctx_index_snapshot::checkpointed_database_path(root).ok()?;
        let config = HeldRegular::open(root, WORKSPACE, "config.json").ok()?;
        let database = HeldRegular::open(root, WORKSPACE, "semctx.db").ok()?;
        let config_bytes = read_bounded(root, WORKSPACE, "config.json", LIMIT).ok()??;
        Some(Self {
            root,
            config,
            database,
            config_bytes,
        })
    }

    pub(super) fn hold_sources<'input>(
        &self,
        model: &'input ModelInputs,
        capture: &'input Value,
    ) -> Option<Vec<HeldSource<'input>>> {
        let mut sources = Vec::new();
        for (path, contents) in &model.versioned {
            sources.push(self.hold_source(path, contents)?);
        }
        sources.push(self.hold_source(
            ".semctx/working/active-change.sem",
            model.active.as_deref()?,
        )?);
        for file in capture["files"].as_array()? {
            let path = file["relPath"].as_str()?;
            if !path.ends_with(".sql") {
                return None;
            }
            sources.push(self.hold_source(path, file["content"].as_str()?)?);
        }
        Some(sources)
    }

    fn hold_source<'input>(
        &self,
        path: &'input str,
        contents: &'input str,
    ) -> Option<HeldSource<'input>> {
        let parts = path.split('/').collect::<Vec<_>>();
        let (name, directories) = parts.split_last()?;
        let handle = HeldRegular::open(self.root, directories, name).ok()?;
        let held = HeldSource {
            parts,
            contents,
            handle,
        };
        held.current(self.root).then_some(held)
    }

    pub(super) fn still_matches(&self, sources: &[HeldSource<'_>]) -> bool {
        sources.iter().all(|source| source.current(self.root))
            && read_bounded(self.root, WORKSPACE, "config.json", LIMIT)
                .is_ok_and(|bytes| bytes.as_deref() == Some(&self.config_bytes))
            && self
                .config
                .revalidate(self.root, WORKSPACE, "config.json")
                .is_ok()
            && self
                .database
                .revalidate(self.root, WORKSPACE, "semctx.db")
                .is_ok()
            && semctx_index_snapshot::checkpointed_database_path(self.root).is_ok()
            && super::baseline_missing(self.root)
    }
}

impl HeldSource<'_> {
    fn current(&self, root: &Path) -> bool {
        self.parts.split_last().is_some_and(|(name, directories)| {
            self.handle.revalidate(root, directories, name).is_ok()
                && read_bounded(root, directories, name, LIMIT)
                    .is_ok_and(|bytes| bytes.as_deref() == Some(self.contents.as_bytes()))
        })
    }
}

#[test]
fn windows_step_rejects_late_authority_inputs_after_final_git_and_sqlite() {
    use std::{fs, process::Command};

    let scratch = tempfile::tempdir().unwrap();
    let witness = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/mcp-server/test/transition-authorization-native-witness.ts");
    let seed = Command::new("bun")
        .arg(witness)
        .arg("--seed-step")
        .arg(scratch.path())
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "Bun fixture: {}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let root =
        semctx_index_publication::canonical_repository_path(&scratch.path().join("bound v2 index"))
            .unwrap();
    fs::write(root.join(".git").join("info").join("exclude"), "late.sql\n").unwrap();
    assert!(
        super::observe(&root).is_some(),
        "authentic authored generation"
    );
    for relative in [
        "late.sql",
        ".semctx/verification-state.json",
        ".semctx/semctx.db-wal",
        ".semctx/semctx.db-shm",
        ".semctx/semctx.db-journal",
    ] {
        let path = root.join(relative);
        let mut reached = false;
        let result = super::observe_after_final_read(&root, || {
            reached = true;
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .unwrap();
        });
        assert!(reached, "{relative}");
        assert!(result.is_none(), "late input admitted: {relative}");
        assert!(path.exists());
        fs::remove_file(&path).unwrap();
        assert!(super::observe(&root).is_some(), "after removing {relative}");
    }
}
