use std::collections::BTreeSet;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

use super::git_report_paths::declared_paths;
use crate::anchored_local_read::windows::{HeldRegular, read_bounded};
use crate::report_output::{OutputError, OutputParent};

pub(super) struct GitDirectories {
    checkout: OutputParent,
    control: OutputParent,
    common: OutputParent,
    objects: OutputParent,
}

impl GitDirectories {
    pub(super) fn capture(root: &Path) -> Result<Self, OutputError> {
        let checkout = OutputParent::open(root)?;
        let reported_checkout = git_path(root, &["rev-parse", "--show-toplevel"])?;
        if !checkout.same_directory(&OutputParent::open(&reported_checkout)?)? {
            return Err(ambiguous());
        }
        let control = git_path(root, &["rev-parse", "--absolute-git-dir"])?;
        let common = git_path(
            root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let objects = common.join("objects");
        let captured = Self {
            checkout,
            control: OutputParent::open(&control)?,
            common: OutputParent::open(&common)?,
            objects: OutputParent::open(&objects)?,
        };
        match std::fs::symlink_metadata(objects.join("info").join("alternates")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(captured),
            _ => Err(ambiguous()),
        }
    }

    pub(super) fn require_external(&self, destination: &OutputParent) -> Result<(), OutputError> {
        for protected in self.directories() {
            if destination.is_within(protected)? {
                return Err(
                    io::Error::other("verification report would change a Git directory").into(),
                );
            }
        }
        Ok(())
    }

    pub(super) fn require_current(&self, root: &Path) -> Result<(), OutputError> {
        let current = Self::capture(root)?;
        for (original, observed) in self.directories().into_iter().zip(current.directories()) {
            original.revalidate()?;
            if !original.same_directory(observed)? {
                return Err(ambiguous());
            }
        }
        Ok(())
    }

    pub(super) fn require_ordinary_git(&self, root: &Path) -> Result<(), OutputError> {
        let ordinary = OutputParent::open(&root.join(".git"))?;
        if !self.control.same_directory(&ordinary)? || !self.common.same_directory(&ordinary)? {
            return Err(ambiguous());
        }
        self.revalidate(root)
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<(), OutputError> {
        for directory in self.directories() {
            directory.revalidate()?;
        }
        for path in [".git/commondir", ".git/objects/info/alternates"] {
            match std::fs::symlink_metadata(root.join(path)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                _ => return Err(ambiguous()),
            }
        }
        Ok(())
    }

    fn directories(&self) -> [&OutputParent; 4] {
        [&self.checkout, &self.control, &self.common, &self.objects]
    }
}

pub(super) struct GitConfiguration {
    paths: BTreeSet<PathBuf>,
    inputs: Vec<(PathBuf, HeldGitInput)>,
}

enum HeldGitInput {
    Present { handle: HeldRegular, bytes: Vec<u8> },
    Missing(OutputParent),
}

impl GitConfiguration {
    pub(super) fn capture(root: &Path, destination: &OutputParent) -> Result<Self, OutputError> {
        let paths = Self::discover(root)?;
        let inputs = paths
            .iter()
            .map(|path| {
                let parent = existing_git_input_parent(path)?;
                if destination.same_directory(&parent)? {
                    return Err(
                        io::Error::other("verification report shares a Git input parent").into(),
                    );
                }
                let (directory, leaf) = input_address(path)?;
                let held = match std::fs::symlink_metadata(path) {
                    Ok(_) => HeldGitInput::Present {
                        handle: HeldRegular::open(directory, &[], leaf).map_err(|_| ambiguous())?,
                        bytes: config_bytes(directory, leaf)?,
                    },
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        HeldGitInput::Missing(parent)
                    }
                    Err(error) => return Err(error.into()),
                };
                Ok((path.clone(), held))
            })
            .collect::<Result<Vec<_>, OutputError>>()?;
        let captured = Self { paths, inputs };
        captured.require_git_current(root)?;
        captured.revalidate()?;
        Ok(captured)
    }

    pub(super) fn require_git_current(&self, root: &Path) -> Result<(), OutputError> {
        if Self::discover(root)? != self.paths {
            return Err(ambiguous());
        }
        Ok(())
    }

    pub(super) fn revalidate(&self) -> Result<(), OutputError> {
        for (path, held) in &self.inputs {
            match held {
                HeldGitInput::Present { handle, bytes } => {
                    let (directory, leaf) = input_address(path)?;
                    handle
                        .revalidate(directory, &[], leaf)
                        .map_err(|_| ambiguous())?;
                    if &config_bytes(directory, leaf)? != bytes {
                        return Err(ambiguous());
                    }
                }
                HeldGitInput::Missing(parent) => {
                    parent.revalidate()?;
                    match std::fs::symlink_metadata(path) {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                        _ => return Err(ambiguous()),
                    }
                }
            }
        }
        Ok(())
    }

    fn discover(root: &Path) -> Result<BTreeSet<PathBuf>, OutputError> {
        let mut paths = BTreeSet::from([
            resolve_path(root, Path::new(".git/config"))?,
            resolve_path(root, Path::new(".git/config.worktree"))?,
            resolve_path(root, Path::new(".git/info/attributes"))?,
            resolve_path(root, Path::new(".git/info/exclude"))?,
        ]);
        for path in implicit_git_input_paths(root)? {
            paths.insert(resolve_path(root, &path)?);
        }
        for declaration in declared_paths(root)? {
            if declaration.key.starts_with(b"includeif.") {
                return Err(ambiguous());
            }
            let (origin, path) = declared_input(root, &declaration)?;
            paths.insert(origin);
            paths.insert(path);
        }
        Ok(paths)
    }
}

fn input_address(path: &Path) -> Result<(&Path, &str), OutputError> {
    let directory = path.parent().ok_or_else(ambiguous)?;
    let leaf = path
        .file_name()
        .and_then(|leaf| leaf.to_str())
        .ok_or_else(ambiguous)?;
    Ok((directory, leaf))
}

fn config_bytes(directory: &Path, leaf: &str) -> Result<Vec<u8>, OutputError> {
    read_bounded(directory, &[], leaf, 1024 * 1024)
        .map_err(|_| ambiguous())?
        .ok_or_else(ambiguous)
}

fn git_path(root: &Path, args: &[&str]) -> Result<PathBuf, OutputError> {
    let output = semctx_git_observation::git_object_output(root, args, 4096)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(ambiguous());
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|_| ambiguous())?;
    let path = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .ok_or_else(ambiguous)?;
    if path.chars().any(char::is_control) || !Path::new(path).is_absolute() {
        return Err(ambiguous());
    }
    Ok(PathBuf::from(path))
}

