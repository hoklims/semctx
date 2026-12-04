use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootError {
    Invalid,
    Unavailable,
    Mismatch,
}

impl RootError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => "REPOSITORY_ROOT_INVALID",
            Self::Unavailable => "REPOSITORY_ROOT_UNAVAILABLE",
            Self::Mismatch => "REPOSITORY_ROOT_MISMATCH",
        }
    }
}

pub struct RepositoryRootResolver {
    bound_root: Option<PathBuf>,
}

impl RepositoryRootResolver {
    pub fn new(process_root: Option<&str>) -> Result<Self, RootError> {
        let bound_root = optional_process_root(process_root)
            .map(canonical_repository_root)
            .transpose()?;
        Ok(Self { bound_root })
    }

    pub fn current(&self) -> Option<&Path> {
        self.bound_root.as_deref()
    }

    pub fn resolve(&mut self, requested_root: &str) -> Result<&Path, RootError> {
        let requested_root = canonical_repository_root(requested_root)?;
        if let Some(bound_root) = self.current()
            && !same_repository_root(bound_root, &requested_root)
        {
            return Err(RootError::Mismatch);
        }
        Ok(self.bound_root.get_or_insert(requested_root))
    }
}

pub fn optional_process_root(raw: Option<&str>) -> Option<&str> {
    let value = raw?.trim_matches(ecmascript_trim_character);
    if value.is_empty() || starts_with_host_placeholder(value) {
        return None;
    }
    Some(value)
}

fn starts_with_host_placeholder(value: &str) -> bool {
    let Some((name, _)) = value
        .strip_prefix("${")
        .and_then(|value| value.split_once('}'))
    else {
        return false;
    };
    let mut name = name.bytes();
    name.next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && name.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn ecmascript_trim_character(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn canonical_repository_root(root: &str) -> Result<PathBuf, RootError> {
    let path = Path::new(root);
    if !path.has_root() {
        return Err(RootError::Invalid);
    }
    let canonical = path.canonicalize().map_err(|_| RootError::Unavailable)?;
    if canonical.to_str().is_none() {
        return Err(RootError::Unavailable);
    }
    normalize_canonical_path(canonical)
}

#[cfg(not(windows))]
fn normalize_canonical_path(path: PathBuf) -> Result<PathBuf, RootError> {
    Ok(path)
}

#[cfg(windows)]
fn normalize_canonical_path(path: PathBuf) -> Result<PathBuf, RootError> {
    use std::path::{Component, Prefix};

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Ok(path);
    };
    let mut normal = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", char::from(drive))),
        Prefix::VerbatimUNC(server, share) => {
            let server = server.to_str().ok_or(RootError::Unavailable)?;
            let share = share.to_str().ok_or(RootError::Unavailable)?;
            PathBuf::from(format!("\\\\{server}\\{share}\\"))
        }
        _ => return Ok(path),
    };
    for component in components {
        if let Component::Normal(name) = component {
            normal.push(name);
        }
    }
    Ok(normal)
}

#[cfg(not(windows))]
fn same_repository_root(bound: &Path, requested: &Path) -> bool {
    bound == requested
}

#[cfg(windows)]
fn same_repository_root(bound: &Path, requested: &Path) -> bool {
    bound.as_os_str().to_string_lossy().to_lowercase()
        == requested.as_os_str().to_string_lossy().to_lowercase()
}
