use crate::{Failure, persisted};

#[path = "retained.rs"]
mod retained;

#[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
#[path = "first.rs"]
mod first;
#[cfg(all(unix, feature = "sealed-first-index"))]
pub use first::{FirstRecordOutcome, try_index_first_record};
#[cfg(all(windows, target_arch = "x86_64", feature = "sealed-first-index"))]
pub use first::{FirstRecordOutcome, try_windows_first_record};
#[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
pub use first::{index_first, index_first_record};

#[cfg(all(
    any(unix, all(windows, target_arch = "x86_64")),
    feature = "sealed-first-index"
))]
#[path = "repeat.rs"]
mod repeat;
#[cfg(all(unix, feature = "sealed-first-index"))]
pub use repeat::try_repeat_same_head;
#[cfg(all(windows, target_arch = "x86_64", feature = "sealed-first-index"))]
pub use repeat::try_windows_repeat_same_head;

use semctx_rust_extract::{RustSource, extract_rust};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

fn frame(value: &Value, key: &str) -> Result<String, Failure> {
    Ok(value[key]
        .as_str()
        .ok_or("missing producer text")?
        .to_owned())
}

fn is_test_target(path: &str) -> bool {
    path.strip_prefix("tests/")
        .and_then(|path| path.strip_suffix(".rs"))
        .is_some_and(ordinary_module_name)
}

fn selected(path: &str) -> Option<&'static str> {
    if (path.starts_with("src/") && path.ends_with(".rs")) || is_test_target(path) {
        Some("rust")
    } else if path.starts_with("docs/") && (path.ends_with(".md") || path.ends_with(".mdx")) {
        Some("markdown")
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceLayout {
    Rust,
    RustMarkdown,
    RustTests,
}

impl SourceLayout {
    fn directories(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &["", "src"],
            Self::RustMarkdown => &["", "src", "docs"],
            Self::RustTests => &["", "src", "tests"],
        }
    }

    fn from_config(config: &Value) -> Result<Self, Failure> {
        let include = &config["include"];
        let languages = &config["languages"];
        if include == &json!(["src/**/*.rs"]) && languages == &json!({"rust":"on"}) {
            return Ok(Self::Rust);
        }
        if include == &json!(["src/**/*.rs", "tests/**/*.rs"]) && languages == &json!({"rust":"on"})
        {
            return Ok(Self::RustTests);
        }
        if include == &json!(["src/**/*.rs", "docs/**/*.md", "docs/**/*.mdx"])
            && languages == &json!({"rust":"on","markdown":"on"})
        {
            return Ok(Self::RustMarkdown);
        }
        Err("unsupported structural selection".into())
    }
}

fn ordinary_module_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn ordinary_source_path(entry: &fs::DirEntry) -> Result<PathBuf, Failure> {
    if !entry.file_type()?.is_file() || entry.metadata()?.len() > 1024 * 1024 {
        return Err("unsupported file layout".into());
    }
    Ok(entry.path())
}

fn module_source_path(entry: &fs::DirEntry, name: &str) -> Result<PathBuf, Failure> {
    if name == "bin" || !ordinary_module_name(name) {
        return Err("unsupported Rust module directory".into());
    }
    let mut entries = fs::read_dir(entry.path())?;
    let module = entries.next().transpose()?.ok_or("missing mod.rs")?;
    if module.file_name() != "mod.rs" || entries.next().transpose()?.is_some() {
        return Err("unsupported Rust module directory".into());
    }
    ordinary_source_path(&module)
}

fn collect(root: &Path, layout: SourceLayout) -> Result<BTreeMap<String, String>, Failure> {
    collect_with(root, layout, |_, path| Ok(fs::read_to_string(path)?))
}

