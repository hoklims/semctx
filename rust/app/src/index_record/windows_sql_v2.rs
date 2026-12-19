use crate::anchored_local_read::windows::{HeldRegular, read_bounded};
use semctx_index_snapshot::read_held_immutable_index;
use semctx_index_write::{IndexRows, read_checkpointed_generation};
use semctx_sql_index::PreparedIndex;
use serde_json::Value;
use std::error::Error;
use std::io;
use std::path::Path;

use crate::index_v2_shared::{require_sql_journals_absent, validate_sql_v2_generation};

const WORKSPACE: &[&str] = &[".semctx"];
const DATABASE: &str = "semctx.db";
const CONFIG: &str = "config.json";
const CONFIG_LIMIT: u64 = 1024 * 1024;

struct HeldSqlSources {
    config: HeldRegular,
    sources: Vec<(Vec<String>, HeldRegular)>,
}

impl HeldSqlSources {
    fn open(root: &Path, expected: &Value) -> Result<Self, Box<dyn Error>> {
        let config = HeldRegular::open(root, WORKSPACE, CONFIG).map_err(refusal)?;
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
        let held = Self { config, sources };
        held.config_matches(root, expected)?;
        Ok(held)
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

    fn revalidate(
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
        Ok(())
    }
}

pub(crate) struct PublishedFirst {
    database: HeldRegular,
    sources: HeldSqlSources,
}

impl PublishedFirst {
    pub(crate) fn hold(root: &Path, expected: &Value) -> Result<Self, Box<dyn Error>> {
        require_sql_journals_absent(root)?;
        let database = checkpoint(root)?;
        Self::from_sources(root, database, HeldSqlSources::open(root, expected)?)
    }

    fn from_sources(
        root: &Path,
        database: HeldRegular,
        sources: HeldSqlSources,
    ) -> Result<Self, Box<dyn Error>> {
        let held = Self { database, sources };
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
        self.sources.revalidate(root, expected, prepared)?;
        self.database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        require_sql_journals_absent(root)?;
        Ok(())
    }
}

fn checkpoint(root: &Path) -> Result<HeldRegular, Box<dyn Error>> {
    let database = HeldRegular::open(root, WORKSPACE, DATABASE).map_err(refusal)?;
    let header = database.read_prefix(20).map_err(refusal)?;
    if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
        return Err("Windows SQL v2 database is not checkpointed".into());
    }
    Ok(database)
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "sql-v2-windows-ordinary-repeat-record-preview"
))]
mod repeat {
    use super::*;
    use crate::index_v2_shared::{missing, recording_input};
    use semctx_index_write::{
        FirstIndexWorkspace, IndexGeneration, IndexSnapshot, capture_index_generation,
    };
    use semctx_sql_index::{capture_sql_v2_first, prepare_index};
    use semctx_verification_state_native::{
        PriorBaseline, capture_recordable_git_observation, replace_baseline_if,
        verification_state_bytes,
    };
    use std::{
        fs::{File, OpenOptions},
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    };

    type Failure = Box<dyn Error>;

