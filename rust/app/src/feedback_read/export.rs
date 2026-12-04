use super::{Outcome, OwnedFd};
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node};
use crate::report_output::{self, OutputError};
use rustix::fs::{AtFlags, fstat, statat};
use rustix::io::Errno;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::{fs, io};

pub(super) struct OutsideDestination {
    path: PathBuf,
    repository: OwnedFd,
    directories: Vec<OwnedFd>,
}

impl OutsideDestination {
    pub(super) fn prepare(root: &Path, output: &str) -> io::Result<Self> {
        let path = report_output::absolute(Path::new(output))?;
        let unsupported =
            || io::Error::other("expected an ordinary fresh feedback export destination");
        let parent = path.parent().ok_or_else(unsupported)?;
        let name = path.file_name().ok_or_else(unsupported)?;
        let repository = open_nofollow_directory_chain(&fs::canonicalize(root)?)?
            .pop()
            .ok_or_else(unsupported)?;
        let repository_id = fstat(&repository)?;
        let directories = open_nofollow_directory_chain(parent)?;
        for directory in &directories {
            if same_node(&fstat(directory)?, &repository_id) {
                return Err(unsupported());
            }
        }
        let directory = directories.last().ok_or_else(unsupported)?;
        if !matches!(
            statat(directory, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        ) {
            return Err(unsupported());
        }
        Ok(Self {
            path,
            repository,
            directories,
        })
    }

    pub(super) fn publish(self, repository: &OwnedFd, serialized: String) -> Option<Outcome> {
        if !same_node(&fstat(&self.repository).ok()?, &fstat(repository).ok()?) {
            return None;
        }
        let current = open_nofollow_directory_chain(self.path.parent()?).ok()?;
        if current.len() != self.directories.len() {
            return None;
        }
        for (original, observed) in self.directories.iter().zip(&current) {
            if !same_node(&fstat(original).ok()?, &fstat(observed).ok()?) {
                return None;
            }
        }
        let report = format!("{serialized}\n");
        Some(
            match report_output::create_at(self.directories.last()?, &self.path, report.as_bytes())
            {
                Ok(()) => Outcome::success(serialized),
                Err(OutputError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let path = self.path.display().to_string();
                    Outcome::failure(
                        format!("[IO_ERROR] refusing to overwrite an existing file: {path}"),
                        Some(json!({"path": path})),
                    )
                }
                Err(OutputError::Linked(path)) => Outcome::failure(
                    format!(
                        "[IO_ERROR] refusing to write through an existing symlink: {}",
                        path.display()
                    ),
                    Some(json!({"path": self.path.to_str()?})),
                ),
                Err(OutputError::Io(error)) => Outcome::failure(
                    format!("[IO_ERROR] failed to write feedback export: {error}"),
                    None,
                ),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_export_after_the_outside_directory_moves_into_the_repository() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let root = base.join("repository");
        let outside = base.join("external");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let root_directory = open_nofollow_directory_chain(&root).unwrap().pop().unwrap();
        let dest =
            OutsideDestination::prepare(&root, outside.join("report.json").to_str().unwrap())
                .unwrap();
        let moved = root.join("moved");
        fs::rename(&outside, &moved).unwrap();
        fs::create_dir(&outside).unwrap();
        assert!(dest.publish(&root_directory, String::from("{}")).is_none());
        assert_eq!(fs::read_dir(moved).unwrap().count(), 0);
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}