fn collect_with(
    root: &Path,
    layout: SourceLayout,
    read: impl Fn(&str, &Path) -> Result<String, Failure>,
) -> Result<BTreeMap<String, String>, Failure> {
    let mut files = BTreeMap::new();
    for &prefix in layout.directories() {
        for entry in fs::read_dir(root.join(prefix))? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("non-UTF-8 path")?;
            if !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            {
                return Err("unsupported path".into());
            }
            let kind = entry.file_type()?;
            if prefix.is_empty()
                && kind.is_dir()
                && (matches!(name, ".git" | ".semctx" | "target")
                    || layout.directories().contains(&name))
            {
                continue;
            }
            if prefix == "src" && kind.is_dir() {
                let relative = format!("src/{name}/mod.rs");
                let contents = read(&relative, &module_source_path(&entry, name)?)?;
                files.insert(relative, contents);
                continue;
            }
            let source = ordinary_source_path(&entry)?;
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if selected(&path).is_none() && !matches!(path.as_str(), ".gitignore" | "Cargo.toml") {
                return Err("unsupported discovery candidate".into());
            }
            let contents = read(&path, &source)?;
            files.insert(path, contents);
        }
    }
    Ok(files)
}

fn config(root: &Path) -> Result<(Value, SourceLayout), Failure> {
    let path = root.join(".semctx/config.json");
    if !path.symlink_metadata()?.is_file() {
        return Err("unsupported configuration entry".into());
    }
    config_from_bytes(root, &fs::read(path)?)
}

#[cfg(all(windows, target_arch = "x86_64", feature = "sealed-first-index"))]
fn windows_ordinary_config_from_bytes(root: &Path, bytes: &[u8]) -> Option<(Value, SourceLayout)> {
    let selected = config_from_bytes(root, bytes).ok()?;
    (selected.1 != SourceLayout::RustTests).then_some(selected)
}

#[cfg(all(windows, target_arch = "x86_64", feature = "sealed-first-index"))]
pub fn supports_windows_ordinary_config(root: &Path, bytes: &[u8]) -> bool {
    windows_ordinary_config_from_bytes(root, bytes).is_some()
}

fn config_from_bytes(root: &Path, bytes: &[u8]) -> Result<(Value, SourceLayout), Failure> {
    let config: Value = serde_json::from_slice(bytes)?;
    if config.get("rust").is_some() {
        return Err("RUST_NAVIGATION_UNSUPPORTED".into());
    }
    if config["version"] != 2
        || config["selectionMode"] != "globs-v1"
        || config["exclude"] != json!(["**/target/**"])
        || config.get("analysisProfile").is_some()
    {
        return Err("unsupported structural selection".into());
    }
    let layout = SourceLayout::from_config(&config)?;
    let semctx_config_projection::ConfigProjection::Parsed(projected) =
        semctx_config_projection::project_config(std::str::from_utf8(bytes)?)
    else {
        return Err("unsupported projection config".into());
    };
    let mut value = projected.into_json();
    value["repositoryRoot"] = json!(root.to_str().ok_or("unsupported root path")?);
    Ok((value, layout))
}

fn package_identity(manifest: &str) -> Result<(String, String), Failure> {
    let table = toml::from_str::<toml::Table>(manifest)?;
    let package = table
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or("missing Cargo package")?;
    if table.len() != 1 || package.len() != 3 {
        return Err("unsupported Cargo target configuration".into());
    }
    let name = package
        .get("name")
        .and_then(toml::Value::as_str)
        .ok_or("missing Cargo package name")?;
    if !name
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("unsupported Cargo package name".into());
    }
    semver::Version::parse(
        package
            .get("version")
            .and_then(toml::Value::as_str)
            .ok_or("missing Cargo package version")?,
    )?;
    let edition = package
        .get("edition")
        .and_then(toml::Value::as_str)
        .filter(|value| matches!(*value, "2018" | "2021" | "2024"))
        .ok_or("unsupported Cargo edition")?;
    Ok((name.to_owned(), edition.to_owned()))
}

fn coordinate(source: &str, target: &Value) -> Result<usize, Failure> {
    let offset = target.as_u64().ok_or("missing UTF-16 coordinate")? as usize;
    let mut code_units = 0;
    for (byte, character) in source.char_indices() {
        if code_units == offset {
            return Ok(byte);
        }
        code_units += character.len_utf16();
    }
    if code_units == offset {
        Ok(source.len())
    } else {
        Err("invalid UTF-16 coordinate".into())
    }
}

fn edge(kind: &str, from: &str, to: &str, evidence: &Value, metadata: Value) -> Value {
    json!({"factType":"edge","kind":kind,"from":from,"to":to,"evidence":[evidence],"metadata":metadata})
}

