use super::{Directory, directory_id, require_single_link};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};

type Membership = BTreeMap<String, BTreeSet<String>>;

pub(in crate::capture) struct Dependencies {
    directories: BTreeMap<String, Directory>,
    membership: Membership,
    files: BTreeMap<String, File>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn parent_and_name(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn register(path: &str, spellings: &mut BTreeSet<String>) -> io::Result<()> {
    if path.len() > 1024
        || path.split('/').count() > 32
        || (path != "node_modules" && !path.starts_with("node_modules/"))
        || !path.is_ascii()
        || !spellings.insert(path.to_ascii_lowercase())
    {
        return Err(invalid(format!("unsupported dependency path: {path}")));
    }
    for component in path.split('/') {
        super::checked_component(component)?;
    }
    Ok(())
}

fn compiler_input(path: &str) -> bool {
    [
        "/package.json",
        "/tsconfig.json",
        ".d.ts",
        ".d.mts",
        ".d.cts",
    ]
    .iter()
    .any(|suffix| path.ends_with(suffix))
}

impl Dependencies {
    pub(in crate::capture) fn capture(
        root: &Directory,
        metadata: &Value,
    ) -> io::Result<(Self, Value)> {
        let directories = metadata["directories"]
            .as_array()
            .filter(|paths| paths.len() <= 4096)
            .ok_or_else(|| invalid("invalid flat dependency directories"))?;
        let files = metadata["files"]
            .as_object()
            .filter(|paths| paths.len() <= 4096)
            .ok_or_else(|| invalid("invalid flat dependency files"))?;
        let mut membership = Membership::new();
        let mut spellings = BTreeSet::new();
        let mut directory_paths = BTreeSet::new();
        for path in directories {
            let path = path
                .as_str()
                .ok_or_else(|| invalid("invalid directory path"))?;
            register(path, &mut spellings)?;
            directory_paths.insert(path);
            membership.entry(path.to_owned()).or_default();
        }
        if !directory_paths.contains("node_modules") {
            return Err(invalid("missing dependency root in inventory"));
        }
        for path in directory_paths
            .iter()
            .copied()
            .filter(|path| *path != "node_modules")
        {
            let (parent, name) = parent_and_name(path);
            membership
                .get_mut(parent)
                .ok_or_else(|| invalid("missing dependency parent"))?
                .insert(name.to_owned());
        }
        let mut remaining = 64 * 1024 * 1024u64;
        for (path, receipt) in files {
            register(path, &mut spellings)?;
            let (parent, name) = parent_and_name(path);
            membership
                .get_mut(parent)
                .ok_or_else(|| invalid("missing dependency file parent"))?
                .insert(name.to_owned());
            let bytes = receipt[0]
                .as_u64()
                .filter(|size| *size <= 12 * 1024 * 1024)
                .ok_or_else(|| invalid("invalid dependency size"))?;
            remaining = remaining
                .checked_sub(bytes)
                .ok_or_else(|| invalid("dependency inventory byte limit"))?;
        }
        let mut retained = BTreeMap::new();
        for path in directory_paths {
            let (parent, name) = parent_and_name(path);
            let parent = if parent.is_empty() {
                root
            } else {
                retained
                    .get(parent)
                    .ok_or_else(|| invalid("missing held dependency parent"))?
            };
            let directory = parent.child(name).map_err(|error| {
                invalid(format!("dependency directory refused: {path}: {error}"))
            })?;
            check_membership(&directory, &membership[path], path)?;
            retained.insert(path.to_owned(), directory);
        }

        let mut opened = BTreeMap::new();
        let mut contents = BTreeMap::new();
        for (path, receipt) in files {
            let (parent, name) = parent_and_name(path);
            let file = retained[parent].read_file(name)?;
            require_single_link(&file)?;
            let length = receipt[0]
                .as_u64()
                .ok_or_else(|| invalid("invalid member length"))?;
            let mut bytes = Vec::new();
            (&file).take(length + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 != length
                || receipt[1].as_str() != Some(format!("{:x}", Sha256::digest(&bytes)).as_str())
            {
                return Err(invalid(format!("dependency bytes differ: {path}")));
            }
            if compiler_input(path) {
                contents.insert(
                    path.as_str(),
                    String::from_utf8(bytes).map_err(io::Error::other)?,
                );
            }
            opened.insert(path.to_owned(), file);
        }
        Ok((
            Self {
                directories: retained,
                membership,
                files: opened,
            },
            serde_json::json!(contents),
        ))
    }

    #[cfg(feature = "windows-v8-publication-preview")]
    pub(in crate::capture) fn verify_probes(
        &self,
        calls: &Value,
        reported_reads: &Value,
        compiler_contents: &Value,
    ) -> io::Result<()> {
        let calls = calls
            .as_array()
            .filter(|calls| !calls.is_empty() && calls.len() <= 16_384)
            .ok_or_else(|| invalid("invalid Windows dependency probe list"))?;
        let contents = compiler_contents
            .as_object()
            .ok_or_else(|| invalid("missing Windows compiler dependency contents"))?;
        let mut operations = BTreeSet::new();
        let mut reads = BTreeSet::new();
        for row in calls {
            let triple = row
                .as_array()
                .ok_or_else(|| invalid("invalid Windows dependency probe"))?;
            let [op, name, outcome] = triple.as_slice() else {
                return Err(invalid("invalid Windows dependency probe"));
            };
            let op = op
                .as_str()
                .ok_or_else(|| invalid("invalid Windows dependency operation"))?;
            let name = name
                .as_str()
                .filter(|path| {
                    path.len() <= 1024
                        && path.is_ascii()
                        && (*path == "node_modules" || path.starts_with("node_modules/"))
                })
                .ok_or_else(|| invalid("invalid Windows dependency probe path"))?;
            for component in name.split('/') {
                super::checked_component(component)?;
            }
            if !operations.insert((op, name)) {
                return Err(invalid("duplicate Windows dependency probe"));
            }
            let file = self.files.contains_key(name);
            let dir = self.directories.contains_key(name);
            let valid = match op {
                "fileExists" => outcome == file,
                "directoryExists" => outcome == dir,
                "realpath" => (file || dir) && outcome == name,
                "readFile" => match contents.get(name).and_then(Value::as_str) {
                    Some(text) if file => {
                        reads.insert(name);
                        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                        outcome.as_str()
                            == Some(format!("{:x}", Sha256::digest(text.as_bytes())).as_str())
                    }
                    None if !file => outcome.is_null(),
                    _ => false,
                },
                _ => false,
            };
            if !valid {
                return Err(invalid(format!(
                    "Windows dependency probe differs from retained inputs: {op} {name}"
                )));
            }
        }
        if reported_reads != &serde_json::json!(reads) {
            return Err(invalid(
                "Windows dependency reads differ from the retained probe set",
            ));
        }
        Ok(())
    }

    pub(in crate::capture) fn revalidate(&self, root: &Directory) -> io::Result<()> {
        for (path, directory) in &self.directories {
            let (parent, name) = parent_and_name(path);
            let parent = if parent.is_empty() {
                root
            } else {
                &self.directories[parent]
            };
            if parent.child(name)?.identity()? != directory.identity()? {
                return Err(invalid(format!(
                    "dependency directory identity changed: {path}"
                )));
            }
            check_membership(directory, &self.membership[path], path)?;
        }
        for (path, file) in &self.files {
            let (parent, name) = parent_and_name(path);
            let current = self.directories[parent].read_file(name)?;
            require_single_link(&current)?;
            if directory_id(&current)? != directory_id(file)? {
                return Err(invalid(format!("dependency file identity changed: {path}")));
            }
        }
        Ok(())
    }
}

fn check_membership(
    directory: &Directory,
    expected: &BTreeSet<String>,
    path: &str,
) -> io::Result<()> {
    let names = directory
        .entries()?
        .take(expected.len() + 1)
        .collect::<io::Result<BTreeSet<_>>>()?;
    if names != *expected {
        return Err(invalid(format!("dependency membership differs: {path}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn retained_member_cannot_be_renamed_and_new_names_invalidate_capture() {
        let sandbox = tempfile::tempdir().unwrap();
        let absolute =
            super::super::ordinary_disk_path(&sandbox.path().canonicalize().unwrap()).unwrap();
        let (_, directory) = super::super::open_root(&absolute).unwrap();
        let tree = absolute.join("node_modules");
        fs::create_dir(&tree).unwrap();
        let path = tree.join("index.d.ts");
        fs::write(&path, "export {};").unwrap();
        let metadata = serde_json::json!({
            "directories":["node_modules"],
            "files":{"node_modules/index.d.ts":[10, format!("{:x}", Sha256::digest(b"export {};"))]},
        });
        let (retained, contents) = Dependencies::capture(&directory, &metadata).unwrap();
        assert_eq!(contents["node_modules/index.d.ts"], "export {};");
        assert!(fs::rename(&path, tree.join("other.d.ts")).is_err());
        retained.revalidate(&directory).unwrap();
        fs::write(tree.join("other.d.ts"), "export {};").unwrap();
        assert_eq!(
            retained.revalidate(&directory).unwrap_err().to_string(),
            "dependency membership differs: node_modules"
        );
    }
}
