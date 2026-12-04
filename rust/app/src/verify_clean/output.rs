use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, mkdirat, openat, statat};
use rustix::io::Errno;
use serde_json::{Value, json};

use super::git_report_paths::{ambiguous_git_input, declared_paths};
use super::{Binding, Outcome, VerificationInputs};
use crate::anchored_local_read::{
    RetainedInput, open_nofollow_directory_chain, same_node, same_snapshot,
};
use crate::report_output::{self, ObservedPublicationError, OutputError};

const RESERVED_REPORT: &str = ".semctx/reports/verify.json";

pub(super) fn is_reserved_path(root: &Path, requested: &Path) -> bool {
    match (
        report_output::absolute(root),
        report_output::absolute(requested),
    ) {
        (Ok(root), Ok(path)) => path == root.join(RESERVED_REPORT),
        _ => false,
    }
}

pub(super) fn ordinary_clean_sql(inputs: &VerificationInputs) -> bool {
    matches!(&inputs.binding, Binding::Current(_))
        && inputs.git.1.is_empty()
        && inputs.capture["config"]["version"] == 1
        && inputs.capture["files"].as_array().is_some_and(|files| {
            !files.is_empty()
                && files.iter().all(|file| {
                    file["relPath"]
                        .as_str()
                        .is_some_and(|path| path.ends_with(".sql"))
                })
        })
}

struct Directory {
    path: PathBuf,
    chain: Vec<OwnedFd>,
}

impl Directory {
    fn open(path: PathBuf) -> io::Result<Self> {
        let chain = open_nofollow_directory_chain(&path)?;
        Ok(Self { path, chain })
    }

    fn descriptor(&self) -> &OwnedFd {
        self.chain.last().expect("nonempty directory chain")
    }

    fn current(&self) -> bool {
        open_nofollow_directory_chain(&self.path).is_ok_and(|opened| {
            self.chain.len() == opened.len()
                && self.chain.iter().zip(opened).all(|(left, right)| {
                    matches!((fstat(left), fstat(right)), (Ok(a), Ok(b)) if same_node(&a, &b))
                })
        })
    }
}

pub(super) struct Destination {
    root: Directory,
    workspace: OwnedFd,
    config: RetainedInput,
    baseline: crate::index_record::Baseline,
    parent: Option<Directory>,
    path: PathBuf,
    reserved: bool,
    linked: Option<Stat>,
    incumbent: Option<report_output::ReportIncumbent>,
    database: Database,
}

impl Destination {
    pub(super) fn observe(root: &Path, requested: &Path) -> Option<Self> {
        let path = report_output::absolute(requested).ok()?;
        let root_path = report_output::absolute(root).ok()?;
        let reserved = path == root_path.join(RESERVED_REPORT);
        let checked_path = if reserved { &root_path } else { &path };
        if path.extension()?.to_str()? != "json"
            || checked_path.components().any(|component| {
                matches!(component, Component::Normal(name) if {
                    let bytes = name.as_encoded_bytes();
                    !bytes.is_ascii() || bytes.eq_ignore_ascii_case(b".git") || bytes.eq_ignore_ascii_case(b".semctx")
                })
            })
        {
            return None;
        }
        let root = Directory::open(root_path).ok()?;
        let root_node = fstat(root.descriptor()).ok()?;
        let workspace = openat(
            root.descriptor(),
            ".semctx",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let parent_path = path.parent()?.to_owned();
        let parent = match Directory::open(parent_path) {
            Ok(parent) => Some(parent),
            Err(error)
                if reserved
                    && error.kind() == io::ErrorKind::NotFound
                    && std::env::var("SEMCTX_RESERVED_REPORT_MKDIR_PREVIEW").as_deref()
                        == Ok("1")
                    && reports_absent(&workspace) =>
            {
                None
            }
            Err(_) => return None,
        };
        if let Some(parent) = &parent
            && !reserved
        {
            for entry in &parent.chain {
                if same_node(&root_node, &fstat(entry).ok()?) {
                    return None;
                }
            }
        }
        let name = path.file_name()?;
        let (linked, incumbent) = if let Some(parent) = &parent {
            if reserved && !parent_in_workspace(parent, &workspace) {
                return None;
            }
            match statat(parent.descriptor(), name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat)
                    if !reserved && FileType::from_raw_mode(stat.st_mode) == FileType::Symlink =>
                {
                    (Some(stat), None)
                }
                Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => (
                    None,
                    Some(
                        report_output::ReportIncumbent::capture(parent.descriptor(), name, stat)
                            .ok()?,
                    ),
                ),
                Err(Errno::NOENT) => (None, None),
                _ => return None,
            }
        } else {
            (None, None)
        };
        let config = RetainedInput::open(workspace.as_fd(), "config.json".as_ref()).ok()?;
        let baseline = crate::index_record::Baseline::capture(&root.path)?;
        let database = Database::observe(&workspace)?;
        Some(Self {
            root,
            workspace,
            config,
            baseline,
            parent,
            path,
            reserved,
            linked,
            incumbent,
            database,
        })
    }