fn fact_key(fact: &Value) -> Result<String, Failure> {
    if fact["factType"] == "node" {
        frame(fact, "id")
    } else {
        Ok(format!(
            "{}:{}:{}",
            frame(fact, "kind")?,
            frame(fact, "from")?,
            frame(fact, "to")?
        ))
    }
}

fn canonical(facts: Vec<Value>) -> Result<Vec<Value>, Failure> {
    let mut records = Vec::new();
    for mut fact in facts {
        fact["ordinal"] = json!(0);
        records.push((
            fact_key(&fact)?,
            semctx_canonical::digest_canonical(&fact)?,
            fact,
        ));
    }
    records.sort_by(|left, right| {
        left.0
            .encode_utf16()
            .cmp(right.0.encode_utf16())
            .then(left.1.cmp(&right.1))
    });
    Ok(records
        .into_iter()
        .enumerate()
        .map(|(ordinal, (_, _, mut fact))| {
            fact["ordinal"] = json!(ordinal);
            fact
        })
        .collect())
}

fn module_link(
    src: &str,
    path: &str,
    symbol: &Value,
    files: &BTreeMap<String, String>,
) -> Result<(String, Value), Failure> {
    let name = frame(symbol, "name")?;
    let range = &symbol["range"];
    let start = coordinate(src, &range["startOffset"])?;
    let end = coordinate(src, &range["endOffset"])?;
    let excerpt = src.get(start..end).ok_or("invalid module excerpt")?;
    if path != "src/lib.rs"
        || excerpt != format!("mod {name};")
        || name == "lib"
        || !ordinary_module_name(&name)
    {
        return Err("unsupported Rust module declaration".into());
    }
    let evidence = json!({"filePath":path,"startLine":range["startLine"],
        "endLine":range["endLine"],"sourceKind":"code","excerpt":excerpt});
    let flat = format!("src/{name}.rs");
    let nested = format!("src/{name}/mod.rs");
    let target = match (files.contains_key(&flat), files.contains_key(&nested)) {
        (true, false) => flat,
        (false, true) => nested,
        _ => return Err("unsupported Cargo module ownership".into()),
    };
    Ok((target, evidence))
}

fn rust_facts(
    path: &str,
    source: &str,
    repository: &str,
    symbols: &[Value],
    links: &BTreeMap<String, Value>,
) -> Result<Vec<Value>, Failure> {
    let test = is_test_target(path);
    let (kind, prefix, source_kind) = if test {
        ("test", "test", "test")
    } else {
        ("module", "mod", "code")
    };
    let module = format!("{prefix}:{path}");
    let evidence = json!({"filePath":path,"sourceKind":source_kind});
    let mut out = vec![
        json!({"factType":"node","id":module,"kind":kind,"name":path.rsplit('/').next(),
            "filePath":path,"evidence":[evidence],"metadata":{"language":"rust","grammar":"tree-sitter-rust@0.24.2",
                "runtime":"web-tree-sitter@0.27.1"},"tags":[]}),
        edge("belongs_to", &module, repository, &evidence, json!({})),
    ];
    let mut identities = BTreeSet::new();
    if path == "src/lib.rs" {
        for (target, evidence) in links {
            out.push(edge(
                "imports",
                &module,
                &format!("mod:{target}"),
                evidence,
                json!({"specifier":evidence["excerpt"]}),
            ));
        }
    }
    for symbol in symbols.iter().filter(|symbol| symbol["relPath"] == path) {
        let kind = frame(symbol, "kind")?;
        let name = frame(symbol, "name")?;
        let id = format!("sym:{kind}:{path}:{name}");
        if !identities.insert(id.clone()) {
            return Err("unsupported duplicate Rust declaration identity".into());
        }
        let range = &symbol["range"];
        let start = coordinate(source, &range["startOffset"])?;
        let end = coordinate(source, &range["endOffset"])?;
        let excerpt = source
            .get(start..end)
            .ok_or("invalid Rust evidence excerpt")?;
        let evidence = json!({"filePath":path,"startLine":range["startLine"],"endLine":range["endLine"],"sourceKind":source_kind,"excerpt":excerpt});
        out.push(json!({"factType":"node","id":id,"kind":kind,"name":name,"filePath":path,
            "exported":symbol["visibility"]=="pub" && !test,"evidence":[evidence],"tags":[],
            "metadata":{"language":"rust","rustKind":symbol["rustKind"],"visibility":symbol["visibility"],
                "testContext":test,"scope":"","startOffset":range["startOffset"],"endOffset":range["endOffset"],
                "startByte":start,"endByte":end,"parser":"tree-sitter-rust@0.24.2/web-tree-sitter@0.27.1"}
        }));
        out.push(edge("declares", &module, &id, &evidence, json!({})));
    }
    Ok(out)
}

