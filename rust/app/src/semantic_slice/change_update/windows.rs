use super::{
    ACTIVE, Failure, ObservedModel, Patch, Value, json, parse_document, prepare_update,
    versioned_source,
};
use crate::report_output::{OutputError, OutputParent};
use std::io::{self, ErrorKind};
use std::path::Path;

pub(super) fn update(
    root: &Path,
    id: &str,
    patch: Patch,
    provenance: &str,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
    after_versioned: impl FnOnce(),
) -> Option<Result<Value, Failure>> {
    let workspace_path = root.join(".semctx");
    let workspace = OutputParent::open(&workspace_path).ok()?;
    let changes_path = workspace_path.join("semantic").join("changes");
    let changes = OutputParent::open(&changes_path).ok()?;
    let observed = ObservedModel::read(root).ok()?;
    let prepared = match prepare_update(&observed, id, patch, provenance) {
        Ok(prepared) => prepared,
        Err(error) => return Some(Err(Failure::from_model(error)?)),
    };
    let filename = format!("{id}.sem");
    let target = changes_path.join(&filename);
    let prior = changes.capture_incumbent(&target).ok()?;
    let expected = versioned_source(&observed, id, &filename)?;
    if prior.as_ref().map(|file| file.bytes()) != expected.map(str::as_bytes)
        || !observed.still_matches(root)
    {
        return None;
    }

    if changes
        .replace_from_ancestor_with_cutoff(
            &workspace,
            &target,
            prior.as_ref(),
            prepared.source.as_bytes(),
            || {
                if !observed.still_matches(root) {
                    return Err(io::Error::other("change model changed before publication").into());
                }
                Ok(())
            },
            cutoff,
        )
        .is_err()
    {
        return Some(Err(Failure::publication()));
    }

    after_versioned();
    Some(
        update_active(&workspace_path, &workspace, id, &prepared.source)
            .map(|()| json!({"updated":id,"contract":prepared.contract})),
    )
}

