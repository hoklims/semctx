//! The graph records static imports but not every loader or re-export.
//! A committed range must neither count ignored worktree files as members
//! of the commit nor silently drop links that need a separate source scan.
use semctx_git_observation::{git_object_output, git_object_output_with_stdin};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

const MAX_TREE_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn tracked(
    root: &Path,
    head: &str,
    selected: &BTreeSet<&str>,
) -> Option<BTreeMap<String, String>> {
    let output = git_object_output(
        root,
        &["ls-tree", "-r", "-z", "--full-tree", head],
        MAX_TREE_BYTES,
    )
    .ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }
    let mut objects = BTreeMap::new();
    for row in std::str::from_utf8(&output.stdout)
        .ok()?
        .strip_suffix('\0')?
        .split('\0')
    {
        let (meta, path) = row.split_once('\t')?;
        if !selected.contains(path) {
            continue;
        }
        let (mode, oid) = meta.split_once(" blob ")?;
        if !matches!(mode, "100644" | "100755")
            || objects.insert(path.to_owned(), oid.to_owned()).is_some()
        {
            return None;
        }
    }
    (objects.len() == selected.len()).then_some(objects)
}

// Only the index can supply a positive link. The lexical checks are
// conservative exclusions: they never derive a target from a specifier.
fn check_module(text: &str, imports: &mut BTreeMap<usize, &str>) -> Option<()> {
    if text.contains("\\u") || text.contains(['\u{2028}', '\u{2029}']) {
        return None;
    }
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        // Triple-slash references affect the compiler's inputs without
        // appearing as static imports in the repository graph.
        if line
            .split_once("///")
            .is_some_and(|(_, body)| body.trim_start().starts_with('<'))
        {
            return None;
        }
        // A module augmentation can extend this type without importing it.
        let mut keywords = line
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$'))
            .filter(|s| matches!(*s, "export" | "import" | "require" | "declare"));
        match (keywords.next(), keywords.next()) {
            (None, None) => (),
            (Some("export"), None) => {
                let mut words = line.split_ascii_whitespace();
                if words.next() != Some("export") {
                    return None;
                }
                match words.next()? {
                    "type"
                        if words
                            .next()?
                            .starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$')) => {
                    }
                    "interface" | "const" | "let" | "var" | "enum" | "class" | "function"
                    | "async" | "default" => (),
                    _ => return None,
                }
            }
            (Some("import"), None) => {
                let clause = line.strip_prefix("import")?.trim_start();
                let bindings = clause.strip_prefix("type ").unwrap_or(clause).trim_start();
                if !bindings.starts_with('{') {
                    return None;
                }
                let specifier = imports.remove(&(n + 1))?;
                let tail = bindings
                    .split_once('}')?
                    .1
                    .trim_start()
                    .strip_prefix("from")?
                    .trim();
                let literal = tail.strip_suffix(';').unwrap_or(tail).trim_end();
                if literal != format!("'{specifier}'") && literal != format!("\"{specifier}\"") {
                    return None;
                }
            }
            _ => return None,
        }
    }
    imports.is_empty().then_some(())
}

pub(super) fn require_static_links(
    root: &Path,
    objects: &BTreeMap<String, String>,
    graph: &Value,
) -> Option<()> {
    let mut links = BTreeMap::<&str, BTreeMap<usize, &str>>::new();
    for edge in graph["edges"]
        .as_array()?
        .iter()
        .filter(|e| e["kind"] == "imports")
    {
        let specifier = edge["metadata"]["specifier"].as_str()?;
        for site in edge["evidence"].as_array()? {
            let path = site["filePath"].as_str()?;
            let line = usize::try_from(site["startLine"].as_u64()?).ok()?;
            if links
                .entry(path)
                .or_default()
                .insert(line, specifier)
                .is_some()
            {
                return None;
            }
        }
    }
    // A single, bounded local read. No checkout filters and no per-file
    // subprocesses for the modules that have not changed.
    let mut input = Vec::new();
    for oid in objects.values() {
        input.extend_from_slice(oid.as_bytes());
        input.push(b'\n');
    }
    let output = git_object_output_with_stdin(
        root,
        &["cat-file", "--batch"],
        input,
        Duration::from_secs(30),
        MAX_TREE_BYTES,
    )
    .ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }
    let mut bytes = output.stdout.as_slice();
    for (path, oid) in objects {
        let newline = bytes.iter().position(|&b| b == b'\n')?;
        let header = std::str::from_utf8(&bytes[..newline]).ok()?;
        let size = header
            .strip_prefix(oid.as_str())?
            .strip_prefix(" blob ")?
            .parse::<usize>()
            .ok()?;
        let (source, tail) = bytes[newline + 1..].split_at_checked(size)?;
        bytes = tail.strip_prefix(b"\n")?;
        let mut expected = links.remove(path.as_str()).unwrap_or_default();
        check_module(std::str::from_utf8(source).ok()?, &mut expected)?;
    }
    (links.is_empty() && bytes.is_empty()).then_some(())
}
