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
    let run = |program: &str, args: &[&str]| {
        let output = Command::new(program)
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let cli = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/cli/src/index.ts");
    let bun = |args: &[&str]| {
        let mut command = vec![cli.to_str().unwrap()];
        command.extend_from_slice(args);
        run("bun", &command)
    };
    run("git", &["init", "-q"]);
    run("git", &["config", "core.autocrlf", "false"]);
    run(
        "git",
        &["config", "core.excludesFile", git_config.to_str().unwrap()],
    );
    bun(&["init", "--json"]);
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations").join("001.sql"),
        "CREATE TABLE account (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();
    bun(&[
        "change",
        "open",
        "fixture",
        "--statement",
        "Before",
        "--requires",
        "evidence.fixture",
        "--json",
    ]);
    let workspace = root.join(".semctx");
    fs::write(
        workspace.join("semantic").join("evidence.sem"),
        "evidence evidence.fixture\n  statement: Query is reviewed\n  status: tested\n",
    )
    .unwrap();
    run(
        "git",
        &["add", "-f", ".semctx/semantic", "migrations/001.sql"],
    );
    run("git", &["add", "-A"]);
    run(
        "git",
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "authored change with evidence",
        ],
    );
    bun(&["index", "--record", "--json"]);
    let expected: Value =
        serde_json::from_slice(&bun(&["change", "verify", "change.fixture", "--json"])).unwrap();
    assert_eq!(expected["verdict"], "VERIFIED");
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
