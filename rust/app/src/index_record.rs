#[cfg(all(unix, feature = "native-only"))]
mod deprecated_repeat;
pub(crate) mod graph_predicates;
#[cfg(any(
    all(unix, feature = "sql-python-first-record-preview"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-markdown-read-proof"
    )
))]
pub(crate) mod mixed;
#[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
#[path = "index_record/sql_v2_repeat.rs"]
mod sql_v2_repeat;
#[cfg(test)]
mod tests;
#[cfg(all(unix, feature = "native-only"))]
mod two_decisions;
pub(crate) mod types;
pub(crate) mod verify;
#[cfg(all(windows, feature = "sql-v2-windows-first-record-proof"))]
#[path = "index_record/windows_sql_v2.rs"]
pub(crate) mod windows_sql_v2;

#[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
pub(crate) use deprecated_repeat::{
    open_database as open_sql_v2_database, read_generation as read_sql_v2_generation,
    require_database_identity as require_sql_v2_database_identity,
};

use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use semctx_index_write::{capture_index_generation, replace_index_generation, write_initial_index};
use semctx_sql_index::{
    DocumentProjectionError, capture, prepare_clean_markdown_relations, prepare_index,
};
use semctx_verification_state_native::capture_recordable_git_observation;
use serde_json::{Value, json};

#[allow(unused_imports)]
pub(crate) use graph_predicates::validate_markdown_record_baseline;
use graph_predicates::{
    first_annotation_graph, markdown_record_scope, markdown_repeat_scope, two_decision_record_scope,
};
#[cfg(all(unix, feature = "native-only"))]
use graph_predicates::{resolved_contradiction_graph, two_decisions_matches};
use types::{
    APP_SERVICES, DATABASE_PATH, ISO_MILLISECONDS, STATE_PATH, index_snapshot, recorded_outcome,
};
pub(crate) use types::{Baseline, Outcome, index_payload};
use verify::verify_rebuilt_index;
pub(crate) use verify::{
    block_provided_sql, check_rebuilt_index, default_branch_base, verify_provided_sql,
};
#[cfg(all(unix, feature = "native-only"))]
use verify::{
    check_complete_sql_generation, revalidate_excluded_python_edit,
    revalidate_recorded_contradiction,
};