#[cfg(test)]
fn require_external_to_declared_config(
    root: &Path,
    destination: &OutputParent,
) -> Result<(), OutputError> {
    for configured in declared_paths(root)? {
        let (_, declared) = declared_input(root, &configured)?;
        require_different_input_parent(destination, &declared)?;
    }
    Ok(())
}

fn declared_input(
    root: &Path,
    configured: &super::git_report_paths::GitPath,
) -> Result<(PathBuf, PathBuf), OutputError> {
    if std::str::from_utf8(&configured.key).is_err() {
        return Err(ambiguous());
    }
    let as_path = |bytes| {
        let path = std::str::from_utf8(bytes).map_err(|_| ambiguous())?;
        if path.chars().any(char::is_control) {
            return Err(ambiguous());
        }
        Ok(PathBuf::from(path))
    };
    let origin = as_path(&configured.origin)?;
    let value = as_path(&configured.value)?;
    let origin = resolve_path(root, &origin)?;
    let base = if configured.origin_relative() {
        origin.parent().ok_or_else(ambiguous)?
    } else {
        root
    };
    let declared = resolve_path(base, &value)?;
    Ok((origin, declared))
}

#[cfg(test)]
fn require_external_to_implicit_config(
    root: &Path,
    destination: &OutputParent,
) -> Result<(), OutputError> {
    for path in implicit_git_input_paths(root)? {
        require_different_input_parent(destination, &resolve_path(root, &path)?)?;
    }
    Ok(())
}

#[cfg(test)]
fn require_different_input_parent(
    destination: &OutputParent,
    path: &Path,
) -> Result<(), OutputError> {
    let input = existing_git_input_parent(path)?;
    if destination.same_directory(&input)? {
        return Err(io::Error::other("verification report shares a Git input parent").into());
    }
    Ok(())
}

fn implicit_git_input_paths(root: &Path) -> Result<Vec<PathBuf>, OutputError> {
    let mut paths = git_var_paths(root, "GIT_CONFIG_GLOBAL")?;
    let home = paths
        .iter()
        .find_map(|path| {
            let name = path.file_name()?.to_str()?;
            name.eq_ignore_ascii_case(".gitconfig")
                .then(|| path.parent())
                .flatten()
        })
        .ok_or_else(ambiguous)?;
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let home_xdg = xdg
        .as_ref()
        .map_or_else(|| home.join(".config"), PathBuf::clone)
        .join("git");
    paths.extend(["config", "attributes", "ignore"].map(|name| home_xdg.join(name)));
    if xdg.is_none()
        && let Some(appdata) = std::env::var_os("APPDATA").filter(|path| !path.is_empty())
    {
        let appdata = PathBuf::from(appdata).join("Git");
        paths.extend(["config", "attributes", "ignore"].map(|name| appdata.join(name)));
    }
    if let Some(programdata) = std::env::var_os("ProgramData").filter(|path| !path.is_empty()) {
        paths.push(PathBuf::from(programdata).join("Git").join("config"));
    }
    for variable in ["GIT_CONFIG_SYSTEM", "GIT_ATTR_SYSTEM", "GIT_ATTR_GLOBAL"] {
        paths.extend(git_var_paths(root, variable)?);
    }
    Ok(paths)
}

