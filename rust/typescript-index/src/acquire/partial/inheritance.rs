//! Resolve relative configuration inheritance only within the captured inventory.
//! TypeScript still diagnoses missing, invalid, cyclic and external references.
use super::*;

enum Candidate<'a> {
    Available(&'a str),
    Excluded,
    Ambiguous,
}

pub(super) fn capture<'a>(
    root: &Path,
    inputs: BTreeSet<&'a str>,
    known: &BTreeMap<&'a str, bool>,
    sensitive: bool,
    tree: &mut CapturedTree,
    limit: usize,
) -> Result<(), String> {
    let mut files = BTreeMap::new();
    for (&path, &excluded) in known {
        let lower = path.to_lowercase();
        if !lower.ends_with(".json") && !lower.ends_with(".jsonc") {
            continue;
        }
        let key = if sensitive { path.to_owned() } else { lower };
        // An unrelated JSON collision must not reject the entire inventory.
        files
            .entry(key)
            .and_modify(|candidate| *candidate = Candidate::Ambiguous)
            .or_insert(if excluded {
                Candidate::Excluded
            } else {
                Candidate::Available(path)
            });
    }
    let mut capture = ConfigCapture {
        root,
        sensitive,
        files,
        tree,
        limit,
        heights: BTreeMap::new(),
    };
    for path in inputs {
        let name = path.rsplit('/').next().unwrap_or(path);
        if compiler_configuration(name) && !name.eq_ignore_ascii_case("package.json") {
            capture.visit(path, 0)?;
        } else {
            capture.read(path)?;
        }
    }
    Ok(())
}

struct ConfigCapture<'a, 'b> {
    root: &'b Path,
    sensitive: bool,
    files: BTreeMap<String, Candidate<'a>>,
    tree: &'b mut CapturedTree,
    limit: usize,
    heights: BTreeMap<&'a str, Option<usize>>,
}

impl<'a> ConfigCapture<'a, '_> {
    fn read(&mut self, path: &str) -> Result<&str, String> {
        let full = self.root.join(path);
        let key = path_text(&full)?.replace('\\', "/");
        use std::collections::btree_map::Entry;
        let text = match self.tree.compiler_inputs.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                // Reject redirected ancestors as well as symlinks at the leaf.
                if normal_root(full.canonicalize().map_err(|e| e.to_string())?)? != full {
                    return Err("redirected compiler input".into());
                }
                let source = limited_file(self.root, &full, MAX_FILE_BYTES)?;
                self.tree.bytes += source.len();
                if self.tree.bytes > self.limit {
                    return Err("mixed compiler capture exceeds configured size limit".into());
                }
                entry.insert(source)
            }
        };
        Ok(text.as_str())
    }

    fn visit(&mut self, path: &'a str, depth: usize) -> Result<usize, String> {
        let seen = self.heights.get(path);
        let height = seen.copied().flatten().unwrap_or(0);
        if depth + height > MAX_DEPTH {
            return Err("compiler configuration inheritance exceeds depth limit".into());
        }
        // None marks an active path. Stop at a cycle, retaining the exact
        // bytes so the compiler can report its own circularity diagnostic.
        if seen.is_some() {
            return Ok(height);
        }
        self.heights.insert(path, None);
        let mut height = 0;
        for reference in parents(self.read(path)?) {
            if let Some(parent) = self.resolve(path, &reference)? {
                height = height.max(1 + self.visit(parent, depth + 1)?);
            }
        }
        self.heights.insert(path, Some(height));
        Ok(height)
    }

    fn resolve(&self, child: &str, reference: &str) -> Result<Option<&'a str>, String> {
        let relative = reference.replace('\\', "/");
        if !(relative.starts_with("./") || relative.starts_with("../")) {
            return Ok(None);
        }
        if matches!(relative.rsplit('/').next(), Some("" | "." | "..")) {
            return Ok(None);
        }
        let mut parts: Vec<_> = child.split('/').collect();
        parts.pop();
        for part in relative.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.pop().is_none() {
                        return Ok(None);
                    }
                }
                name => parts.push(name),
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        let mut target = parts.join("/");
        if !self.sensitive {
            target = target.to_lowercase();
        }
        let entry = self.files.get(&target).or_else(|| {
            if target.to_ascii_lowercase().ends_with(".json") {
                None
            } else {
                self.files.get(&format!("{target}.json"))
            }
        });
        match entry {
            Some(Candidate::Available(path)) => Ok(Some(*path)),
            Some(Candidate::Ambiguous) => Err("ambiguous compiler configuration spelling".into()),
            Some(Candidate::Excluded) | None => Ok(None),
        }
    }
}