fn project(root: &Path, files: &BTreeMap<String, String>, edition: &str) -> Result<Value, Failure> {
    let root_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
        .ok_or("unsupported repository name")?;
    let repository = format!("repo:{root_name}");
    let source = files
        .get("src/lib.rs")
        .ok_or("missing conventional Cargo library")?;
    if files.contains_key("src/main.rs") {
        return Err("unsupported additional Cargo binary target".into());
    }
    let rust_files: Vec<_> = files
        .iter()
        .filter(|(path, _)| selected(path) == Some("rust"))
        .map(|(path, source)| RustSource {
            rel_path: path.clone(),
            source: source.clone(),
        })
        .collect();
    let result = extract_rust(&rust_files)?;
    if result["limitations"] != json!([]) {
        return Err("unsupported Rust source limitations".into());
    }
    let symbols = result["symbols"].as_array().ok_or("missing symbols")?;
    let mut links = BTreeMap::new();
    for symbol in symbols {
        let path = frame(symbol, "relPath")?;
        let test = is_test_target(&path);
        if symbol["scope"] != json!([])
            || symbol["attributes"] != json!([])
                && !symbol["attributes"].as_array().is_some_and(|items| {
                    items.iter().all(|a| {
                        a.as_str()
                            .is_some_and(|a| a.starts_with("//") || test && a == "#[test]")
                    })
                })
            || symbol["markers"] != json!([])
        {
            return Err("unsupported Rust declaration context".into());
        }
        match symbol["rustKind"].as_str() {
            Some("function_item") => (),
            Some("struct_item") if !test => (),
            Some("mod_item") if !test => {
                let (target, evidence) = module_link(source, &path, symbol, files)?;
                if links.insert(target, evidence).is_some() {
                    return Err("unsupported Cargo module ownership".into());
                }
            }
            _ => return Err("unsupported Rust declaration kind".into()),
        }
    }
    if files.keys().any(|path| {
        path.ends_with("/mod.rs") && path.matches('/').count() == 2 && !links.contains_key(path)
    }) {
        return Err("Rust module directory has no declared owner".into());
    }
    let mut items = Vec::new();
    let mut batches = Vec::new();
    for (path, source) in files {
        let item = match selected(path) {
            None => {
                json!({"path":path,"language":"unknown","selected":"excluded","outcome":"not_applicable",
                "selectionReasons":["INCLUDE_MISS"],"analysisReasons":["INCLUDE_MISS"]})
            }
            Some("markdown") => {
                let facts = semctx_markdown_index::document_facts(path, source, &repository, 0);
                if facts.iter().any(|fact| {
                    !matches!(
                        (fact["factType"].as_str(), fact["kind"].as_str()),
                        (Some("node"), Some("document")) | (Some("edge"), Some("belongs_to"))
                    )
                }) {
                    return Err("unsupported authored Markdown evidence".into());
                }
                batches.push(json!({"path":path,"facts":canonical(facts)?}));
                json!({"path":path,"language":"markdown","selected":"selected","outcome":"analyzed","selectionReasons":[],"analysisReasons":[]})
            }
            Some("rust") => {
                if path == "src/lib.rs" || links.contains_key(path) || is_test_target(path) {
                    let facts = rust_facts(path, source, &repository, symbols, &links)?;
                    batches.push(json!({"path":path,"facts":canonical(facts)?}));
                    json!({"path":path,"language":"rust","selected":"selected","outcome":"analyzed","selectionReasons":[],
                        "analysisReasons":["RUST_NAVIGATION_DISABLED"],"edition":edition})
                } else {
                    json!({"path":path,"language":"rust","selected":"selected","outcome":"unsupported","selectionReasons":[],
                        "analysisReasons":["RUST_CRATE_MEMBERSHIP_UNPROVEN","RUST_EDITION_UNSUPPORTED","RUST_NAVIGATION_DISABLED"]})
                }
            }
            Some(_) => return Err("unsupported source kind".into()),
        };
        items.push(item);
    }
    Ok(json!({"items":items,"batches":batches}))
}