fn update_active(
    workspace_path: &Path,
    workspace: &OutputParent,
    id: &str,
    source: &str,
) -> Result<(), Failure> {
    workspace.revalidate().map_err(|_| Failure::publication())?;
    let working_path = workspace_path.join("working");
    let working = match OutputParent::open(&working_path) {
        Ok(working) => working,
        Err(OutputError::Io(error)) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Failure::publication()),
    };
    let active = working_path.join(ACTIVE);
    let Some(prior) = working
        .capture_incumbent(&active)
        .map_err(|_| Failure::publication())?
    else {
        return Ok(());
    };
    let text = std::str::from_utf8(prior.bytes()).map_err(|_| Failure::publication())?;
    let declarations =
        parse_document("working/active-change.sem", text).ok_or_else(Failure::publication)?;
    let [(true, contract)] = declarations.as_slice() else {
        return Err(Failure::publication());
    };
    if contract["id"] != id {
        return Ok(());
    }
    working
        .replace_from_ancestor_with_cutoff(
            workspace,
            &active,
            Some(&prior),
            source.as_bytes(),
            || Ok(()),
            |publish| publish(),
        )
        .map_err(|_| Failure::publication())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    const ORIGINAL: &str =
        "change change.account\n  statement: Before\n  status: active\n  provenance: author\n";
    const AFTER: &str =
        "change change.account\n  statement: After\n  status: active\n  provenance: agent\n";

    #[test]
    fn windows_change_update_cancellation_cutoff_and_active_projection() -> io::Result<()> {
        for (early, moved_pointer) in [(true, false), (false, false), (false, true)] {
            let scratch = tempfile::tempdir()?;
            let root = scratch.path();
            let workspace = root.join(".semctx");
            let contract = workspace
                .join("semantic")
                .join("changes")
                .join("change.account.sem");
            let pointer = workspace.join("working").join(ACTIVE);
            for file in [&contract, &pointer] {
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, ORIGINAL)?;
            }
            let other = ORIGINAL.replace("change.account", "change.other");
            let reached = Cell::new(false);
            let cancelled = Cell::new(early);
            let result = update(
                root,
                "change.account",
                Patch {
                    statement: Some("After".to_owned()),
                    ..Patch::default()
                },
                "agent",
                |publish| {
                    assert!(!reached.replace(true));
                    assert_eq!(fs::read_to_string(&contract)?, ORIGINAL);
                    assert_eq!(fs::read_to_string(&pointer)?, ORIGINAL);
                    assert_eq!(fs::read_dir(&workspace)?.count(), 3);
                    if cancelled.get() {
                        return Err(ErrorKind::Interrupted.into());
                    }
                    publish()?;
                    cancelled.set(true);
                    Ok(())
                },
                || {
                    assert!(cancelled.get());
                    assert_eq!(fs::read_to_string(&contract).unwrap(), AFTER);
                    assert_eq!(fs::read_to_string(&pointer).unwrap(), ORIGINAL);
                    if moved_pointer {
                        fs::write(&pointer, &other).unwrap();
                    }
                },
            )
            .expect("ordinary change update");
            assert!(reached.get(), "{result:?}");
            assert_eq!(result.is_err(), early);
            assert_eq!(
                fs::read_to_string(contract)?,
                if early { ORIGINAL } else { AFTER }
            );
            let expected = if early {
                ORIGINAL
            } else if moved_pointer {
                &other
            } else {
                AFTER
            };
            assert_eq!(fs::read_to_string(pointer)?, expected);
            assert_eq!(fs::read_dir(&workspace)?.count(), 2);
        }
        Ok(())
    }

    #[test]
    fn windows_change_update_replacement_fences_identity_and_absence() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        let working = root.join("working");
        fs::create_dir(&working)?;
        let stage = OutputParent::open(root).unwrap();
        let destination = OutputParent::open(&working).unwrap();
        let target = working.join(ACTIVE);
        fs::write(&target, ORIGINAL)?;
        let prior = destination.capture_incumbent(&target).unwrap().unwrap();
        let moved = working.join("previous.sem");
        let failure = destination.replace_from_ancestor_with_cutoff(
            &stage,
            &target,
            Some(&prior),
            AFTER.as_bytes(),
            || {
                fs::rename(&target, &moved)?;
                fs::write(&target, ORIGINAL)?;
                Ok(())
            },
            |_| panic!("different incumbent must refuse before cutoff"),
        );
        assert!(
            matches!(failure, Err(OutputError::Io(error)) if error.to_string() == "replacement incumbent changed")
        );
        assert_eq!(fs::read_to_string(&moved)?, ORIGINAL);
        assert_eq!(fs::read_to_string(&target)?, ORIGINAL);
        assert_eq!(fs::read_dir(root)?.count(), 1);
        let current = destination.capture_incumbent(&target).unwrap().unwrap();
        let displaced = working.join("displaced.sem");
        let failure = destination.replace_from_ancestor_with_cutoff(
            &stage,
            &target,
            Some(&current),
            AFTER.as_bytes(),
            || Ok(()),
            |publish| {
                fs::rename(&target, &displaced)?;
                fs::write(&target, ORIGINAL)?;
                publish()
            },
        );
        assert!(
            matches!(failure, Err(OutputError::Io(error)) if error.to_string() == "replacement incumbent changed")
        );
        assert_eq!(fs::read_to_string(&displaced)?, ORIGINAL);
        assert_eq!(fs::read_to_string(&target)?, ORIGINAL);
        assert_eq!(fs::read_dir(root)?.count(), 1);
        fs::remove_file(&target)?;

        let failure = destination.replace_from_ancestor_with_cutoff(
            &stage,
            &target,
            None,
            AFTER.as_bytes(),
            || Ok(()),
            |publish| {
                fs::write(&target, ORIGINAL)?;
                publish()
            },
        );
        assert!(
            matches!(failure, Err(OutputError::Io(error)) if error.kind() == ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read_to_string(target)?, ORIGINAL);
        assert_eq!(fs::read_dir(root)?.count(), 1);
        Ok(())
    }
}