fn git_var_paths(root: &Path, variable: &str) -> Result<Vec<PathBuf>, OutputError> {
    let output = semctx_git_observation::git_object_output(root, &["var", variable], 16 * 1024)?;
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Ok(Vec::new());
    }
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(ambiguous());
    }
    let text = std::str::from_utf8(&output.stdout)
        .map_err(|_| ambiguous())?
        .strip_suffix('\n')
        .ok_or_else(ambiguous)?;
    let paths = text
        .split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() || line.chars().any(char::is_control) {
                return Err(ambiguous());
            }
            let path = PathBuf::from(line);
            if variable != "GIT_ATTR_GLOBAL" && !path.is_absolute() {
                return Err(ambiguous());
            }
            Ok(path)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let max_paths = if variable == "GIT_CONFIG_GLOBAL" {
        2
    } else {
        1
    };
    if paths.len() > max_paths {
        return Err(ambiguous());
    }
    Ok(paths)
}

pub(super) fn resolve_path(base: &Path, value: &Path) -> Result<PathBuf, OutputError> {
    if !value.is_absolute()
        && (value.has_root() || matches!(value.components().next(), Some(Component::Prefix(_))))
    {
        return Err(ambiguous());
    }
    let path = base.join(value);
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        || path.components().any(|component| match component {
            Component::ParentDir => true,
            Component::Normal(name) => !name.to_str().is_some_and(ordinary_component),
            _ => false,
        })
    {
        return Err(ambiguous());
    }
    Ok(path)
}

fn ordinary_component(name: &str) -> bool {
    if !name.is_ascii()
        || name.ends_with(['.', ' '])
        || name.contains([':', '*', '?', '<', '>', '|', '"'])
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
}