pub fn observe_sealed_index(
    root: &Path,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
) -> Result<Value, Box<dyn Error>> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    Ok(
        observe_checkpoint(&root, version, validate_capture_time, Baseline::Absent)?.projection["seal"]
            .clone(),
    )
}

#[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
pub fn observe_sealed_status(
    root: &Path,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
) -> Result<Value, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let baseline = Baseline::capture(&root)?;
    Ok(
        observe_checkpoint(&root, version, validate_capture_time, baseline)?.projection["seal"]
            .clone(),
    )
}

#[cfg(all(unix, feature = "sealed-first-index"))]
pub fn observe_sealed_health_inputs(
    root: &Path,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
) -> Result<(Value, Value), Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let baseline = Baseline::capture(&root)?;
    let projection =
        observe_checkpoint(&root, version, validate_capture_time, baseline)?.projection;
    let plane = serde_json::from_str(
        projection["metadata"]["plane_a_index_snapshot_v1"]
            .as_str()
            .ok_or("missing verified Plane A snapshot")?,
    )?;
    Ok((projection["seal"].clone(), plane))
}

#[cfg(all(unix, feature = "sealed-first-index"))]
pub fn observe_recorded_verification(
    root: &Path,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
) -> Result<Value, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let baseline = Baseline::capture(&root)?;
    if matches!(baseline, Baseline::Absent) {
        return Err("expected current recorded verification baseline".into());
    }
    observe_checkpoint(&root, version, validate_capture_time, baseline)?
        .verification
        .ok_or_else(|| "expected verified diff report".into())
}

#[cfg(all(unix, feature = "sealed-first-index"))]
pub struct RecordedFirstReads {
    pub seal: Value,
    pub plane: Value,
    pub verification: Value,
}

#[cfg(all(unix, feature = "sealed-first-index"))]
pub fn observe_recorded_first_reads(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    repository_config: &[u8],
    revalidate_config: impl Fn() -> std::io::Result<()>,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
) -> Result<RecordedFirstReads, Failure> {
    match with_recorded_first_reads(
        anchor,
        repository_config,
        revalidate_config,
        version,
        validate_capture_time,
        RecordedRead::Verification,
        |generation, plane, verification, _| {
            Ok(RecordedFirstReads {
                seal: generation.projected["seal"].clone(),
                plane,
                verification: verification.ok_or("expected verified Rust diff report")?,
            })
        },
    )? {
        RecordedObservation::Read(read) => Ok(read),
        _ => Err("unsupported ordinary Rust recorded reader profile".into()),
    }
}

#[cfg(all(unix, feature = "sealed-first-index"))]
pub enum RecordedProvidedVerification {
    Report(Value),
    RepoNotIndexed,
    Malformed,
    Unsupported,
}

#[cfg(all(unix, feature = "sealed-first-index"))]
pub fn observe_recorded_provided_diff<C>(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    repository_config: &[u8],
    revalidate_config: impl Fn() -> std::io::Result<()>,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
    patch: &[u8],
    coverage: impl FnOnce(&Value, &Value) -> Option<C>,
) -> Result<Option<RecordedProvidedVerification>, Failure>
where
    C: FnMut(&str, bool) -> Option<semctx_verify_diff::ProvidedPathCoverage>,
{
    match with_recorded_first_reads(
        anchor,
        repository_config,
        revalidate_config,
        version,
        validate_capture_time,
        RecordedRead::ProvidedDiff,
        |generation, plane, _, rows| {
            let report = coverage(&generation.projected["seal"], &plane)
                .ok_or(semctx_verify_diff::VerifyDiffError::UnsupportedFacts)
                .and_then(|mut coverage| {
                    semctx_verify_diff::compute_provided_globs_v2_diff(
                        patch,
                        rows,
                        &generation.config,
                        |path| coverage(path, selected(path).is_some()),
                    )
                });
            generation.revalidate_git(anchor.root_path())?;
            match report {
                Ok(report) => Ok(RecordedProvidedVerification::Report(report)),
                Err(semctx_verify_diff::VerifyDiffError::MalformedProvidedPatch) => {
                    Ok(RecordedProvidedVerification::Malformed)
                }
                Err(semctx_verify_diff::VerifyDiffError::UnsupportedPatch) => {
                    Ok(RecordedProvidedVerification::Unsupported)
                }
                Err(error) => Err(error.into()),
            }
        },
    )? {
        RecordedObservation::Read(report) => Ok(Some(report)),
        RecordedObservation::RepoNotIndexed => {
            Ok(Some(RecordedProvidedVerification::RepoNotIndexed))
        }
        RecordedObservation::OutsideScope => Ok(None),
    }
}

