use std::path::Path;

use serde_json::{Value, json};

use super::ObservedModel;
use crate::anchored_local_read::windows::{
    HeldRegular, read_bounded, resume_database::HeldDatabase,
};
use semctx_config_projection::{ConfigProjection, project_config};

const WORKSPACE: &[&str] = &[".semctx"];
const CONFIG: &str = "config.json";
const BASELINE: &str = "verification-state.json";
const LIMIT: u64 = 1024 * 1024;

pub(super) struct Custody {
    config: HeldRegular,
    database: HeldDatabase,
    baseline: HeldRegular,
    config_bytes: Vec<u8>,
}

impl Custody {
    pub(super) fn hold(root: &Path) -> Option<Self> {
        let config = HeldRegular::open(root, WORKSPACE, CONFIG).ok()?;
        let database = HeldDatabase::open(root).ok()?;
        let baseline = HeldRegular::open(root, WORKSPACE, BASELINE).ok()?;
        let config_bytes = read_bounded(root, WORKSPACE, CONFIG, LIMIT).ok()??;
        Some(Self {
            config,
            database,
            baseline,
            config_bytes,
        })
    }

    pub(super) fn require_current(
        &self,
        root: &Path,
        capture: &Value,
        model: &ObservedModel,
    ) -> Option<()> {
        let ConfigProjection::Parsed(config) =
            project_config(std::str::from_utf8(&self.config_bytes).ok()?)
        else {
            return None;
        };
        let mut projected = config.into_json();
        projected["repositoryRoot"] = json!(root.to_str()?);
        if projected != capture["config"] {
            return None;
        }
        semctx_sql_index::revalidate_ordinary_local(root, capture).ok()?;
        if !model.still_matches(root) {
            return None;
        }
        self.config.revalidate(root, WORKSPACE, CONFIG).ok()?;
        self.baseline.revalidate(root, WORKSPACE, BASELINE).ok()?;
        self.database.read(root, || Ok(())).ok()
    }
}

#[cfg(test)]
pub(in super::super) fn seed_verified_change() -> (tempfile::TempDir, std::path::PathBuf, Value) {
    use std::{fs, process::Command};

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("repo");
    fs::create_dir(&root).unwrap();
    let root = semctx_index_publication::canonical_repository_path(&root).unwrap();
    let git_config = temporary.path().join("empty-git-config");
    fs::write(&git_config, "").unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "core.excludesFile", git_config.to_str().unwrap()]);
    fs::write(
        root.join(".gitignore"),
        ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n",
    )
    .unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations").join("001.sql"),
        "CREATE TABLE account (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir_all(workspace.join("semantic/changes")).unwrap();
    fs::create_dir_all(workspace.join("working")).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!("../../../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    for file in [
        "assumptions.sem",
        "decisions.sem",
        "goals.sem",
        "invariants.sem",
        "unknowns.sem",
    ] {
        fs::write(workspace.join("semantic").join(file), "").unwrap();
    }
    fs::write(
        workspace.join("semantic").join("evidence.sem"),
        "evidence evidence.fixture\n  statement: Query is reviewed\n  status: tested\n",
    )
    .unwrap();
    let change = "change change.fixture\n  statement: Before\n  status: active\n  requires_evidence: evidence.fixture\n";
    fs::write(
        workspace.join("semantic/changes/change.fixture.sem"),
        change,
    )
    .unwrap();
    fs::write(workspace.join("working/active-change.sem"), change).unwrap();
    git(&["add", "-f", ".semctx/semantic", "migrations/001.sql"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "authored change with evidence"]);

    let model = ObservedModel::read(&root).ok().unwrap();
    let (versioned, _) = super::admitted_semantics(&model, "change.fixture", "active").unwrap();
    let (git_obs, capture) =
        super::capture_authored_sql_inputs(&root, &model.inputs, &versioned).unwrap();
    let recorded_at = "2026-07-19T00:00:00.000Z";
    let prepared = semctx_sql_index::reconstruct_authored_clean_index(
        &root,
        &capture,
        recorded_at,
        &crate::index_v2_shared::tool_version().unwrap(),
        &versioned,
    )
    .unwrap();
    let snapshot = semctx_index_write::IndexSnapshot {
        graph: serde_json::from_value(prepared.rows["graph"].clone()).unwrap(),
        evidence: serde_json::from_value(prepared.rows["evidence"].clone()).unwrap(),
        claims: serde_json::from_value(prepared.rows["claims"].clone()).unwrap(),
        metadata: prepared.metadata,
    };
    semctx_index_write::write_initial_index(&workspace.join("semctx.db"), &snapshot).unwrap();
    let expected = super::report(&root, "change.fixture").unwrap();
    assert_eq!(expected["verdict"], "VERIFIED");
    let baseline = json!({
        "before": git_obs.0,
        "after": git_obs.0,
        "analyzedSourceHash": git_obs.0["analyzedSourceHash"],
        "verdict": "PASS",
        "recordedAt": recorded_at,
    });
    semctx_verification_state_native::publish_first(&root, &baseline.to_string()).unwrap();
    (temporary, root, expected)
}

#[test]
fn windows_clean_recording_requires_authentic_v3_and_checkpointed_generation() {
    use std::fs;

    let (_temporary, root, expected) = seed_verified_change();
    let workspace = root.join(".semctx");
    let native = || super::report_with_clean_recording(&root, "change.fixture");
    assert_eq!(native(), Some(expected.clone()));

    let baseline = workspace.join(BASELINE);
    let authentic = fs::read_to_string(&baseline).unwrap();
    let recorded: Value = serde_json::from_str(&authentic).unwrap();
    assert_eq!(recorded["verdict"], "PASS");
    let wrong_clock = authentic.replace(
        recorded["recordedAt"].as_str().unwrap(),
        "2000-01-01T00:00:00.000Z",
    );
    assert_ne!(authentic, wrong_clock);
    for changed in [wrong_clock, authentic.replace("\"PASS\"", "\"WARN\"")] {
        assert_ne!(authentic, changed);
        fs::write(&baseline, &changed).unwrap();
        assert!(native().is_none());
        assert_eq!(fs::read_to_string(&baseline).unwrap(), changed);
    }
    fs::remove_file(&baseline).unwrap();
    assert!(native().is_none());
    fs::write(&baseline, &authentic).unwrap();

    let database = workspace.join("semctx.db");
    let initial_database = fs::read(&database).unwrap();
    for (name, wanted) in [
        (
            "semctx.db-wal",
            Some(json!({"readinessError":"STORE_WAL_ACTIVE"})),
        ),
        (
            "semctx.db-shm",
            Some(json!({"readinessError":"STORE_WAL_ACTIVE"})),
        ),
        ("semctx.db-journal", None),
    ] {
        let sidecar = workspace.join(name);
        fs::write(&sidecar, "fixture").unwrap();
        assert_eq!(native(), wanted, "{name}");
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "fixture");
        assert_eq!(fs::read(&database).unwrap(), initial_database);
        assert_eq!(fs::read_to_string(&baseline).unwrap(), authentic);
        fs::remove_file(&sidecar).unwrap();
    }
    assert_eq!(native(), Some(expected));
}