    fn paths_match(&self) -> bool {
        self.root.current()
            && matches!(
                (fstat(&self.workspace), statat(self.root.descriptor(), ".semctx", AtFlags::SYMLINK_NOFOLLOW)),
                (Ok(held), Ok(named)) if same_node(&held, &named)
            )
            && self
                .parent
                .as_ref()
                .map_or_else(|| reports_absent(&self.workspace), Directory::current)
    }

    fn require_disjoint_from_git(&self) -> io::Result<()> {
        let (parent, name) = match &self.parent {
            Some(parent) => (
                fstat(parent.descriptor())?,
                self.path.file_name().ok_or_else(ambiguous_git_input)?,
            ),
            None => (fstat(&self.workspace)?, OsStr::new("reports")),
        };
        if self.reserved {
            let git = |args: &[&str]| {
                semctx_git_observation::git_object_output(&self.root.path, args, 4096)
            };
            let ignored = git(&["check-ignore", "--no-index", "--", ".semctx/"])?;
            let tracked = git(&["ls-files", "-z", "--", ".semctx/reports/"])?;
            if !ignored.status.success()
                || !ignored.stderr.is_empty()
                || ignored.stdout != b".semctx/\n"
                || !tracked.status.success()
                || !tracked.stderr.is_empty()
                || !tracked.stdout.is_empty()
            {
                return Err(io::Error::other(
                    "reserved verification report requires an ignored, untracked namespace",
                ));
            }
        }
        let git_dir = git_directory(&self.root.path, &["rev-parse", "--absolute-git-dir"])?;
        let common = git_directory(
            &self.root.path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let objects = common.join("objects");
        match fs::symlink_metadata(objects.join("info/alternates")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(ambiguous_git_input()),
        }
        for directory in [git_dir, common, objects] {
            let directory = rustix::fs::stat(directory)?;
            let chain = self
                .parent
                .as_ref()
                .map_or(&self.root.chain, |parent| &parent.chain);
            if same_node(&directory, &fstat(&self.workspace)?) {
                return Err(protected_git_input());
            }
            for ancestor in chain {
                if same_node(&directory, &fstat(ancestor)?) {
                    return Err(protected_git_input());
                }
            }
        }
        for path in implicit_git_paths(&self.root.path)? {
            if git_path_references(&path, &parent, name)? {
                return Err(protected_git_input());
            }
        }

        for configured in declared_paths(&self.root.path)? {
            let path = PathBuf::from(OsStr::from_bytes(&configured.value));
            let path = if path.is_absolute() {
                path
            } else if configured.origin_relative() {
                self.root
                    .path
                    .join(OsStr::from_bytes(&configured.origin))
                    .parent()
                    .ok_or_else(ambiguous_git_input)?
                    .join(path)
            } else {
                self.root.path.join(path)
            };
            if git_path_references(&path, &parent, name)? {
                return Err(protected_git_input());
            }
        }
        Ok(())
    }

    fn create_reports_directory(&mut self) -> io::Result<()> {
        if !self.paths_match() {
            return Err(io::Error::other(
                "reserved report parent changed before creation",
            ));
        }
        mkdirat(&self.workspace, "reports", Mode::from_bits_truncate(0o777))?;
        let parent_path = self.path.parent().ok_or_else(ambiguous_git_input)?;
        let parent = Directory::open(parent_path.to_owned())?;
        if !parent_in_workspace(&parent, &self.workspace) {
            return Err(io::Error::other(
                "reserved report parent changed while opening",
            ));
        }
        if !matches!(
            statat(
                parent.descriptor(),
                "verify.json",
                AtFlags::SYMLINK_NOFOLLOW
            ),
            Err(Errno::NOENT)
        ) {
            return Err(io::Error::other(
                "report destination changed before publication",
            ));
        }
        self.parent = Some(parent);
        self.require_disjoint_from_git()
    }

    pub(super) fn publish(
        mut self,
        observed: &VerificationInputs,
        report: String,
        exit: i32,
        additional_git_check: impl Fn(&Path) -> bool,
    ) -> Option<Outcome> {
        if !self.paths_match() {
            return None;
        }
        if let Some(linked) = &self.linked {
            let current = statat(
                self.parent.as_ref()?.descriptor(),
                self.path.file_name()?,
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .ok()?;
            return same_snapshot(linked, &current).then(|| Outcome::OutputError {
                error: ObservedPublicationError::BeforePublication(OutputError::Linked(
                    self.path.clone(),
                )),
                destination: self.path,
            });
        }
        let revalidate = |destination: &Self| {
            destination.require_disjoint_from_git()?;
            let changed =
                || io::Error::other("verification inputs changed before report publication");
            if !additional_git_check(&destination.root.path) {
                return Err(changed());
            }
            let (current, prepared) =
                VerificationInputs::observe_with_index(&destination.root.path)
                    .ok_or_else(changed)?;
            let index = prepared
                .filter(|_| &current == observed)
                .ok_or_else(changed)?;
            destination.require_disjoint_from_git()?;
            if !inputs_after_git(destination, observed, &index) || !destination.paths_match() {
                return Err(changed());
            }
            Ok(())
        };
        let prepare = if self.parent.is_none() {
            revalidate(&self).and_then(|()| self.create_reports_directory())
        } else {
            self.require_disjoint_from_git()
        };
        if let Err(error) = prepare {
            return Some(Outcome::OutputError {
                destination: self.path,
                error: ObservedPublicationError::BeforePublication(error.into()),
            });
        }
        let bytes = format!("{report}\n");
        match report_output::publish_observed(
            self.parent.as_ref()?.descriptor(),
            &self.path,
            bytes.as_bytes(),
            self.incumbent.as_ref(),
            || revalidate(&self),
        ) {
            Ok(()) => Some(Outcome::Report {
                stdout: report,
                stderr: None,
                recorded_line: None,
                exit,
            }),
            Err(error) => Some(Outcome::OutputError {
                destination: self.path,
                error,
            }),
        }
    }
}

fn reports_absent(workspace: &OwnedFd) -> bool {
    matches!(
        statat(workspace, "reports", AtFlags::SYMLINK_NOFOLLOW),
        Err(Errno::NOENT)
    )
}

fn parent_in_workspace(parent: &Directory, workspace: &OwnedFd) -> bool {
    parent.chain.len().checked_sub(2)
        .and_then(|index| parent.chain.get(index))
        .is_some_and(|ancestor| matches!((fstat(ancestor), fstat(workspace)), (Ok(a), Ok(b)) if same_node(&a, &b)))
}

fn git_directory(root: &Path, args: &[&str]) -> io::Result<PathBuf> {
    let output = semctx_git_observation::git_object_output(root, args, 4096)?;
    let [path]: [PathBuf; 1] = git_path_lines(output)?
        .try_into()
        .map_err(|_| ambiguous_git_input())?;
    path.is_absolute()
        .then_some(path)
        .ok_or_else(ambiguous_git_input)
}

fn git_path_lines(output: std::process::Output) -> io::Result<Vec<PathBuf>> {
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(ambiguous_git_input());
    }
    let bytes = output
        .stdout
        .strip_suffix(b"\n")
        .ok_or_else(ambiguous_git_input)?;
    bytes
        .split(|byte| *byte == b'\n')
        .map(|line| {
            let path = PathBuf::from(OsStr::from_bytes(line));
            (!path.as_os_str().is_empty())
                .then_some(path)
                .ok_or_else(ambiguous_git_input)
        })
        .collect()
}

fn implicit_git_paths(root: &Path) -> io::Result<Vec<PathBuf>> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    let mut paths = Vec::new();
    if let Some(home) = &home {
        paths.push(home.join(".gitconfig"));
    }
    if let Some(xdg) = &xdg {
        paths.extend(["git/config", "git/attributes", "git/ignore"].map(|name| xdg.join(name)));
    }
    for (variable, fallback) in [
        ("GIT_CONFIG_GLOBAL", None),
        ("GIT_CONFIG_SYSTEM", Some("/etc/gitconfig")),
        ("GIT_ATTR_GLOBAL", None),
        ("GIT_ATTR_SYSTEM", Some("/etc/gitattributes")),
    ] {
        let output =
            semctx_git_observation::git_object_output(root, &["var", variable], 16 * 1024)?;
        match output.status.code() {
            Some(129)
                if output.stdout.is_empty()
                    && output.stderr == b"usage: git var (-l | <variable>)\n" =>
            {
                paths.extend(fallback.map(PathBuf::from));
            }
            Some(1) if output.stdout.is_empty() && output.stderr.is_empty() => (),
            _ => {
                let declared = git_path_lines(output)?;
                if variable == "GIT_ATTR_GLOBAL" {
                    let [path]: [PathBuf; 1] =
                        declared.try_into().map_err(|_| ambiguous_git_input())?;
                    paths.push(root.join(path));
                } else {
                    paths.extend(declared);
                }
            }
        }
    }
    if paths.iter().any(|path| !path.is_absolute()) {
        return Err(ambiguous_git_input());
    }
    Ok(paths)
}

