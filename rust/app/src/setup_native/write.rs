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
        let (report, 0) = plan_fresh(&root)? else {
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

pub(super) fn run_setup(root: PathBuf, workers: Value) -> Option<(Value, i32)> {
    match fs::symlink_metadata(root.join(".semctx/config.json")) {
        Ok(_) => return reindex_initialized(&root, workers, || true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return None,
    }
    run_setup_after_confirmation(root, workers, || true)
}

pub(super) fn run_setup_after_confirmation(
    root: PathBuf,
    workers: Value,
    allow_publication: impl FnOnce() -> bool,
) -> Option<(Value, i32)> {
    run_fresh_setup(root, workers, allow_publication, None)
}

pub(super) fn run_text(root: PathBuf) -> Option<i32> {
    if let Some((report, 1)) = plan_fresh(&root) {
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
    let progress = Some(SetupText::new(root));
    let report = match fs::symlink_metadata(absolute.join(".semctx/config.json")) {
        Ok(_) => reindex_initialized_with_progress(&absolute, json!(1), || true, progress),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            run_fresh_setup(absolute, json!(1), || true, progress)
        }
        Err(_) => None,
    };
    report.map(|(_, code)| code)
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
    let package: Value = serde_json::from_str(include_str!(
        "../../../../packages/app-services/package.json"
    ))
    .ok()?;
    let version = format!(
        "{}@{}",
        package["name"].as_str()?,
        package["version"].as_str()?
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
}