#[cfg(all(unix, feature = "sealed-first-index"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordedRead {
    Verification,
    ProvidedDiff,
}

#[cfg(all(unix, feature = "sealed-first-index"))]
enum RecordedObservation<T> {
    OutsideScope,
    RepoNotIndexed,
    Read(T),
}

#[cfg(all(unix, feature = "sealed-first-index"))]
fn with_recorded_first_reads<T>(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    repository_config: &[u8],
    revalidate_config: impl Fn() -> std::io::Result<()>,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
    mode: RecordedRead,
    response: impl FnOnce(&PreparedGeneration, Value, Option<Value>, &Value) -> Result<T, Failure>,
) -> Result<RecordedObservation<T>, Failure> {
    use semctx_index_snapshot::{
        ReadinessError, checkpointed_database_path, read_immutable_checkpointed_index,
    };
    use semctx_index_write::read_checkpointed_generation;
    use std::os::unix::fs::MetadataExt;

    let root = anchor.root_path();
    let Ok((config, layout)) = config_from_bytes(root, repository_config) else {
        return Ok(RecordedObservation::OutsideScope);
    };
    if layout == SourceLayout::RustTests {
        return Ok(RecordedObservation::OutsideScope);
    }
    match checkpointed_database_path(root) {
        Ok(_) => (),
        Err(ReadinessError::RepoNotIndexed) => {
            revalidate_config()?;
            anchor.require_database_absent()?;
            return Ok(RecordedObservation::RepoNotIndexed);
        }
        Err(error) => return Err(format!("{error:?}").into()),
    }
    let workspace = anchor.current_workspace()?;
    let semantic = semctx_index_publication::EmptySemanticRead::observe_at(workspace)
        .map_err(|_| "unsupported Rust semantic inputs")?;
    let baseline = match anchor.require_verification_state_absent() {
        Ok(()) => Baseline::Absent,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Baseline::Recorded(semctx_verification_state_native::capture_baseline(root)?)
        }
        Err(error) => return Err(error.into()),
    };
    if mode == RecordedRead::Verification && matches!(baseline, Baseline::Absent) {
        return Err("expected current recorded verification baseline".into());
    }
    let stamp = || -> Result<_, Failure> {
        let path = checkpointed_database_path(root).map_err(|error| format!("{error:?}"))?;
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err("expected ordinary Rust index generation".into());
        }
        Ok((
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        ))
    };
    let original = stamp()?;
    let read = || -> Result<_, Failure> {
        if stamp()? != original {
            return Err("Rust index identity changed during observation".into());
        }
        let rows = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
        if stamp()? != original {
            return Err("Rust index identity changed during observation".into());
        }
        Ok(rows)
    };
    let (metadata, raw) = read()?;
    let at = metadata
        .get("indexed_at")
        .ok_or("missing Rust capture timestamp")?;
    if !validate_capture_time(at) {
        return Err("unsupported Rust capture timestamp".into());
    }
    let at = at.clone();
    let generation = prepare_configured_generation(root, &at, version, baseline, config, layout)?;
    let rows = first::compare_checkpointed_generation(metadata, raw, &generation.projected)?;
    let after = generation.revalidate_git(root)?;
    generation.revalidate_local_with_config(root, || Ok(revalidate_config()?))?;
    if matches!(generation.baseline, Baseline::Absent) {
        anchor.require_verification_state_absent()?;
    }
    let verification = generation.verify_baseline(&rows, &after, &at)?;
    if verification
        .as_ref()
        .is_some_and(|report| report["verdict"] != "PASS" || report["changedFiles"] != json!([]))
    {
        return Err("unsupported Rust recorded verdict".into());
    }
    let plane = serde_json::from_str(
        generation.projected["metadata"]["plane_a_index_snapshot_v1"]
            .as_str()
            .ok_or("missing verified Rust Plane A snapshot")?,
    )?;
    let answer = response(&generation, plane, verification, &rows)?;
    let (current_metadata, current_rows) = read()?;
    first::compare_checkpointed_generation(current_metadata, current_rows, &generation.projected)?;
    generation.revalidate_local_with_config(root, || Ok(revalidate_config()?))?;
    if !semantic.still_matches_at(anchor.current_workspace()?) || stamp()? != original {
        return Err("Rust index or retained local inputs changed during observation".into());
    }
    if matches!(generation.baseline, Baseline::Absent) {
        anchor.require_verification_state_absent()?;
    }
    anchor.current_workspace()?;
    Ok(RecordedObservation::Read(answer))
}