#[allow(unused_imports)]
pub(crate) use crate::index_v2_shared::{
    missing, recording_input, require_sql_journals_absent, validate_change_scope,
    validate_sql_v2_generation, verify_worktree, worktree_co_changes,
};

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    #[cfg(all(unix, feature = "sql-python-first-record-preview"))]
    if let Some(result) = mixed::run(args) {
        return Some(result);
    }

    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-markdown-first-record-proof"
    ))]
    if let Some(result) = mixed::windows_first::run(args) {
        return Some(result);
    }

    let args: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&args);
    if parsed.positionals() != ["index"]
        || !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "record" | "root" | "json" | "workers" | "sql-v2-first-record-preview"
            )
        })
    {
        return None;
    }
    let mut sql_v2 = parsed.flag_bool("sql-v2-first-record-preview");
    if parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "sql-v2-first-record-preview")
        && (!sql_v2
            || !parsed.flag_bool("record")
            || !cfg!(any(
                all(unix, feature = "native-only"),
                all(windows, feature = "sql-v2-windows-first-record-proof")
            )))
    {
        return None;
    }
    let record = parsed.flag_bool("record");
    let json = parsed.flag_bool("json");
    let windows_plain_sql_v2 = cfg!(all(
        windows,
        target_arch = "x86_64",
        feature = "sql-v2-windows-ordinary-first-record-preview"
    )) && !record
        && json
        && parsed.flags().iter().all(|(name, value)| match *name {
            "json" => *value == semctx_cli_args::FlagValue::Present,
            "root" => matches!(value, semctx_cli_args::FlagValue::Text(_)),
            _ => false,
        });
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let candidate_anchor = if record || windows_plain_sql_v2 {
        let caller_root = parsed
            .flag_string("root")
            .map(Path::new)
            .unwrap_or(Path::new("."));
        semctx_index_write::FirstIndexWorkspace::from_root(caller_root).ok()
    } else {
        None
    };
    let root_path = match parsed.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    let root = root_path.as_path();
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if !sql_v2
        && !windows_plain_sql_v2
        && !cfg!(any(
            feature = "sql-v2-ordinary-record-preview",
            feature = "sql-v2-windows-ordinary-first-record-preview",
            feature = "sql-v2-windows-ordinary-repeat-record-preview"
        ))
        && crate::index_repository::is_v2_config(root)
    {
        return None;
    }
    let workers = match parsed.flag_string("workers") {
        Some("auto") => json!("auto"),
        Some(value) => json!(
            value
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=8).contains(n) && value.len() == 1)?
        ),
        None if parsed.flags().iter().any(|(name, _)| *name == "workers") => return None,
        None => json!(1),
    };
    if !record
        && !sql_v2
        && !windows_plain_sql_v2
        && semctx_sql_index::legacy_sql_excluded_by_typescript(root)
    {
        return None;
    }
    let destination = root.join(Path::new(STATE_PATH).components().collect::<PathBuf>());
    let baseline = Baseline::capture(root)?;
    let first_generation = matches!(baseline, Baseline::Absent)
        && missing(&root.join(DATABASE_PATH))
        && require_sql_journals_absent(root).is_ok();
    if sql_v2 && !first_generation {
        return None;
    }
    let default_base = if record || json {
        String::new()
    } else {
        default_branch_base(root)?
    };
    let app: Value = serde_json::from_str(APP_SERVICES).ok()?;
    let version = format!("{}@{}", app["name"].as_str()?, app["version"].as_str()?);
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let before = match capture_recordable_git_observation(root) {
        Ok(before) => before,
        #[cfg(all(any(unix, windows), feature = "native-only"))]
        Err(error) if record && json => {
            let caller_root = parsed
                .flag_string("root")
                .map(Path::new)
                .unwrap_or(Path::new("."));
            return semctx_verification_state_native::observe_untracked_record_refusal(
                caller_root,
                &error,
            )
            .ok()
            .flatten()
            .map(Outcome::UntrackedInput);
        }
        Err(_) => return None,
    };
    let mut capture: fn(&Path) -> Result<Value, Box<dyn Error>> = if sql_v2 {
        semctx_sql_index::capture_sql_v2_first
    } else {
        capture
    };
    let capture_before = match capture(root) {
        Ok(observed) => observed,
        Err(_)
            if !sql_v2
                && before.1.is_empty()
                && ((record
                    && cfg!(all(unix, feature = "sql-v2-ordinary-record-preview"))
                    && (first_generation || !matches!(baseline, Baseline::Absent)))
                    || (cfg!(all(
                        windows,
                        target_arch = "x86_64",
                        feature = "sql-v2-windows-ordinary-first-record-preview"
                    )) && first_generation
                        && (record || windows_plain_sql_v2))
                    || (record
                        && json
                        && cfg!(all(
                            windows,
                            target_arch = "x86_64",
                            feature = "sql-v2-windows-ordinary-repeat-record-preview"
                        ))
                        && matches!(baseline, Baseline::Existing(_))
                        && require_sql_journals_absent(root).is_ok())) =>
        {
            capture = semctx_sql_index::capture_sql_v2_first;
            let observed = capture(root).ok()?;
            sql_v2 = true;
            observed
        }
        #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
        Err(_)
            if !sql_v2
                && record
                && !before.1.is_empty()
                && matches!(baseline, Baseline::Existing(_)) =>
        {
            let Baseline::Existing(prior) = &baseline else {
                return None;
            };
            return sql_v2_repeat::record_dirty(
                candidate_anchor.as_ref()?,
                prior,
                &before,
                &recorded_at,
                &version,
                workers,
                json,
            )
            .ok();
        }
        Err(_)
            if !sql_v2
                && record
                && first_generation
                && cfg!(all(feature = "native-only", unix)) =>
        {
            capture = semctx_sql_index::capture_legacy_excluded_python_edit;
            capture(root).ok()?
        }
        Err(_) => return None,
    };
    let excluded_python_edit = capture_before["legacyExcludedPythonEdit"] == true;
    if sql_v2 && (capture_before["sqlV2Head"] != before.0["headCommit"] || !before.1.is_empty()) {
        return None;
    }
    validate_change_scope(&before.1, &capture_before).ok()?;
    let repeat_supported = record && cfg!(all(unix, feature = "native-only"));
    let (prepared, markdown_relations) =
        match prepare_index(root, &capture_before, &recorded_at, &version) {
            Ok(prepared) => (prepared, false),
            Err(_)
                if !sql_v2
                    && before.1.is_empty()
                    && (matches!(baseline, Baseline::Absent) || repeat_supported) =>
            {
                match prepare_clean_markdown_relations(
                    root,
                    &capture_before,
                    &recorded_at,
                    &version,
                ) {
                    Ok(prepared)
                        if matches!(baseline, Baseline::Absent)
                            && (!record
                                || markdown_record_scope(&capture_before, &prepared)
                                || two_decision_record_scope(&capture_before, &prepared))
                            || repeat_supported
                                && markdown_repeat_scope(&capture_before, &prepared) =>
                    {
                        (prepared, true)
                    }
                    Ok(_) => return None,
                    Err(error) => {
                        if !matches!(baseline, Baseline::Absent) {
                            return None;
                        }
                        let conflict = error.downcast::<DocumentProjectionError>().ok()?;
                        if !matches!(*conflict, DocumentProjectionError::FactIdConflict { .. }) {
                            return None;
                        }
                        return Some(Outcome::ConflictingFacts(*conflict));
                    }
                }
            }
            Err(_) => return None,
        };
    let payload = index_payload(&prepared, workers).ok()?;
    #[cfg(all(unix, feature = "native-only"))]
    if record
        && matches!(baseline, Baseline::Absent)
        && markdown_relations
        && two_decisions_matches(&capture_before, &prepared)
    {
        let publication = if first_generation {
            two_decisions::DatabaseTarget::Absent
        } else {
            two_decisions::DatabaseTarget::Incumbent
        };
        return two_decisions::record(
            candidate_anchor.as_ref()?,
            &before,
            &capture_before,
            &prepared,
            payload,
            json,
            publication,
        )
        .ok();
    }
    #[cfg(all(unix, feature = "native-only"))]
    if markdown_relations && let Baseline::Existing(prior) = &baseline {
        let anchor = candidate_anchor.as_ref()?;
        let repeat =
            deprecated_repeat::Repeat::capture(anchor, prior, &before, &capture_before, &prepared)
                .ok()?;
        repeat
            .replace_index(&index_snapshot(&prepared).ok()?)
            .ok()?;
        let result = verify_rebuilt_index(
            anchor.root_path(),
            capture,
            &prepared,
            &before,
            &capture_before,
            &baseline,
            |input| repeat.replace_baseline(input),
        );
        return Some(recorded_outcome(result, payload, destination, json));
    }
    #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
    if sql_v2 && let Baseline::Existing(prior) = &baseline {
        let anchor = candidate_anchor.as_ref()?;
        let repeat =
            sql_v2_repeat::Repeat::capture(anchor, prior, &before, &capture_before, &prepared)
                .ok()?;
        repeat
            .replace_index(&index_snapshot(&prepared).ok()?)
            .ok()?;
        let verification = verify_rebuilt_index(
            anchor.root_path(),
            capture,
            &prepared,
            &before,
            &capture_before,
            &baseline,
            |input| repeat.replace_baseline(input),
        );
        return Some(recorded_outcome(verification, payload, destination, json));
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "sql-v2-windows-ordinary-repeat-record-preview"
    ))]
    if sql_v2 && let Baseline::Existing(prior) = &baseline {
        let anchor = candidate_anchor.as_ref()?;
        let repeat =
            windows_sql_v2::Repeat::capture(anchor, prior, &before, &capture_before, &prepared)
                .ok()?;
        repeat
            .replace_index(&index_snapshot(&prepared).ok()?)
            .ok()?;
        let published = match repeat.hold_published() {
            Ok(published) => published,
            Err(error) => return Some(Outcome::Rebuilt(error.to_string())),
        };
        let verification = verify_rebuilt_index(
            anchor.root_path(),
            capture,
            &prepared,
            &before,
            &capture_before,
            &baseline,
            |input| published.replace_baseline(input),
        );
        return Some(recorded_outcome(verification, payload, destination, json));
    }
    let database = root.join(DATABASE_PATH);
    let anchored_sql = sql_v2 || excluded_python_edit;
    let anchored_first = anchored_sql || (record && first_annotation_graph(&prepared.rows));
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let first_anchor = if anchored_first {
        if !missing(&database) {
            return None;
        }
        Some(candidate_anchor?)
    } else {
        drop(candidate_anchor);
        None
    };
    #[cfg(not(all(feature = "native-only", any(unix, windows))))]
    if anchored_first {
        return None;
    }
    let prior = capture_index_generation(&database).ok();
    if prior.as_ref().is_some_and(|generation| {
        generation
            .metadata()
            .contains_key("control_attestation_index_v1")
    }) {
        return None;
    }
    let snapshot = index_snapshot(&prepared).ok()?;
    if capture_recordable_git_observation(root).ok()? != before
        || capture(root).ok()? != capture_before
        || !baseline.still_matches(root)
    {
        return None;
    }
    if markdown_relations {
        semctx_sql_index::revalidate_markdown_relation_inputs(root, &capture_before, &prepared)
            .ok()?;
        if !baseline.still_matches(root) {
            return None;
        }
    }
    if anchored_first {
        #[cfg(all(feature = "native-only", any(unix, windows)))]
        {
            let anchor = first_anchor.as_ref()?;
            anchor
                .publish_first_if(&snapshot, |_| {
                    let bound = anchor.root_path();
                    if capture_recordable_git_observation(bound)? != before
                        || capture(bound)? != capture_before
                        || !baseline.still_matches(bound)
                    {
                        return Err("decision index inputs changed before first publication".into());
                    }
                    if anchored_sql && windows_plain_sql_v2 {
                        semctx_sql_index::revalidate_sql_v2_local_inventory(
                            bound,
                            &capture_before,
                        )?;
                    }
                    if anchored_sql {
                        return require_sql_journals_absent(bound).map_err(Into::into);
                    }
                    semctx_sql_index::revalidate_markdown_relation_inputs(
                        bound,
                        &capture_before,
                        &prepared,
                    )
                })
                .ok()?;
        }
    } else if let Some(prior) = prior {
        replace_index_generation(&database, &prior, &snapshot).ok()?;
    } else {
        write_initial_index(&database, &snapshot).ok()?;
    }
    if !record {
        return Some(Outcome::Indexed {
            payload,
            json,
            stale_baseline: baseline.is_stale(&before.0),
            default_base,
        });
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let root = first_anchor
        .as_ref()
        .map_or(root, semctx_index_write::FirstIndexWorkspace::root_path);
    #[cfg(all(unix, feature = "native-only"))]
    let contradiction_database = if resolved_contradiction_graph(&prepared.rows) {
        let anchor = first_anchor.as_ref()?;
        match deprecated_repeat::open_database(anchor) {
            Ok(database) => Some(database),
            Err(error) => return Some(Outcome::Rebuilt(error.to_string())),
        }
    } else {
        None
    };
    #[cfg(all(windows, feature = "sql-v2-windows-first-record-proof"))]
    let windows_sql = if sql_v2 {
        match windows_sql_v2::PublishedFirst::hold(root, &capture_before) {
            Ok(held) => Some(held),
            Err(error) => return Some(Outcome::Rebuilt(error.to_string())),
        }
    } else {
        None
    };
    let result = verify_rebuilt_index(
        root,
        capture,
        &prepared,
        &before,
        &capture_before,
        &baseline,
        |input| {
            #[cfg(all(feature = "native-only", unix))]
            if let Some(anchor) = &first_anchor {
                let workspace = anchor.current_workspace()?;
                if let Some(database) = &contradiction_database {
                    return semctx_verification_state_native::publish_first_in_workspace_if(
                        workspace,
                        input,
                        || {
                            revalidate_recorded_contradiction(
                                anchor,
                                database,
                                &before,
                                &capture_before,
                                &prepared,
                            )
                        },
                    );
                }
                if anchored_sql {
                    return semctx_verification_state_native::publish_first_in_workspace_if(
                        workspace,
                        input,
                        || {
                            revalidate_excluded_python_edit(
                                root,
                                capture,
                                &before,
                                &capture_before,
                            )?;
                            anchor.current_workspace()?;
                            check_complete_sql_generation(root, &prepared)
                                .map_err(|error| std::io::Error::other(error.to_string()))?;
                            Ok(())
                        },
                    );
                }
                return semctx_verification_state_native::publish_first_in_workspace(
                    workspace, input,
                );
            }
            #[cfg(all(windows, feature = "sql-v2-windows-first-record-proof"))]
            if let Some(held) = &windows_sql {
                return semctx_verification_state_native::publish_first_if(root, input, |_| {
                    let validate = || -> Result<(), Box<dyn Error>> {
                        if capture_recordable_git_observation(root)? != before
                            || capture(root)? != capture_before
                        {
                            return Err("SQL v2 sources changed before first Windows verification state publication".into());
                        }
                        held.generation(root, &prepared)?;
                        held.revalidate_local(root, &capture_before, &prepared)?;
                        if !baseline.still_matches(root) {
                            return Err("SQL v2 verification state is no longer absent".into());
                        }
                        Ok(())
                    };
                    validate().map_err(|error| std::io::Error::other(error.to_string()))
                });
            }
            baseline.write(root, input)
        },
    );
    Some(recorded_outcome(result, payload, destination, json))
}
