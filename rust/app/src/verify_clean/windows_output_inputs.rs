use std::io;
use std::path::{Path, PathBuf};

use semctx_index_write::FirstIndexWorkspace;
use serde_json::{Value, json};

use crate::anchored_local_read::windows::{HeldRegular, Refusal, read_bounded};

use crate::report_output::{OutputError, OutputParent};

use super::windows_git_directories::{GitConfiguration, GitDirectories, resolve_path};
use super::{Binding, Outcome, VerificationInputs};

pub(super) fn run(args: &semctx_cli_args::ParsedArgs<'_>) -> Option<Outcome> {
    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flag_string("format") != Some("json")
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "format" | "root" | "output"))
    {
        return None;
    }
    let destination = Path::new(args.flag_string("output")?);
    if !destination.is_absolute() || destination.extension()?.to_str()? != "json" {
        return None;
    }
    let destination = resolve_path(destination.parent()?, destination).ok()?;
    let root = match args.flag_string("root") {
        Some(root) if Path::new(root).is_absolute() => {
            resolve_path(Path::new(root), Path::new(root)).ok()?
        }
        None if !args.flags().iter().any(|(name, _)| *name == "root") => PathBuf::from("."),
        _ => return None,
    };
    let inputs = HeldReportInputs::open(&root).ok()?;
    Some(match publish(&destination, &inputs) {
        Ok((stdout, exit)) => Outcome::Report {
            stdout,
            stderr: None,
            recorded_line: None,
            exit,
        },
        Err(error) => Outcome::WindowsOutputError { destination, error },
    })
}

fn publish(destination: &Path, inputs: &HeldReportInputs) -> Result<(String, i32), OutputError> {
    let root = inputs.generation.root.root_path();
    let directories = GitDirectories::capture(root)?;
    let parent = OutputParent::open(destination.parent().ok_or_else(unsupported)?)?;
    directories.require_ordinary_git(root)?;
    directories.require_external(&parent)?;
    let configuration = GitConfiguration::capture(root, &parent)?;
    let before = &inputs.before;
    let verification =
        crate::index_record::verify_worktree(root, &before.git, &before.capture, &before.rows)
            .map_err(|error| io::Error::other(error.to_string()))?;
    let verdict = verification.report["verdict"]
        .as_str()
        .ok_or_else(unsupported)?;
    inputs.require_canonical_baseline(verdict)?;
    let exit = if verdict == "BLOCK" { 3 } else { 0 };
    let report = serde_json::to_string_pretty(&verification.report).map_err(io::Error::other)?;
    let contents = format!("{report}\n");
    parent.publish(destination, contents.as_bytes(), || {
        directories.require_current(root)?;
        configuration.require_git_current(root)?;
        inputs.require_current()?;
        configuration.revalidate()?;
        directories.revalidate(root)?;
        Ok(())
    })?;
    Ok((report, exit))
}

pub(super) fn write_error(destination: &Path, error: OutputError) -> i32 {
    let (message, details) = match error {
        OutputError::Linked(linked) => (
            format!(
                "refusing to write through an existing symlink: {}",
                linked.display()
            ),
            Some(json!({"path": destination})),
        ),
        OutputError::Io(error) => (
            format!("failed to write verification report: {error}"),
            None,
        ),
    };
    crate::control_explain_cli::control_error("IO_ERROR", &message, details.as_ref(), 1)
}

const WORKSPACE: &[&str] = &[".semctx"];
const DATABASE: &str = "semctx.db";
const CONFIG: &str = "config.json";
const BASELINE: &str = "verification-state.json";
const SQL_SOURCE_LIMIT: u64 = 1024 * 1024;
const BASELINE_LIMIT: u64 = 4096;

struct HeldGeneration {
    root: FirstIndexWorkspace,
    database_path: PathBuf,
    database: HeldRegular,
    config: HeldRegular,
    baseline: HeldRegular,
}

