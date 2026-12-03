use std::collections::BTreeSet;

#[cfg(unix)]
pub(crate) use ordinary::{DIRECTORY_FLAGS, absent_entry, open_ordinary_path};

#[cfg(unix)]
mod ordinary {
    use rustix::fd::OwnedFd;
    use rustix::fs::{AtFlags, Mode, OFlags, open, openat, statat};
    use rustix::io::Errno;
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    use std::path::{Component, Path, PathBuf};

    pub(crate) const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    pub(crate) fn absent_entry(directory: &OwnedFd, name: &str) -> bool {
        is_absent(directory, name)
    }

    fn is_absent(directory: impl rustix::fd::AsFd, name: &str) -> bool {
        statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).is_err_and(|error| error == Errno::NOENT)
    }

    pub(crate) fn open_ordinary_path(
        path: &Path,
        leaf_flags: OFlags,
        absent_ancestor_entry: Option<&str>,
        mut observe: impl FnMut(&OsStr, Option<&File>) -> io::Result<()>,
    ) -> io::Result<Option<OwnedFd>> {
        let source = path
            .to_str()
            .ok_or_else(|| io::Error::other("non-UTF-8 path"))?;
        let normalized: PathBuf = path.components().collect();
        if !path.is_absolute()
            || path.parent().is_none()
            || normalized.as_os_str() != path.as_os_str()
            || source.contains('\\')
            || source.chars().any(char::is_control)
        {
            return Err(io::Error::other("expected an ordinary absolute path"));
        }
        let mut directory = File::from(open("/", DIRECTORY_FLAGS, Mode::empty())?);
        let mut components = path.components().skip(1).peekable();
        let mut depth = 0;
        while let Some(component) = components.next() {
            if absent_ancestor_entry
                .is_some_and(|name| depth >= 127 || !is_absent(&directory, name))
            {
                return Err(io::Error::other("unexpected ancestor entry"));
            }
            let Component::Normal(name) = component else {
                return Err(io::Error::other("invalid path component"));
            };
            let flags = if components.peek().is_some() {
                DIRECTORY_FLAGS
            } else {
                leaf_flags
            };
            match openat(&directory, name, flags, Mode::empty()) {
                Ok(next) => {
                    let next = File::from(next);
                    observe(name, Some(&next))?;
                    directory = next;
                }
                Err(Errno::NOENT) => {
                    observe(name, None)?;
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
            depth += 1;
        }
        if absent_ancestor_entry.is_some_and(|name| !is_absent(&directory, name)) {
            return Err(io::Error::other("unexpected endpoint entry"));
        }
        Ok(Some(directory.into()))
    }
}
pub(crate) fn unique_json_object_keys(bytes: &[u8]) -> Option<bool> {
    let mut objects = Vec::<Option<BTreeSet<String>>>::new();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'{' => objects.push(Some(BTreeSet::new())),
            b'[' => objects.push(None),
            b'}' | b']' => {
                objects.pop()?;
            }
            b'"' => {
                let start = index;
                index += 1;
                while *bytes.get(index)? != b'"' {
                    if bytes[index] == b'\\' {
                        index += 1;
                    }
                    index += 1;
                }
                let next = bytes[index + 1..]
                    .iter()
                    .find(|byte| !byte.is_ascii_whitespace());
                if next == Some(&b':') {
                    let key: String = serde_json::from_slice(&bytes[start..=index]).ok()?;
                    if !objects.last_mut()?.as_mut()?.insert(key) {
                        return Some(false);
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    Some(objects.is_empty())
}