struct CheckpointObservation {
    projection: Value,
    #[cfg(all(unix, feature = "sealed-first-index"))]
    verification: Option<Value>,
}

fn observe_checkpoint(
    root: &Path,
    version: &str,
    validate_capture_time: impl FnOnce(&str) -> bool,
    baseline: Baseline,
) -> Result<CheckpointObservation, Failure> {
    let snapshot = persisted::open(root)?;
    let indexed: semctx_index_publication::IndexedInputs = serde_json::from_str(
        snapshot
            .control_index_snapshot
            .as_deref()
            .ok_or("missing control record")?,
    )?;
    if !validate_capture_time(&indexed.captured_at) {
        return Err("unsupported capture timestamp".into());
    }
    let generation = prepare_bound_generation(root, &indexed.captured_at, version, baseline)?;
    let rows = persisted::bound_rows(snapshot, &generation.projected)?;
    let after = generation.revalidate(root)?;
    #[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
    let report = generation.verify_baseline(&rows, &after, &indexed.captured_at)?;
    #[cfg(all(
        any(unix, windows),
        feature = "sealed-recorded-reader",
        not(all(unix, feature = "sealed-first-index"))
    ))]
    drop(report);
    #[cfg(not(all(any(unix, windows), feature = "sealed-recorded-reader")))]
    drop((rows, after));
    persisted::bound_rows(persisted::open(root)?, &generation.projected)?;
    generation.baseline.revalidate(root)?;
    Ok(CheckpointObservation {
        projection: generation.projected,
        #[cfg(all(unix, feature = "sealed-first-index"))]
        verification: report,
    })
}

enum Baseline {
    Absent,
    #[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
    Recorded(semctx_verification_state_native::PriorBaseline),
}

impl Baseline {
    #[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
    fn capture(root: &Path) -> Result<Self, Failure> {
        if retained::baseline_missing(root) {
            return Ok(Self::Absent);
        }
        Ok(Self::Recorded(
            semctx_verification_state_native::capture_baseline(root)?,
        ))
    }

    fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        match self {
            Self::Absent if retained::baseline_missing(root) => Ok(()),
            Self::Absent => Err("unsupported verification baseline scope".into()),
            #[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
            Self::Recorded(prior) => Ok(prior.revalidate(root)?),
        }
    }
}

struct PreparedGeneration {
    files: BTreeMap<String, String>,
    config: Value,
    layout: SourceLayout,
    git: retained::CleanGit,
    projected: Value,
    baseline: Baseline,
}

impl PreparedGeneration {
    #[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
    fn verify_baseline(
        &self,
        rows: &Value,
        after: &retained::CleanGit,
        time: &str,
    ) -> Result<Option<Value>, Failure> {
        let Baseline::Recorded(prior) = &self.baseline else {
            return Ok(None);
        };
        if self.projected["rows"]["unresolvedReferences"] != json!([]) {
            return Err("unsupported authored reference scope".into());
        }
        let git = self.git.state();
        let head = git["headCommit"].as_str().ok_or("missing verified head")?;
        let source = semctx_verification_state_native::fingerprint_verification_source(head, b"");
        if git["analyzedSourceHash"] != source || after.state()["analyzedSourceHash"] != source {
            return Err("verified Git observation differs from the empty working-tree diff".into());
        }
        let report = semctx_verify_diff::compute_globs_v2_clean_diff(b"", rows, &self.config)?;
        let input = json!({
            "before": git, "after": after.state(), "analyzedSourceHash": source,
            "verdict": report["verdict"], "recordedAt": time,
        });
        if semctx_verification_state_native::verification_state_bytes(&input.to_string())?
            != prior.bytes()
        {
            return Err(
                "verification baseline differs from independently verified generation".into(),
            );
        }
        Ok(Some(report))
    }