fn existing_git_input_parent(path: &Path) -> Result<OutputParent, OutputError> {
    let immediate = path.parent().ok_or_else(ambiguous)?;
    for directory in immediate.ancestors() {
        let parent = match OutputParent::open(directory) {
            Ok(parent) => parent,
            Err(OutputError::Io(error)) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if directory == immediate {
            match std::fs::symlink_metadata(path) {
                Ok(metadata)
                    if !metadata.is_file()
                        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 =>
                {
                    return Err(ambiguous());
                }
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
        parent.revalidate()?;
        return Ok(parent);
    }
    Err(ambiguous())
}

fn ambiguous() -> OutputError {
    io::Error::other("cannot establish Windows verification report Git directory boundary").into()
}

#[test]
fn windows_report_keeps_git_directories_out_of_an_external_destination() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let checkout = base.join("checkout");
    let metadata = base.join("git metadata");
    let outside = base.join("external reports");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let init = semctx_git_observation::git_object_output(
        &checkout,
        &[
            "init",
            "-q",
            "--template=",
            "--separate-git-dir",
            metadata.to_str().unwrap(),
            ".",
        ],
        4096,
    )
    .unwrap();
    assert!(init.status.success(), "{:?}", init.stderr);

    let held = GitDirectories::capture(&checkout).unwrap();
    let reports = OutputParent::open(&outside).unwrap();
    held.require_external(&reports).unwrap();
    for prohibited in [&checkout, &metadata, &metadata.join("objects")] {
        assert!(
            held.require_external(&OutputParent::open(prohibited).unwrap())
                .is_err()
        );
    }
    held.require_current(&checkout).unwrap();
    let alternates = metadata.join("objects").join("info").join("alternates");
    std::fs::write(&alternates, "").unwrap();
    assert!(held.require_current(&checkout).is_err());
}

#[test]
fn windows_report_keeps_potential_git_configuration_aliases_outside() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let base = Path::new(base.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let checkout = base.join("checkout");
    let inputs = base.join("config inputs");
    let sibling = base.join("reports");
    for directory in [&checkout, &inputs, &sibling] {
        std::fs::create_dir(directory).unwrap();
    }
    let git = |args: &[&str]| {
        let output = semctx_git_observation::git_object_output(&checkout, args, 4096).unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
    };
    git(&["init", "-q", "--template="]);
    let controlled = inputs.join("REPORT~1.JSO");
    let outside = OutputParent::open(&sibling).unwrap();
    let inside = OutputParent::open(&inputs).unwrap();
    for key in [
        "include.path",
        "includeIf.gitdir:/does-not-match/.path",
        "core.attributesFile",
        "core.excludesFile",
    ] {
        git(&[
            "config",
            "--local",
            "--add",
            key,
            controlled.to_str().unwrap(),
        ]);
        require_external_to_declared_config(&checkout, &outside).unwrap();
        let error = require_external_to_declared_config(&checkout, &inside).unwrap_err();
        assert!(matches!(error, OutputError::Io(error)
            if error.to_string() == "verification report shares a Git input parent"));
        git(&["config", "--local", "--unset-all", key]);
    }
}

#[test]
fn windows_report_accounts_for_implicit_git_input_parents() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let base = Path::new(base.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let checkout = base.join("checkout");
    let reports = base.join("reports");
    for directory in [&checkout, &reports] {
        std::fs::create_dir(directory).unwrap();
    }
    let output =
        semctx_git_observation::git_object_output(&checkout, &["init", "-q", "--template="], 4096)
            .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let global = git_var_paths(&checkout, "GIT_CONFIG_GLOBAL").unwrap();
    let user_config = global
        .iter()
        .find(|path| path.file_name().unwrap() == ".gitconfig")
        .unwrap();
    let held = existing_git_input_parent(user_config).unwrap();
    let error = require_external_to_implicit_config(&checkout, &held).unwrap_err();
    assert!(matches!(error, OutputError::Io(error)
        if error.to_string() == "verification report shares a Git input parent"));
    require_external_to_implicit_config(&checkout, &OutputParent::open(&reports).unwrap()).unwrap();
}

#[test]
fn windows_report_local_config_hold_blocks_an_evidence_invisible_rename() {
    use semctx_verification_state_native::capture_recordable_git_observation;

    let fixture = tempfile::tempdir().unwrap();
    let base = fixture.path().canonicalize().unwrap();
    let base = Path::new(base.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let root = base.join("checkout");
    let reports = base.join("reports");
    let prior = base.join("before");
    for directory in [&root, &reports, &prior] {
        std::fs::create_dir(directory).unwrap();
    }
    let git = |args: &[&str]| semctx_git_observation::git_object_output(&root, args, 4096).unwrap();
    assert!(git(&["init", "-q", "--template="]).status.success());
    std::fs::write(
        root.join("schema.sql"),
        b"CREATE TABLE account (id integer);\n",
    )
    .unwrap();
    assert!(git(&["add", "--", "schema.sql"]).status.success());
    assert!(
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "seed"
        ])
        .status
        .success()
    );
    let prior = prior.join("global-ignore");
    let report = reports.join("verification.json");
    let set = |path: &Path| {
        git(&[
            "config",
            "--local",
            "core.excludesfile",
            path.to_str().unwrap(),
        ])
    };
    assert!(set(&prior).status.success());
    let destination = OutputParent::open(&reports).unwrap();
    require_external_to_declared_config(&root, &destination).unwrap();
    let observed = capture_recordable_git_observation(&root).unwrap();

    let held = GitConfiguration::capture(&root, &destination).unwrap();
    let publication = destination.publish(&report, b"fixture", || {
        assert_eq!(std::fs::read_dir(&reports)?.count(), 1);
        let refused = set(&report);
        assert!(
            !refused.status.success(),
            "Git rewrote the held local config"
        );
        assert!(!refused.stderr.is_empty());
        assert!(!root.join(".git").join("config.lock").exists());
        require_external_to_declared_config(&root, &destination)?;
        assert_eq!(capture_recordable_git_observation(&root)?, observed);
        std::fs::write(&prior, "new optional Git input")?;
        held.revalidate()
    });
    let refused = publication.unwrap_err();
    assert!(matches!(refused, OutputError::Io(error)
        if error.to_string() == "cannot establish Windows verification report Git directory boundary"));
    assert_eq!(std::fs::read_dir(&reports).unwrap().count(), 0);
    assert_eq!(std::fs::read(&prior).unwrap(), b"new optional Git input");
    std::fs::remove_file(&prior).unwrap();
    held.revalidate().unwrap();
    drop(held);

    assert!(set(&report).status.success());
    assert_eq!(capture_recordable_git_observation(&root).unwrap(), observed);
    let refused = require_external_to_declared_config(&root, &destination).unwrap_err();
    assert!(matches!(refused, OutputError::Io(error)
        if error.to_string() == "verification report shares a Git input parent"));
    assert!(set(&prior).status.success());
    assert!(
        git(&[
            "config",
            "--local",
            "includeIf.onbranch:unrelated.path",
            prior.to_str().unwrap()
        ])
        .status
        .success()
    );
    assert!(GitConfiguration::capture(&root, &destination).is_err());
}
