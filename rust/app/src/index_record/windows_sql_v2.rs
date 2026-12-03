use crate::anchored_local_read::windows::{HeldRegular, read_bounded};
use semctx_index_snapshot::read_held_immutable_index;
use semctx_index_write::{IndexRows, read_checkpointed_generation};
use semctx_sql_index::PreparedIndex;
use serde_json::Value;
use std::error::Error;
use std::io;
use std::path::Path;

use super::{require_sql_journals_absent, validate_sql_v2_generation};

const WORKSPACE: &[&str] = &[".semctx"];
const DATABASE: &str = "semctx.db";
const CONFIG: &str = "config.json";
const CONFIG_LIMIT: u64 = 1024 * 1024;

pub(crate) struct PublishedFirst {
    database: HeldRegular,
    config: HeldRegular,
    sources: Vec<(Vec<String>, HeldRegular)>,
}

impl PublishedFirst {
    pub(crate) fn hold(root: &Path, expected: &Value) -> Result<Self, Box<dyn Error>> {
        require_sql_journals_absent(root)?;
        let database = HeldRegular::open(root, WORKSPACE, DATABASE).map_err(refusal)?;
        let config = HeldRegular::open(root, WORKSPACE, CONFIG).map_err(refusal)?;
        let header = database.read_prefix(20).map_err(refusal)?;
        if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
            return Err("Windows SQL v2 database is not checkpointed".into());
        }
        let sources = expected["files"]
            .as_array()
            .ok_or("missing selected Windows SQL inputs")?
            .iter()
            .map(|file| -> Result<_, Box<dyn Error>> {
                let relative = file["relPath"]
                    .as_str()
                    .ok_or("missing selected Windows SQL path")?;
                let mut parts = relative.split('/').collect::<Vec<_>>();
                let name = parts.pop().ok_or("missing selected Windows SQL filename")?;
                let handle = HeldRegular::open(root, &parts, name).map_err(refusal)?;
                let bytes = read_bounded(root, &parts, name, CONFIG_LIMIT).map_err(refusal)?;
                if file["content"].as_str().map(str::as_bytes) != bytes.as_deref() {
                    return Err("Windows selected SQL input changed before readback".into());
                }
                handle.revalidate(root, &parts, name).map_err(refusal)?;
                let components = relative.split('/').map(str::to_owned).collect();
                Ok((components, handle))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let held = Self {
            database,
            config,
            sources,
        };
        held.config_matches(root, expected)?;
        held.database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        require_sql_journals_absent(root)?;
        Ok(held)
    }

    pub(super) fn generation(
        &self,
        root: &Path,
        prepared: &PreparedIndex,
    ) -> Result<(), Box<dyn Error>> {
        let (metadata, raw) = self.readback(root)?;
        validate_sql_v2_generation(&metadata, raw, prepared)?;
        require_sql_journals_absent(root)?;
        Ok(())
    }

    pub(crate) fn readback(
        &self,
        root: &Path,
    ) -> Result<(std::collections::BTreeMap<String, String>, IndexRows), Box<dyn Error>> {
        require_sql_journals_absent(root)?;
        self.database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        let generation = read_held_immutable_index(root, read_checkpointed_generation)?;
        require_sql_journals_absent(root)?;
        Ok(generation)
    }

    pub(crate) fn revalidate_local(
        &self,
        root: &Path,
        expected: &Value,
        prepared: &PreparedIndex,
    ) -> Result<(), Box<dyn Error>> {
        self.config_matches(root, expected)?;
        for (components, held) in &self.sources {
            let (name, directories) = components.split_last().ok_or("missing held SQL path")?;
            let directories = directories.iter().map(String::as_str).collect::<Vec<_>>();
            held.revalidate(root, &directories, name).map_err(refusal)?;
        }
        semctx_sql_index::revalidate_sql_v2_local_inventory(root, expected)?;
        if !semctx_index_publication::observe_empty_model(root)
            .is_ok_and(|hash| prepared.seal["semanticModelHash"] == hash)
        {
            return Err("Windows SQL v2 semantic model changed".into());
        }
        self.database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        require_sql_journals_absent(root)?;
        Ok(())
    }

    fn config_matches(&self, root: &Path, expected: &Value) -> Result<(), Box<dyn Error>> {
        let bytes = read_bounded(root, WORKSPACE, CONFIG, CONFIG_LIMIT).map_err(refusal)?;
        if expected["sqlV2RawConfig"].as_str().map(str::as_bytes) != bytes.as_deref() {
            return Err("Windows SQL v2 configuration changed".into());
        }
        self.config
            .revalidate(root, WORKSPACE, CONFIG)
            .map_err(refusal)?;
        Ok(())
    }
}

fn refusal(error: crate::anchored_local_read::windows::Refusal) -> io::Error {
    io::Error::other(format!(
        "Windows SQL v2 held workspace input refused: {error:?}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn held_windows_first_index_refuses_replacement_or_late_journals() {
        let temp = tempfile::tempdir().unwrap();
        let root = semctx_index_publication::canonical_repository_path(temp.path()).unwrap();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        let config = workspace.join(CONFIG);
        let database = workspace.join(DATABASE);
        fs::write(&config, b"{}").unwrap();
        let anchor = semctx_index_write::FirstIndexWorkspace::from_root(&root).unwrap();
        anchor.publish_pristine_if(|| Ok(())).unwrap();
        let migrations = root.join("migrations");
        fs::create_dir(&migrations).unwrap();
        let migration = migrations.join("schema.sql");
        let sql = "CREATE TABLE account (id integer);\n";
        fs::write(&migration, sql).unwrap();
        let capture = json!({
            "sqlV2RawConfig":"{}", "files":[{"relPath":"migrations/schema.sql","content":sql}],
            "candidates":[{"relPath":"migrations/schema.sql"}]
        });
        let held = PublishedFirst::hold(&root, &capture).unwrap();
        let database_bytes = fs::read(&database).unwrap();
        assert!(fs::rename(&database, workspace.join("moved.db")).is_err());
        assert!(fs::rename(&config, workspace.join("moved.json")).is_err());
        let prepared = PreparedIndex {
            rows: json!({}),
            metadata: Default::default(),
            seal: json!({}),
        };
        assert!(fs::write(&config, b"changed").is_err());
        assert_eq!(fs::read(&config).unwrap(), b"{}");
        let input = include_str!("../../../verification-state/tests/fixtures/one.stdin");
        for name in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            let journal = workspace.join(name);
            let failure =
                semctx_verification_state_native::publish_first_if(&root, input, |staging| {
                    assert!(staging.is_file());
                    assert!(!workspace.join("verification-state.json").exists());
                    fs::write(&journal, b"incumbent journal")?;
                    held.generation(&root, &prepared)
                        .map_err(|error| io::Error::other(error.to_string()))
                })
                .unwrap_err();
            assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
            assert!(failure.to_string().contains("journal sidecar"), "{failure}");
            assert_eq!(fs::read(&journal).unwrap(), b"incumbent journal");
            assert_eq!(fs::read(&database).unwrap(), database_bytes);
            assert!(!workspace.join("verification-state.json").exists());
            fs::remove_file(journal).unwrap();
        }
        assert!(fs::write(&migration, b"changed").is_err());
        assert_eq!(fs::read(&migration).unwrap(), sql.as_bytes());
        let late_migration = migrations.join("late.sql");
        let failure = semctx_verification_state_native::publish_first_if(&root, input, |staging| {
            assert!(staging.is_file());
            fs::write(&late_migration, b"CREATE TABLE late (id integer);")?;
            held.revalidate_local(&root, &capture, &prepared)
                .map_err(|error| io::Error::other(error.to_string()))
        })
        .unwrap_err();
        assert_eq!(
            failure.to_string(),
            "Windows SQL v2 local inventory changed"
        );
        assert!(late_migration.is_file());
        assert_eq!(fs::read(&database).unwrap(), database_bytes);
        assert!(!workspace.join("verification-state.json").exists());
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);
    }
}