// Read only the top-level string or string array. This copy is for discovery
// only. The compiler and freshness fingerprint receive the original text.
fn parents(source: &str) -> Vec<String> {
    let source = source.trim_start_matches('\u{feff}');
    let parsed = serde_json::from_str::<Value>(source)
        .or_else(|_| serde_json::from_slice(&without_comments(source)));
    let Ok(value) = parsed else { return Vec::new() };
    match &value["extends"] {
        Value::String(path) => vec![path.clone()],
        Value::Array(paths) => paths
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn without_comments(source: &str) -> Vec<u8> {
    let mut bytes = source.as_bytes().to_vec();
    let mut comma = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                comma = None;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    bytes[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let Some(end) = bytes[i + 2..].windows(2).position(|w| w == b"*/") else {
                    return Vec::new();
                };
                bytes[i..i + end + 4].fill(b' ');
                i += end + 3;
            }
            b',' => comma = Some(i),
            b']' | b'}' => {
                if let Some(position) = comma.take() {
                    bytes[position] = b' ';
                }
            }
            c if c.is_ascii_whitespace() => {}
            _ => comma = None,
        }
        i += 1;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(root: &Path, configs: &[(&str, &str)], excluded: Option<&str>) -> Value {
        let mut candidates = vec![json!({"relPath":"src/main.ts","language":"typescript",
            "selectionDecision":"selected","reason":"SELECTED"})];
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.ts"), "export const main = 1;").unwrap();
        for &(name, source) in configs {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
            let reason = if Some(name) == excluded {
                "EXCLUDE_MATCH"
            } else {
                "INCLUDE_MISS"
            };
            candidates.push(
                json!({"relPath":name,"language":"unknown","selectionDecision":"excluded",
                "analysisOutcome":"not_applicable","reason":reason}),
            );
        }
        json!({"files":[{"relPath":"src/main.ts","content":"export const main = 1;",
            "role":"source","language":"typescript"}],"candidates":candidates,"dependencies":[]})
    }

    fn observe(root: &Path, discovery: &Value, partial: bool) -> Result<CapturedSources, String> {
        let config = json!({"repositoryRoot":root, "version":2, "selectionMode":"globs-v1",
            "languages":{"typescript":"on","python":"on"}});
        retain_mixed(root, &config, discovery, true, partial)
    }

    #[test]
    fn inherited_json_is_bound_once_in_both_modes_and_changes_the_request() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let discovery = fixture(
            &root,
            &[
                (
                    "src/tsconfig.json",
                    "\u{feff}{/*parent*/\"extends\":[\"./base.json\",\"../shared\",],}",
                ),
                ("src/base.json", r#"{"extends":"../shared.json"}"#),
                ("shared.json", r#"{"compilerOptions":{"target":"ES2022"}}"#),
                ("unrelated.json", r#"{"extends":"./outside.json"}"#),
            ],
            None,
        );
        for partial in [false, true] {
            let before = observe(&root, &discovery, partial).unwrap();
            assert_eq!(before.files.len(), 4);
            assert_eq!(before.roots.len(), 1);
            assert!(!before.files.keys().any(|p| p.ends_with("/unrelated.json")));
            let shared = root.join("shared.json");
            fs::write(&shared, r#"{"compilerOptions":{"target":"ES2021"}}"#).unwrap();
            let after = observe(&root, &discovery, partial).unwrap();
            assert_ne!(json!(before), json!(after));
            fs::write(shared, r#"{"compilerOptions":{"target":"ES2022"}}"#).unwrap();
        }
    }

    #[test]
    fn excluded_external_and_unlisted_parents_are_never_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let discovery = fixture(
            &root,
            &[
                (
                    "src/tsconfig.json",
                    r#"{"extends":["./private.json","../../other.json","/root.json","./unlisted.json"]}"#,
                ),
                ("src/private.json", "{}"),
            ],
            Some("src/private.json"),
        );
        fs::write(root.join("src/private.json"), [0xff]).unwrap();
        fs::write(root.join("src/unlisted.json"), [0xff]).unwrap();
        for partial in [false, true] {
            let observed = observe(&root, &discovery, partial).unwrap();
            assert_eq!(observed.files.len(), 2);
        }
    }

    #[test]
    fn cycles_stop_at_the_existing_bytes_and_deep_inheritance_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let discovery = fixture(
            &root,
            &[
                ("tsconfig.json", r#"{"extends":"./base.json"}"#),
                ("base.json", r#"{"extends":"./tsconfig.json"}"#),
            ],
            None,
        );
        assert_eq!(observe(&root, &discovery, false).unwrap().files.len(), 3);
        let mut files = vec![(
            "tsconfig.json".to_owned(),
            r#"{"extends":"./0.json"}"#.to_owned(),
        )];
        for i in 0..=MAX_DEPTH {
            files.push((
                format!("{i}.json"),
                json!({"extends":format!("./{}.json", i+1)}).to_string(),
            ));
        }
        let paths = files
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect::<Vec<_>>();
        let discovery = fixture(&root, &paths, None);
        assert!(observe(&root, &discovery, false).is_err_and(|e| e.contains("depth limit")));
    }

    #[test]
    fn only_a_referenced_case_collision_blocks_capture() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        // Keep the duplicate spelling synthetic even on case-insensitive hosts.
        let known = BTreeMap::from([
            ("tsconfig.json", false),
            ("base.json", false),
            ("data.json", false),
            ("Data.json", false),
        ]);
        fs::write(root.join("base.json"), "{}").unwrap();
        let run = |parent: &str, sensitive: bool| {
            fs::write(
                root.join("tsconfig.json"),
                json!({"extends":parent}).to_string(),
            )
            .unwrap();
            let mut tree = CapturedTree::default();
            capture(
                &root,
                BTreeSet::from(["tsconfig.json"]),
                &known,
                sensitive,
                &mut tree,
                MAX_CAPTURE_BYTES,
            )?;
            Ok::<_, String>(tree.compiler_inputs.len())
        };
        assert_eq!(run("./BASE", false).unwrap(), 2);
        for spelling in ["./Data.json", "./DATA"] {
            assert!(
                run(spelling, false)
                    .is_err_and(|e| e == "ambiguous compiler configuration spelling")
            );
        }
        assert_eq!(run("./DATA", true).unwrap(), 1);
    }

    #[test]
    fn directory_references_never_supply_sibling_json_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let discovery = fixture(
            &root,
            &[
                (
                    "tsconfig.json",
                    r#"{"extends":["./","./sub/..","./base/","./base/.","./base/sub/.."]}"#,
                ),
                (".json", "{}"),
                ("base.json", "{}"),
            ],
            None,
        );
        for partial in [true, false] {
            let observed = observe(&root, &discovery, partial).unwrap();
            assert_eq!(observed.files.len(), 2);
        }
    }

    #[test]
    fn inherited_file_must_fit_the_per_file_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let discovery = fixture(
            &root,
            &[
                ("tsconfig.json", r#"{"extends":"./base.json"}"#),
                ("base.json", "{}"),
            ],
            None,
        );
        let mut content = vec![b' '; usize::try_from(MAX_FILE_BYTES).unwrap()];
        content[..2].copy_from_slice(b"{}");
        fs::write(root.join("base.json"), &content).unwrap();
        assert!(observe(&root, &discovery, false).is_ok());
        content.push(b' ');
        fs::write(root.join("base.json"), content).unwrap();
        for partial in [true, false] {
            assert!(
                observe(&root, &discovery, partial)
                    .is_err_and(|e| e.starts_with("file exceeds capture limit:"))
            );
        }
    }

    #[test]
    fn inherited_bytes_are_counted_once_against_the_total_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let config = r#"{"extends":["./base.json","./base"]}"#;
        let parent = "{}";
        fs::write(root.join("tsconfig.json"), config).unwrap();
        fs::write(root.join("base.json"), parent).unwrap();
        let known = BTreeMap::from([("tsconfig.json", false), ("base.json", false)]);
        for limit in [MAX_CAPTURE_BYTES, BYTES, 40 * 1024 * 1024] {
            let run = |prior| {
                let mut tree = CapturedTree {
                    bytes: prior,
                    ..Default::default()
                };
                capture(
                    &root,
                    BTreeSet::from(["tsconfig.json"]),
                    &known,
                    true,
                    &mut tree,
                    limit,
                )?;
                Ok::<_, String>(tree.bytes)
            };
            let exact = limit - config.len() - parent.len();
            assert_eq!(run(exact).unwrap(), limit);
            assert!(
                run(exact + 1)
                    .is_err_and(|e| e == "mixed compiler capture exceeds configured size limit")
            );
        }
    }

    #[test]
    fn noncanonical_compiler_input_is_refused_without_link_privileges() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("base.json"), "{}").unwrap();
        let mut tree = CapturedTree::default();
        // Exercise the final canonical-path check independently of discovery.
        let result = capture(
            &root,
            BTreeSet::from(["sub/../base.json"]),
            &BTreeMap::new(),
            true,
            &mut tree,
            MAX_CAPTURE_BYTES,
        );
        assert!(result.is_err_and(|e| e == "redirected compiler input"));
        assert!(tree.compiler_inputs.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn an_inventoried_parent_cannot_redirect_through_a_directory_link() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let mut discovery = fixture(
            &root,
            &[
                ("tsconfig.json", r#"{"extends":"./alias/base.json"}"#),
                ("real/base.json", "{}"),
            ],
            None,
        );
        discovery["candidates"][2]["relPath"] = json!("alias/base.json");
        std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
        assert!(observe(&root, &discovery, true).is_err_and(|e| e == "redirected compiler input"));
    }
}
