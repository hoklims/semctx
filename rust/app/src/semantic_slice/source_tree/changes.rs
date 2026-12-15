//! Locate a change in the captured versioned sources before editing it. The
//! active pointer may shadow that declaration in the read model.
use super::super::{ObservedModel, declaration, parse_document, scanned_blocks, values};
use serde_json::Value;
use std::io;
use std::path::Path;

pub(crate) struct ChangeSource<'a> {
    pub(crate) path: &'a str,
    pub(crate) text: &'a str,
    block: Value,
}

pub(crate) enum Pointer<'a> {
    Keep,
    Set(&'a str),
    Clear,
}

impl ObservedModel {
    pub(crate) fn change_source(&self, id: &str) -> Result<Option<ChangeSource<'_>>, String> {
        let mut found = None;
        for (path, text) in &self.inputs.versioned {
            for block in scanned_blocks(path, text).ok_or("cannot locate authored changes")? {
                if block["kind"] != "change" || block["id"] != id {
                    continue;
                }
                if found.is_some() {
                    return Err(format!("multiple versioned declarations for {id}"));
                }
                found = Some(ChangeSource { path, text, block });
            }
        }
        if let Some(source) = found.as_ref()
            && let Some(active) = self.active_change().filter(|item| item["id"] == id)
        {
            let mut authored =
                declaration(&source.block, source.path).ok_or("invalid change declaration")?;
            authored["sourceRefs"] = active["sourceRefs"].clone();
            if &authored != active {
                return Err(format!(
                    "active pointer differs from the versioned declaration for {id}"
                ));
            }
        }
        Ok(found)
    }

    pub(crate) fn publish_change(
        &self,
        root: &Path,
        relative: &str,
        replacement: &str,
        pointer: Pointer<'_>,
    ) -> io::Result<()> {
        let existing = self
            .inputs
            .versioned
            .iter()
            .find(|(path, _)| path == relative);
        let target = root.join(relative);
        let still_current = || self.still_matches(root);
        publish(
            root,
            &target,
            existing.map(|(_, text)| text.as_str()),
            Some(replacement),
            still_current,
        )?;
        let next = match pointer {
            Pointer::Keep => return Ok(()),
            Pointer::Set(text) => Some(text),
            Pointer::Clear => None,
        };
        // Require the same pointer and an unchanged model apart from our edit.
        let check = || {
            let Ok(mut inputs) = super::capture(root) else {
                return false;
            };
            let Some(index) = inputs
                .versioned
                .iter()
                .position(|(path, _)| path == relative)
            else {
                return false;
            };
            if inputs.versioned[index].1 != replacement {
                return false;
            }
            if let Some(prior) = existing {
                inputs.versioned[index].1.clone_from(&prior.1);
            } else {
                inputs.versioned.remove(index);
            }
            self.inputs == inputs
        };
        publish(
            root,
            &root.join(".semctx/working/active-change.sem"),
            self.inputs.active.as_deref(),
            next,
            check,
        )
        .map_err(|error| {
            io::Error::other(format!(
                "versioned change saved but active pointer not updated: {error}"
            ))
        })
    }
}

impl ChangeSource<'_> {
    pub(crate) fn update(&self, rendered: &str) -> Result<String, String> {
        let header = self.block["headerLine"]
            .as_u64()
            .ok_or("missing change header")? as usize;
        let last = values(&self.block, "fields")
            .filter_map(|field| field["line"].as_u64())
            .max()
            .ok_or("missing change fields")? as usize;
        let lines: Vec<_> = self.text.split_inclusive('\n').collect();
        let body = lines.get(header - 1..last).ok_or("invalid change span")?;
        if body.iter().any(|line| line.trim_start().starts_with('#')) {
            return Err("cannot safely rewrite a change containing embedded comments".to_owned());
        }
        let mut output = lines[..header - 1].concat();
        if body[0].ends_with("\r\n") {
            output.push_str(&rendered.replace('\n', "\r\n"));
        } else {
            output.push_str(rendered);
        }
        if !body.last().is_some_and(|line| line.ends_with('\n')) {
            output.truncate(output.trim_end_matches(['\r', '\n']).len());
        }
        output.extend(lines[last..].iter().copied());
        Ok(output)
    }

    pub(crate) fn close(&self, lifecycle: &str) -> Result<String, String> {
        let status = values(&self.block, "fields").find(|field| field["key"] == "status");
        let number = match status {
            Some(field) => &field["line"],
            None => &self.block["headerLine"],
        }
        .as_u64()
        .ok_or("missing lifecycle position")? as usize;
        let mut lines = self.text.split_inclusive('\n');
        let mut output = lines.by_ref().take(number - 1).collect::<String>();
        let line = lines.next().ok_or("invalid lifecycle position")?;
        if let Some(field) = status {
            let value = field["value"].as_str().ok_or("invalid lifecycle")?;
            let before = line
                .trim_end()
                .strip_suffix(value)
                .filter(|prefix| prefix.trim() == "status:")
                .ok_or("cannot safely replace a non-scalar change status")?;
            output.push_str(before);
            output.push_str(lifecycle);
            output.push_str(&line[before.len() + value.len()..]);
        } else {
            let ending = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
            output.push_str(line);
            output.push_str(&format!("  status: {lifecycle}{ending}"));
        }
        output.extend(lines);
        let mut expected = declaration(&self.block, self.path).ok_or("invalid change")?;
        expected["lifecycle"] = Value::String(lifecycle.to_owned());
        if !parse_document(self.path, &output).is_some_and(|rows| {
            rows.iter()
                .any(|(change, item)| *change && item == &expected)
        }) {
            return Err("cannot preserve the authored change while closing it".to_owned());
        }
        Ok(output)
    }
}

