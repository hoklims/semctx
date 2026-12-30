use super::{discover, entry_path, gitignore, plan_fresh, read_regular, selection, templates};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(PartialEq)]
struct FreshSetup {
    root: PathBuf,
    report: Value,
    policy: String,
    templates: Vec<(String, String)>,
    gitignore: String,
}

impl FreshSetup {
    fn prepare(root: PathBuf) -> Option<Self> {
        let (report, 0) = plan_fresh(&root, false)? else {
            return None;
        };
        let gitignore = read_regular(&root.join(".gitignore"), 1024 * 1024).ok()?;
        if gitignore != ".semctx/\n"
            || report["selection"]["selectedByLanguage"]["sql"].as_u64()? == 0
            || report["selection"]["sourceFiles"] != 0
            || !fs::symlink_metadata(root.join("packages"))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return None;
        }
        let policy = crate::init::setup_policy()?;
        Some(Self {
            root,
            report,
            policy,
            templates: templates()?,
            gitignore,
        })
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn policy(&self) -> &str {
        &self.policy
    }

    fn publish_scaffold(
        &self,
        validate_publication: impl FnOnce() -> io::Result<()>,
        progress: Option<&SetupText>,
    ) -> io::Result<()> {
        let (next, changed) = gitignore::compute_gitignore(&self.gitignore);
        let scaffold = crate::init::SetupScaffold {
            policy: &self.policy,
            templates: &self.templates,
            gitignore_before: Some(&self.gitignore),
            gitignore_after: changed.then_some(&next),
        };
        if let Some(progress) = progress {
            return crate::init::publish_setup_scaffold_with_progress(
                &self.root,
                scaffold,
                validate_publication,
                |phase| {
                    use crate::init::SetupScaffoldPhase;
                    match phase {
                        SetupScaffoldPhase::Started => progress.heading(),
                        SetupScaffoldPhase::Configured => {
                            progress.success("config    ", "written", true)
                        }
                    }
                    let _ = std::io::Write::flush(&mut io::stdout());
                },
            );
        }
        crate::init::publish_setup_scaffold(&self.root, scaffold, validate_publication)
    }

    fn complete(&self, index: Value, health: Value) -> Option<(Value, i32)> {
        if !fs::symlink_metadata(self.root.join(".semctx/verification-state.json"))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return None;
        }
        let selected = &self.report["selection"];
        let current = selection(&discover(&self.root).ok()?);
        if current["scope"] != self.report["scope"]
            || [
                "selectedFiles",
                "selectedByLanguage",
                "excluded",
                "disabled",
                "unsupported",
                "failed",
            ]
            .iter()
            .any(|field| current[field] != selected[field])
        {
            return None;
        }
        let workspace = SetupWorkspace::Created {
            semantic_files: self.templates.len(),
            gitignore: self.report["semantic"]["gitignore"].as_str()?,
        };
        complete(&self.root, current, workspace, index, health)
    }
}

enum SetupWorkspace<'a> {
    Created {
        semantic_files: usize,
        gitignore: &'a str,
    },
    Kept,
}

fn complete(
    root: &Path,
    selected: Value,
    workspace: SetupWorkspace<'_>,
    index: Value,
    health: Value,
) -> Option<(Value, i32)> {
    let semantic_hash = semctx_index_publication::observe_empty_model(root).ok()?;
    let freshness = index["freshnessSeal"].as_object()?;
    if freshness.get("indexedSemanticModelHash")?.as_str()? != semantic_hash
        || freshness.get("semanticModelHash")?.as_str()? != semantic_hash
        || freshness.get("indexedAt")? != health.get("capturedAt")?
    {
        return None;
    }
    let (created, semantic_files, gitignore) = match workspace {
        SetupWorkspace::Created {
            semantic_files,
            gitignore,
        } => (true, semantic_files, gitignore),
        SetupWorkspace::Kept => (false, 0, "present"),
    };
    let binding = health["binding"]["status"].as_str()?;
    let coverage = health["coverage"]["status"].as_str()?;
    let analysis_ready = binding == "valid"
        && health["freshness"]["canRunHighRiskControl"].as_bool()?
        && matches!(coverage, "partial" | "complete");
    let mut report = json!({
        "schemaVersion":1, "kind":"setup", "scope":selected["scope"],
        "repositoryRoot":root, "configWritten":created,
        "semctxDir":entry_path(root, ".semctx"),
        "alreadyInitialized":!created, "polyglot":false,
        "sourceFiles":selected["selectedByLanguage"]["typescript"], "selectedFiles":selected["selectedFiles"],
        "selection":{
            "configVersion":1, "mode":"legacy-v1", "selectedByLanguage":selected["selectedByLanguage"],
            "excluded":selected["excluded"], "disabled":selected["disabled"],
            "unsupported":selected["unsupported"], "failed":selected["failed"]
        },
        "nodes": index["nodes"].as_u64()?, "edges":index["edges"].as_u64()?,
        "claims":index["claims"].as_u64()?, "freshnessSeal":freshness
    });
    if let Some(parallelism) = index.get("parallelism") {
        report["parallelism"] = parallelism.clone();
    }
    report.as_object_mut()?.extend(
        json!({
            "indexHealth":{
                "binding":health["binding"], "freshness":health["freshness"],
                "coverage":health["coverage"],
                "workspaceDiagnostics":health["workspace"]["diagnostics"].as_array()?,
                "reasonSummary":health["reasonSummary"].as_array()?
            },
            "semanticFilesCreated": semantic_files, "gitignore":gitignore,
            "check":{"ok":true,"nodes":0,"changes":0,"errors":0},
            "setupReady": analysis_ready, "analysisReady":analysis_ready,
            "verdict":if analysis_ready { "SETUP_READY" } else { "SETUP_NOT_READY" },
            "preset":null
        })
        .as_object()?
        .clone(),
    );
    Some((report, i32::from(!analysis_ready)))
}

#[derive(PartialEq, Eq)]
struct InitializedWorkspace {
    config: String,
    gitignore: String,
    scaffold: Vec<(String, String)>,
}

impl InitializedWorkspace {
    fn capture(root: &Path) -> Option<Self> {
        semctx_index_publication::observe_empty_model(root).ok()?;
        let config = read_regular(&root.join(".semctx/config.json"), 1024 * 1024).ok()?;
        if serde_json::from_str::<Value>(&config).ok()?
            != serde_json::from_str::<Value>(&crate::init::setup_policy()?).ok()?
        {
            return None;
        }
        let gitignore = read_regular(&root.join(".gitignore"), 1024 * 1024).ok()?;
        if gitignore::compute_gitignore(&gitignore).1 {
            return None;
        }
        let scaffold = templates()?
            .into_iter()
            .map(|(name, _)| {
                let body =
                    read_regular(&root.join(".semctx/semantic").join(&name), 64 * 1024).ok()?;
                Some((name, body))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            config,
            gitignore,
            scaffold,
        })
    }
}

