use crate::identity::slugify;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

const LEGACY_IGNORED: &[&str] = &[
    "node_modules",
    ".git",
    ".semctx",
    "dist",
    "build",
    "coverage",
    ".turbo",
    ".next",
];
const LEGACY_EXCLUDED_SUBSTRINGS: &[&str] =
    &["node_modules", "dist", ".semctx", ".git", "coverage"];
const JS_WHITESPACE: &str =
    r"[\u0009-\u000D\u0020\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexedLanguage {
    Markdown,
    Sql,
}

impl IndexedLanguage {
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        match path.rsplit_once('.')?.1 {
            "md" | "mdx" => Some(Self::Markdown),
            "sql" => Some(Self::Sql),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Sql => "sql",
        }
    }

    pub(crate) fn file_role(self) -> &'static str {
        match self {
            Self::Markdown => "document",
            Self::Sql => "migration",
        }
    }

    pub(crate) fn evidence_kind(self) -> &'static str {
        match self {
            Self::Markdown => "document",
            Self::Sql => "code",
        }
    }
}

pub(crate) fn document_metadata(metadata: &Map<String, Value>) -> Option<Map<String, Value>> {
    let kind = metadata
        .get("type")?
        .as_str()
        .filter(|kind| *kind != "adr")?;
    if metadata.get("deprecated") != Some(&Value::Bool(false))
        || metadata.len() != 2 + usize::from(metadata.contains_key("status"))
    {
        return None;
    }
    let mut output = Map::from_iter([
        ("type".to_owned(), json!(kind)),
        ("deprecated".to_owned(), Value::Bool(false)),
    ]);
    if let Some(status) = metadata.get("status") {
        let status = status.as_str().filter(|status| *status != "deprecated")?;
        output.insert("status".to_owned(), json!(status));
    }
    Some(output)
}

pub(crate) enum Refusal {
    Unsupported,
    File(io::Error),
    Conflict(String),
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}

pub(crate) fn legacy_excluded_path(relative: &str) -> bool {
    LEGACY_EXCLUDED_SUBSTRINGS
        .iter()
        .any(|needle| relative.contains(needle))
}

pub(crate) fn discover(
    root: &Path,
    directory: &Path,
    paths: &mut Vec<String>,
) -> Result<(), Refusal> {
    let mut remaining = usize::MAX;
    if walk_until_typescript(root, directory, paths, &mut remaining)? {
        return Err(Refusal::Unsupported);
    }
    Ok(())
}

/// A positive observation rules out the legacy SQL reader. A short scan,
/// an unreadable entry or an unsupported layout cannot establish that.
pub fn legacy_sql_excluded_by_typescript(root: &Path) -> bool {
    let mut remaining = 256;
    matches!(
        walk_until_typescript(root, root, &mut Vec::new(), &mut remaining),
        Ok(true)
    )
}

fn walk_until_typescript(
    root: &Path,
    directory: &Path,
    paths: &mut Vec<String>,
    remaining: &mut usize,
) -> Result<bool, Refusal> {
    for entry in fs::read_dir(directory)? {
        *remaining = remaining.checked_sub(1).ok_or(Refusal::Unsupported)?;
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or(Refusal::Unsupported)?;
        if LEGACY_IGNORED.contains(&name) {
            continue;
        }
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(|_| Refusal::Unsupported)?;
        let relative: Vec<&str> = relative
            .components()
            .map(|component| match component {
                std::path::Component::Normal(part) => {
                    part.to_str().filter(|part| !part.contains('\\'))
                }
                _ => None,
            })
            .collect::<Option<_>>()
            .ok_or(Refusal::Unsupported)?;
        let relative = relative.join("/");
        if legacy_excluded_path(&relative) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(Refusal::Unsupported);
        }
        if kind.is_dir() {
            match fs::symlink_metadata(path.join(".git")) {
                Ok(marker) if marker.is_file() || marker.is_symlink() => continue,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if walk_until_typescript(root, &path, paths, remaining)? {
                return Ok(true);
            }
        } else if kind.is_file() {
            if [".ts", ".tsx", ".mts", ".cts"]
                .iter()
                .any(|suffix| name.ends_with(suffix))
            {
                return Ok(true);
            }
            paths.push(relative);
        }
    }
    Ok(false)
}

fn sql_regex(pattern: &str) -> Regex {
    Regex::new(&pattern.replace("<ws>", JS_WHITESPACE)).expect("constant legacy SQL expression")
}

fn evidence(path: &str, line: usize) -> Value {
    json!([{ "filePath": path, "sourceKind": "code", "startLine": line }])
}

fn add_edge(facts: &mut Vec<Value>, kind: &str, from: &str, to: &str, evidence: &Value) {
    facts.push(json!({
        "evidence": evidence, "factType": "edge", "from": from, "kind": kind, "metadata": {},
        "ordinal": facts.len() + 1, "to": to
    }));
}

pub(crate) fn discover_facts(root: &Path) -> Result<Value, Refusal> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(Refusal::Unsupported);
    }
    let leaf = root
        .file_name()
        .and_then(|leaf| leaf.to_str())
        .ok_or(Refusal::Unsupported)?;
    let mut paths = Vec::new();
    discover(root, root, &mut paths)?;
    paths.retain(|path| IndexedLanguage::for_path(path).is_some());
    paths.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let files = paths.iter().map(|path| {
        let contents = fs::read(root.join(path))?;
        Ok((
            path.as_str(),
            String::from_utf8_lossy(&contents).into_owned(),
        ))
    });
    extract(leaf, files)
}

