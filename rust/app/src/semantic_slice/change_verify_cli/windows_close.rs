use std::cell::Cell;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::{CloseBasis, closing_contract};
use crate::report_output::OutputParent;

#[derive(Debug)]
pub(super) enum ClosePublication {
    Unsupported,
    Publication,
}

pub(super) fn publish_closing_contract(
    root: &Path,
    id: &str,
    model: &super::super::ObservedModel,
    basis: CloseBasis<'_>,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Option<Result<Value, ClosePublication>> {
    let workspace_path = root.join(".semctx");
    let changes_path = workspace_path.join("semantic").join("changes");
    let working_path = workspace_path.join("working");
    let workspace = OutputParent::open(&workspace_path).ok()?;
    let changes = OutputParent::open(&changes_path).ok()?;
    let working = OutputParent::open(&working_path).ok()?;
    let contract = closing_contract(model, id, basis)?;
    let target = changes_path.join(&contract.filename);
    let active = working_path.join("active-change.sem");
    let prior = changes.capture_incumbent(&target).ok()??;
    let pointer = working.capture_incumbent(&active).ok()??;
    if prior.bytes() != contract.versioned.as_bytes()
        || pointer.bytes() != contract.active.as_bytes()
    {
        return None;
    }
    let refused = Cell::new(false);
    let published = changes.replace_identified_with_stage_cutoff(
        (&workspace, |stage| {
            if basis.requires_recording() && !ignored_stage(root, stage)? {
                refused.set(true);
                return Err(io::Error::other("change close stage is not ignored by Git"));
            }
            Ok(())
        }),
        &target,
        Some(&prior),
        contract.replacement.as_bytes(),
        || {
            if !model.still_matches(root)
                || !basis.still_matches(root, id)
                || working.revalidate_incumbent(&active, &pointer).is_err()
            {
                refused.set(true);
                return Err(io::Error::other("change inputs changed before close").into());
            }
            Ok(())
        },
        cutoff,
    );
    let identity = match published {
        Ok(identity) => identity,
        Err(_) if refused.get() => return Some(Err(ClosePublication::Unsupported)),
        Err(_) => return Some(Err(ClosePublication::Publication)),
    };
    let Ok(_declaration) =
        changes.require_published(&target, identity, contract.replacement.as_bytes())
    else {
        return Some(Err(ClosePublication::Publication));
    };
    Some(
        working
            .remove_incumbent(&active, &pointer)
            .map(|()| contract.contract)
            .map_err(|_| ClosePublication::Publication),
    )
}

fn ignored_stage(root: &Path, path: &Path) -> io::Result<bool> {
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    let relative = relative
        .to_str()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .replace('\\', "/");
    let output = semctx_git_observation::git_object_output(
        root,
        &["check-ignore", "--no-index", "-q", "--", &relative],
        1024,
    )
    .map_err(io::Error::other)?;
    if !output.stderr.is_empty() || !output.stdout.is_empty() {
        return Err(io::Error::other("unexpected Git ignore output"));
    }
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(io::Error::other("Git ignore check failed")),
    }
}

#[test]
fn windows_verified_close_cutoff_and_identified_pointer_clear() -> io::Result<()> {
    use std::fs;

    let (_temporary, root, report) = super::verify::windows_clean_recording::seed_verified_change();
    let workspace = root.join(".semctx");
    let versioned = workspace
        .join("semantic")
        .join("changes")
        .join("change.fixture.sem");
    let active = workspace.join("working").join("active-change.sem");
    let versioned_before = fs::read(&versioned)?;
    let active_before = fs::read(&active)?;
    let database = workspace.join("semctx.db");
    let baseline = workspace.join("verification-state.json");
    let recorded = fs::read(&baseline)?;
    let stored = fs::read(&database)?;
    let before_entries = fs::read_dir(&workspace)?.count();

    let model = super::super::ObservedModel::read(&root)
        .ok()
        .expect("fixture semantic model is readable");
    let reached = Cell::new(false);
    let result = publish_closing_contract(
        &root,
        "change.fixture",
        &model,
        CloseBasis::Verified(&report),
        |_| {
            reached.set(true);
            assert_eq!(fs::read(&versioned)?, versioned_before);
            assert_eq!(fs::read(&active)?, active_before);
            assert_eq!(fs::read_dir(&workspace)?.count(), before_entries + 1);
            Err(io::Error::from(io::ErrorKind::Interrupted))
        },
    );
    assert!(reached.get(), "{result:?}");
    assert!(matches!(result, Some(Err(ClosePublication::Publication))));
    assert_eq!(fs::read(&versioned)?, versioned_before);
    assert_eq!(fs::read(&active)?, active_before);
    assert_eq!(fs::read_dir(&workspace)?.count(), before_entries);

    let after_cutoff = Cell::new(false);
    let result = publish_closing_contract(
        &root,
        "change.fixture",
        &model,
        CloseBasis::Verified(&report),
        |publish| {
            publish()?;
            assert_eq!(fs::read(&active)?, active_before);
            after_cutoff.set(true);
            Ok(())
        },
    );
    assert!(after_cutoff.get(), "{result:?}");
    assert_eq!(result.unwrap().unwrap()["lifecycle"], "verified");
    assert!(!active.exists());
    assert!(fs::read_to_string(&versioned)?.contains("status: verified"));
    assert_eq!(fs::read(&baseline)?, recorded);
    assert_eq!(fs::read(&database)?, stored);
    assert_eq!(fs::read_dir(&workspace)?.count(), before_entries);

    fs::write(&versioned, &versioned_before)?;
    fs::write(&active, &active_before)?;
    let retired = active.with_file_name("previous-change.sem");
    let result = publish_closing_contract(
        &root,
        "change.fixture",
        &model,
        CloseBasis::Verified(&report),
        |publish| {
            publish()?;
            fs::rename(&active, &retired)?;
            fs::write(&active, &active_before)
        },
    );
    assert!(matches!(result, Some(Err(ClosePublication::Publication))));
    assert_eq!(fs::read(&active)?, active_before);
    assert_eq!(fs::read(&retired)?, active_before);
    assert!(fs::read_to_string(&versioned)?.contains("status: verified"));
    assert_eq!(fs::read(&baseline)?, recorded);
    assert_eq!(fs::read(&database)?, stored);
    assert_eq!(fs::read_dir(&workspace)?.count(), before_entries);
    Ok(())
}