fn git_path_references(path: &Path, parent: &Stat, name: &OsStr) -> io::Result<bool> {
    let mut pending = path.to_owned();
    for _ in 0..40 {
        let mut redirected = None;
        for ancestor in pending.ancestors() {
            let (Some(directory), Some(leaf)) = (ancestor.parent(), ancestor.file_name()) else {
                continue;
            };
            if !leaf.as_bytes().is_ascii() || leaf.as_bytes().eq_ignore_ascii_case(name.as_bytes())
            {
                match rustix::fs::stat(directory) {
                    Ok(directory) if same_node(&directory, parent) => return Ok(true),
                    Ok(_) => (),
                    Err(Errno::NOENT) => (),
                    Err(error) => return Err(error.into()),
                }
            }
            match fs::symlink_metadata(ancestor) {
                Ok(metadata) if metadata.is_symlink() => {
                    let target = fs::read_link(ancestor)?;
                    let remainder = pending.strip_prefix(ancestor).map_err(io::Error::other)?;
                    let target = directory.join(target);
                    redirected = Some(if remainder.as_os_str().is_empty() {
                        target
                    } else {
                        target.join(remainder)
                    });
                    break;
                }
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
        match redirected {
            Some(path) => pending = path,
            None => return Ok(false),
        }
    }
    Err(ambiguous_git_input())
}

fn protected_git_input() -> io::Error {
    io::Error::other("verification report would change a Git input")
}

pub(super) fn write_error(destination: &Path, error: ObservedPublicationError) -> i32 {
    let (message, details) = match error {
        ObservedPublicationError::BeforePublication(OutputError::Linked(linked)) => (
            format!(
                "refusing to write through an existing symlink: {}",
                linked.display()
            ),
            Some(json!({"path": destination})),
        ),
        ObservedPublicationError::BeforePublication(OutputError::Io(error)) => (
            format!("failed to write verification report: {error}"),
            None,
        ),
        ObservedPublicationError::PublishedCleanup(error) => (
            format!("verification report was published but temporary cleanup failed: {error}"),
            Some(json!({"path": destination, "published": true})),
        ),
    };
    crate::control_explain_cli::control_error("IO_ERROR", &message, details.as_ref(), 1)
}

struct Database {
    file: OwnedFd,
    observed: Stat,
}

impl Database {
    fn observe(workspace: &OwnedFd) -> Option<Self> {
        let file = openat(
            workspace,
            "semctx.db",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let observed = fstat(&file).ok()?;
        if FileType::from_raw_mode(observed.st_mode) != FileType::RegularFile {
            return None;
        }
        let database = Self { file, observed };
        database.current(workspace).then_some(database)
    }

    fn current(&self, workspace: &OwnedFd) -> bool {
        fstat(&self.file).is_ok_and(|current| same_snapshot(&self.observed, &current))
            && statat(workspace, "semctx.db", AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|current| same_snapshot(&self.observed, &current))
            && ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"]
                .into_iter()
                .all(|path| {
                    matches!(
                        statat(workspace, path, AtFlags::SYMLINK_NOFOLLOW),
                        Err(Errno::NOENT)
                    )
                })
    }
}

fn inputs_after_git(
    output: &Destination,
    input: &VerificationInputs,
    prepared: &semctx_sql_index::PreparedIndex,
) -> bool {
    let root = &output.root.path;
    let workspace = &output.workspace;
    if !output.database.current(workspace)
        || crate::index_record::check_rebuilt_index(root, prepared)
            .ok()
            .as_ref()
            != Some(&input.rows)
        || !output.database.current(workspace)
    {
        return false;
    }
    let config_matches = RetainedInput::open(workspace.as_fd(), "config.json".as_ref())
        .and_then(|current| output.config.matches(current))
        .unwrap_or(false);
    let semantic_matches = prepared.seal["indexedSemanticModelHash"]
        .as_str()
        .is_some_and(|expected| {
            semctx_index_publication::observe_empty_model(root)
                .ok()
                .as_deref()
                == Some(expected)
        });
    config_matches
        && output.baseline.still_matches(root)
        && semantic_matches
        && local_sql_inputs_match(root, &input.capture)
        && output.database.current(workspace)
}

fn local_sql_inputs_match(root: &Path, capture: &Value) -> bool {
    semctx_sql_index::revalidate_setup_inputs(root, capture).is_ok()
        && capture["files"].as_array().is_some_and(|files| {
            files.iter().all(|file| {
                let source = || -> Option<Vec<u8>> {
                    let relative = Path::new(file["relPath"].as_str()?);
                    if !relative
                        .components()
                        .all(|component| matches!(component, Component::Normal(_)))
                    {
                        return None;
                    }
                    let chain =
                        open_nofollow_directory_chain(&root.join(relative.parent()?)).ok()?;
                    RetainedInput::open(chain.last()?.as_fd(), relative.file_name()?)
                        .ok()
                        .map(|file| file.bytes)
                };
                file["content"]
                    .as_str()
                    .is_some_and(|expected| source().as_deref() == Some(expected.as_bytes()))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let root = base.join("repository");
        let parent = base.join("outside");
        fs::create_dir_all(root.join(".semctx")).unwrap();
        fs::create_dir(&parent).unwrap();
        fs::write(root.join(".semctx/config.json"), "fixture configuration").unwrap();
        fs::write(
            root.join(".semctx/semctx.db"),
            "fixture checkpointed database",
        )
        .unwrap();
        (temporary, root, parent)
    }

    #[test]
    fn protected_and_inside_aliases_are_never_report_destinations() {
        let (_temporary, root, _parent) = fixture();
        let real = root.join(".semctx/config.json");
        let alias = root.join(".SEMCTX/config.json");
        if let Ok(alias_inode) = alias.metadata() {
            assert_eq!(alias_inode.ino(), real.metadata().unwrap().ino());
        }
        assert!(Destination::observe(&root, &alias).is_none());
        assert!(Destination::observe(&root, &root.join("report.json")).is_none());
        assert_eq!(fs::read_to_string(real).unwrap(), "fixture configuration");
    }

    #[test]
    fn rejects_root_and_destination_parent_replaced_after_staging() {
        for replace_root in [true, false] {
            let (_temporary, root, parent) = fixture();
            let target = parent.join("report.json");
            let destination = Destination::observe(&root, &target).unwrap();
            let replaced = if replace_root { &root } else { &parent };
            let old = replaced.with_extension("before");
            let output = report_output::publish_observed(
                destination.parent.as_ref().unwrap().descriptor(),
                &target,
                b"report",
                None,
                || {
                    fs::rename(replaced, &old).unwrap();
                    fs::create_dir(replaced).unwrap();
                    if replace_root {
                        fs::create_dir(root.join(".semctx")).unwrap();
                        fs::write(root.join(".semctx/config.json"), "fixture configuration")
                            .unwrap();
                    }
                    if destination.paths_match() {
                        return Ok(());
                    }
                    Err(io::Error::other("anchored path changed"))
                },
            );
            assert!(
                matches!(output, Err(ObservedPublicationError::BeforePublication(OutputError::Io(error))) if error.to_string() == "anchored path changed")
            );
            assert!(!target.exists());
            if !replace_root {
                assert_eq!(fs::read_dir(old).unwrap().count(), 0);
            }
            assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
        }
    }

    #[test]
    fn rechecks_database_identity_and_checkpoint_journals() {
        let (_temporary, root, parent) = fixture();
        let destination = Destination::observe(&root, &parent.join("report.json")).unwrap();
        let workspace = root.join(".semctx");
        assert!(destination.database.current(&destination.workspace));
        for name in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            let path = workspace.join(name);
            fs::write(&path, []).unwrap();
            assert!(!destination.database.current(&destination.workspace));
            fs::remove_file(path).unwrap();
        }
        let database = workspace.join("semctx.db");
        let before = fs::read(&database).unwrap();
        fs::rename(&database, workspace.join("original.db")).unwrap();
        fs::write(&database, before).unwrap();
        assert!(!destination.database.current(&destination.workspace));
    }

    #[test]
    fn refuses_new_sql_input_discovered_after_staging() {
        let (_temporary, root, parent) = fixture();
        let target = parent.join("report.json");
        let destination = Destination::observe(&root, &target).unwrap();
        let sql = "CREATE TABLE account (id integer);\n";
        fs::write(root.join("schema.sql"), sql).unwrap();
        let retained = json!({
            "files":[{"relPath":"schema.sql","role":"migration","language":null,"content":sql}],
            "candidates":[{"relPath":"schema.sql","language":"sql","selectionDecision":"selected","reason":"SELECTED"}],
        });
        assert!(local_sql_inputs_match(&root, &retained));
        let result = report_output::publish_observed(
            destination.parent.as_ref().unwrap().descriptor(),
            &target,
            b"report",
            None,
            || {
                fs::write(root.join("next.sql"), "CREATE TABLE item (id integer);\n").unwrap();
                if local_sql_inputs_match(&root, &retained) {
                    return Ok(());
                }
                Err(io::Error::other("SQL inventory changed after staging"))
            },
        );
        assert!(
            matches!(result, Err(ObservedPublicationError::BeforePublication(OutputError::Io(error))) if error.to_string() == "SQL inventory changed after staging")
        );
        assert!(!target.exists());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
        assert!(root.join("next.sql").exists());
    }

    #[test]
    fn preserves_output_that_appears_after_staging() {
        let (_temporary, root, parent) = fixture();
        let target = parent.join("report.json");
        let destination = Destination::observe(&root, &target).unwrap();
        let output = report_output::publish_observed(
            destination.parent.as_ref().unwrap().descriptor(),
            &target,
            b"report",
            None,
            || {
                fs::write(&target, b"concurrent report").unwrap();
                Ok(())
            },
        );
        assert!(
            matches!(output, Err(ObservedPublicationError::BeforePublication(OutputError::Io(error))) if error.kind() == io::ErrorKind::Other)
        );
        assert_eq!(fs::read(target).unwrap(), b"concurrent report");
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    }
}
