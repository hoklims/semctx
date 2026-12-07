use std::{cell::OnceCell, error::Error, path::Path};

#[cfg(feature = "typescript-v8-windows-flat-test-read-preview")]
use semctx_legacy_ts_observe::windows_v8_publication::prove_recorded_physical_flat_test_coverage;
use semctx_legacy_ts_observe::windows_v8_publication::{
    ProvedWindowsFlat, prove_physical_flat_test_coverage,
};
use serde_json::Value;

use super::{flat_test_documents::validate_flat_test_documents, ordinary_windows::package_digest};

pub(super) const FLAG: &str = "legacy-typescript-v8-flat-test-record-preview";
const INVENTORY_SHA256: &str = "a2d475bcbd42fb2aadd831ebdaffccc4c565eac5c75a4cea19a3b78b3e33d4ff";

#[derive(Default)]
pub(super) struct Inputs(OnceCell<ProvedWindowsFlat>);

impl Inputs {
    pub(super) fn observe(
        &self,
        root: &Path,
        at: &str,
    ) -> Result<(Value, [u8; 32]), Box<dyn Error>> {
        let proof = prove(root, at, Workspace::First)?;
        let observed = (proof.observation().clone(), proof.request_digest());
        self.0
            .set(proof)
            .map_err(|_| "duplicate retained Windows V8 proof")?;
        Ok(observed)
    }

    pub(super) fn require_head(&self, expected: &str) -> Result<(), Box<dyn Error>> {
        if self.proof()?.head() != expected {
            return Err("retained Windows V8 Git HEAD differs from publication".into());
        }
        Ok(())
    }

    pub(super) fn matches(&self, digest: [u8; 32]) -> Result<bool, Box<dyn Error>> {
        let proof = self.proof()?;
        proof.revalidate_local()?;
        Ok(proof.request_digest() == digest)
    }

    pub(super) fn configuration(&self) -> Result<&Value, Box<dyn Error>> {
        Ok(self.proof()?.config())
    }

    pub(super) fn revalidate(&self) -> Result<(), Box<dyn Error>> {
        self.proof()?.revalidate_local()
    }

    fn proof(&self) -> Result<&ProvedWindowsFlat, Box<dyn Error>> {
        self.0
            .get()
            .ok_or_else(|| "missing retained Windows V8 proof".into())
    }
}

#[cfg(feature = "typescript-v8-windows-flat-test-read-preview")]
pub(crate) fn prove_recorded(root: &Path, at: &str) -> Result<ProvedWindowsFlat, Box<dyn Error>> {
    prove(root, at, Workspace::Recorded)
}

enum Workspace {
    First,
    #[cfg(feature = "typescript-v8-windows-flat-test-read-preview")]
    Recorded,
}

fn prove(root: &Path, at: &str, workspace: Workspace) -> Result<ProvedWindowsFlat, Box<dyn Error>> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or("missing Windows V8 package directory")?;
    let libexec = directory.join("libexec");
    let length = option_env!("SEMCTX_PRIVATE_V8_WORKER_LENGTH")
        .ok_or("missing package Windows V8 worker length")?
        .parse()?;
    let ledger = semctx_legacy_ts_observe::read_frozen_input(
        &libexec.join("v8-inputs").join("physical-inventory.json"),
        INVENTORY_SHA256,
    )?;
    let ledger = std::str::from_utf8(&ledger)?
        .strip_suffix('\n')
        .ok_or("invalid physical dependency inventory termination")?;
    let producer = match workspace {
        Workspace::First => prove_physical_flat_test_coverage,
        #[cfg(feature = "typescript-v8-windows-flat-test-read-preview")]
        Workspace::Recorded => prove_recorded_physical_flat_test_coverage,
    };
    let proof = producer(
        root,
        at,
        &libexec.join("semctx-v8-diagnostic.exe"),
        length,
        package_digest(option_env!("SEMCTX_PRIVATE_V8_WORKER_SHA256"))?,
        package_digest(option_env!("SEMCTX_PRIVATE_WINDOWS_V8_ASSETS_SHA256"))?,
        ledger,
    )?;
    if proof.root() != root {
        return Err("retained Windows V8 repository root differs from publication".into());
    }
    validate_flat_test_documents(proof.observation(), root)?;
    Ok(proof)
}
