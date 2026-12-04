use std::{error::Error, io, os::windows::fs::FileExt, path::Path};

use super::{Capture, DriveQuery, Kind, Opened, Refusal, RelativeRead};

const WORKSPACE: &[&str] = &[".semctx"];
const DATABASE: &str = "semctx.db";
const SIDECARS: [&str; 3] = ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"];

pub(crate) struct HeldDatabase {
    capture: Capture,
    identities: Vec<(u64, [u8; 16])>,
}

impl HeldDatabase {
    pub(crate) fn open(root: &Path) -> Result<Self, Box<dyn Error>> {
        let path = RelativeRead::new(root, WORKSPACE, DATABASE).map_err(ordinary)?;
        let capture = Capture::open(&path, DriveQuery::Win32).map_err(ordinary)?;
        let database = capture.file.as_ref().ok_or("resume database is absent")?;
        let mut header = [0; 20];
        if database.seek_read(&mut header, 0)? != header.len()
            || &header[..16] != b"SQLite format 3\0"
            || header[18..] != [1, 1]
        {
            return Err("resume database is not checkpointed".into());
        }
        let identities = capture.identities().map_err(ordinary)?;
        let held = Self {
            capture,
            identities,
        };
        held.revalidate(root)?;
        Ok(held)
    }

    fn revalidate(&self, root: &Path) -> Result<(), Box<dyn Error>> {
        let path = RelativeRead::new(root, WORKSPACE, DATABASE).map_err(ordinary)?;
        let current = Capture::open(&path, DriveQuery::Win32).map_err(ordinary)?;
        if self.capture.identities().map_err(ordinary)? != self.identities
            || current.identities().map_err(ordinary)? != self.identities
        {
            return Err("resume database generation changed".into());
        }
        let workspace = self
            .capture
            .dirs
            .last()
            .ok_or("resume workspace is absent")?;
        for name in SIDECARS {
            if !matches!(
                workspace.open(name, Kind::Regular).map_err(ordinary)?,
                Opened::Missing
            ) {
                return Err("resume database has a SQLite sidecar".into());
            }
        }
        Ok(())
    }

    pub(crate) fn read<T>(
        &self,
        root: &Path,
        observe: impl FnOnce() -> Result<T, Box<dyn Error>>,
    ) -> Result<T, Box<dyn Error>> {
        self.revalidate(root)?;
        let result = observe();
        self.revalidate(root)?;
        result
    }
}

fn ordinary(error: Refusal) -> io::Error {
    io::Error::other(format!("resume database entry refused: {error:?}"))
}

#[test]
fn held_resume_database_refuses_initial_and_late_sidecars() {
    use std::fs;

    let fixture = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut resolver = semctx_mcp_root::RepositoryRootResolver::new(None).unwrap();
    let root = resolver.resolve(fixture.path().to_str().unwrap()).unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}").unwrap();
    let database = workspace.join(DATABASE);
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).unwrap();
    let candidate = serde_json::from_value(serde_json::json!({
        "graph": {
            "nodes": [{
                "id": "repository:fixture", "kind": "repository", "name": "fixture",
                "tags": [], "evidence": [], "metadata": {}
            }],
            "edges": []
        },
        "evidence": [], "claims": [], "metadata": {}
    }))
    .unwrap();
    anchor.publish_first_if(&candidate, |_| Ok(())).unwrap();
    let contents = fs::read(&database).unwrap();
    for name in SIDECARS {
        let sidecar = workspace.join(name);
        fs::write(&sidecar, "initial sidecar").unwrap();
        assert_eq!(
            HeldDatabase::open(root).err().unwrap().to_string(),
            "resume database has a SQLite sidecar"
        );
        assert_eq!(fs::read(&sidecar).unwrap(), b"initial sidecar");
        fs::remove_file(&sidecar).unwrap();
    }

    let held = HeldDatabase::open(root).unwrap();
    let generation = || {
        semctx_index_snapshot::read_held_immutable_index(
            root,
            semctx_index_write::read_checkpointed_generation,
        )
    };
    let (metadata, rows) = held
        .read(root, generation)
        .expect("read held published generation");
    assert_eq!(metadata["node_count"], "1");
    assert_eq!(rows.nodes[0]["id"], "repository:fixture");
    assert!(fs::rename(&database, workspace.join("moved.db")).is_err());
    for name in SIDECARS {
        let sidecar = workspace.join(name);
        let error = held
            .read(root, || {
                generation()?;
                fs::write(&sidecar, "late sidecar")?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "resume database has a SQLite sidecar");
        assert_eq!(fs::read(&sidecar).unwrap(), b"late sidecar");
        assert_eq!(fs::read(&database).unwrap(), contents);
        fs::remove_file(&sidecar).unwrap();
    }
    held.read(root, generation)
        .expect("read after sidecars are removed");
}