    fn revalidate(&self, root: &Path) -> Result<retained::CleanGit, Failure> {
        self.baseline.revalidate(root)?;
        let git = self.revalidate_git(root)?;
        self.revalidate_local(root)?;
        Ok(git)
    }

    fn revalidate_git(&self, root: &Path) -> Result<retained::CleanGit, Failure> {
        let git = retained::observe(root, &self.files)?;
        if git != self.git {
            return Err("retained projection inputs changed during observation".into());
        }
        Ok(git)
    }

    fn revalidate_local(&self, root: &Path) -> Result<(), Failure> {
        self.revalidate_local_with_config(root, || {
            let (config, layout) = config(root)?;
            if config != self.config || layout != self.layout {
                return Err("retained projection inputs changed during observation".into());
            }
            Ok(())
        })
    }

    fn revalidate_local_with_config(
        &self,
        root: &Path,
        revalidate_config: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        self.revalidate_local_inputs(root, collect(root, self.layout)?, revalidate_config)
    }

    fn revalidate_local_inputs(
        &self,
        root: &Path,
        files: BTreeMap<String, String>,
        revalidate_config: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        revalidate_config()?;
        if files != self.files
            || semctx_index_publication::observe_empty_model(root)
                .map_err(|_| "unsupported semantic inputs")?
                != self.projected["seal"]["semanticModelHash"]
        {
            return Err("retained projection inputs changed during observation".into());
        }
        self.baseline.revalidate(root)?;
        Ok(())
    }
}

#[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
fn prepare_generation(
    root: &Path,
    time: &str,
    version: &str,
) -> Result<PreparedGeneration, Failure> {
    prepare_bound_generation(root, time, version, Baseline::Absent)
}

fn prepare_bound_generation(
    root: &Path,
    time: &str,
    version: &str,
    baseline: Baseline,
) -> Result<PreparedGeneration, Failure> {
    baseline.revalidate(root)?;
    let (config, layout) = config(root)?;
    prepare_configured_generation(root, time, version, baseline, config, layout)
}

fn prepare_configured_generation(
    root: &Path,
    time: &str,
    version: &str,
    baseline: Baseline,
    config: Value,
    layout: SourceLayout,
) -> Result<PreparedGeneration, Failure> {
    prepare_generation_from_inputs(
        root,
        time,
        version,
        baseline,
        config,
        layout,
        collect(root, layout)?,
    )
}

fn prepare_generation_from_inputs(
    root: &Path,
    time: &str,
    version: &str,
    baseline: Baseline,
    config: Value,
    layout: SourceLayout,
    files: BTreeMap<String, String>,
) -> Result<PreparedGeneration, Failure> {
    let git = retained::observe(root, &files)?;
    let (name, edition) =
        package_identity(files.get("Cargo.toml").ok_or("missing Cargo manifest")?)?;
    let subset = project(root, &files, &edition)?;
    let projected = retained::prepare(
        root,
        &files,
        &config,
        &name,
        &subset,
        retained::Capture {
            time,
            git: &git,
            version,
        },
    )?;
    Ok(PreparedGeneration {
        files,
        config,
        layout,
        git,
        projected,
        baseline,
    })
}

#[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
fn capture_empty_recovery_inputs(root: &Path) -> Result<String, Failure> {
    let semantic = semctx_index_publication::observe_empty_model(root)
        .map_err(|error| format!("{error:?}"))?;
    if !retained::baseline_missing(root) {
        return Err("unsupported verification baseline scope".into());
    }
    let baseline = semctx_canonical::digest_canonical(
        &json!({"kind":"verification_baseline_observation_v1","status":"missing","bytes":null}),
    )?;
    let lifecycle = semctx_canonical::digest_canonical(
        &json!({"pointer":{"state":"missing","diagnostics":[]},"baseline":baseline}),
    )?;
    Ok(semctx_canonical::digest_canonical(
        &json!({"semanticModelHash":semantic,"lifecycleInputHash":lifecycle}),
    )?)
}
