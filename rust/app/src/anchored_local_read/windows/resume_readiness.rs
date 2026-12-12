use std::{fs::File, path::Path};

use super::{Directory, DriveQuery, Kind, Opened, Refusal, RelativeRead, identity};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Readiness {
    NonRepository,
    Unready,
    HandoffNotFound,
    LegacyHandoffOnly,
    AddressOccupied,
}

type EntryIdentity = (&'static str, (u64, [u8; 16]));

struct Observation {
    root: Vec<Directory>,
    entries: Vec<(&'static str, File, bool)>,
    readiness: Readiness,
}

impl Observation {
    fn record(&mut self, label: &'static str, opened: Opened, regular: bool) -> bool {
        let Opened::File(file) = opened else {
            return false;
        };
        self.entries.push((label, file, regular));
        true
    }

    fn observe(root: &Path, address: &str) -> Result<Self, Refusal> {
        let path = RelativeRead::new(root, &[], address)?;
        let mut observation = Self {
            root: path.open_root(DriveQuery::Win32)?,
            entries: Vec::new(),
            readiness: Readiness::NonRepository,
        };
        observation.readiness = observation.classify(address)?;
        Ok(observation)
    }

    fn classify(&mut self, address: &str) -> Result<Readiness, Refusal> {
        let Some(workspace) = self
            .root
            .last()
            .ok_or(Refusal::NotOrdinary)?
            .directory(".semctx")?
        else {
            return Ok(Readiness::NonRepository);
        };
        let config = self.record(
            "config",
            workspace.open("config.json", Kind::Regular)?,
            true,
        );
        let semantic = self.record(
            "semantic",
            workspace.open("semantic", Kind::Directory)?,
            false,
        );
        let readiness = if config {
            self.indexed_workspace(&workspace, address)?
        } else if semantic {
            Readiness::Unready
        } else {
            Readiness::NonRepository
        };
        self.entries.push(("workspace", workspace.0, false));
        Ok(readiness)
    }

    fn indexed_workspace(
        &mut self,
        workspace: &Directory,
        address: &str,
    ) -> Result<Readiness, Refusal> {
        if !self.record("db", workspace.open("semctx.db", Kind::Regular)?, true) {
            return Ok(Readiness::Unready);
        }
        let Some(working) = workspace.directory("working")? else {
            return Ok(Readiness::HandoffNotFound);
        };
        let readiness = if self.address_occupied(&working, address)? {
            Readiness::AddressOccupied
        } else if self.record("legacy", working.open("handoff.json", Kind::Regular)?, true) {
            Readiness::LegacyHandoffOnly
        } else {
            Readiness::HandoffNotFound
        };
        self.entries.push(("working", working.0, false));
        Ok(readiness)
    }

    fn address_occupied(&mut self, working: &Directory, address: &str) -> Result<bool, Refusal> {
        let Some(handoffs) = working.directory("handoffs")? else {
            return Ok(false);
        };
        let occupied = if let Some(v2) = handoffs.directory("v2")? {
            let present = self.record("address", v2.open(address, Kind::Regular)?, true);
            self.entries.push(("v2", v2.0, false));
            present
        } else {
            false
        };
        self.entries.push(("handoffs", handoffs.0, false));
        Ok(occupied)
    }

    fn identities(&self) -> Result<Vec<EntryIdentity>, Refusal> {
        self.root
            .iter()
            .map(|dir| identity(&dir.0, false).map(|id| ("root", id)))
            .chain(
                self.entries
                    .iter()
                    .map(|(label, file, regular)| identity(file, *regular).map(|id| (*label, id))),
            )
            .collect()
    }
}

fn readiness(root: &Path, capsule_hash: &str) -> Result<Readiness, Refusal> {
    let digest = capsule_hash
        .strip_prefix("sha256:")
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or(Refusal::Component)?;
    let address = format!("{digest}.json");
    let before = Observation::observe(root, &address)?;
    let ids = before.identities()?;
    let after = Observation::observe(root, &address)?;
    if before.readiness != after.readiness
        || ids != after.identities()?
        || ids != before.identities()?
    {
        return Err(Refusal::Changed);
    }
    Ok(before.readiness)
}

#[test]
fn distinguishes_ordinary_resume_readiness_and_holds_occupied_address() {
    use std::fs;

    let fixture = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut resolver = semctx_mcp_root::RepositoryRootResolver::new(None).unwrap();
    let root = resolver.resolve(fixture.path().to_str().unwrap()).unwrap();
    let workspace = root.join(".semctx");
    let working = workspace.join("working");
    let v2 = working.join("handoffs/v2");
    let digest = "0".repeat(64);
    let hash = format!("sha256:{digest}");
    let observe = || readiness(root, &hash).unwrap();

    assert_eq!(observe(), Readiness::NonRepository);
    fs::create_dir_all(workspace.join("semantic")).unwrap();
    assert_eq!(observe(), Readiness::Unready);
    fs::write(workspace.join("config.json"), "{}").unwrap();
    assert_eq!(observe(), Readiness::Unready);
    fs::write(workspace.join("semctx.db"), "").unwrap();
    assert_eq!(observe(), Readiness::HandoffNotFound);
    fs::create_dir_all(&v2).unwrap();
    fs::write(working.join("handoff.json"), "{}").unwrap();
    assert_eq!(observe(), Readiness::LegacyHandoffOnly);
    fs::write(v2.join(format!("{digest}.json")), "{}").unwrap();
    assert_eq!(observe(), Readiness::AddressOccupied);
}
