use std::io;
use std::path::Path;

use serde_json::Value;

use crate::anchored_local_read::windows::{
    HeldRegular, read_bounded, resume_database::HeldDatabase,
};

pub(super) fn read_current(
    root: &Path,
    request: &Value,
    observe: impl FnOnce() -> Option<Value>,
) -> Option<Value> {
    let digest = request["capsuleHash"].as_str()?.strip_prefix("sha256:")?;
    if !super::super::handoff_explain::valid_hash(request["capsuleHash"].as_str()?) {
        return None;
    }
    let address = format!("{digest}.json");
    let workspace = &[".semctx"];
    let stored = &[".semctx", "working", "handoffs", "v2"];
    let config = HeldRegular::open(root, workspace, "config.json").ok()?;
    let capsule = HeldRegular::open(root, stored, &address).ok()?;
    let database = HeldDatabase::open(root).ok()?;
    let config_bytes = read_bounded(root, workspace, "config.json", 1024 * 1024).ok()??;
    let capsule_bytes = read_bounded(root, stored, &address, 1024 * 1024).ok()??;
    let baseline_absent = || {
        root.join(".semctx")
            .join("verification-state.json")
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    if !baseline_absent() {
        return None;
    }
    let report = database.read(root, || Ok(observe())).ok()??;
    if !matches!(report["status"].as_str(), Some("RESUMED" | "REFUSED"))
        || config.revalidate(root, workspace, "config.json").is_err()
        || capsule.revalidate(root, stored, &address).is_err()
        || read_bounded(root, workspace, "config.json", 1024 * 1024).ok()?? != config_bytes
        || read_bounded(root, stored, &address, 1024 * 1024).ok()?? != capsule_bytes
        || !baseline_absent()
    {
        return None;
    }
    database.read(root, || Ok(report)).ok()
}