pub(super) fn reindex_initialized(
    root: &Path,
    workers: Value,
    allow_publication: impl Fn() -> bool,
) -> Option<(Value, i32)> {
    reindex_initialized_with_progress(root, workers, allow_publication, None)
}

fn reindex_initialized_with_progress(
    root: &Path,
    workers: Value,
    allow_publication: impl Fn() -> bool,
    progress: Option<SetupText>,
) -> Option<(Value, i32)> {
    use crate::index_record::Baseline;
    use semctx_index_write::{capture_index_generation, replace_index_generation};

    if !allow_publication()
        || semctx_index_publication::canonical_repository_path(root)
            .ok()?
            .as_path()
            != root
    {
        return None;
    }
    let before = semctx_verification_state_native::capture_clean_git_state(root).ok()?;
    let workspace = InitializedWorkspace::capture(root)?;
    let baseline = Baseline::capture(root)?;
    let selected = selection(&discover(root).ok()?);
    let sql = selected["selectedByLanguage"]["sql"].as_u64()?;
    if sql == 0
        || selected["selectedByLanguage"]["typescript"] != 0
        || progress.is_some()
            && (selected["selectedFiles"].as_u64()? != sql
                || selected["scope"]["counts"]["observed"] != 0)
    {
        return None;
    }
    let inputs = semctx_sql_index::capture(root).ok()?;
    let configured = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .ok()?;
    let version = crate::index_read::tool_version()?;
    let prepared = semctx_sql_index::prepare_index(root, &inputs, &configured, &version).ok()?;
    if prepared.seal["indexedHeadCommit"] != before["headCommit"] {
        return None;
    }
    let database = root.join(".semctx/semctx.db");
    let prior = match fs::symlink_metadata(&database) {
        Ok(_) => Some(capture_index_generation(&database).ok()?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    if prior.as_ref().is_some_and(|generation| {
        generation
            .metadata()
            .contains_key("control_attestation_index_v1")
    }) {
        return None;
    }
    let payload = crate::index_record::index_payload(&prepared, workers).ok()?;
    let mut snapshot = prepared.rows.clone();
    snapshot["metadata"] = serde_json::to_value(&prepared.metadata).ok()?;
    let snapshot = serde_json::from_value(snapshot).ok()?;
    let inputs_still_match = || {
        semctx_verification_state_native::capture_clean_git_state(root)
            .ok()
            .as_ref()
            == Some(&before)
            && semctx_sql_index::capture(root).ok().as_ref() == Some(&inputs)
            && discover(root)
                .ok()
                .is_some_and(|discovery| selection(&discovery) == selected)
            && InitializedWorkspace::capture(root).as_ref() == Some(&workspace)
            && baseline.still_matches(root)
    };
    if !inputs_still_match() || !allow_publication() {
        return None;
    }
    if let Some(text) = &progress {
        text.heading();
        text.success("config    ", "existing, kept", true);
        text.success("semantic  ", "already present", true);
        text.index_start(sql);
        let _ = std::io::Write::flush(&mut io::stdout());
    }
    let publication = match prior {
        Some(prior) => replace_index_generation(&database, &prior, &snapshot),
        None => semctx_index_write::write_initial_index(&database, &snapshot),
    };
    if let Err(error) = publication {
        progress.as_ref()?;
        eprintln!("ERROR [STORE_ERROR] native setup stopped during index: {error}");
        return Some((Value::Null, 1));
    }
    if let Some(text) = &progress {
        text.index_end(&payload);
    }

    let completed = (|| {
        if !inputs_still_match() {
            return None;
        }
        let health =
            crate::index_read::setup_sql_health(root, &prepared, &before, &baseline).ok()?;
        complete(
            root,
            selected.clone(),
            SetupWorkspace::Kept,
            payload,
            health,
        )
    })();
    if let (Some(text), Some((report, _))) = (&progress, &completed) {
        text.complete(root, report);
    }
    Some(completed.unwrap_or_else(|| {
        eprintln!("ERROR [STORE_ERROR] native setup stopped during check: setup could not validate the published index or preserved workspace inputs");
        (json!({"configPresent":true,"indexPresent":true,"phase":"check"}), 1)
    }))
}

#[cfg(test)]
pub(super) fn run_setup(root: PathBuf, workers: Value) -> Option<(Value, i32)> {
    match fs::symlink_metadata(root.join(".semctx/config.json")) {
        Ok(_) => return reindex_initialized(&root, workers, || true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return None,
    }
    run_setup_after_confirmation(root, workers, || true)
}

pub(super) fn run_setup_with_polyglot(
    root: PathBuf,
    workers: Value,
    polyglot: bool,
) -> Option<(Value, i32)> {
    run_setup_after_confirmation_with_polyglot(root, workers, polyglot, || true)
}

#[cfg(test)]
pub(super) fn run_setup_after_confirmation(
    root: PathBuf,
    workers: Value,
    allow_publication: impl FnOnce() -> bool,
) -> Option<(Value, i32)> {
    run_fresh_setup(root, workers, allow_publication, None)
}

pub(super) fn run_setup_after_confirmation_with_polyglot(
    root: PathBuf,
    workers: Value,
    polyglot: bool,
    allow_publication: impl FnOnce() -> bool,
) -> Option<(Value, i32)> {
    if !polyglot {
        match fs::symlink_metadata(root.join(".semctx/config.json")) {
            Ok(_) => {
                if let Some(result) = reindex_initialized(&root, workers.clone(), || true) {
                    return Some(result);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(result) = run_fresh_setup(root.clone(), workers.clone(), || true, None)
                {
                    return Some(result);
                }
            }
            Err(_) => (),
        }
    }
    run_general_setup(root, workers, polyglot, allow_publication, None)
}

pub(super) fn run_text_with_polyglot(root: PathBuf, workers: Value, polyglot: bool) -> Option<i32> {
    if !polyglot {
        if let Some((report, 1)) = plan_fresh(&root, false) {
            let message = report["conflict"]["message"].as_str()?;
            if matches!(
                message,
                "workspace entry must be a directory" | "linked .semctx entries are unsupported"
            ) {
                return Some(crate::control_explain_cli::control_error(
                    "CONFIG_INVALID",
                    message,
                    report["conflict"].get("details"),
                    1,
                ));
            }
            return None;
        }
        let absolute = std::path::absolute(&root).ok()?;
        let progress = Some(SetupText::new(root.clone()));
        let report = match fs::symlink_metadata(absolute.join(".semctx/config.json")) {
            Ok(_) => {
                reindex_initialized_with_progress(&absolute, workers.clone(), || true, progress)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                run_fresh_setup(absolute, workers.clone(), || true, progress)
            }
            Err(_) => None,
        };
        if let Some((_, code)) = report {
            return Some(code);
        }
    }
    let progress = SetupText::new(root.clone());
    let (report, code) = run_general_setup(root, workers, polyglot, || true, Some(&progress))?;
    if report["kind"] == "setup_refused" {
        eprintln!(
            "ERROR [{}] {}",
            report["reasonCode"].as_str().unwrap_or("SETUP_REFUSED"),
            report["reason"].as_str().unwrap_or("setup refused")
        );
    } else if report["kind"] == "setup_conflict" {
        eprintln!(
            "ERROR [CONFIG_INVALID] {}",
            report["conflict"]["message"]
                .as_str()
                .unwrap_or("setup conflict")
        );
    }
    Some(code)
}

fn run_fresh_setup(
    root: PathBuf,
    workers: Value,
    allow_publication: impl FnOnce() -> bool,
    progress: Option<SetupText>,
) -> Option<(Value, i32)> {
    let plan = FreshSetup::prepare(root)?;
    let root = plan.root();
    let text_selection = if progress.is_some() {
        let count = plan.report["selection"]["selectedByLanguage"]["sql"].as_u64()?;
        if plan.report["selection"]["selectedFiles"].as_u64()? != count
            || plan.report["scope"]["counts"]["observed"] != 0
        {
            return None;
        }
        Some(count)
    } else {
        None
    };
    let before = semctx_verification_state_native::capture_clean_git_state(root).ok()?;
    let ignore = semctx_git_observation::git_output(
        root,
        &[
            "--no-optional-locks",
            "ls-files",
            "--stage",
            "-z",
            "--",
            ".gitignore",
        ],
        1024,
    )
    .ok()?;
    let Some((header, ".gitignore\0")) = std::str::from_utf8(&ignore.stdout).ok()?.split_once('\t')
    else {
        return None;
    };
    if !ignore.status.success()
        || !ignore.stderr.is_empty()
        || !header.starts_with("100644 ")
        || !header.ends_with(" 0")
    {
        return None;
    }
    let inputs = semctx_sql_index::capture_for_setup(root, Some(plan.policy())).ok()?;
    let configured = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .ok()?;
    let version = format!(
        "{}@{}",
        env!("SEMCTX_APP_SERVICES_NAME"),
        env!("SEMCTX_APP_SERVICES_VERSION")
    );
    if semctx_verification_state_native::capture_clean_git_state(root).ok()? != before {
        return None;
    }
    let mut publication_allowed = true;
    let mut phase = "scaffold";
    let completed = (|| -> Result<(Value, i32), Box<dyn std::error::Error>> {
        plan.publish_scaffold(
            || {
                if FreshSetup::prepare(root.to_path_buf()).as_ref() != Some(&plan) {
                    return Err(io::Error::other(
                        "setup scaffold inputs changed before publication",
                    ));
                }
                semctx_sql_index::revalidate_setup_inputs(root, &inputs)?;
                publication_allowed = allow_publication();
                if !publication_allowed {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            },
            progress.as_ref(),
        )?;
        if let (Some(text), Some(count)) = (&progress, text_selection) {
            text.after_scaffold(plan.templates.len(), count);
        }
        phase = "index";
        let current = semctx_sql_index::capture_for_setup(root, None)?;
        for field in [
            "config",
            "files",
            "candidates",
            "producer",
            "dialectVersion",
            "repositoryIdentity",
        ] {
            if inputs[field] != current[field] {
                return Err("repository sources changed after setup scaffold publication".into());
            }
        }
        let prepared =
            semctx_sql_index::prepare_setup_index(root, &current, &configured, &version)?;
        if prepared.seal["indexedHeadCommit"] != before["headCommit"]
            || semctx_sql_index::capture_for_setup(root, None)? != current
        {
            return Err("Git or source inputs changed before setup index publication".into());
        }
        let payload = crate::index_record::index_payload(&prepared, workers)?;
        let mut snapshot = prepared.rows.clone();
        snapshot["metadata"] = serde_json::to_value(&prepared.metadata)?;
        let database = root.join(".semctx/semctx.db");
        semctx_index_write::write_initial_index(&database, &serde_json::from_value(snapshot)?)?;
        phase = "check";
        if semctx_sql_index::capture_for_setup(root, None)? != current {
            return Err("repository sources changed after setup index publication".into());
        }
        let health = crate::index_read::setup_sql_health(
            root,
            &prepared,
            &before,
            &crate::index_record::Baseline::Absent,
        )?;
        let report = plan
            .complete(payload, health)
            .ok_or("setup could not validate the published index or semantic inputs")?;
        if let Some(text) = &progress {
            text.index_end(&report.0);
            text.complete(root, &report.0);
        }
        Ok(report)
    })();
    if !publication_allowed {
        return None;
    }
    Some(match completed {
        Ok(report) => report,
        Err(error) => {
            let present = |name| {
                fs::symlink_metadata(root.join(name)).is_ok_and(|metadata| metadata.is_file())
            };
            let config_present = present(".semctx/config.json");
            let index_present = present(".semctx/semctx.db");
            if let Some(progress) = &progress
                && let Some(conflict) = error
                    .downcast_ref::<io::Error>()
                    .and_then(io::Error::get_ref)
                    .and_then(|cause| cause.downcast_ref::<crate::init::SetupSemanticConflict>())
            {
                use crate::init::SetupSemanticConflict;
                let path = entry_path(&progress.root, ".semctx/semantic");
                let details = match conflict {
                    SetupSemanticConflict::Linked => json!({"path":path}),
                    SetupSemanticConflict::NotDirectory => {
                        json!({"path":path,"expected":"directory"})
                    }
                };
                let code = crate::control_explain_cli::control_error(
                    "CONFIG_INVALID",
                    &conflict.to_string(),
                    Some(&details),
                    1,
                );
                return Some((Value::Null, code));
            }
            eprintln!("ERROR [STORE_ERROR] native setup stopped during {phase}: {error}");
            (
                json!({"configPresent":config_present, "indexPresent":index_present, "phase":phase}),
                1,
            )
        }
    })
}

fn smart_config_policy(canonical_root: &Path, polyglot: bool) -> Result<String, String> {
    let mut policy: Value = crate::init::setup_policy()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .ok_or_else(|| "unable to load setup config policy".to_owned())?;
    let root_text = canonical_root
        .to_str()
        .ok_or_else(|| "repository root is not valid UTF-8".to_owned())?;
    policy["repositoryRoot"] = json!(root_text);
    let selection = crate::init::workspaces::setup_workspace_selection(canonical_root, polyglot);
    if !selection.cargo_diagnostics.is_empty() {
        return Err(selection.cargo_diagnostics.join("; "));
    }
    if let Some(excludes) = policy["exclude"].as_array_mut() {
        for pattern in &selection.exclude {
            let value = json!(pattern);
            if !excludes.contains(&value) {
                excludes.push(value);
            }
        }
        if polyglot && selection.has_cargo {
            let target = json!("**/target/**");
            if !excludes.contains(&target) {
                excludes.push(target);
            }
        }
    }
    if !polyglot {
        policy["include"] = json!(selection.include);
    } else {
        policy["version"] = json!(2);
        policy["selectionMode"] = json!("globs-v1");
        policy["include"] = json!(selection.include);
        policy["testGlobs"] = json!([
            "**/*.{test,spec}.{ts,tsx,mts,cts}",
            "test/**/*.{ts,tsx,mts,cts,py}",
            "tests/**/*.{ts,tsx,mts,cts,py}",
            "**/test_*.py",
            "**/*_test.py"
        ]);
        let mut languages = json!({
            "typescript": "on",
            "python": "on",
            "markdown": "on",
            "sql": "on"
        });
        if selection.has_cargo {
            languages["rust"] = json!("on");
        }
        policy["languages"] = languages;
    }
    Ok(format!("{policy:#}\n"))
}

fn open_create_new_nofollow(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

fn write_atomic_regular(parent: &Path, target: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut temp = tempfile::Builder::new()
        .prefix(".semctx-setup-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    let meta = fs::symlink_metadata(target)?;
    if meta.is_symlink() || !meta.is_file() {
        return Err(io::Error::other("target must be a regular file"));
    }
    temp.persist(target).map_err(|error| error.error)?;
    Ok(())
}

fn ensure_initialized_scaffold(
    root: &Path,
    templates: &[(String, String)],
    preserve_ignore_all: bool,
) -> io::Result<(usize, &'static str)> {
    let workspace = root.join(".semctx");
    match fs::symlink_metadata(&workspace) {
        Ok(meta) if meta.is_symlink() || !meta.is_dir() => {
            return Err(io::Error::other(".semctx must be a regular directory"));
        }
        Ok(_) => (),
        Err(error) => return Err(error),
    }
    for dir in ["context-packs", "working", "semantic"] {
        let target = workspace.join(dir);
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_symlink() || !meta.is_dir() => {
                return Err(io::Error::other(format!("invalid {dir} directory")));
            }
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&target)?,
            Err(error) => return Err(error),
        }
    }
    let changes = workspace.join("semantic/changes");
    match fs::symlink_metadata(&changes) {
        Ok(meta) if meta.is_symlink() || !meta.is_dir() => {
            return Err(io::Error::other("invalid semantic changes directory"));
        }
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&changes)?,
        Err(error) => return Err(error),
    }
    let mut created = 0usize;
    for (name, contents) in templates {
        let target = workspace.join("semantic").join(name);
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_symlink() || !meta.is_file() => {
                return Err(io::Error::other(format!(
                    "invalid semantic template {name}"
                )));
            }
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                use std::io::Write;
                let mut file = open_create_new_nofollow(&target)?;
                file.write_all(contents.as_bytes())?;
                created += 1;
            }
            Err(error) => return Err(error),
        }
    }
    let gitignore_path = root.join(".gitignore");
    let action = match fs::symlink_metadata(&gitignore_path) {
        Ok(meta) if meta.is_symlink() || !meta.is_file() => {
            return Err(io::Error::other(".gitignore must be a regular file"));
        }
        Ok(_) => {
            let existing = read_regular(&gitignore_path, 1024 * 1024)?;
            let (next, changed) = if preserve_ignore_all {
                gitignore::compute_gitignore_preserving_ignore_all(&existing)
            } else {
                gitignore::compute_gitignore(&existing)
            };
            if changed {
                write_atomic_regular(root, &gitignore_path, next.as_bytes())?;
                "update"
            } else {
                "present"
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (next, _) = gitignore::compute_gitignore("");
            use std::io::Write;
            let mut file = open_create_new_nofollow(&gitignore_path)?;
            file.write_all(next.as_bytes())?;
            "create"
        }
        Err(error) => return Err(error),
    };
    Ok((created, action))
}

fn setup_error(code: &str, message: &str) -> (Value, i32) {
    eprintln!("ERROR [{code}] {message}");
    (Value::Null, 1)
}

fn run_general_setup(
    root: PathBuf,
    workers: Value,
    polyglot: bool,
    allow_publication: impl FnOnce() -> bool,
    progress: Option<&SetupText>,
) -> Option<(Value, i32)> {
    let canon = match semctx_index_publication::canonical_repository_path(&root) {
        Ok(canon) => canon,
        Err(error) => return Some(setup_error("CONFIG_INVALID", &error.to_string())),
    };
    if let Some((conflict, 1)) = super::plan_fresh_structural_conflict(&canon, polyglot)
        && conflict["kind"] == "setup_conflict"
    {
        return Some((conflict, 1));
    }
    let templates = super::templates()?;
    let workspace = canon.join(".semctx");
    let config_path = workspace.join("config.json");
    let (already, semantic_files_created, gitignore_action) =
        match fs::symlink_metadata(&config_path) {
            Ok(meta) if meta.is_file() => {
                let source = match read_regular(&config_path, 1024 * 1024) {
                    Ok(source) => source,
                    Err(error) => return Some(setup_error("CONFIG_INVALID", &error.to_string())),
                };
                let semctx_config_projection::ConfigProjection::Parsed(parsed) =
                    semctx_config_projection::project_config(&source)
                else {
                    return Some(setup_error("CONFIG_INVALID", "invalid .semctx/config.json"));
                };
                if polyglot && parsed.version() == semctx_config_projection::ConfigVersion::V1 {
                    return Some((super::mcp::polyglot_v1_refusal(&canon), 1));
                }
                if let Ok(check) = crate::semantic_check::general::check(&canon)
                    && check["diagnostics"]
                        .as_array()
                        .is_some_and(|diags| diags.iter().any(|diag| diag["severity"] == "error"))
                {
                    return Some(setup_error(
                        "CONFIG_INVALID",
                        "semantic model contains syntax errors",
                    ));
                }
                if !crate::index_repository::has_extractor() {
                    return Some(setup_error(
                        "INVALID_TASK_INPUT",
                        "unable to start TypeScript extractor: semctx-typescript-indexer not found",
                    ));
                }
                if !allow_publication() {
                    return None;
                }
                let (created, ignore) =
                    match ensure_initialized_scaffold(&canon, &templates, polyglot) {
                        Ok(done) => done,
                        Err(error) => {
                            return Some(setup_error("CONFIG_INVALID", &error.to_string()));
                        }
                    };
                if let Some(text) = progress {
                    text.heading();
                    text.success("config    ", "existing, kept", true);
                    text.success(
                        "semantic  ",
                        if created > 0 {
                            "templates updated"
                        } else {
                            "already present"
                        },
                        created == 0,
                    );
                }
                (true, created, ignore)
            }
            Ok(_) => return Some(setup_error("CONFIG_INVALID", "invalid .semctx/config.json")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if fs::symlink_metadata(&workspace).is_ok() {
                    return Some(setup_error(
                        "CONFIG_INVALID",
                        "workspace exists without config.json",
                    ));
                }
                let gitignore_path = canon.join(".gitignore");
                let gitignore_before = match fs::symlink_metadata(&gitignore_path) {
                    Ok(meta) if meta.is_symlink() || !meta.is_file() => {
                        return Some(setup_error(
                            "CONFIG_INVALID",
                            ".gitignore must be a regular file",
                        ));
                    }
                    Ok(_) => match read_regular(&gitignore_path, 1024 * 1024) {
                        Ok(contents) => Some(contents),
                        Err(error) => {
                            return Some(setup_error("CONFIG_INVALID", &error.to_string()));
                        }
                    },
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Some(setup_error("CONFIG_INVALID", &error.to_string())),
                };
                if !crate::index_repository::has_extractor() {
                    return Some(setup_error(
                        "INVALID_TASK_INPUT",
                        "unable to start TypeScript extractor: semctx-typescript-indexer not found",
                    ));
                }
                let policy = match smart_config_policy(&canon, polyglot) {
                    Ok(policy) => policy,
                    Err(message) => return Some(setup_error("CONFIG_INVALID", &message)),
                };
                let (next_ignore, changed) = if polyglot {
                    gitignore::compute_gitignore_preserving_ignore_all(
                        gitignore_before.as_deref().unwrap_or_default(),
                    )
                } else {
                    gitignore::compute_gitignore(gitignore_before.as_deref().unwrap_or_default())
                };
                let action = match (gitignore_before.is_some(), changed) {
                    (false, _) => "create",
                    (true, true) => "update",
                    (true, false) => "present",
                };
                let gitignore_after =
                    (gitignore_before.is_none() || changed).then_some(next_ignore);
                let mut publication_allowed = true;
                let scaffold = crate::init::SetupScaffold {
                    policy: &policy,
                    templates: &templates,
                    gitignore_before: gitignore_before.as_deref(),
                    gitignore_after: gitignore_after.as_deref(),
                };
                let published = if let Some(text) = progress {
                    crate::init::publish_setup_scaffold_with_progress(
                        &canon,
                        scaffold,
                        || {
                            publication_allowed = allow_publication();
                            if !publication_allowed {
                                return Err(io::ErrorKind::Interrupted.into());
                            }
                            Ok(())
                        },
                        |phase| {
                            use crate::init::SetupScaffoldPhase;
                            match phase {
                                SetupScaffoldPhase::Started => text.heading(),
                                SetupScaffoldPhase::Configured => {
                                    text.success("config    ", "written", true)
                                }
                            }
                            let _ = std::io::Write::flush(&mut io::stdout());
                        },
                    )
                } else {
                    crate::init::publish_setup_scaffold(&canon, scaffold, || {
                        publication_allowed = allow_publication();
                        if !publication_allowed {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        Ok(())
                    })
                };
                if !publication_allowed {
                    return None;
                }
                if let Err(error) = published {
                    return Some(setup_error("CONFIG_INVALID", &error.to_string()));
                }
                (false, templates.len(), action)
            }
            Err(error) => return Some(setup_error("CONFIG_INVALID", &error.to_string())),
        };

    let outcome = match crate::index_repository::index_for_setup(&canon, workers) {
        Ok(outcome) => outcome,
        Err(error) => {
            return Some(setup_error(
                crate::index_repository::error_code(&error),
                &error.to_string(),
            ));
        }
    };
    let health = match crate::index_repository::health::observe(&canon) {
        Ok(health) => health,
        Err(error) => {
            return Some(setup_error(
                crate::index_repository::error_code(&error),
                &error.to_string(),
            ));
        }
    };
    let check = match crate::semantic_check::general::check(&canon) {
        Ok(check) => check,
        Err((code, message)) => return Some(setup_error(code, &message)),
    };
    let binding = health["binding"]["status"].as_str().unwrap_or_default();
    let coverage = health["coverage"]["status"].as_str().unwrap_or_default();
    let analysis_ready = binding == "valid"
        && health["freshness"]["canRunHighRiskControl"] == true
        && matches!(coverage, "partial" | "complete")
        && check["ok"] == true;
    let mut report = json!({
        "schemaVersion": 1,
        "kind": "setup",
        "scope": outcome.scope,
        "repositoryRoot": canon,
        "configWritten": !already,
        "semctxDir": entry_path(&canon, ".semctx"),
        "alreadyInitialized": already,
        "polyglot": polyglot,
        "sourceFiles": outcome.selection["selectedByLanguage"]["typescript"],
        "selectedFiles": outcome.selected_files,
        "selection": outcome.selection,
        "nodes": outcome.payload["nodes"],
        "edges": outcome.payload["edges"],
        "claims": outcome.payload["claims"],
        "freshnessSeal": outcome.payload["freshnessSeal"],
        "indexHealth": {
            "binding": health["binding"],
            "freshness": health["freshness"],
            "coverage": health["coverage"],
            "workspaceDiagnostics": health["workspace"]["diagnostics"],
            "reasonSummary": health["reasonSummary"],
        },
        "semanticFilesCreated": semantic_files_created,
        "gitignore": gitignore_action,
        "check": {
            "ok": check["ok"],
            "nodes": check["counts"]["nodes"],
            "changes": check["counts"]["changes"],
            "errors": check["counts"]["errors"],
        },
        "setupReady": analysis_ready,
        "analysisReady": analysis_ready,
        "verdict": if analysis_ready { "SETUP_READY" } else { "SETUP_NOT_READY" },
        "preset": null,
    });
    if let Some(parallelism) = outcome.payload.get("parallelism") {
        report["parallelism"] = parallelism.clone();
    }
    if let Some(text) = progress {
        text.index_end(&report);
        text.complete(&canon, &report);
    }
    Some((report, i32::from(!analysis_ready)))
}

struct SetupText {
    color: bool,
    root: PathBuf,
}

impl SetupText {
    fn new(root: PathBuf) -> Self {
        Self {
            color: crate::index_read::color_enabled(),
            root,
        }
    }

    fn paint(&self, text: &str, code: u8) -> String {
        crate::index_read::paint(text, code, self.color)
    }

    fn heading(&self) {
        let heading = format!(
            "semctx setup  {}  {}",
            self.paint("·", 2),
            self.root.display()
        );
        println!("\n{}", self.paint(&heading, 1));
    }

    fn success(&self, area: &str, message: &str, dim: bool) {
        let message = if dim {
            self.paint(message, 2)
        } else {
            message.to_owned()
        };
        println!("  {} {area}{message}", self.paint("ok", 32));
    }

    fn after_scaffold(&self, created: usize, selected: u64) {
        self.success(
            "semantic  ",
            &format!(
                "{created} file(s) scaffolded {}",
                self.paint("(.semctx/semantic/, versioned)", 2)
            ),
            false,
        );
        self.index_start(selected);
    }

    fn index_start(&self, selected: u64) {
        println!(
            "  {} index     analyzing {} selected file(s){}…",
            self.paint("··", 2),
            self.paint(&selected.to_string(), 1),
            self.paint(&format!(" (sql:{selected})"), 2)
        );
    }

    fn index_end(&self, report: &Value) {
        let count = |field: &str| self.paint(&report[field].to_string(), 1);
        self.success(
            "index     ",
            &format!(
                "{} nodes, {} edges, {} claims",
                count("nodes"),
                count("edges"),
                count("claims")
            ),
            false,
        );
    }

    fn complete(&self, root: &Path, report: &Value) {
        self.success("check     ", "model consistent", false);
        let coverage = report["indexHealth"]["coverage"]["status"]
            .as_str()
            .unwrap_or("insufficient");
        let ready = report["setupReady"] == true;
        let (marker, color) = if !ready {
            ("!!", 31)
        } else if coverage == "complete" {
            ("ok", 32)
        } else {
            ("!!", 33)
        };
        println!(
            "  {} analysis  {}",
            self.paint(marker, color),
            self.paint(coverage, color)
        );
        println!("\n  scope     observed TS/Python: 0 selected, 0 excluded, 0 unavailable");
        println!("{}", self.paint("  Observed selection only; excluded files were not read and this does not establish semantic coverage or task readiness.", 2));
        if let Some(parallelism) = report.get("parallelism")
            && let (Some(used), Some(mode)) =
                (parallelism["used"].as_u64(), parallelism["mode"].as_str())
        {
            println!(
                "{}",
                self.paint(&format!("TypeScript analysis: {used} worker(s), {mode}"), 2)
            );
        }
        if !ready {
            eprintln!(
                "{} setup completed, but analysis is not ready — run 'semctx index-health --json' for the exact gates and reasons.",
                self.paint("ERROR", 31)
            );
            let reasons = report["indexHealth"]["reasonSummary"].as_array();
            if let Some(reasons) = reasons.filter(|reasons| !reasons.is_empty()) {
                let reasons = reasons
                    .iter()
                    .map(|reason| reason.as_str().unwrap_or("[object Object]"))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("{}", self.paint(&format!("  reasons: {reasons}"), 2));
            }
            return;
        }
        let qualification = if coverage == "complete" {
            String::new()
        } else {
            format!(" (analysis {coverage})")
        };
        println!("{} ready{qualification}", self.paint("OK", 32));
        if coverage != "complete" {
            eprintln!(
                "{} setup succeeded, but incomplete analysis cannot justify negative conclusions; run 'semctx index-health --json' for the exact gates and reasons.",
                self.paint("WARN", 33)
            );
        }
        let base =
            crate::index_record::default_branch_base(root).unwrap_or_else(|| "<ref>".to_owned());
        for line in [
            "Next: open a change and verify it —",
            "  semctx change open change.my-change --preserves <invariant-ids>",
            &format!("  # edit code, then:  semctx change verify change.my-change --base {base}"),
            "Plugin path: MCP semctx_setup { repositoryRoot, confirm: true }",
        ] {
            println!("{}", self.paint(line, 2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> io::Result<tempfile::TempDir> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let output = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        fs::write(root.join(".gitignore"), ".semctx/\n")?;
        fs::write(
            root.join("schema.sql"),
            "create table totals (amount int);\n",
        )?;
        Ok(temporary)
    }

    #[test]
    fn text_keeps_config_when_semantic_publication_is_refused() -> io::Result<()> {
        use crate::init::{SetupScaffoldPhase, SetupSemanticConflict};
        let fixture = fixture()?;
        let root = fixture.path().canonicalize()?;
        let plan = FreshSetup::prepare(root.clone()).expect("fresh SQL fixture");
        let semantic = root.join(".semctx/semantic");
        let config = root.join(".semctx/config.json");
        let database = root.join(".semctx/semctx.db");
        let mut phases = Vec::new();
        let error = crate::init::publish_setup_scaffold_with_progress(
            &root,
            crate::init::SetupScaffold {
                policy: plan.policy(),
                templates: &plan.templates,
                gitignore_before: Some(".semctx/\n"),
                gitignore_after: None,
            },
            || Ok(()),
            |phase| match phase {
                SetupScaffoldPhase::Started => {
                    assert!(!config.exists());
                    phases.push("started");
                }
                SetupScaffoldPhase::Configured => {
                    assert!(config.is_file());
                    assert!(!database.exists());
                    assert!(!semantic.exists());
                    fs::write(&semantic, "actor file").unwrap();
                    phases.push("configured");
                }
            },
        )
        .unwrap_err();
        assert_eq!(phases, ["started", "configured"]);
        assert!(matches!(
            error
                .get_ref()
                .and_then(|error| error.downcast_ref::<SetupSemanticConflict>()),
            Some(SetupSemanticConflict::NotDirectory)
        ));
        assert_eq!(fs::read_to_string(config)?, plan.policy());
        assert_eq!(fs::read_to_string(semantic)?, "actor file");
        assert!(!database.exists());
        Ok(())
    }

    #[test]
    fn initialized_sql_setup_reindexes_and_preserves_workspace_and_baseline() -> io::Result<()> {
        let temporary = fixture()?;
        let root = semctx_index_publication::canonical_repository_path(temporary.path())?;
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        let commit = |message| {
            git(&[
                "-c",
                "user.name=Setup",
                "-c",
                "user.email=setup@example.test",
                "commit",
                "-qm",
                message,
            ]);
        };
        git(&["config", "core.autocrlf", "false"]);
        fs::write(root.join(".git/info/exclude"), ".semctx/\n")?;
        git(&["add", "-f", ".gitignore", "schema.sql"]);
        commit("initial repository");
        let (fresh, status) = run_setup(root.clone(), json!(1)).unwrap();
        assert_eq!(status, 0);
        assert_eq!(fresh["configWritten"], true);
        git(&["add", ".gitignore"]);
        commit("setup ignore rules");

        let semantic = root.join(".semctx/semantic/goals.sem");
        fs::write(&semantic, "# Keep my notes here\n")?;
        let inputs = InitializedWorkspace::capture(&root).unwrap();
        let database = root.join(".semctx/semctx.db");
        let state = root.join(".semctx/verification-state.json");
        fs::remove_file(&database)?;
        let (initialized, status) = run_setup(root.clone(), json!(1)).unwrap();
        assert_eq!(status, 0);
        assert_eq!(initialized["configWritten"], false);
        assert_eq!(initialized["alreadyInitialized"], true);
        assert_eq!(initialized["gitignore"], "present");
        assert_eq!(initialized["semanticFilesCreated"], 0);
        assert!(!state.exists());
        assert_eq!(fs::read_to_string(&semantic)?, "# Keep my notes here\n");

        let recorded = crate::index_record::run(&[
            "index".into(),
            "--record".into(),
            "--json".into(),
            "--root".into(),
            root.clone().into_os_string(),
        ]);
        assert!(matches!(
            recorded,
            Some(crate::index_record::Outcome::Recorded { .. })
        ));
        let baseline = fs::read(&state)?;
        let before_cancel = fs::read(&database)?;
        let cancellation_checks = std::cell::Cell::new(0);
        let cancelled = reindex_initialized(&root, json!(1), || {
            let previous = cancellation_checks.get();
            cancellation_checks.set(previous + 1);
            previous == 0
        });
        assert!(cancelled.is_none());
        assert_eq!(cancellation_checks.get(), 2);
        assert_eq!(fs::read(&database)?, before_cancel);
        assert_eq!(fs::read(&state)?, baseline);
        assert!(InitializedWorkspace::capture(&root).as_ref() == Some(&inputs));

        for _ in 0..2 {
            let (initialized, status) = run_setup(root.clone(), json!(1)).unwrap();
            assert_eq!(status, 0);
            assert_eq!(initialized["verdict"], "SETUP_READY");
            assert_eq!(initialized["indexHealth"]["freshness"]["verdict"], "FRESH");
            assert_eq!(fs::read(&state)?, baseline);
            assert!(InitializedWorkspace::capture(&root).as_ref() == Some(&inputs));
        }

        fs::write(
            root.join("schema.sql"),
            "create table totals (amount int, count int);\n",
        )?;
        git(&["add", "schema.sql"]);
        commit("updated migration");
        let prior_index = fs::read(&database)?;
        for _ in 0..2 {
            let (stale, status) = run_setup(root.clone(), json!(1)).unwrap();
            assert_eq!(status, 1);
            assert_eq!(stale["verdict"], "SETUP_NOT_READY");
            assert_eq!(stale["check"]["ok"], true);
            assert_eq!(stale["indexHealth"]["binding"]["status"], "valid");
            assert_eq!(stale["indexHealth"]["coverage"]["status"], "insufficient");
            assert_eq!(
                stale["indexHealth"]["freshness"],
                json!({
                    "verdict": "UNSEALED",
                    "canRunHighRiskControl": false,
                    "reasons": ["SEMANTIC_LIFECYCLE_INVALID"],
                })
            );
            assert_eq!(
                stale["indexHealth"]["reasonSummary"],
                json!(["CURRENT_STATE_UNSEALED", "NEGATIVE_COMPLETENESS_MISSING"])
            );
            assert_ne!(fs::read(&database)?, prior_index);
            assert_eq!(fs::read(&state)?, baseline);
            assert!(InitializedWorkspace::capture(&root).as_ref() == Some(&inputs));
        }
        let prior_index = fs::read(&database)?;
        fs::write(&state, "{}")?;
        assert!(run_setup(root.clone(), json!(1)).is_none());
        assert_eq!(fs::read(&database)?, prior_index);
        assert_eq!(fs::read(&state)?, b"{}");

        fs::remove_file(&state)?;
        let authored =
            "goal goal.fixture.required\n  statement: Authored rule\n  status: declared\n";
        fs::write(&semantic, authored)?;
        assert!(run_setup(root, json!(1)).is_none());
        assert_eq!(fs::read(&database)?, prior_index);
        assert!(!state.exists());
        assert_eq!(fs::read_to_string(&semantic)?, authored);
        Ok(())
    }

    #[test]
    fn publish_fresh_scaffold_creates_no_index_or_baseline_and_does_not_replace_itself()
    -> io::Result<()> {
        let temporary = fixture()?;
        let root = semctx_index_publication::canonical_repository_path(temporary.path())?;
        let plan = FreshSetup::prepare(root.clone()).unwrap();
        plan.publish_scaffold(|| Ok(()), None)?;
        let workspace = root.join(".semctx");
        assert_eq!(
            fs::read_to_string(workspace.join("config.json"))?,
            plan.policy()
        );
        assert_eq!(plan.root(), root);
        for (name, body) in &plan.templates {
            assert_eq!(
                fs::read_to_string(workspace.join("semantic").join(name))?,
                *body
            );
        }
        for folder in ["context-packs", "semantic/changes", "working"] {
            assert!(fs::read_dir(workspace.join(folder))?.next().is_none());
        }
        assert!(!workspace.join("semctx.db").exists());
        assert!(!workspace.join("verification-state.json").exists());
        assert_eq!(
            fs::read_to_string(root.join(".gitignore"))?,
            gitignore::compute_gitignore(".semctx/\n").0
        );
        assert!(plan.publish_scaffold(|| Ok(()), None).is_err());
        assert_eq!(
            fs::read_to_string(workspace.join("config.json"))?,
            plan.policy()
        );
        Ok(())
    }

    #[test]
    fn publish_scaffold_refuses_gitignore_drift_before_any_workspace_write() -> io::Result<()> {
        let temporary = fixture()?;
        let root = semctx_index_publication::canonical_repository_path(temporary.path())?;
        let plan = FreshSetup::prepare(root.clone()).unwrap();
        fs::write(root.join(".gitignore"), "concurrent edit\n")?;
        assert!(plan.publish_scaffold(|| Ok(()), None).is_err());
        assert!(!root.join(".semctx").exists());
        assert_eq!(
            fs::read_to_string(root.join(".gitignore"))?,
            "concurrent edit\n"
        );
        Ok(())
    }

    #[test]
    fn cancelled_confirmation_never_enters_setup_publication() -> io::Result<()> {
        let temporary = fixture()?;
        let root = semctx_index_publication::canonical_repository_path(temporary.path())?;
        for args in [
            &["config", "core.autocrlf", "false"][..],
            &["add", "-f", ".gitignore", "schema.sql"][..],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "-qm",
                "schema",
            ][..],
        ] {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()?;
            assert!(output.status.success(), "{output:?}");
        }
        let mut publication_checked = false;
        let result = run_setup_after_confirmation(root.clone(), json!(1), || {
            publication_checked = true;
            false
        });
        assert!(publication_checked);
        assert!(result.is_none());
        assert!(!root.join(".semctx").exists());
        assert_eq!(fs::read(root.join(".gitignore"))?, b".semctx/\n");
        assert_eq!(
            fs::read(root.join("schema.sql"))?,
            b"create table totals (amount int);\n"
        );
        Ok(())
    }

    #[test]
    fn smart_config_policy_enables_rust_for_cargo_workspaces_and_preserves_exclusions()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::write(
            root.join("package.json"),
            r#"{"name":"acme-monorepo","workspaces":["apps/*","!apps/legacy"]}"#,
        )?;
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/experimental\"]\n",
        )?;

        let rendered = smart_config_policy(root, true).expect("polyglot policy");
        let policy: Value = serde_json::from_str(&rendered).expect("valid policy json");
        assert_eq!(policy["languages"]["rust"], json!("on"));
        let includes = policy["include"].as_array().unwrap();
        assert!(includes.contains(&json!("crates/*/**/*.rs")));
        assert!(includes.contains(&json!("apps/*/**/*.{ts,tsx,mts,cts,py}")));
        let excludes = policy["exclude"].as_array().unwrap();
        assert!(excludes.contains(&json!("apps/legacy/**")));
        assert!(excludes.contains(&json!("crates/experimental/**")));
        assert!(excludes.contains(&json!("**/target/**")));

        let js_only = tempfile::tempdir()?;
        fs::write(
            js_only.path().join("package.json"),
            r#"{"name":"acme-web","workspaces":["apps/*"]}"#,
        )?;
        let js_policy: Value =
            serde_json::from_str(&smart_config_policy(js_only.path(), true).unwrap()).unwrap();
        assert!(js_policy["languages"].get("rust").is_none());
        Ok(())
    }

    #[test]
    fn smart_config_policy_refuses_invalid_cargo_and_detects_single_crate() -> io::Result<()> {
        let malformed = tempfile::tempdir()?;
        fs::write(malformed.path().join("Cargo.toml"), "[package\nname =")?;
        let err = smart_config_policy(malformed.path(), true).unwrap_err();
        assert!(err.contains("malformed Cargo.toml"), "{err}");

        let escaping = tempfile::tempdir()?;
        fs::write(
            escaping.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"../outside\"]\n",
        )?;
        let err = smart_config_policy(escaping.path(), true).unwrap_err();
        assert!(err.contains("../outside"), "{err}");

        let single = tempfile::tempdir()?;
        fs::create_dir_all(single.path().join("src"))?;
        fs::write(
            single.path().join("Cargo.toml"),
            "[package]\nname = \"solo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )?;
        let policy: Value =
            serde_json::from_str(&smart_config_policy(single.path(), true).unwrap()).unwrap();
        assert_eq!(policy["languages"]["rust"], json!("on"));
        assert!(
            policy["include"]
                .as_array()
                .unwrap()
                .contains(&json!("src/**/*.rs"))
        );
        assert!(
            policy["exclude"]
                .as_array()
                .unwrap()
                .contains(&json!("**/target/**"))
        );
        Ok(())
    }

    #[test]
    fn smart_config_policy_covers_mixed_cargo_only_ts_python_monorepo() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join("apps/web/src"))?;
        fs::create_dir_all(root.join("packages/lib/src"))?;
        fs::create_dir_all(root.join("crates/core/src"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/experimental\"]\n",
        )?;
        fs::write(root.join("apps/web/src/api.ts"), "export const api = 1;\n")?;
        fs::write(
            root.join("packages/lib/src/user.ts"),
            "export interface User { id: string }\n",
        )?;
        fs::write(
            root.join("packages/lib/src/feature.py"),
            "def feature() -> int:\n    return 1\n",
        )?;
        fs::write(
            root.join("crates/core/src/lib.rs"),
            "pub fn core() -> bool { true }\n",
        )?;

        let rendered = smart_config_policy(root, true).expect("polyglot policy");
        let policy: Value = serde_json::from_str(&rendered).expect("valid policy json");
        assert_eq!(policy["version"], 2);
        assert_eq!(policy["selectionMode"], "globs-v1");
        assert_eq!(policy["languages"]["typescript"], json!("on"));
        assert_eq!(policy["languages"]["python"], json!("on"));
        assert_eq!(policy["languages"]["rust"], json!("on"));

        let includes: Vec<_> = policy["include"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| {
                crate::init::workspaces::compile_glob(value.as_str().unwrap())
                    .expect("valid include glob")
            })
            .collect();
        let excludes: Vec<_> = policy["exclude"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| {
                crate::init::workspaces::compile_glob(value.as_str().unwrap())
                    .expect("valid exclude glob")
            })
            .collect();

        for file in [
            "apps/web/src/api.ts",
            "packages/lib/src/user.ts",
            "packages/lib/src/feature.py",
            "crates/core/src/lib.rs",
        ] {
            assert!(
                includes.iter().any(|re| re.is_match(file)),
                "smart_config_policy include did not cover {file}: {}",
                policy["include"]
            );
            assert!(
                !excludes.iter().any(|re| re.is_match(file)),
                "smart_config_policy exclude unexpectedly rejected {file}: {}",
                policy["exclude"]
            );
        }
        assert!(
            excludes
                .iter()
                .any(|re| re.is_match("crates/experimental/src/lib.rs"))
        );
        Ok(())
    }
}