pub(crate) fn ordinary_document_facts(
    path: &str,
    content: &str,
    repository_id: &str,
    first_ordinal: usize,
) -> Result<Vec<Value>, Refusal> {
    let facts = semctx_markdown_index::document_facts(path, content, repository_id, first_ordinal);
    if !matches!(
        facts.as_slice(),
        [node, _] if node["metadata"]["deprecated"] == false
    ) {
        return Err(Refusal::Unsupported);
    }
    Ok(facts)
}

pub(crate) fn extract<'a>(
    leaf: &str,
    files: impl IntoIterator<Item = Result<(&'a str, String), Refusal>>,
) -> Result<Value, Refusal> {
    let repository_id = format!("repo:{}", slugify(leaf));
    let tables = sql_regex(
        r#"(?i-u:create)<ws>+(?i-u:table)<ws>+(?:(?i-u:if)<ws>+(?i-u:not)<ws>+(?i-u:exists)<ws>+)?["'\x60]?([A-Za-z0-9_]+)["'\x60]?"#,
    );
    let constraint = sql_regex(
        r"--<ws>*(?i-u:@constraint)[ \t]+([A-Za-z0-9][A-Za-z0-9_-]*)[ \t]*(?::[ \t]*([^\r\n]*))?",
    );
    let trim = sql_regex(r"^<ws>+|<ws>+$");
    let files = files.into_iter().collect::<Result<Vec<_>, _>>()?;
    let mut facts = Vec::new();
    let mut invariant_names = BTreeMap::<String, String>::new();
    if files
        .iter()
        .any(|(path, _)| IndexedLanguage::for_path(path).is_none())
    {
        return Err(Refusal::Unsupported);
    }
    let paths = files.iter().map(|(path, _)| *path).collect::<Vec<_>>();
    for (path, content) in files
        .iter()
        .filter(|(path, _)| IndexedLanguage::for_path(path) == Some(IndexedLanguage::Markdown))
    {
        let documents = ordinary_document_facts(path, content, &repository_id, facts.len() + 1)?;
        facts.extend(documents);
    }
    for (path, content) in files
        .iter()
        .filter(|(path, _)| IndexedLanguage::for_path(path) == Some(IndexedLanguage::Sql))
    {
        let id = format!("mig:{path}");
        let tables = tables
            .captures_iter(content)
            .map(|capture| capture.get(1).expect("mandatory table").as_str())
            .collect::<Vec<_>>()
            .join(",");
        let file_evidence = evidence(path, 1);
        facts.push(json!({
            "evidence": file_evidence, "factType": "node", "filePath": path, "id": id, "kind": "migration",
            "metadata": { "tables": tables }, "name": path.rsplit('/').next(), "ordinal": facts.len() + 1, "tags": []
        }));
        add_edge(
            &mut facts,
            "belongs_to",
            &id,
            &repository_id,
            &file_evidence,
        );
        for (line, text) in content.split('\n').enumerate() {
            let Some(capture) = constraint.captures(text.strip_suffix('\r').unwrap_or(text)) else {
                continue;
            };
            let name = &capture[1];
            let invariant = format!("inv:{}", slugify(name));
            let existing = invariant_names
                .entry(invariant.clone())
                .or_insert_with(|| name.to_owned());
            if existing != name {
                return Err(Refusal::Conflict(invariant));
            }
            let statement = capture
                .get(2)
                .map(|statement| trim.replace_all(statement.as_str(), ""));
            let metadata = match statement {
                Some(statement) if !statement.is_empty() => json!({ "statement": statement }),
                _ => json!({}),
            };
            let constraint_evidence = evidence(path, line + 1);
            facts.push(json!({
                "evidence": constraint_evidence, "factType": "node", "id": invariant, "kind": "invariant",
                "metadata": metadata, "name": name, "ordinal": facts.len() + 1, "tags": ["from-migration"]
            }));
            add_edge(
                &mut facts,
                "related_to",
                &id,
                &invariant,
                &constraint_evidence,
            );
        }
    }
    Ok(json!({ "facts": facts, "paths": paths }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_hint_requires_a_file_rejected_by_ordinary_sql_discovery() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for folder in ["src", "node_modules", "dist", "nested", "empty.ts"] {
            fs::create_dir(root.join(folder))?;
        }
        fs::write(root.join("nested/.git"), "gitdir: elsewhere")?;
        for path in [
            "node_modules/x.ts",
            "dist/x.tsx",
            "nested/x.mts",
            "src/x.js",
            "001.sql",
        ] {
            fs::write(root.join(path), "")?;
        }
        assert!(!legacy_sql_excluded_by_typescript(root));
        let mut files = Vec::new();
        assert!(discover(root, root, &mut files).is_ok());
        files.sort();
        assert_eq!(files, ["001.sql", "src/x.js"]);
        for extension in ["ts", "tsx", "mts", "cts"] {
            let path = root.join(format!("src/value.{extension}"));
            fs::write(&path, "export const x = 1;")?;
            assert!(legacy_sql_excluded_by_typescript(root));
            assert!(matches!(
                discover(root, root, &mut Vec::new()),
                Err(Refusal::Unsupported)
            ));
            fs::remove_file(path)?;
            assert!(!legacy_sql_excluded_by_typescript(root));
        }
        Ok(())
    }

    #[test]
    fn incomplete_discovery_is_not_a_typescript_witness() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(!legacy_sql_excluded_by_typescript(&root.join("missing")));
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("src/example.ts"), "")?;
        let mut remaining = 1;
        assert!(matches!(
            walk_until_typescript(root, root, &mut Vec::new(), &mut remaining),
            Err(Refusal::Unsupported)
        ));
        assert!(legacy_sql_excluded_by_typescript(root));
        Ok(())
    }
}