impl HeldGeneration {
    fn open(root: &Path) -> io::Result<Self> {
        let root = FirstIndexWorkspace::from_root(root)?;
        let path = root.root_path();
        let database_path = checkpoint(path)?;
        let database = HeldRegular::open(path, WORKSPACE, DATABASE).map_err(refusal)?;
        let config = HeldRegular::open(path, WORKSPACE, CONFIG).map_err(refusal)?;
        let baseline = HeldRegular::open(path, WORKSPACE, BASELINE).map_err(refusal)?;
        let held = Self {
            root,
            database_path,
            database,
            config,
            baseline,
        };
        held.revalidate()?;
        Ok(held)
    }

    fn revalidate(&self) -> io::Result<()> {
        let root = self.root.root_path();
        self.config
            .revalidate(root, WORKSPACE, CONFIG)
            .map_err(refusal)?;
        self.baseline
            .revalidate(root, WORKSPACE, BASELINE)
            .map_err(refusal)?;
        self.database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        if checkpoint(root)? != self.database_path {
            return Err(io::Error::other("verification index path changed"));
        }
        Ok(())
    }
}

struct HeldSources(Vec<(String, HeldRegular)>);

impl HeldSources {
    fn open(root: &Path, capture: &Value) -> io::Result<Self> {
        let files = capture["files"].as_array().ok_or_else(unsupported)?;
        if files.is_empty() {
            return Err(unsupported());
        }
        let held = files
            .iter()
            .map(|file| {
                let path = file["relPath"]
                    .as_str()
                    .filter(|path| path.ends_with(".sql"))
                    .ok_or_else(unsupported)?;
                let expected = file["content"].as_str().ok_or_else(unsupported)?;
                let mut parts = path.split('/').collect::<Vec<_>>();
                let name = parts.pop().ok_or_else(unsupported)?;
                let input = HeldRegular::open(root, &parts, name).map_err(refusal)?;
                let bytes = read_bounded(root, &parts, name, SQL_SOURCE_LIMIT).map_err(refusal)?;
                if bytes.as_deref() != Some(expected.as_bytes()) {
                    return Err(io::Error::other("selected SQL bytes changed"));
                }
                input.revalidate(root, &parts, name).map_err(refusal)?;
                Ok((path.to_owned(), input))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self(held))
    }

    fn revalidate(&self, root: &Path) -> io::Result<()> {
        for (path, input) in &self.0 {
            let mut parts = path.split('/').collect::<Vec<_>>();
            let name = parts.pop().ok_or_else(unsupported)?;
            input.revalidate(root, &parts, name).map_err(refusal)?;
        }
        Ok(())
    }
}

struct HeldReportInputs {
    generation: HeldGeneration,
    before: VerificationInputs,
    sources: HeldSources,
    baseline_bytes: Vec<u8>,
}

impl HeldReportInputs {
    fn open(root: &Path) -> io::Result<Self> {
        let generation = HeldGeneration::open(root)?;
        let root = generation.root.root_path();
        let baseline_bytes = read_baseline(root)?;
        let before = VerificationInputs::observe(root).ok_or_else(unsupported)?;
        if !matches!(&before.binding, Binding::Current(_))
            || !before.git.1.is_empty()
            || before.capture["config"]["version"] != 1
        {
            return Err(unsupported());
        }
        let sources = HeldSources::open(root, &before.capture)?;
        let inputs = Self {
            generation,
            before,
            sources,
            baseline_bytes,
        };
        inputs.require_current()?;
        Ok(inputs)
    }

    fn require_canonical_baseline(&self, verdict: &str) -> io::Result<()> {
        let state: Value = serde_json::from_slice(&self.baseline_bytes)?;
        let git = &self.before.git.0;
        let input = json!({
            "before": git, "after": git,
            "analyzedSourceHash": git["analyzedSourceHash"],
            "verdict": verdict, "recordedAt": state["recordedAt"],
        });
        if semctx_verification_state_native::verification_state_bytes(&input.to_string())?
            != self.baseline_bytes
        {
            return Err(io::Error::other(
                "verification baseline does not bind the clean SQL index",
            ));
        }
        Ok(())
    }