    struct Inputs<'a> {
        root: &'a Path,
        prior: &'a PriorBaseline,
        git: &'a (Value, Vec<u8>),
        capture: &'a Value,
        prepared: &'a PreparedIndex,
    }

    impl Inputs<'_> {
        fn revalidate(&self, sources: &HeldSqlSources) -> Result<(), Failure> {
            if capture_sql_v2_first(self.root)? != *self.capture
                || capture_recordable_git_observation(self.root)? != *self.git
            {
                return Err("Windows SQL v2 sources changed before repeat publication".into());
            }
            sources.revalidate(self.root, self.capture, self.prepared)?;
            self.prior.revalidate(self.root)?;
            Ok(())
        }
    }

    pub(crate) struct Repeat<'a> {
        anchor: &'a FirstIndexWorkspace,
        inputs: Inputs<'a>,
        sources: HeldSqlSources,
        database: DatabaseLease,
        generation: IndexGeneration,
    }

    pub(crate) struct Published<'a> {
        inputs: Inputs<'a>,
        postimage: PublishedFirst,
    }

    impl<'a> Repeat<'a> {
        pub(crate) fn capture(
            anchor: &'a FirstIndexWorkspace,
            prior: &'a PriorBaseline,
            git: &'a (Value, Vec<u8>),
            capture: &'a Value,
            prepared: &'a PreparedIndex,
        ) -> Result<Self, Failure> {
            let root = anchor.root_path();
            require_sql_journals_absent(root)?;
            let database = DatabaseLease::open(&root.join(".semctx").join(DATABASE))?;
            let held = checkpoint(root)?;
            let mut sources = HeldSqlSources::open(root, capture)?;
            for candidate in capture["candidates"]
                .as_array()
                .ok_or("missing SQL v2 inventory")?
            {
                if candidate["selectionDecision"] == "selected" {
                    continue;
                }
                let path = candidate["relPath"]
                    .as_str()
                    .ok_or("missing excluded SQL v2 path")?;
                let coordinates = path.split('/').collect::<Vec<_>>();
                let (name, directories) = coordinates
                    .split_last()
                    .ok_or("missing excluded SQL v2 leaf")?;
                let held = HeldRegular::open(root, directories, name).map_err(refusal)?;
                sources
                    .sources
                    .push((coordinates.into_iter().map(str::to_owned).collect(), held));
            }
            let generation = capture_index_generation(&root.join(".semctx").join(DATABASE))?;
            let indexed_at = generation
                .metadata()
                .get("indexed_at")
                .filter(|time| crate::index_v2_shared::canonical_recorded_time(time))
                .ok_or("missing prior SQL v2 indexed time")?;
            let expected = prepare_index(
                root,
                capture,
                indexed_at,
                prepared.seal["toolVersion"]
                    .as_str()
                    .ok_or("missing SQL v2 tool version")?,
            )?;
            let rows = validate_sql_v2_generation(
                generation.metadata(),
                generation.raw_repository_rows()?,
                &expected,
            )?;
            let report =
                semctx_verify_diff::compute_globs_v2_clean_diff(&git.1, &rows, &capture["config"])?;
            if report["verdict"] != "PASS"
                || verification_state_bytes(&recording_input(
                    &git.0, &git.0, &git.0, &report, indexed_at,
                ))? != prior.bytes()
            {
                return Err("unsupported prior SQL v2 evidence".into());
            }
            let inputs = Inputs {
                root,
                prior,
                git,
                capture,
                prepared,
            };
            inputs.revalidate(&sources)?;
            held.revalidate(root, WORKSPACE, DATABASE)
                .map_err(refusal)?;
            database.require_named(&root.join(".semctx").join(DATABASE))?;
            require_sql_journals_absent(root)?;
            Ok(Self {
                anchor,
                inputs,
                sources,
                database,
                generation,
            })
        }

        pub(crate) fn replace_index(&self, snapshot: &IndexSnapshot) -> Result<(), Failure> {
            let inputs = &self.inputs;
            let root = inputs.root;
            require_sql_journals_absent(root)?;
            self.anchor
                .replace_existing_if(&self.generation, snapshot, || {
                    let journal = RollbackJournal::hold(root)?;
                    inputs.revalidate(&self.sources)?;
                    journal.require_current(root)?;
                    inputs.prior.revalidate(root)?;
                    self.database
                        .require_named(&root.join(".semctx").join(DATABASE))?;
                    drop(journal);
                    Ok(())
                })
        }

        pub(crate) fn hold_published(self) -> Result<Published<'a>, Failure> {
            let inputs = self.inputs;
            let postimage =
                PublishedFirst::from_sources(inputs.root, checkpoint(inputs.root)?, self.sources)?;
            self.database
                .require_named(&inputs.root.join(".semctx").join(DATABASE))?;
            Ok(Published { inputs, postimage })
        }
    }

    impl Published<'_> {
        pub(crate) fn replace_baseline(&self, input: &str) -> io::Result<()> {
            let inputs = &self.inputs;
            let root = inputs.root;
            replace_baseline_if(root, inputs.prior, input, || {
                let validate = || -> Result<(), Failure> {
                    inputs.revalidate(&self.postimage.sources)?;
                    self.postimage.generation(root, inputs.prepared)?;
                    self.postimage
                        .revalidate_local(root, inputs.capture, inputs.prepared)
                };
                validate().map_err(|error| io::Error::other(error.to_string()))
            })
        }
    }

    struct RollbackJournal {
        _file: File,
        stamp: FileStamp,
    }

    impl RollbackJournal {
        fn hold(root: &Path) -> io::Result<Self> {
            let (file, stamp) = open_ordinary(&root.join(".semctx").join("semctx.db-journal"))?;
            Ok(Self { _file: file, stamp })
        }

        fn require_current(&self, root: &Path) -> io::Result<()> {
            let workspace = root.join(".semctx");
            if !missing(&workspace.join("semctx.db-wal"))
                || !missing(&workspace.join("semctx.db-shm"))
                || open_ordinary(&workspace.join("semctx.db-journal"))?.1 != self.stamp
            {
                return Err(io::Error::other("Windows SQL v2 rollback boundary changed"));
            }
            Ok(())
        }
    }

    #[derive(PartialEq, Eq)]
    struct Identity {
        volume: u32,
        index: (u32, u32),
    }

    struct DatabaseLease {
        _file: File,
        identity: Identity,
    }

    impl DatabaseLease {
        fn open(path: &Path) -> io::Result<Self> {
            let (file, stamp) = open_ordinary(path)?;
            Ok(Self {
                _file: file,
                identity: stamp.identity,
            })
        }

        fn require_named(&self, path: &Path) -> io::Result<()> {
            let (_, stamp) = open_ordinary(path)?;
            if self.identity != stamp.identity {
                return Err(io::Error::other("Windows SQL v2 SQLite identity changed"));
            }
            Ok(())
        }
    }

    #[derive(PartialEq, Eq)]
    struct FileStamp {
        identity: Identity,
        length: u64,
        modified: u64,
    }

    fn open_ordinary(path: &Path) -> io::Result<(File, FileStamp)> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = file.metadata()?;
        let mut identity = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut identity) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || identity.nNumberOfLinks != 1
        {
            return Err(io::Error::other(
                "expected an ordinary single-link SQL v2 index file",
            ));
        }
        Ok((
            file,
            FileStamp {
                identity: Identity {
                    volume: identity.dwVolumeSerialNumber,
                    index: (identity.nFileIndexHigh, identity.nFileIndexLow),
                },
                length: metadata.file_size(),
                modified: metadata.last_write_time(),
            },
        ))
    }

    #[test]
    fn windows_sql_v2_repeat_holds_the_same_index_through_commit_and_readback()
    -> Result<(), Failure> {
        use std::fs;

        let fixture = tempfile::tempdir()?;
        let root = semctx_index_publication::canonical_repository_path(fixture.path())?;
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace)?;
        fs::write(workspace.join(CONFIG), b"{}")?;
        let database = workspace.join(DATABASE);
        let same_bytes = workspace.join("same-bytes.db");
        let snapshot = |indexed_at: &str| -> Result<IndexSnapshot, serde_json::Error> {
            serde_json::from_value(serde_json::json!({
                "graph": {
                    "nodes": [{
                        "id": "repository:fixture", "kind": "repository", "name": "fixture",
                        "tags": [], "evidence": [], "metadata": {}
                    }],
                    "edges": []
                },
                "evidence": [], "claims": [], "metadata": {"indexed_at": indexed_at}
            }))
        };
        let anchor = FirstIndexWorkspace::from_root(&root)?;
        let initial = snapshot("2026-03-04T05:06:06.000Z")?;
        anchor.publish_first_if(&initial, |_| Ok(()))?;
        let pinned = fs::read(&database)?;
        fs::copy(&database, &same_bytes)?;
        fs::rename(&same_bytes, &database)?;
        assert_eq!(fs::read(&database)?, pinned);
        fs::copy(&database, &same_bytes)?;
        assert_eq!(fs::read(&same_bytes)?, pinned);

        let lease = DatabaseLease::open(&database)?;
        let prior = capture_index_generation(&database)?;
        assert_eq!(
            lease.require_named(&same_bytes).unwrap_err().to_string(),
            "Windows SQL v2 SQLite identity changed"
        );
        assert!(fs::rename(&same_bytes, &database).is_err());
        let next = snapshot("2026-03-04T05:06:07.000Z")?;
        let reached = std::cell::Cell::new(false);
        anchor.replace_existing_if(&prior, &next, || {
            let journal = RollbackJournal::hold(&root)?;
            assert!(fs::rename(&same_bytes, &database).is_err());
            lease.require_named(&database)?;
            journal.require_current(&root)?;
            reached.set(true);
            Ok(())
        })?;
        assert!(
            reached.get(),
            "did not reach the actual SQLite commit boundary"
        );
        assert!(fs::rename(&same_bytes, &database).is_err());
        let checkpoint = checkpoint(&root)?;
        lease.require_named(&database)?;
        drop(lease);
        assert!(fs::rename(&same_bytes, &database).is_err());
        assert!(OpenOptions::new().write(true).open(&database).is_err());
        checkpoint
            .revalidate(&root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        assert_eq!(
            capture_index_generation(&database)?.metadata()["indexed_at"],
            "2026-03-04T05:06:07.000Z"
        );
        require_sql_journals_absent(&root)?;
        Ok(())
    }
}
#[cfg(all(
    target_arch = "x86_64",
    feature = "sql-v2-windows-ordinary-repeat-record-preview"
))]
pub(super) use repeat::Repeat;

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