fn changed() -> io::Error {
    io::Error::other("change inputs changed during publication")
}

#[cfg(unix)]
fn publish(
    _root: &Path,
    target: &Path,
    prior: Option<&str>,
    contents: Option<&str>,
    current: impl Fn() -> bool,
) -> io::Result<()> {
    use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};
    use crate::report_output::{ReportIncumbent, publish_observed};
    use rustix::fs::{AtFlags, fstat, statat, unlinkat};
    let parent = target.parent().ok_or_else(changed)?;
    let name = target.file_name().ok_or_else(changed)?;
    let directory = open_nofollow_directory_chain(parent)?
        .pop()
        .ok_or_else(changed)?;
    let check = || {
        let now = open_nofollow_directory_chain(parent)?
            .pop()
            .ok_or_else(changed)?;
        if !current() || !same_node(&fstat(&now)?, &fstat(&directory)?) {
            return Err(changed());
        }
        Ok(())
    };
    let original = prior
        .map(|_| statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW))
        .transpose()?;
    let incumbent = original
        .as_ref()
        .map(|stat| ReportIncumbent::capture(&directory, name, *stat))
        .transpose()?;
    if let Some(contents) = contents {
        publish_observed(
            &directory,
            target,
            contents.as_bytes(),
            incumbent.as_ref(),
            check,
        )
        .map_err(|error| io::Error::other(format!("{error:?}")))
    } else {
        check()?;
        let now = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if !original.is_some_and(|before| same_snapshot(&before, &now)) {
            return Err(changed());
        }
        unlinkat(&directory, name, AtFlags::empty())?;
        Ok(())
    }
}

#[cfg(windows)]
fn publish(
    root: &Path,
    target: &Path,
    prior: Option<&str>,
    contents: Option<&str>,
    current: impl Fn() -> bool,
) -> io::Result<()> {
    use std::io::{Read, Write};
    let parent = target.parent().ok_or_else(changed)?;
    let directory = super::Directory::root(parent)?;
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(changed)?;
    if let Some(expected) = prior {
        let file = directory.file(name)?;
        let mut bytes = Vec::new();
        (&file)
            .take(super::MAX_SOURCE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes != expected.as_bytes() {
            return Err(changed());
        }
        let check = || {
            if !current() {
                return Err(changed());
            }
            // Hold the original against replacement until publication. Its
            // read-only sharing mode must be released before the rename.
            drop(file);
            Ok(())
        };
        if let Some(contents) = contents {
            crate::report_output::replace_checked(root, target, contents.as_bytes(), check)
                .map_err(|error| io::Error::other(format!("{error:?}")))
        } else {
            check()?;
            std::fs::remove_file(target)
        }
    } else {
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(contents.ok_or_else(changed)?.as_bytes())?;
        temp.as_file().sync_all()?;
        if !current() {
            return Err(changed());
        }
        temp.persist_noclobber(target)
            .map(|_| ())
            .map_err(|e| e.error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const BEFORE: &str = "change change.one\n  statement: Original\n  status: active\n";
    const OTHER: &str = "change change.two\n  statement: Concurrent\n  status: active\n";

    #[test]
    fn a_changed_pointer_stops_the_staged_rewrite() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let path = root.join(".semctx/semantic/contracts.sem");
        let pointer = root.join(".semctx/working/active-change.sem");
        for file in [&path, &pointer] {
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, BEFORE)?;
        }
        let observed = ObservedModel::read(&root).unwrap();
        let edit = BEFORE.replace("active", "superseded");
        let result = publish(&root, &path, Some(BEFORE), Some(&edit), || {
            fs::write(&pointer, OTHER).unwrap();
            observed.still_matches(&root)
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path)?, BEFORE);
        assert_eq!(fs::read_to_string(&pointer)?, OTHER);
        assert_eq!(fs::read_dir(path.parent().unwrap())?.count(), 1);
        Ok(())
    }

    #[test]
    fn initial_declaration_never_overwrites_a_concurrent_creator() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let path = root.join(".semctx/semantic/changes/change.one.sem");
        fs::create_dir_all(path.parent().unwrap())?;
        let result = publish(&root, &path, None, Some(BEFORE), || {
            fs::write(&path, OTHER).unwrap();
            true
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path)?, OTHER);
        assert_eq!(fs::read_dir(path.parent().unwrap())?.count(), 1);
        Ok(())
    }
}