    fn require_current(&self) -> io::Result<()> {
        self.generation.revalidate()?;
        let root = self.generation.root.root_path();
        let (after, prepared) =
            VerificationInputs::observe_with_index(root).ok_or_else(unsupported)?;
        if after != self.before {
            return Err(io::Error::other("verification inputs changed"));
        }
        let prepared = prepared.ok_or_else(unsupported)?;
        let expected = prepared.seal["indexedSemanticModelHash"]
            .as_str()
            .ok_or_else(unsupported)?;
        if semctx_index_publication::observe_empty_model(root)
            .ok()
            .as_deref()
            != Some(expected)
        {
            return Err(io::Error::other("verification semantic model changed"));
        }
        semctx_sql_index::revalidate_setup_inputs(root, &self.before.capture)?;
        self.sources.revalidate(root)?;
        if read_baseline(root)? != self.baseline_bytes {
            return Err(io::Error::other("verification baseline changed"));
        }
        self.generation.revalidate()
    }
}

fn read_baseline(root: &Path) -> io::Result<Vec<u8>> {
    read_bounded(root, WORKSPACE, BASELINE, BASELINE_LIMIT)
        .map_err(refusal)?
        .ok_or_else(unsupported)
}

fn checkpoint(root: &Path) -> io::Result<PathBuf> {
    semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| io::Error::other(format!("{error:?}")))
}

fn unsupported() -> io::Error {
    io::Error::other("expected current clean SQL v1 verification inputs")
}

fn refusal(error: Refusal) -> io::Error {
    io::Error::other(format!("held SQL verification input refused: {error:?}"))
}

#[test]
fn windows_report_input_guards_refuse_changed_sources_and_late_sidecars() {
    use serde_json::json;
    use std::fs;

    let temp = tempfile::tempdir().unwrap();
    let root = semctx_index_publication::canonical_repository_path(temp.path()).unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join(CONFIG), b"{}").unwrap();
    let anchor = FirstIndexWorkspace::from_root(&root).unwrap();
    anchor.publish_pristine_if(|| Ok(())).unwrap();
    assert!(HeldGeneration::open(&root).is_err());
    fs::write(workspace.join(BASELINE), b"baseline fixture").unwrap();
    let generation = HeldGeneration::open(&root).unwrap();
    let file = root.join("schema.sql");
    fs::write(&file, "CREATE TABLE account (id integer);\n").unwrap();
    assert!(
        HeldSources::open(
            &root,
            &json!({"files":[{"relPath":"schema.sql","content":"stale SQL"}]})
        )
        .is_err()
    );
    let capture = json!({"files":[{"relPath":"schema.sql","content":"CREATE TABLE account (id integer);\n"}]});
    let sources = HeldSources::open(&root, &capture).unwrap();
    sources.revalidate(&root).unwrap();
    generation.revalidate().unwrap();
    for path in [
        workspace.join(DATABASE),
        workspace.join(CONFIG),
        workspace.join(BASELINE),
        file,
    ] {
        assert!(fs::OpenOptions::new().write(true).open(path).is_err());
    }
    for name in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
        let path = workspace.join(name);
        fs::write(&path, "late sidecar").unwrap();
        assert!(generation.revalidate().is_err());
        fs::remove_file(path).unwrap();
        generation.revalidate().unwrap();
    }
    assert!(HeldReportInputs::open(&root).is_err());

    let reports = tempfile::tempdir().unwrap();
    let destination = reports.path().join("verification.json");
    let parent = OutputParent::open(reports.path()).unwrap();
    let late = workspace.join("semctx.db-wal");
    let refused = parent.publish(&destination, b"report", || {
        assert_eq!(fs::read_dir(reports.path())?.count(), 1);
        assert!(
            fs::OpenOptions::new()
                .write(true)
                .open(root.join("schema.sql"))
                .is_err()
        );
        fs::write(&late, "late WAL")?;
        generation.revalidate()?;
        Ok(())
    });
    assert!(
        matches!(refused, Err(OutputError::Io(error)) if error.to_string() == "ActiveSidecars")
    );
    assert_eq!(fs::read_dir(reports.path()).unwrap().count(), 0);
    assert_eq!(fs::read(&late).unwrap(), b"late WAL");
}
