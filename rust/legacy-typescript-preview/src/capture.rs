#[cfg(any(
    all(windows, feature = "windows-v8-publication-preview"),
    all(
        feature = "linux-x64-flat-v8-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
mod flat_test_package;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;
#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
use std::path::PathBuf;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::{Directory, open_root};
#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
mod mixed_v2;
#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
pub use mixed_v2::RetainedTypeScriptPythonV2;
#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
#[path = "capture/v8_overlay/flat.rs"]
mod flat;
#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "v8-overlay-shadow-witness",
        any(
            all(target_os = "linux", target_arch = "aarch64"),
            all(
                target_os = "macos",
                any(target_arch = "aarch64", target_arch = "x86_64")
            )
        )
    )
))]
mod retained_overlay;
#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "v8-overlay-shadow-witness",
        any(
            all(target_os = "linux", target_arch = "aarch64"),
            all(
                target_os = "macos",
                any(target_arch = "aarch64", target_arch = "x86_64")
            )
        )
    )
))]
pub(crate) mod v8_overlay;
#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
pub use flat::RetainedFlatDependencies;
#[cfg(windows)]
mod windows;
#[cfg(all(windows, feature = "windows-observation-witness"))]
pub use windows::WindowsStatusRoot;
#[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
pub(crate) use windows::pinned_package::PinnedPackage;
#[cfg(windows)]
use windows::{Directory, open_root};

#[derive(PartialEq, Eq)]
enum Entry {
    Regular,
    Directory,
    Link,
    Other,
}

const FILE_LIMIT: u64 = 1024 * 1024;
const REPOSITORY_LIMIT: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 2048;

fn require(condition: bool, message: impl Into<String>) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(message.into()))
    }
}

fn read(directory: &Directory, name: &str) -> io::Result<Vec<u8>> {
    read_file(&directory.read_file(name)?, name)
}

fn read_file(file: &std::fs::File, name: &str) -> io::Result<Vec<u8>> {
    let before = file.metadata()?;
    require(
        before.len() <= FILE_LIMIT,
        format!("oversized capture: {name}"),
    )?;
    let mut reader = file.take(FILE_LIMIT + 1);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let after = reader.get_ref().metadata()?;
    require(
        before.len() == after.len()
            && before.modified()? == after.modified()?
            && bytes.len() as u64 == after.len(),
        format!("file changed during capture: {name}"),
    )?;
    Ok(bytes)
}

fn git(root: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let output = semctx_git_observation::git_object_output(root, args, 4 * 1024 * 1024)?;
    require(
        output.status.success() && output.stderr.is_empty(),
        format!("Git read failed: {}", args.join(" ")),
    )?;
    Ok(output.stdout)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Blob {
    mode: String,
    oid: String,
}

fn check_closed_workspace_inventory(
    tracked: &BTreeMap<String, Blob>,
    plain_test_config: bool,
) -> io::Result<()> {
    let mut spellings = BTreeMap::new();
    for (path, blob) in tracked {
        require(
            blob.mode == "100644"
                && (matches!(
                    path.as_str(),
                    ".gitignore"
                        | ".npmignore"
                        | "LICENSE"
                        | "README.md"
                        | "package.json"
                        | "package-lock.json"
                        | "tsconfig.json"
                ) || (plain_test_config
                    && (path == "test/tsconfig.json"
                        || flat_test_inventory_only(path)
                        || unix_root_document(path)))
                    || path.ends_with(".ts") && !path.ends_with(".d.ts")),
            format!("unobserved closed workspace input: {path}"),
        )?;
        for component in path
            .match_indices('/')
            .map(|(index, _)| &path[..index])
            .chain([path.as_str()])
        {
            require(
                spellings
                    .insert(component.to_ascii_lowercase(), component)
                    .is_none_or(|old| old == component),
                format!("case-colliding closed workspace input: {component}"),
            )?;
        }
    }
    Ok(())
}

fn check_closed_workspace_inputs(
    files: &BTreeMap<String, CapturedFile>,
    config: &str,
    plain_test_config: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut observed: Value = serde_json::from_str(config)?;
    let template: Value = serde_json::from_str(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    ))?;
    require(
        observed["include"].as_array().is_some_and(|paths| {
            paths.len() == 1
                && matches!(
                    paths[0].as_str(),
                    Some("src/**/*.ts" | "**/*.ts" | "lib/**/*.ts")
                )
        }),
        "closed workspace config includes an unsupported source pattern",
    )?;
    observed["include"] = template["include"].clone();
    require(
        observed == template,
        "unexpected closed workspace legacy configuration",
    )?;
    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    let inherited_package = plain_test_config
        && flat_test_configuration_inherits_package(
            files.get("tsconfig.json").map(CapturedFile::as_bytes),
            files.get("test/tsconfig.json").map(CapturedFile::as_bytes),
        )?;
    #[cfg(not(any(
        all(
            feature = "linux-x64-flat-v8-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    )))]
    let inherited_package = false;
    if !inherited_package
        && let Some(tsconfig) = files.get("tsconfig.json").and_then(CapturedFile::as_text)
    {
        let config: Value = serde_json::from_str(tsconfig)?;
        require(
            config.get("extends").is_none()
                && config.get("references").is_none()
                && ["baseUrl", "paths", "types", "typeRoots", "plugins"]
                    .iter()
                    .all(|key| config["compilerOptions"].get(key).is_none()),
            "closed workspace external resolution configuration refused",
        )?;
    }
    check_repository_inputs_with_test_config(files, true, plain_test_config, inherited_package)
}

fn inventory(
    listing: &[u8],
    index: bool,
    version: CaptureVersion,
) -> io::Result<BTreeMap<String, Blob>> {
    let pinned_package = version.pinned_windows_package();
    let listing = std::str::from_utf8(listing).map_err(io::Error::other)?;
    let mut result = BTreeMap::new();
    let mut root_spellings = BTreeMap::new();
    for row in listing.split_terminator('\0') {
        let (coordinates, path) = row
            .split_once('\t')
            .ok_or_else(|| io::Error::other("invalid Git inventory row"))?;
        let columns: Vec<_> = coordinates.split_ascii_whitespace().collect();
        let [mode, middle, last] = columns.as_slice() else {
            return Err(io::Error::other("invalid Git entry coordinates"));
        };
        require(
            ["100644", "100755"].contains(mode),
            format!("Git mode {mode} refused: {path}"),
        )?;
        require(
            if index {
                *last == "0"
            } else {
                *middle == "blob"
            },
            format!("unmerged or nonblob Git entry: {path}"),
        )?;
        require(
            unix_root_document(path)
                || (cfg!(unix) && path == "LICENSE")
                || ((pinned_package || version.windows_v8())
                    && matches!(path, "LICENSE" | "README.md"))
                || (version.windows_v8() && path == "AGENTS.md")
                || path.split('/').all(|part| {
                    !part.is_empty()
                        && !matches!(part, "." | "..")
                        && part.bytes().all(|c| {
                            c.is_ascii_lowercase()
                                || (version.uses_dependency_free_source_profile()
                                    && c.is_ascii_uppercase())
                                || c.is_ascii_digit()
                                || matches!(c, b'.' | b'_' | b'-')
                        })
                }),
            format!("unsupported or case-ambiguous Git path: {path}"),
        )?;
        if cfg!(unix) || pinned_package || version.windows_v8() {
            let name = path.split('/').next().unwrap_or(path);
            require(
                root_spellings
                    .insert(name.to_ascii_lowercase(), name)
                    .is_none_or(|retained| {
                        retained == name
                            || (version.exact_overlay()
                                && !version.uses_dependency_free_source_profile()
                                && matches!(
                                    (retained, name),
                                    ("LICENSE", "license") | ("license", "LICENSE")
                                ))
                    }),
                format!("case-colliding Git root path: {name}"),
            )?;
        }
        let oid = if index { middle } else { last };
        require(
            matches!(oid.len(), 40 | 64) && oid.bytes().all(|c| c.is_ascii_hexdigit()),
            format!("unsupported Git blob identity: {path}"),
        )?;
        require(
            result
                .insert(
                    path.into(),
                    Blob {
                        mode: (*mode).into(),
                        oid: (*oid).into(),
                    },
                )
                .is_none(),
            format!("duplicate Git entry: {path}"),
        )?;
        require(
            result.len() <= MAX_ENTRIES,
            "Git inventory exceeds capture budget",
        )?;
    }
    Ok(result)
}

#[derive(PartialEq, Eq)]
enum CapturedFile {
    Text(String),
    Binary(Vec<u8>),
}

impl CapturedFile {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Binary(bytes) => bytes,
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Binary(_) => None,
        }
    }
}

struct Capture<'a> {
    tracked: &'a BTreeMap<String, Blob>,
    files: BTreeMap<String, CapturedFile>,
    expected_dirs: BTreeSet<String>,
    budget: usize,
    exact_overlay: bool,
    windows_v8: bool,
}

impl Capture<'_> {
    fn walk(&mut self, current: &Directory, prefix: &str) -> io::Result<()> {
        for entry in current.entries()? {
            let name = entry?;
            let name = name.as_str();
            if matches!(name, "." | "..") {
                continue;
            }
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = current.entry(name)?;
            if prefix.is_empty()
                && (matches!(name, ".git" | ".semctx")
                    || (self.exact_overlay && name == "node_modules"))
            {
                require(
                    kind == Entry::Directory,
                    format!("nonordinary boundary directory: {name}"),
                )?;
                continue;
            }
            if kind == Entry::Directory {
                require(
                    self.expected_dirs.contains(&path),
                    format!("nontracked directory material refused: {path}"),
                )?;
                self.walk(&current.child(name)?, &path)?;
            } else {
                require(
                    kind == Entry::Regular,
                    format!("nonordinary material refused: {path}"),
                )?;
                require(
                    self.tracked.contains_key(&path),
                    format!("nontracked material refused: {path}"),
                )?;
                let bytes = read(current, name)?;
                self.budget = self
                    .budget
                    .checked_sub(bytes.len())
                    .ok_or_else(|| io::Error::other("repository byte budget exhausted"))?;
                let content =
                    if unix_binary_asset(&path) || (self.windows_v8 && path.ends_with(".jpg")) {
                        CapturedFile::Binary(bytes)
                    } else {
                        CapturedFile::Text(String::from_utf8(bytes).map_err(io::Error::other)?)
                    };
                self.files.insert(path, content);
            }
        }
        Ok(())
    }
}

fn root_match(expected: &Path, observed: &str) -> io::Result<bool> {
    let path = Path::new(observed).canonicalize()?;
    Ok(expected.canonicalize()? == path)
}

#[cfg(windows)]
const CONFIG_SHA256: &str = "c55a8f1e38eaa8cc9f34f1c042749ca2c2991a51afc983f28b2ad0b93b6927f5";

pub(crate) fn unix_root_document(path: &str) -> bool {
    cfg!(unix) && matches!(path, "AGENTS.md" | "readme.md" | "README.md")
}

fn unix_binary_asset(path: &str) -> bool {
    cfg!(unix) && path.ends_with(".jpg")
}

fn unix_inventory_only(path: &str) -> bool {
    (cfg!(unix)
        && matches!(
            path,
            ".editorconfig"
                | ".npmrc"
                | ".gitattributes"
                | ".github/workflows/main.yml"
                | ".npmignore"
                | "LICENSE"
                | "license"
                | "pnpm-lock.yaml"
        ))
        || unix_binary_asset(path)
}

fn flat_test_inventory_only(path: &str) -> bool {
    matches!(
        path,
        ".editorconfig" | ".npmrc" | ".gitattributes" | "license"
    ) || path
        .strip_prefix(".github/workflows/")
        .is_some_and(|filename| {
            !filename.contains('/')
                && filename
                    .rsplit_once('.')
                    .is_some_and(|(stem, ext)| !stem.is_empty() && matches!(ext, "yml" | "yaml"))
        })
}

fn permits_input(path: &str) -> bool {
    unix_root_document(path)
        || unix_inventory_only(path)
        || matches!(path, ".gitignore" | "package.json" | "tsconfig.json")
        || path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| matches!(ext, "ts" | "tsx" | "json"))
}

fn closed_pattern(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != ".."
                && part.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'*' | b'@')
                })
        })
}

fn check_compiler_options(
    value: &Value,
    build_output: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let options = value
        .as_object()
        .ok_or("expected TypeScript compiler options")?;
    for (key, value) in options {
        match key.as_str() {
            key if build_output.is_some_and(|output| observed_build_option(key, value, output)) => {
            }
            "moduleResolution" => require(
                value == "bundler",
                "only Bundler module resolution is observed",
            )?,
            "baseUrl" => require(value == ".", "only root TypeScript baseUrl is observed")?,
            "paths" => {
                let paths = value
                    .as_object()
                    .ok_or("expected TypeScript paths object")?;
                require(
                    paths.iter().all(|(key, value)| {
                        closed_pattern(key)
                            && value.as_array().is_some_and(|paths| {
                                paths
                                    .iter()
                                    .all(|path| path.as_str().is_some_and(closed_pattern))
                            })
                    }),
                    "TypeScript path mappings must stay within the captured repository",
                )?;
            }
            _ => return Err("unobserved TypeScript compiler option".into()),
        }
    }
    Ok(())
}

fn closed_build_directory(value: &Value) -> bool {
    value.as_str().is_some_and(|path| {
        let path = path.strip_prefix("./").unwrap_or(path);
        path.split('/').all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'-' | b'_')
                })
        })
    })
}

fn observed_build_option(key: &str, value: &Value, output: &str) -> bool {
    match key {
        "target" => matches!(value.as_str(), Some("es6" | "es2022")),
        "module" => matches!(value.as_str(), Some("commonjs" | "es6")),
        "moduleResolution" => value == "node",
        "lib" => value == &json!(["es6"]),
        "suppressImplicitAnyIndexErrors" => value == &Value::Bool(true),
        "rootDir" => closed_build_directory(value),
        "outDir" | "declarationDir" => {
            closed_build_directory(value)
                && value
                    .as_str()
                    .is_some_and(|path| path.strip_prefix("./").unwrap_or(path) == output)
        }
        "strict"
        | "esModuleInterop"
        | "skipLibCheck"
        | "forceConsistentCasingInFileNames"
        | "declaration"
        | "strictNullChecks"
        | "downlevelIteration"
        | "alwaysStrict"
        | "sourceMap"
        | "removeComments"
        | "noImplicitReturns"
        | "noUnusedLocals"
        | "noUnusedParameters"
        | "noImplicitAny"
        | "noImplicitThis" => value.is_boolean(),
        _ => false,
    }
}

fn matches_dependency_free_v8_config(bytes: &[u8]) -> bool {
    format!("{:x}", Sha256::digest(bytes))
        == "735ece47fb45dc0dacebe175dd241afc53dad702c2532feed5adf0cf998a214d"
}

fn matches_default_v8_config(bytes: &[u8]) -> bool {
    bytes == include_bytes!("../../../packages/core/src/config-defaults-v1.json")
}

fn check_config(config: &str) -> io::Result<()> {
    #[cfg(windows)]
    let supported = format!("{:x}", Sha256::digest(config.as_bytes())) == CONFIG_SHA256;
    #[cfg(unix)]
    let supported = json_token_bytes(config).eq(json_token_bytes(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    )));
    require(
        supported,
        "Semctx config outside the observed legacy v1 profile",
    )
}

#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
pub(crate) fn matches_typescript_python_v2_config(source: &str) -> bool {
    serde_json::from_str::<Value>(source)
        .ok()
        .zip(typescript_python_v2_config().ok())
        .is_some_and(|(parsed, expected)| parsed == expected)
}

#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
fn typescript_python_v2_config() -> Result<Value, serde_json::Error> {
    let mut expected: Value = serde_json::from_str(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    ))?;
    expected["version"] = json!(2);
    expected["selectionMode"] = json!("globs-v1");
    expected["docsDirs"] = json!([]);
    expected["include"] = json!(["src/*.ts", "**/*.py"]);
    expected["languages"] = json!({"typescript":"on","python":"on","markdown":"off","sql":"off"});
    Ok(expected)
}

#[cfg(unix)]
fn json_token_bytes(source: &str) -> impl Iterator<Item = u8> + '_ {
    let mut quoted = false;
    let mut escaped = false;
    source.bytes().filter(move |byte| {
        if std::mem::take(&mut escaped) {
            return true;
        }
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => escaped = true,
            b' ' | b'\t' | b'\r' | b'\n' => return quoted,
            _ => {}
        }
        true
    })
}

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, feature = "windows-observation-witness")
))]
pub(crate) fn verified_config(root: &Path) -> Result<(Value, String), Box<dyn std::error::Error>> {
    let (_, root) = open_root(root)?;
    let config = String::from_utf8(read(&root.child(".semctx")?, "config.json")?)?;
    check_config(&config)?;
    Ok((serde_json::from_str(&config)?, config))
}

fn closed_npm_build_output<'a>(
    manifest: &'a serde_json::Map<String, Value>,
    files: &BTreeMap<String, CapturedFile>,
) -> Option<&'a str> {
    let main = manifest.get("main").and_then(Value::as_str)?;
    let (output, _) = main.split_once('/')?;
    let stem = main.strip_suffix(".js")?;
    (stem.split('/').all(|part| {
        !part.is_empty()
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
            })
    }) && manifest.get("module").and_then(Value::as_str) == Some(main)
        && manifest.get("files") == Some(&json!([output]))
        && !files.keys().any(|path| {
            path == output
                || path
                    .strip_prefix(output)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        })
        && matches!(
            manifest.get("scripts"),
            Some(scripts)
                if scripts == &json!({"build": "tsc"})
                    || scripts == &json!({"build": "tsc", "start": "tsc --watch"})
        )
        && manifest
            .get("devDependencies")
            .and_then(Value::as_object)
            .filter(|dependencies| dependencies.len() == 1)
            .and_then(|dependencies| dependencies.get("typescript"))
            .and_then(Value::as_str)
            .is_some_and(|version| {
                let version = version.strip_prefix('^').unwrap_or(version);
                version.split('.').count() == 3
                    && version.split('.').all(|number| {
                        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    })
            }))
    .then_some(output)
}

fn check_inputs(
    files: &BTreeMap<String, CapturedFile>,
    config: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    check_config(config)?;
    check_repository_inputs(files, cfg!(unix))
}

fn check_repository_inputs(
    files: &BTreeMap<String, CapturedFile>,
    allow_closed_npm: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    check_repository_inputs_with_test_config(files, allow_closed_npm, false, false)
}

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
fn check_plain_test_configuration(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum CompilerOptions {
        NoEmit {
            #[serde(rename = "noEmit")]
            no_emit: bool,
        },
    }

    #[derive(serde::Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum TestConfiguration {
        Plain {
            include: [String; 1],
            #[serde(rename = "compilerOptions")]
            compiler_options: CompilerOptions,
        },
    }

    let TestConfiguration::Plain {
        include,
        compiler_options: CompilerOptions::NoEmit { no_emit },
    } = serde_json::from_slice(bytes)
        .map_err(|_| "unsupported flat test TypeScript configuration")?;
    require(
        include[0] == "." && no_emit,
        "unsupported flat test TypeScript configuration",
    )?;
    Ok(())
}

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
fn flat_test_configuration_inherits_package(
    root: Option<&[u8]>,
    nested: Option<&[u8]>,
) -> Result<bool, Box<dyn std::error::Error>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum RootOptions {
        Source {
            #[serde(rename = "rootDir")]
            root_dir: String,
        },
    }

    #[derive(serde::Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum TestOptions {
        Tests {
            #[serde(rename = "rootDir")]
            root_dir: String,
            #[serde(rename = "noEmit")]
            no_emit: bool,
            types: [String; 1],
        },
    }

    #[derive(serde::Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Config<Options> {
        Inherited {
            extends: String,
            include: [String; 1],
            #[serde(rename = "compilerOptions")]
            options: Options,
        },
    }

    let Some(nested) = nested else {
        return Ok(false);
    };
    if check_plain_test_configuration(nested).is_ok() {
        return Ok(false);
    }
    let unsupported = "unsupported paired TypeScript package configuration";
    let Config::Inherited {
        extends,
        include,
        options:
            TestOptions::Tests {
                root_dir,
                no_emit,
                types,
            },
    } = serde_json::from_slice(nested).map_err(|_| unsupported)?;
    require(
        extends == "@sindresorhus/tsconfig"
            && include[0] == "."
            && root_dir == ".."
            && no_emit
            && types[0] == "node",
        unsupported,
    )?;
    let Config::Inherited {
        extends,
        include,
        options: RootOptions::Source { root_dir },
    } = serde_json::from_slice(root.ok_or(unsupported)?).map_err(|_| unsupported)?;
    require(
        extends == "@sindresorhus/tsconfig"
            && matches!(root_dir.as_str(), "src" | "source")
            && root_dir == include[0],
        unsupported,
    )?;
    Ok(true)
}

fn check_repository_inputs_with_test_config(
    files: &BTreeMap<String, CapturedFile>,
    allow_closed_npm: bool,
    plain_test_config: bool,
    inherited_package: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    if let Some(attributes) = files.get(".gitattributes") {
        require(
            attributes.as_bytes() == b"* text=auto eol=lf\n",
            "unsupported root Git attributes policy",
        )?;
    }
    if let Some(npm_config) = files.get(".npmrc") {
        require(
            npm_config.as_bytes() == b"package-lock=false\n",
            "unsupported root npm configuration",
        )?;
    }
    let mut historical_build_manifest = false;
    let mut inert_build_manifest = false;
    let mut build_output = None;
    if let Some(package) = files.get("package.json").and_then(CapturedFile::as_text) {
        let value: Value = serde_json::from_str(package)?;
        let object = value.as_object().ok_or("expected package object")?;
        historical_build_manifest = cfg!(unix)
            && object.get("main") == Some(&json!("dist/index.js"))
            && object.get("types") == Some(&json!("dist/index.d.ts"))
            && object.get("scripts") == Some(&json!({"build": "tsc"}))
            && object.get("devDependencies") == Some(&json!({"typescript": "^5.3.3"}))
            && !files.keys().any(|path| path.starts_with("dist/"));
        let closed_output = allow_closed_npm
            .then(|| closed_npm_build_output(object, files))
            .flatten();
        let closed_npm_build = closed_output.is_some();
        inert_build_manifest = historical_build_manifest || closed_npm_build;
        build_output = closed_output
            .or(historical_build_manifest.then_some("dist"))
            .map(str::to_owned);
        #[cfg(any(
            all(
                feature = "linux-x64-flat-v8-test-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ),
            all(
                feature = "linux-arm64-flat-v8-test-witness",
                target_os = "linux",
                target_arch = "aarch64"
            ),
            all(
                feature = "macos-closed-v8-worker",
                target_os = "macos",
                target_arch = "aarch64"
            )
        ))]
        let readable_exports = plain_test_config
            && inherited_package
            && flat_test_package::compiler_readable(object, files.keys());
        #[cfg(not(any(
            all(
                feature = "linux-x64-flat-v8-test-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ),
            all(
                feature = "linux-arm64-flat-v8-test-witness",
                target_os = "linux",
                target_arch = "aarch64"
            ),
            all(
                feature = "macos-closed-v8-worker",
                target_os = "macos",
                target_arch = "aarch64"
            )
        )))]
        let readable_exports = false;
        require(
            readable_exports
                || object.iter().all(|(key, value)| match key.as_str() {
                    "name" | "version" => value.is_string(),
                    "private" => value.is_boolean(),
                    "type" if !closed_npm_build => {
                        matches!(value.as_str(), Some("module" | "commonjs"))
                    }
                    "description" | "license" if allow_closed_npm => value.is_string(),
                    "keywords" if allow_closed_npm => value
                        .as_array()
                        .is_some_and(|keywords| keywords.iter().all(Value::is_string)),
                    "main" | "scripts" | "devDependencies" => inert_build_manifest,
                    "types" => historical_build_manifest,
                    "module" | "files" if closed_npm_build => true,
                    "dependencies" if closed_npm_build => {
                        value.as_object().is_some_and(|deps| deps.is_empty())
                    }
                    "homepage" if closed_npm_build => value.is_string(),
                    "bugs" if closed_npm_build => value.as_object().is_some_and(|bugs| {
                        bugs.len() == 1 && bugs.get("url").is_some_and(Value::is_string)
                    }),
                    "author" if inert_build_manifest => value.is_string(),
                    "repository" if inert_build_manifest => {
                        value.as_object().is_some_and(|repository| {
                            repository.len() == 2
                                && repository.get("type") == Some(&json!("git"))
                                && repository.get("url").is_some_and(Value::is_string)
                        })
                    }
                    _ => false,
                }),
            "package manifest unsupported by bounded TS resolver",
        )?;
    }
    if !inherited_package
        && let Some(config) = files.get("tsconfig.json").and_then(CapturedFile::as_text)
    {
        let value: Value = serde_json::from_str(config)?;
        let object = value
            .as_object()
            .ok_or("expected TypeScript configuration object")?;
        let historical_build_config = historical_build_manifest
            && value
                == json!({
                    "compilerOptions": {
                        "target": "es6", "module": "commonjs", "strict": true,
                        "esModuleInterop": true, "skipLibCheck": true,
                        "forceConsistentCasingInFileNames": true, "outDir": "./dist",
                        "declaration": true, "declarationDir": "./dist",
                    },
                    "include": ["src/**/*.ts"],
                    "exclude": ["node_modules", "dist"],
                });
        for (key, value) in object {
            match key.as_str() {
                "files" | "include" | "exclude" => {
                    let paths = value.as_array().ok_or("expected TypeScript path array")?;
                    require(
                        paths
                            .iter()
                            .all(|path| path.as_str().is_some_and(closed_pattern)),
                        "TypeScript config paths must stay within the captured repository",
                    )?;
                }
                "compilerOptions" if historical_build_config => (),
                "compilerOptions" => check_compiler_options(
                    value,
                    build_output
                        .as_deref()
                        .filter(|_| !object.contains_key("extends")),
                )?,
                "extends" if cfg!(unix) => {
                    let path = value
                        .as_str()
                        .and_then(|path| path.strip_prefix("./"))
                        .filter(|path| {
                            path.ends_with(".json")
                                && !path.contains(['/', '*', '@'])
                                && !matches!(*path, "package.json" | "tsconfig.json")
                                && closed_pattern(path)
                        })
                        .ok_or("expected an explicit root-relative TypeScript base JSON file")?;
                    let inherited: Value = serde_json::from_str(
                        files
                            .get(path)
                            .and_then(CapturedFile::as_text)
                            .ok_or("TypeScript base configuration is not retained")?,
                    )?;
                    let inherited = inherited
                        .as_object()
                        .filter(|object| object.len() == 1)
                        .and_then(|object| object.get("compilerOptions"))
                        .ok_or(
                            "expected a TypeScript base configuration with compilerOptions alone",
                        )?;
                    check_compiler_options(inherited, None)?;
                }
                _ => return Err("unobserved TypeScript configuration field".into()),
            }
        }
    }
    require(
        !files.keys().any(|path| {
            (path.ends_with("/tsconfig.json")
                && !(plain_test_config && path == "test/tsconfig.json"))
                || path.ends_with("/package.json")
                || path
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name == "jsconfig.json")
        }),
        "nested compiler/workspace configuration unsupported",
    )?;
    Ok(inert_build_manifest)
}

fn require_absent_ancestor_inputs(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for parent in root.ancestors().skip(1) {
        for name in [
            "node_modules",
            "package.json",
            "tsconfig.json",
            "jsconfig.json",
        ] {
            match parent.join(name).symlink_metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                _ => {
                    return Err(format!(
                        "ancestor resolver input refused: {}/{}",
                        parent.display(),
                        name
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}

fn require_local_git_objects(root_guard: &Directory) -> io::Result<()> {
    let git_root = root_guard.child(".git")?;
    let objects = git_root.child("objects")?;
    let info = objects.child("info")?;
    for name in ["alternates", "http-alternates"] {
        require(
            info.entry(name)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
            format!("external Git object source refused: {name}"),
        )?;
    }
    Ok(())
}

#[cfg(any(unix, all(windows, feature = "windows-v8-publication-preview")))]
pub struct LocalSourceFence {
    tracked: BTreeMap<String, Blob>,
    expected_dirs: BTreeSet<String>,
    digests: BTreeMap<String, [u8; 32]>,
    config: String,
    exact_overlay: bool,
}

#[cfg(any(unix, all(windows, feature = "windows-v8-publication-preview")))]
impl LocalSourceFence {
    #[cfg(unix)]
    pub fn revalidate(&self, root: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let (_, directory) = open_root(root)?;
        self.revalidate_directory(root, &directory)
    }

    fn revalidate_directory(
        &self,
        root: &Path,
        directory: &Directory,
    ) -> Result<(), Box<dyn std::error::Error>> {
        require_absent_ancestor_inputs(root)?;
        require_local_git_objects(directory)?;
        let mut current = Capture {
            tracked: &self.tracked,
            expected_dirs: self.expected_dirs.clone(),
            files: BTreeMap::new(),
            budget: REPOSITORY_LIMIT,
            exact_overlay: self.exact_overlay,
            windows_v8: cfg!(windows),
        };
        current.walk(directory, "")?;
        let workspace = directory.child(".semctx")?;
        require(
            workspace.case_insensitive_file("config.json", "CONFIG.JSON")?
                == cfg!(any(target_os = "macos", windows))
                && read(&workspace, "config.json")? == self.config.as_bytes()
                && current.files.len() == self.digests.len()
                && current.files.iter().all(|(path, file)| {
                    self.digests.get(path).is_some_and(|expected| {
                        Sha256::digest(file.as_bytes()).as_slice() == expected
                    })
                }),
            "local TypeScript sources changed during verification recording",
        )?;
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) fn observe_with_local_fence(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
    version: CaptureVersion,
) -> Result<(Value, LocalSourceFence), Box<dyn std::error::Error>> {
    let mut retained = None;
    let input = observe_inputs(root, captured_at, sdk_json, version, |capture, config| {
        retained = Some(local_source_fence(capture, config));
    })?;
    Ok((
        input,
        retained.ok_or("local TypeScript source observation unavailable")?,
    ))
}

#[cfg(any(unix, all(windows, feature = "windows-v8-publication-preview")))]
fn local_source_fence(capture: &Capture<'_>, config: &str) -> LocalSourceFence {
    LocalSourceFence {
        tracked: capture.tracked.clone(),
        expected_dirs: capture.expected_dirs.clone(),
        digests: capture
            .files
            .iter()
            .map(|(path, contents)| (path.clone(), Sha256::digest(contents.as_bytes()).into()))
            .collect(),
        config: config.to_owned(),
        exact_overlay: capture.exact_overlay,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CaptureVersion {
    Clean,
    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "v8-overlay-shadow-witness",
            any(
                all(target_os = "linux", target_arch = "aarch64"),
                all(
                    target_os = "macos",
                    any(target_arch = "aarch64", target_arch = "x86_64")
                )
            )
        )
    ))]
    ExactOverlay(v8_overlay::OverlayAdmission),
    #[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
    WindowsPinnedPackage,
    #[cfg(all(windows, feature = "windows-v8-capture-witness"))]
    WindowsV8 {
        physical_flat: bool,
    },
    #[cfg(all(test, windows, feature = "windows-v8-publication-preview"))]
    WindowsV8TopologyWitness,
    #[cfg(unix)]
    CleanOneMigration,
    #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
    CleanTypeScriptPythonV2,
    #[cfg(all(unix, feature = "dirty-worktree-witness"))]
    DirtyWorktree,
    #[cfg(all(unix, feature = "dirty-worktree-witness"))]
    DirtyHead,
}

impl CaptureVersion {
    fn closed_workspace(self) -> bool {
        #[cfg(any(
            all(
                feature = "linux-x64-flat-v8-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ),
            all(
                feature = "v8-overlay-shadow-witness",
                any(
                    all(target_os = "linux", target_arch = "aarch64"),
                    all(
                        target_os = "macos",
                        any(target_arch = "aarch64", target_arch = "x86_64")
                    )
                )
            )
        ))]
        if let Self::ExactOverlay(profile) = self {
            return profile.closed_workspace();
        }
        false
    }

    fn allows_plain_test_config(self) -> bool {
        #[cfg(any(
            all(
                feature = "linux-x64-flat-v8-test-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ),
            all(
                feature = "linux-arm64-flat-v8-test-witness",
                target_os = "linux",
                target_arch = "aarch64"
            ),
            all(
                feature = "macos-closed-v8-worker",
                target_os = "macos",
                target_arch = "aarch64"
            )
        ))]
        if let Self::ExactOverlay(profile) = self {
            return profile.allows_plain_test_config();
        }
        false
    }

    fn uses_dependency_free_source_profile(self) -> bool {
        #[cfg(any(
            all(
                feature = "linux-x64-flat-v8-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ),
            all(
                feature = "v8-overlay-shadow-witness",
                any(
                    all(target_os = "linux", target_arch = "aarch64"),
                    all(
                        target_os = "macos",
                        any(target_arch = "aarch64", target_arch = "x86_64")
                    )
                )
            )
        ))]
        if let Self::ExactOverlay(profile) = self {
            return profile.uses_dependency_free_source_profile();
        }
        false
    }

    fn exact_overlay(self) -> bool {
        match self {
            #[cfg(any(
                all(
                    feature = "linux-x64-flat-v8-record-preview",
                    target_os = "linux",
                    target_arch = "x86_64"
                ),
                all(
                    feature = "v8-overlay-shadow-witness",
                    any(
                        all(target_os = "linux", target_arch = "aarch64"),
                        all(
                            target_os = "macos",
                            any(target_arch = "aarch64", target_arch = "x86_64")
                        )
                    )
                )
            ))]
            Self::ExactOverlay(profile) => !profile.dependency_free(),
            _ => false,
        }
    }

    #[cfg(all(windows, feature = "windows-v8-capture-witness"))]
    fn windows_v8_topology_witness(self) -> bool {
        #[cfg(all(test, feature = "windows-v8-publication-preview"))]
        if matches!(self, Self::WindowsV8TopologyWitness) {
            return true;
        }
        false
    }

    fn windows_v8(self) -> bool {
        #[cfg(all(windows, feature = "windows-v8-capture-witness"))]
        if matches!(self, Self::WindowsV8 { .. }) || self.windows_v8_topology_witness() {
            return true;
        }
        false
    }

    fn skips_dependency_tree(self) -> bool {
        #[cfg(all(windows, feature = "windows-v8-capture-witness"))]
        if matches!(
            self,
            Self::WindowsV8 {
                physical_flat: true
            }
        ) || self.windows_v8_topology_witness()
        {
            return true;
        }
        self.exact_overlay()
    }

    fn pinned_windows_package(self) -> bool {
        match self {
            #[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
            Self::WindowsPinnedPackage => true,
            _ => false,
        }
    }
}

#[cfg(all(unix, feature = "dirty-worktree-witness"))]
fn validate_single_dirty_path(
    root: &Path,
    path: &str,
    blob: &Blob,
    worktree: &[u8],
) -> io::Result<()> {
    use sha1::Sha1;

    let name = path
        .strip_prefix("src/")
        .and_then(|name| name.strip_suffix(".ts"));
    require(
        name.is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }) && blob.oid.len() == 40,
        "expected one ordinary TypeScript file directly under src",
    )?;
    let status = git(
        root,
        &[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
    )?;
    let expected = format!("1 .M N... 100644 100644 100644 {0} {0} {path}\0", blob.oid);
    require(
        status == expected.as_bytes(),
        "expected one unstaged TypeScript modification",
    )?;
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", worktree.len()));
    hash.update(worktree);
    let worktree_blob = format!("{:x}", hash.finalize());
    let patch = git(
        root,
        &[
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "HEAD",
            "--",
            ".",
        ],
    )?;
    let header = format!(
        "diff --git a/{path} b/{path}\nindex {}..{worktree_blob} 100644\n--- a/{path}\n+++ b/{path}\n@@ ",
        blob.oid,
    );
    require(
        patch.starts_with(header.as_bytes()),
        "tracked Git diff does not bind captured TypeScript bytes",
    )
}

#[cfg(all(unix, feature = "dirty-worktree-witness"))]
pub(crate) fn observe_dirty(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
    version: CaptureVersion,
) -> Result<Value, Box<dyn std::error::Error>> {
    observe_inputs(root, captured_at, sdk_json, version, |_, _| ())
}

pub fn observe(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
) -> Result<Value, Box<dyn std::error::Error>> {
    observe_inputs(
        root,
        captured_at,
        sdk_json,
        CaptureVersion::Clean,
        |_, _| (),
    )
}

#[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
pub(crate) fn observe_pinned_package(
    package: &PinnedPackage,
    captured_at: &str,
    sdk_json: &[u8],
) -> Result<Value, Box<dyn std::error::Error>> {
    observe_inputs(
        package.root(),
        captured_at,
        sdk_json,
        CaptureVersion::WindowsPinnedPackage,
        |_, _| (),
    )
}

#[cfg(unix)]
pub(crate) fn observe_one_migration(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
) -> Result<Value, Box<dyn std::error::Error>> {
    observe_inputs(
        root,
        captured_at,
        sdk_json,
        CaptureVersion::CleanOneMigration,
        |_, _| (),
    )
}

#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
pub(crate) fn observe_typescript_python_v2(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
) -> Result<(Value, RetainedTypeScriptPythonV2), Box<dyn std::error::Error>> {
    let mut retained = None;
    let fixture = observe_inputs_guarded(
        root,
        captured_at,
        sdk_json,
        CaptureVersion::CleanTypeScriptPythonV2,
        |root, directory, capture| {
            retained = Some(RetainedTypeScriptPythonV2::capture(
                root, directory, capture,
            )?);
            Ok(())
        },
        |_, _, _| (),
    )?;
    let retained = retained.ok_or("missing retained mixed inputs")?;
    let config_path = root.join(".semctx/config.json");
    require(
        config_path
            .to_str()
            .and_then(|path| fixture["fixtureReads"][path].as_str())
            == Some(retained.raw_config()),
        "mixed v2 config changed during capture",
    )?;
    retained.require_current()?;
    Ok((fixture, retained))
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
const WINDOWS_V8_DIAGNOSTIC_CLOCK: &str = "2026-12-03T14:51:28.238Z";

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
pub(crate) const WINDOWS_V8_FIXTURE_HEAD: &str = "3ad702542b620506aef816470dda55973d222e3d";

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
const WINDOWS_V8_FIXTURE_TREE: &str = "1d429160f9c58b1244eb61dad794358ce83c7c51";

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
fn windows_v8_git_coordinate(
    root: &Path,
    revision: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let output = String::from_utf8(git(root, &["rev-parse", "--verify", revision])?)?;
    Ok(output
        .strip_suffix("\r\n")
        .or_else(|| output.strip_suffix('\n'))
        .ok_or("missing Windows V8 Git coordinate terminator")?
        .to_owned())
}

#[cfg(all(windows, feature = "windows-v8-publication-preview"))]
fn check_windows_physical_topology(
    files: &BTreeMap<String, CapturedFile>,
) -> Result<(), Box<dyn std::error::Error>> {
    let source_directory = ["src", "source"]
        .into_iter()
        .find(|directory| {
            files.keys().any(|path| {
                path.split_once('/')
                    .is_some_and(|(parent, leaf)| parent == *directory && leaf.ends_with(".ts"))
            })
        })
        .ok_or("missing Windows physical TypeScript sources")?;
    let mut has_tests = false;
    for path in files.keys() {
        let root_input = matches!(
            path.as_str(),
            ".editorconfig"
                | ".gitattributes"
                | ".github/workflows/main.yml"
                | ".gitignore"
                | ".npmrc"
                | "LICENSE"
                | "license"
                | "package.json"
                | "tsconfig.json"
                | "test/tsconfig.json"
        ) || (!path.contains('/')
            && (path.ends_with(".md") || path.ends_with(".mdx")));
        if root_input {
            continue;
        }
        let source = path.split_once('/').is_some_and(|(parent, leaf)| {
            if leaf.contains('/') || !leaf.ends_with(".ts") || leaf.ends_with(".d.ts") {
                return false;
            }
            has_tests |= parent == "test";
            parent == source_directory || parent == "test"
        });
        require(
            source,
            format!("unsupported Windows physical source path: {path}"),
        )?;
    }
    require(has_tests, "missing Windows physical TypeScript tests")?;
    let input = |path: &str| {
        files
            .get(path)
            .and_then(CapturedFile::as_text)
            .ok_or_else(|| format!("missing Windows physical resolver input: {path}"))
    };
    let root: Value = serde_json::from_str(input("tsconfig.json")?)?;
    let test: Value = serde_json::from_str(input("test/tsconfig.json")?)?;
    require(
        root == json!({
            "extends": "@sindresorhus/tsconfig", "include": [source_directory],
            "compilerOptions": {"rootDir": source_directory},
        }) && test
            == json!({
                "extends": "@sindresorhus/tsconfig", "include": ["."],
                "compilerOptions": {"rootDir": "..", "noEmit": true, "types": ["node"]},
            }),
        "unexpected Windows physical TypeScript configuration",
    )?;
    let package: Value = serde_json::from_str(input("package.json")?)?;
    require(
        package
            .as_object()
            .is_some_and(|object| flat_test_package::compiler_readable(object, files.keys())),
        "unexpected Windows physical compiler manifest",
    )?;
    if let Some(attributes) = files.get(".gitattributes") {
        require(
            attributes.as_bytes() == b"* text=auto eol=lf\n",
            "unsupported root Git attributes policy",
        )?;
    }
    Ok(())
}

#[cfg(all(windows, feature = "windows-v8-publication-preview"))]
fn matches_windows_v8_profile(
    root: &Path,
    expected_head: &str,
    expected_tree: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let head = windows_v8_git_coordinate(root, "HEAD")?;
    Ok(head == expected_head
        && windows_v8_git_coordinate(root, &format!("{head}^{{tree}}"))? == expected_tree)
}

#[cfg(all(windows, feature = "windows-v8-publication-preview"))]
pub fn matches_physical_flat_test_profile(root: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let (root, directory) = open_root(root)?;
    let _git_directory = directory.child(".git")?;
    require_local_git_objects(&directory)?;
    matches_windows_v8_profile(&root, WINDOWS_V8_FIXTURE_HEAD, WINDOWS_V8_FIXTURE_TREE)
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
pub fn with_windows_v8_capture<T>(
    root: &Path,
    sdk: &[u8],
    direct_types_at: Option<&str>,
    run: impl FnOnce(Value) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    let (version, at) = match direct_types_at {
        Some(at) => (CaptureVersion::Clean, at),
        None => (
            CaptureVersion::WindowsV8 {
                physical_flat: false,
            },
            WINDOWS_V8_DIAGNOSTIC_CLOCK,
        ),
    };
    let (held, request) = RetainedWindowsV8::capture(
        root,
        sdk.to_vec(),
        at,
        version,
        None,
        WindowsV8WorkspaceMode::ConfigOnly,
    )?;
    held.complete_diagnostic(run(request)?)
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
pub fn with_windows_v8_physical_flat_capture<T>(
    root: &Path,
    sdk: &[u8],
    metadata: &str,
    run: impl FnOnce(Value) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    let (held, request) = retain_windows_v8_physical_flat_capture(
        root,
        sdk.to_vec(),
        WINDOWS_V8_DIAGNOSTIC_CLOCK,
        metadata,
        WindowsV8WorkspaceMode::ConfigOnly,
    )?;
    held.complete_diagnostic(run(request)?)
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
pub(crate) fn retain_windows_v8_physical_flat_capture(
    root: &Path,
    sdk: Vec<u8>,
    at: &str,
    metadata: &str,
    workspace_mode: WindowsV8WorkspaceMode,
) -> Result<(RetainedWindowsV8, Value), Box<dyn std::error::Error>> {
    RetainedWindowsV8::capture(
        root,
        sdk,
        at,
        CaptureVersion::WindowsV8 {
            physical_flat: true,
        },
        Some(metadata),
        workspace_mode,
    )
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
pub(crate) struct RetainedWindowsV8 {
    root: PathBuf,
    directory: Directory,
    workspace: Directory,
    git_directory: Directory,
    topology_git_info: Option<Directory>,
    config: std::fs::File,
    workspace_contents: WindowsV8Workspace,
    _index: std::fs::File,
    _head: std::fs::File,
    #[cfg(feature = "windows-v8-publication-preview")]
    source_head: String,
    _source_directories: BTreeMap<String, Directory>,
    source_files: Vec<std::fs::File>,
    #[cfg(feature = "windows-v8-publication-preview")]
    local_fence: Option<LocalSourceFence>,
    dependencies: Option<windows::flat_dependencies::Dependencies>,
    sdk: Vec<u8>,
    at: String,
    version: CaptureVersion,
    capture: Value,
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
fn check_windows_topology_git_info(git_directory: &Directory, info: &Directory) -> io::Result<()> {
    let mut names = ["HEAD", "index", "info", "objects"]
        .into_iter()
        .collect::<BTreeSet<_>>();
    for name in git_directory.entries()? {
        names.remove(name?.as_str());
        if names.is_empty() {
            break;
        }
    }
    require(names.is_empty(), "aliased Windows Git capture coordinate")?;
    require(
        git_directory.child("info")?.identity()? == info.identity()?,
        "Windows Git info directory identity changed",
    )?;
    require(
        info.entry("attributes")
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
        "local Git conversion attributes refused",
    )?;
    Ok(())
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
fn require_windows_v8_config_only(workspace: &Directory) -> io::Result<()> {
    require(
        workspace
            .entries()?
            .take(2)
            .collect::<io::Result<Vec<_>>>()?
            == ["config.json"],
        "unexpected Windows V8 workspace material",
    )
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
#[derive(Clone, Copy)]
pub(crate) enum WindowsV8WorkspaceMode {
    ConfigOnly,
    #[cfg(feature = "windows-v8-publication-preview")]
    Recorded,
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
enum WindowsV8Workspace {
    ConfigOnly,
    #[cfg(feature = "windows-v8-publication-preview")]
    Recorded {
        database: std::fs::File,
        state: std::fs::File,
    },
}

#[cfg(all(windows, feature = "windows-v8-publication-preview"))]
fn require_windows_v8_recorded_workspace(workspace: &Directory) -> io::Result<()> {
    let names = workspace
        .entries()?
        .take(4)
        .collect::<io::Result<BTreeSet<_>>>()?;
    require(
        names.iter().map(String::as_str).eq([
            "config.json",
            "semctx.db",
            "verification-state.json",
        ]),
        "unexpected recorded Windows V8 workspace material",
    )
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
impl WindowsV8Workspace {
    fn retain(workspace: &Directory, mode: WindowsV8WorkspaceMode) -> io::Result<Self> {
        match mode {
            WindowsV8WorkspaceMode::ConfigOnly => {
                require_windows_v8_config_only(workspace)?;
                Ok(Self::ConfigOnly)
            }
            #[cfg(feature = "windows-v8-publication-preview")]
            WindowsV8WorkspaceMode::Recorded => {
                require_windows_v8_recorded_workspace(workspace)?;
                let held = Self::Recorded {
                    database: workspace.read_file("semctx.db")?,
                    state: workspace.read_file("verification-state.json")?,
                };
                held.revalidate_recorded(workspace)?;
                Ok(held)
            }
        }
    }

    fn revalidate_recorded(&self, workspace: &Directory) -> io::Result<()> {
        #[cfg(not(feature = "windows-v8-publication-preview"))]
        let _ = workspace;
        match self {
            Self::ConfigOnly => Ok(()),
            #[cfg(feature = "windows-v8-publication-preview")]
            Self::Recorded { database, state } => {
                windows::require_single_link(database)?;
                windows::require_single_link(state)?;
                require_windows_v8_recorded_workspace(workspace)
            }
        }
    }
}

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
impl RetainedWindowsV8 {
    fn capture(
        root: &Path,
        sdk: Vec<u8>,
        at: &str,
        version: CaptureVersion,
        metadata: Option<&str>,
        workspace_mode: WindowsV8WorkspaceMode,
    ) -> Result<(Self, Value), Box<dyn std::error::Error>> {
        require(
            format!("{:x}", Sha256::digest(&sdk))
                == "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc",
            "unexpected Windows V8 SDK",
        )?;
        if let Some(metadata) = metadata {
            let mut digest = Sha256::new();
            digest.update(metadata.as_bytes());
            digest.update(b"\n");
            require(
                format!("{:x}", digest.finalize())
                    == "a2d475bcbd42fb2aadd831ebdaffccc4c565eac5c75a4cea19a3b78b3e33d4ff",
                "unexpected Windows physical dependency inventory",
            )?;
        }
        let requested = root;
        let (root, directory) = open_root(requested)?;
        let workspace = directory.child(".semctx")?;
        let git_directory = directory.child(".git")?;
        let topology_git_info = if version.windows_v8_topology_witness() {
            require(
                requested.as_os_str() == root.as_os_str(),
                "Windows physical topology requires exact normalized root spelling",
            )?;
            let git_info = git_directory.child("info")?;
            check_windows_topology_git_info(&git_directory, &git_info)?;
            Some(git_info)
        } else {
            None
        };
        let retain_workspace = || -> io::Result<_> {
            let contents = WindowsV8Workspace::retain(&workspace, workspace_mode)?;
            let config = workspace.read_file("config.json")?;
            Ok((contents, config))
        };
        let recorded_workspace = match workspace_mode {
            WindowsV8WorkspaceMode::ConfigOnly => None,
            #[cfg(feature = "windows-v8-publication-preview")]
            WindowsV8WorkspaceMode::Recorded => Some(retain_workspace()?),
        };
        if metadata.is_some() && !version.windows_v8_topology_witness() {
            require(
                windows_v8_git_coordinate(&root, "HEAD^{tree}")? == WINDOWS_V8_FIXTURE_TREE,
                "unexpected Windows physical TypeScript Git tree",
            )?;
        }

        let (workspace_contents, config) = match recorded_workspace {
            Some(held) => held,
            None => retain_workspace()?,
        };
        let index = git_directory.read_file("index")?;
        let head = git_directory.read_file("HEAD")?;
        let mut retained = BTreeMap::new();
        let mut files = Vec::new();
        #[cfg(feature = "windows-v8-publication-preview")]
        let mut local_fence = None;
        #[cfg(feature = "windows-v8-publication-preview")]
        let mut source_head = None;
        let capture = observe_inputs_guarded(
            &root,
            at,
            &sdk,
            version,
            |_, directory, inputs| {
                if matches!(version, CaptureVersion::Clean) {
                    require(
                    inputs.files.len() == 1
                        && inputs.files.get("hello-world.ts").is_some_and(|source| {
                            source.as_bytes() == b"export type Scope =\n  | 1\n  | -1;\nexport type Generic<T> = { value: T };\n"
                        }),
                    "expected exact Windows V8 direct-type source",
                )?;
                }
                for path in &inputs.expected_dirs {
                    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
                    let child = retained.get(parent).unwrap_or(directory).child(name)?;
                    retained.insert(path.to_owned(), child);
                }
                for path in inputs.files.keys() {
                    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
                    let file = retained.get(parent).unwrap_or(directory).read_file(name)?;
                    windows::require_single_link(&file)?;
                    files.push(file);
                }
                Ok(())
            },
            |retained, config, head| {
                #[cfg(feature = "windows-v8-publication-preview")]
                {
                    source_head = Some(head.to_owned());
                    if metadata.is_some() {
                        local_fence = Some(local_source_fence(retained, config));
                    }
                }
                #[cfg(not(feature = "windows-v8-publication-preview"))]
                let _ = (retained, config, head);
            },
        )?;
        windows::require_single_link(&config)?;
        let (dependency_hold, request) = if let Some(metadata) = metadata {
            let inventory: Value = serde_json::from_str(metadata)?;
            let (held, contents) =
                windows::flat_dependencies::Dependencies::capture(&directory, &inventory)?;
            let mut physical = capture.clone();
            let files = inventory["files"]
                .as_object()
                .ok_or("missing dependency files")?;
            physical["retainedDependencyInventory"] = json!({
                "files": files.keys().collect::<Vec<_>>(), "dirs": inventory["directories"]
            });
            (
                Some(held),
                json!({
                    "capture": physical,
                    "overlay": {"metadata": metadata, "contents": contents},
                    "physicalFlat": true
                }),
            )
        } else {
            (None, capture.clone())
        };

        Ok((
            Self {
                root,
                directory,
                workspace,
                git_directory,
                topology_git_info,
                config,
                workspace_contents,
                _index: index,
                _head: head,
                #[cfg(feature = "windows-v8-publication-preview")]
                source_head: source_head.ok_or("missing retained Windows source HEAD")?,
                _source_directories: retained,
                source_files: files,
                #[cfg(feature = "windows-v8-publication-preview")]
                local_fence,
                dependencies: dependency_hold,
                sdk,
                at: at.to_owned(),
                version,
                capture,
            },
            request,
        ))
    }

    #[cfg(feature = "windows-v8-publication-preview")]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    #[cfg(feature = "windows-v8-publication-preview")]
    pub(crate) fn source_head(&self) -> &str {
        &self.source_head
    }

    #[cfg(feature = "windows-v8-publication-preview")]
    pub(crate) fn publication_capture(&self) -> &Value {
        &self.capture
    }

    #[cfg(feature = "windows-v8-publication-preview")]
    pub(crate) fn verify_dependency_probes(
        &self,
        calls: &Value,
        reads: &Value,
        compiler_contents: &Value,
    ) -> io::Result<()> {
        self.dependencies
            .as_ref()
            .ok_or_else(|| io::Error::other("missing retained physical dependencies"))?
            .verify_probes(calls, reads, compiler_contents)
    }

    fn current_directory(&self) -> Result<Directory, Box<dyn std::error::Error>> {
        let (_, directory) = open_root(&self.root)?;
        require(
            directory.identity()? == self.directory.identity()?
                && directory.child(".semctx")?.identity()? == self.workspace.identity()?
                && directory.child(".git")?.identity()? == self.git_directory.identity()?,
            "Windows V8 fixture identity changed",
        )?;
        if let Some(git_info) = &self.topology_git_info {
            check_windows_topology_git_info(&self.git_directory, git_info)?;
        }
        self.workspace_contents
            .revalidate_recorded(&self.workspace)?;
        windows::require_single_link(&self.config)?;
        for source in &self.source_files {
            windows::require_single_link(source)?;
        }
        Ok(directory)
    }

    #[cfg(feature = "windows-v8-publication-preview")]
    pub(crate) fn revalidate_local(&self) -> Result<(), Box<dyn std::error::Error>> {
        let directory = self.current_directory()?;
        self.local_fence
            .as_ref()
            .ok_or("missing retained Windows physical source fence")?
            .revalidate_directory(&self.root, &directory)?;
        self.dependencies
            .as_ref()
            .ok_or("missing retained Windows physical dependencies")?
            .revalidate(&directory)?;
        Ok(())
    }

    pub(crate) fn revalidate_inputs(&self) -> Result<(), Box<dyn std::error::Error>> {
        let directory = self.current_directory()?;
        #[cfg(feature = "windows-v8-publication-preview")]
        let mut observed_head = None;
        let capture = observe_inputs_guarded(
            &self.root,
            &self.at,
            &self.sdk,
            self.version,
            |_, _, _| Ok(()),
            |_, _, head| {
                #[cfg(feature = "windows-v8-publication-preview")]
                {
                    observed_head = Some(head.to_owned());
                }
                #[cfg(not(feature = "windows-v8-publication-preview"))]
                let _ = head;
            },
        )?;
        require(
            capture == self.capture,
            "Windows V8 fixture changed during observation",
        )?;
        #[cfg(feature = "windows-v8-publication-preview")]
        require(
            observed_head.as_deref() == Some(self.source_head.as_str()),
            "Windows V8 source HEAD changed during observation",
        )?;
        if let Some(held) = &self.dependencies {
            held.revalidate(&directory)?;
        }
        Ok(())
    }

    fn complete_diagnostic<T>(&self, result: T) -> Result<T, Box<dyn std::error::Error>> {
        require_windows_v8_config_only(&self.workspace)?;
        self.revalidate_inputs()?;
        Ok(result)
    }
}

fn observe_inputs(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
    version: CaptureVersion,
    retain: impl FnOnce(&Capture<'_>, &str),
) -> Result<Value, Box<dyn std::error::Error>> {
    observe_inputs_guarded(
        root,
        captured_at,
        sdk_json,
        version,
        |_, _, _| Ok(()),
        |capture, config, _| retain(capture, config),
    )
}

fn observe_inputs_guarded(
    root: &Path,
    captured_at: &str,
    sdk_json: &[u8],
    version: CaptureVersion,
    before_git: impl FnOnce(&Path, &Directory, &Capture<'_>) -> Result<(), Box<dyn std::error::Error>>,
    retain: impl FnOnce(&Capture<'_>, &str, &str),
) -> Result<Value, Box<dyn std::error::Error>> {
    let (root_path, root_guard) = open_root(root)?;
    let root = root_path.as_path();
    let root_text = root.to_str().ok_or("non-UTF8 fixture root")?;
    require_local_git_objects(&root_guard)?;
    require(
        String::from_utf8(git(root, &["rev-parse", "--git-common-dir"])?)?.trim_end() == ".git",
        "expected self-contained Git directory",
    )?;
    require(
        root_match(
            root,
            String::from_utf8(git(root, &["rev-parse", "--show-toplevel"])?)?.trim_end(),
        )?,
        "Git root mismatch",
    )?;
    semctx_git_observation::require_no_replacement_refs(root)?;
    let head = String::from_utf8(git(root, &["rev-parse", "HEAD"])?)?
        .trim_end()
        .to_owned();
    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "v8-overlay-shadow-witness",
            any(
                all(target_os = "linux", target_arch = "aarch64"),
                all(
                    target_os = "macos",
                    any(target_arch = "aarch64", target_arch = "x86_64")
                )
            )
        )
    ))]
    if let CaptureVersion::ExactOverlay(profile) = version {
        profile.check_git(root, &head)?;
    }
    #[cfg(all(windows, feature = "windows-v8-capture-witness"))]
    require(
        !version.windows_v8()
            || version.windows_v8_topology_witness()
            || head == WINDOWS_V8_FIXTURE_HEAD,
        "unexpected Windows V8 fixture HEAD",
    )?;
    let tracked = inventory(&git(root, &["ls-tree", "-r", "-z", &head])?, false, version)?;
    if version.closed_workspace() {
        check_closed_workspace_inventory(&tracked, version.allows_plain_test_config())?;
    }
    #[cfg(unix)]
    let admit_migration = matches!(version, CaptureVersion::CleanOneMigration);
    #[cfg(not(unix))]
    let admit_migration = false;
    #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
    let admit_python = matches!(version, CaptureVersion::CleanTypeScriptPythonV2);
    #[cfg(not(all(unix, feature = "typescript-python-observation-witness")))]
    let admit_python = false;
    let pinned_package = version.pinned_windows_package();
    #[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
    if pinned_package {
        windows::pinned_package::require_git_inventory(&head, &tracked)?;
    }
    require(
        (!admit_migration || tracked.keys().filter(|path| path.ends_with(".sql")).count() == 1)
            && (!admit_python || tracked.keys().filter(|path| path.ends_with(".py")).count() == 1)
            && tracked.keys().all(|path| {
                permits_input(path)
                    || (version.allows_plain_test_config() && flat_test_inventory_only(path))
                    || (pinned_package
                        && matches!(path.as_str(), ".npmignore" | "LICENSE" | "README.md"))
                    || version.exact_overlay()
                    || version.windows_v8()
                    || version.uses_dependency_free_source_profile()
                    || (admit_migration && path.ends_with(".sql"))
                    || (admit_python && path.ends_with(".py"))
            })
            && tracked.iter().all(|(path, blob)| {
                blob.mode == "100644"
                    || (version.uses_dependency_free_source_profile()
                        && blob.mode == "100755"
                        && matches!(path.as_str(), ".husky/commit-msg" | ".husky/pre-commit"))
            })
            && tracked
                .keys()
                .any(|path| path.ends_with(".ts") || path.ends_with(".tsx")),
        "repository paths or modes outside bounded TypeScript scope",
    )?;
    let index = || inventory(&git(root, &["ls-files", "--stage", "-z"])?, true, version);
    require(
        !tracked.is_empty() && index()? == tracked,
        "staged paths differ from Git HEAD",
    )?;
    let expected_dirs = tracked
        .keys()
        .flat_map(|file| {
            file.match_indices('/')
                .map(|(index, _)| file[..index].to_owned())
        })
        .collect();
    let mut capture = Capture {
        tracked: &tracked,
        files: BTreeMap::new(),
        expected_dirs,
        budget: REPOSITORY_LIMIT,
        exact_overlay: version.skips_dependency_tree(),
        windows_v8: version.windows_v8(),
    };
    capture.walk(&root_guard, "")?;
    require(
        capture.files.len() == tracked.len(),
        "worktree missing tracked material",
    )?;
    before_git(root, &root_guard, &capture)?;
    #[cfg(all(unix, feature = "dirty-worktree-witness"))]
    let mut dirty = None;
    for (path, text) in &capture.files {
        let old = semctx_git_observation::read_local_git_blob(
            root,
            &tracked[path].oid,
            FILE_LIMIT as usize + 1,
        )?;
        if text.as_bytes() == old {
            continue;
        }
        match version {
            #[cfg(all(windows, feature = "windows-v8-capture-witness"))]
            CaptureVersion::WindowsV8 { .. } => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            #[cfg(all(test, windows, feature = "windows-v8-publication-preview"))]
            CaptureVersion::WindowsV8TopologyWitness => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            CaptureVersion::Clean => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            #[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
            CaptureVersion::WindowsPinnedPackage => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            #[cfg(any(
                all(
                    feature = "linux-x64-flat-v8-record-preview",
                    target_os = "linux",
                    target_arch = "x86_64"
                ),
                all(
                    feature = "v8-overlay-shadow-witness",
                    any(
                        all(target_os = "linux", target_arch = "aarch64"),
                        all(
                            target_os = "macos",
                            any(target_arch = "aarch64", target_arch = "x86_64")
                        )
                    )
                )
            ))]
            CaptureVersion::ExactOverlay(_) => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            #[cfg(unix)]
            CaptureVersion::CleanOneMigration => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
            CaptureVersion::CleanTypeScriptPythonV2 => {
                return Err(format!("worktree bytes differ from Git blob: {path}").into());
            }
            #[cfg(all(unix, feature = "dirty-worktree-witness"))]
            CaptureVersion::DirtyWorktree | CaptureVersion::DirtyHead => {
                require(dirty.is_none(), "expected exactly one modified source")?;
                validate_single_dirty_path(root, path, &tracked[path], text.as_bytes())?;
                dirty = Some((path.clone(), old));
            }
        }
    }
    require_absent_ancestor_inputs(root)?;
    let workspace = root_guard.child(".semctx")?;
    require(
        workspace.case_insensitive_file("config.json", "CONFIG.JSON")?
            == cfg!(any(target_os = "macos", windows)),
        "fixture volume case behaviour differs from observed legacy runtime",
    )?;
    let config = String::from_utf8(read(&workspace, "config.json")?)?;
    if !admit_python {
        require(
            serde_json::from_str::<Value>(&config)?["version"] == 1,
            "expected legacy Semctx v1 config",
        )?;
    }
    require(
        index()? == tracked
            && String::from_utf8(git(root, &["rev-parse", "HEAD"])?)?.trim_end() == head,
        "Git state changed during capture",
    )?;
    let mut after = Capture {
        tracked: &tracked,
        files: BTreeMap::new(),
        expected_dirs: capture.expected_dirs.clone(),
        budget: REPOSITORY_LIMIT,
        exact_overlay: version.skips_dependency_tree(),
        windows_v8: version.windows_v8(),
    };
    after.walk(&root_guard, "")?;
    require(
        after.files == capture.files
            && String::from_utf8(read(&workspace, "config.json")?)? == config,
        "worktree bytes changed during capture",
    )?;
    #[cfg(all(unix, feature = "dirty-worktree-witness"))]
    if matches!(
        version,
        CaptureVersion::DirtyWorktree | CaptureVersion::DirtyHead
    ) {
        let (path, old) = dirty.ok_or("expected exactly one modified source")?;
        validate_single_dirty_path(
            root,
            &path,
            &tracked[&path],
            capture.files[&path].as_bytes(),
        )?;
        if matches!(version, CaptureVersion::DirtyHead) {
            capture
                .files
                .insert(path, CapturedFile::Text(String::from_utf8(old)?));
        }
    }
    let inert_build_manifest = if version.closed_workspace() {
        check_closed_workspace_inputs(&capture.files, &config, version.allows_plain_test_config())?
    } else if version.uses_dependency_free_source_profile() {
        require(
            matches_dependency_free_v8_config(config.as_bytes()),
            "unexpected dependency-free TypeScript overlay configuration",
        )?;
        false
    } else if version.exact_overlay() || version.windows_v8() {
        #[cfg(all(windows, feature = "windows-v8-publication-preview"))]
        if version.windows_v8() && version.skips_dependency_tree() {
            check_windows_physical_topology(&capture.files)?;
        }
        require(
            matches_default_v8_config(config.as_bytes()),
            "unexpected exact overlay configuration",
        )?;
        false
    } else if admit_python {
        check_repository_inputs(&capture.files, cfg!(unix))?
    } else if pinned_package {
        check_config(&config)?;
        require(
            check_repository_inputs(&capture.files, true)?,
            "pinned TypeScript package must have an inert build manifest",
        )?;
        true
    } else {
        check_inputs(&capture.files, &config)?
    };
    retain(&capture, &config, &head);
    let mut files = Vec::new();
    let mut other = BTreeMap::new();
    let mut inventory = Vec::new();
    let mut inventory_only = BTreeMap::new();
    let coordinate = |path: &str| {
        let path = if cfg!(windows) {
            path.replace('/', "\\")
        } else {
            path.to_owned()
        };
        format!("{root_text}{}{path}", std::path::MAIN_SEPARATOR)
    };
    for (path, content) in capture.files {
        let absolute = coordinate(&path);
        inventory.push(absolute.clone());
        let inventory_auxiliary = unix_inventory_only(&path)
            || (version.allows_plain_test_config() && flat_test_inventory_only(&path))
            || (pinned_package && matches!(path.as_str(), ".npmignore" | "LICENSE"))
            || (version.windows_v8()
                && matches!(
                    path.as_str(),
                    ".editorconfig"
                        | ".npmrc"
                        | ".gitattributes"
                        | ".github/workflows/main.yml"
                        | ".npmignore"
                        | "LICENSE"
                        | "license"
                        | "pnpm-lock.yaml"
                ));
        match content {
            CapturedFile::Text(content) if !inventory_auxiliary => {
                if path.ends_with(".ts") {
                    files.push(json!({"absPath":absolute, "relPath":path, "content":content}));
                } else {
                    other.insert(absolute, content);
                }
            }
            content => {
                inventory_only.insert(
                    absolute,
                    format!("{:x}", Sha256::digest(content.as_bytes())),
                );
            }
        }
    }
    let config_path = coordinate(".semctx/config.json");
    inventory.push(config_path.clone());
    other.insert(config_path, config);
    let libraries: BTreeMap<String, String> = serde_json::from_slice(sdk_json)?;
    #[cfg(windows)]
    let (sdk, libraries) = {
        let volume = root_text.get(..2).ok_or("missing fixture volume")?;
        let prefix = format!("{volume}\\__semctx_sdk");
        require(
            !root_text
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase()),
            "reserved virtual SDK root",
        )?;
        let libraries: BTreeMap<_, _> = libraries
            .into_iter()
            .map(|(name, text)| (format!("{volume}{}", name.replace('/', "\\")), text))
            .collect();
        (format!("{prefix}\\typescript\\lib"), libraries)
    };
    #[cfg(not(windows))]
    let sdk = "/__semctx_sdk/typescript/lib";
    let mut fixture = json!({
        "root":root_text, "config":{"repositoryRoot":root_text}, "sdk":sdk,
        "files":files, "fixtureReads":other, "libraries":libraries, "opaqueDirectories":[coordinate(".git")],
        "capturedAt":captured_at, "repositoryInventory":inventory, "inventoryOnly":inventory_only
    });
    if version.windows_v8() {
        fixture["bareObservationWitness"] = json!(true);
    }
    if inert_build_manifest {
        fixture["compilerRefusedManifest"] = json!(coordinate("package.json"));
    }
    Ok(fixture)
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn closed_inventory_keeps_only_the_observed_flat_test_auxiliaries() {
        let file = || Blob {
            mode: "100644".into(),
            oid: "unused".into(),
        };
        let observed = [
            ".editorconfig",
            ".npmrc",
            ".gitattributes",
            ".github/workflows/main.yml",
            ".github/workflows/quality.yaml",
            "license",
        ];
        for path in observed {
            assert!(flat_test_inventory_only(path));
            let files = BTreeMap::from([(path.into(), file())]);
            assert!(check_closed_workspace_inventory(&files, false).is_err());
            assert!(check_closed_workspace_inventory(&files, true).is_ok());
        }
        for path in [
            ".editorconfig.local",
            ".github/workflows/quality.json",
            ".github/workflows/nested/quality.yaml",
            ".github/actions/quality.yaml",
            "docs/license",
            "assets/header.jpg",
        ] {
            let files = BTreeMap::from([(path.into(), file())]);
            assert!(check_closed_workspace_inventory(&files, true).is_err());
        }
        let npm_config = BTreeMap::from([(
            ".npmrc".into(),
            CapturedFile::Text("ignore-scripts=true\n".into()),
        )]);
        assert!(check_repository_inputs_with_test_config(&npm_config, true, true, false).is_err());
        let attributes = BTreeMap::from([(
            ".gitattributes".into(),
            CapturedFile::Text("*.ts filter=custom\n".into()),
        )]);
        assert!(check_repository_inputs_with_test_config(&attributes, true, true, false).is_err());
        let collision = BTreeMap::from([("license".into(), file()), ("LICENSE".into(), file())]);
        assert!(check_closed_workspace_inventory(&collision, true).is_err());
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    #[test]
    fn inherited_test_configuration_requires_exact_paired_locators() {
        let config = include_str!("../../../packages/core/src/config-defaults-v1.json");
        let root = r#"{"extends":"@sindresorhus/tsconfig","include":["source"],"compilerOptions":{"rootDir":"source"}}"#;
        let test = r#"{"extends":"@sindresorhus/tsconfig","include":["."],"compilerOptions":{"noEmit":true,"types":["node"],"rootDir":".."}}"#;
        let mut files = BTreeMap::from([
            ("tsconfig.json".into(), CapturedFile::Text(root.into())),
            ("test/tsconfig.json".into(), CapturedFile::Text(test.into())),
        ]);
        assert!(check_closed_workspace_inputs(&files, config, true).is_ok());
        assert!(check_closed_workspace_inputs(&files, config, false).is_err());
        files.remove("tsconfig.json");
        assert!(check_closed_workspace_inputs(&files, config, true).is_err());
        files.insert(
            "tsconfig.json".into(),
            CapturedFile::Text(root.replace("\"rootDir\":", "\"paths\":{},\"rootDir\":")),
        );
        assert!(check_closed_workspace_inputs(&files, config, true).is_err());
        files.insert("tsconfig.json".into(), CapturedFile::Text(root.into()));
        files.insert(
            "test/tsconfig.json".into(),
            CapturedFile::Text(test.replace("@sindresorhus/tsconfig", "../tsconfig.json")),
        );
        assert!(check_closed_workspace_inputs(&files, config, true).is_err());
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    #[test]
    fn plain_test_configuration_does_not_admit_other_nested_inputs_or_mapping() {
        let config = include_str!("../../../packages/core/src/config-defaults-v1.json");
        let nested = "test/tsconfig.json";
        let plain =
            || CapturedFile::Text(r#"{"include":["."],"compilerOptions":{"noEmit":true}}"#.into());
        let tracked = BTreeMap::from([(
            nested.into(),
            Blob {
                mode: "100644".into(),
                oid: "unused".into(),
            },
        )]);
        assert!(check_closed_workspace_inventory(&tracked, false).is_err());
        assert!(check_closed_workspace_inventory(&tracked, true).is_ok());
        let mut files = BTreeMap::from([(nested.into(), plain())]);
        assert!(check_closed_workspace_inputs(&files, config, false).is_err());
        assert!(check_closed_workspace_inputs(&files, config, true).is_ok());
        for unsupported in [
            r#"{"extends":"@sindresorhus/tsconfig","include":["."],"compilerOptions":{"noEmit":true}}"#,
            r#"{"include":["."],"compilerOptions":{"noEmit":true,"paths":{"rank":["../src/direct.ts"]}}}"#,
            r#"{"include":["."],"compilerOptions":{"noEmit":true,"baseUrl":"."}}"#,
            r#"{"include":["."],"compilerOptions":{"noEmit":false}}"#,
            r#"{"include":["."],"compilerOptions":{"noEmit":true},"references":[]}"#,
            r#"{"include":["."],"compilerOptions":{"paths":{"rank":["../src/direct.ts"]}},"compilerOptions":{"noEmit":true}}"#,
            r#"{"include":["."],"compilerOptions":{"noEmit":false,"noEmit":true}}"#,
            r#"{"include":["../src"],"include":["."],"compilerOptions":{"noEmit":true}}"#,
            r#"{"include":["."],"compilerOptions":[true]}"#,
            r#"[["."],{"noEmit":true}]"#,
            r#"malformed"#,
        ] {
            files.insert(nested.into(), CapturedFile::Text(unsupported.into()));
            assert!(check_closed_workspace_inputs(&files, config, true).is_err());
        }
        files.insert(nested.into(), plain());
        files.insert("test/fixtures/tsconfig.json".into(), plain());
        assert!(check_closed_workspace_inputs(&files, config, true).is_err());
    }

    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    fn git(root: &Path, args: &[&str], input: &[u8]) -> Vec<u8> {
        let mut child = Command::new("git")
            .current_dir(root)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    #[test]
    fn admits_only_closed_inert_npm_build_manifest_inputs() {
        let config = include_str!("../../../packages/core/src/config-defaults-v1.json");
        let manifest = json!({
            "name": "ordinary-fixture", "version": "2.0.0",
            "main": "build-output/common/library.js", "module": "build-output/common/library.js",
            "files": ["build-output"], "dependencies": {},
            "devDependencies": {"typescript": "^5.9.3"},
            "scripts": {"build": "tsc", "start": "tsc --watch"},
            "author": "Fixture", "homepage": "https://example.test/fixture",
            "bugs": {"url": "https://example.test/fixture/issues"},
            "repository": {"type": "git", "url": "https://example.test/fixture.git"},
        });
        let capture = |value: &Value| {
            BTreeMap::from([("package.json".into(), CapturedFile::Text(value.to_string()))])
        };
        assert!(check_inputs(&capture(&manifest), config).unwrap());

        for (field, value) in [
            ("main", json!("../build-output/common/library.js")),
            ("main", json!("build-output/common/./library.js")),
            ("module", json!("build-output/common/alternate.js")),
            ("files", json!(["build-output", "src"])),
            ("dependencies", json!({"active-dependency": "1.0.0"})),
            ("devDependencies", json!({"typescript": "file:../compiler"})),
            (
                "scripts",
                json!({"build": "tsc", "install": "node install.js"}),
            ),
            ("exports", json!("./src/index.ts")),
            ("imports", json!({"#source": "./src/index.ts"})),
            ("workspaces", json!(["packages/*"])),
            ("type", json!("module")),
        ] {
            let mut active = manifest.clone();
            active[field] = value;
            assert_eq!(
                check_inputs(&capture(&active), config)
                    .unwrap_err()
                    .to_string(),
                "package manifest unsupported by bounded TS resolver",
                "{field}",
            );
        }

        for path in ["build-output", "build-output/common/library.d.ts"] {
            let mut captured = capture(&manifest);
            captured.insert(path.into(), CapturedFile::Text(String::new()));
            assert_eq!(
                check_inputs(&captured, config).unwrap_err().to_string(),
                "package manifest unsupported by bounded TS resolver",
                "{path}",
            );
        }

        let mut captured = capture(&manifest);
        captured.insert(
            "tsconfig.json".into(),
            CapturedFile::Text(
                json!({
                    "compilerOptions": {
                        "target": "es6", "module": "commonjs", "strict": true,
                        "esModuleInterop": true, "skipLibCheck": true,
                        "forceConsistentCasingInFileNames": true, "outDir": "./dist",
                        "declaration": true, "declarationDir": "./dist",
                    },
                    "include": ["src/**/*.ts"], "exclude": ["node_modules", "dist"],
                })
                .to_string(),
            ),
        );
        assert_eq!(
            check_inputs(&captured, config).unwrap_err().to_string(),
            "unobserved TypeScript compiler option"
        );
    }

    #[test]
    fn checks_build_options_only_for_an_inert_root_without_inheritance() {
        let config = include_str!("../../../packages/core/src/config-defaults-v1.json");
        let manifest = json!({
            "name": "ordinary-fixture", "version": "2.0.0",
            "main": "output/module.js", "module": "output/module.js",
            "files": ["output"], "dependencies": {},
            "devDependencies": {"typescript": "5.9.3"},
            "scripts": {"build": "tsc"},
        });
        let config_content = |options, extends: Option<&str>| {
            let mut value = json!({"compilerOptions": options, "include": ["src/**/*"]});
            if let Some(extends) = extends {
                value["extends"] = json!(extends);
            }
            CapturedFile::Text(value.to_string())
        };
        let build_options = json!({
            "rootDir": "src", "target": "es6", "module": "es6",
            "moduleResolution": "node", "lib": ["es6"], "outDir": "output",
            "declaration": true, "sourceMap": true, "strict": true,
            "noUnusedParameters": false, "baseUrl": ".",
            "suppressImplicitAnyIndexErrors": true,
            "paths": {"@local/*": ["src/*"]},
        });
        let mut files = BTreeMap::from([
            (
                "package.json".into(),
                CapturedFile::Text(manifest.to_string()),
            ),
            (
                "tsconfig.json".into(),
                config_content(build_options.clone(), None),
            ),
        ]);
        assert!(check_inputs(&files, config).unwrap());

        for (field, value) in [
            ("moduleResolution", json!("nodenext")),
            ("lib", json!(["nonexistent-lib"])),
            ("allowJs", json!(true)),
            ("types", json!(["node"])),
            ("outDir", json!("../dist")),
            ("rootDir", json!("/source")),
            ("paths", json!({"@escape/*": ["../scope/*"]})),
            ("suppressImplicitAnyIndexErrors", json!(false)),
            ("suppressImplicitAnyIndexErrors", json!("true")),
        ] {
            let mut rejected = build_options.clone();
            rejected[field] = value;
            files.insert("tsconfig.json".into(), config_content(rejected, None));
            assert!(check_inputs(&files, config).is_err(), "{field}");
        }

        files.insert(
            "tsconfig.base.json".into(),
            CapturedFile::Text(
                json!({"compilerOptions":{"moduleResolution":"bundler"}}).to_string(),
            ),
        );
        files.insert(
            "tsconfig.json".into(),
            config_content(build_options.clone(), Some("./tsconfig.base.json")),
        );
        assert!(check_inputs(&files, config).is_err());
        let removed_option = json!({"suppressImplicitAnyIndexErrors":true});
        files.insert(
            "tsconfig.base.json".into(),
            CapturedFile::Text(json!({"compilerOptions":removed_option}).to_string()),
        );
        files.insert(
            "tsconfig.json".into(),
            config_content(json!({}), Some("./tsconfig.base.json")),
        );
        assert_eq!(
            check_inputs(&files, config).unwrap_err().to_string(),
            "unobserved TypeScript compiler option"
        );

        files.insert("tsconfig.json".into(), config_content(removed_option, None));
        files.insert(
            "package.json".into(),
            CapturedFile::Text(json!({"name":"ordinary-fixture"}).to_string()),
        );
        assert_eq!(
            check_inputs(&files, config).unwrap_err().to_string(),
            "unobserved TypeScript compiler option"
        );
    }

    #[test]
    fn refuses_oversized_manifest_before_reading_contents() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        std::fs::File::create(fixture.path().join("package.json"))?.set_len(FILE_LIMIT + 1)?;
        let (_, directory) = open_root(&fixture.path().canonicalize()?)?;
        assert_eq!(
            read(&directory, "package.json").unwrap_err().to_string(),
            "oversized capture: package.json"
        );
        Ok(())
    }

    #[test]
    fn refuses_case_collisions_in_an_actual_git_tree() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        git(root, &["init", "-q"], b"");
        let blob =
            String::from_utf8(git(root, &["hash-object", "-w", "--stdin"], b"README")).unwrap();
        let blob = blob.trim_end();
        for (upper_name, lower_name) in [("README.md", "readme.md"), ("LICENSE", "license")] {
            let upper = format!("100644 blob {blob}\t{upper_name}\n");
            let tree = String::from_utf8(git(root, &["mktree"], upper.as_bytes())).unwrap();
            let exact = git(root, &["ls-tree", "-r", "-z", tree.trim_end()], b"");
            assert_eq!(
                inventory(&exact, false, CaptureVersion::Clean)
                    .unwrap()
                    .keys()
                    .next()
                    .unwrap(),
                upper_name
            );

            let both = format!("{upper}100644 blob {blob}\t{lower_name}\n");
            let tree = String::from_utf8(git(root, &["mktree"], both.as_bytes())).unwrap();
            let exact = git(root, &["ls-tree", "-r", "-z", tree.trim_end()], b"");
            assert_eq!(
                inventory(&exact, false, CaptureVersion::Clean)
                    .err()
                    .unwrap()
                    .to_string(),
                format!("case-colliding Git root path: {lower_name}")
            );
        }
    }
}

#[cfg(all(test, windows, feature = "windows-pinned-package-observation-witness"))]
#[test]
fn admits_pinned_root_spellings_for_tree_and_index_without_widening_clean_capture() {
    let oid = "0".repeat(40);
    for coordinates in [format!("100644 blob {oid}"), format!("100644 {oid} 0")] {
        let index = coordinates.ends_with(" 0");
        for (name, alias) in [("LICENSE", "license"), ("README.md", "readme.md")] {
            let listing = format!("{coordinates}\t{name}\0");
            assert!(inventory(listing.as_bytes(), index, CaptureVersion::Clean).is_err());
            assert!(
                inventory(
                    listing.as_bytes(),
                    index,
                    CaptureVersion::WindowsPinnedPackage
                )
                .is_ok()
            );
            let ambiguous = format!("{listing}{coordinates}\t{alias}\0");
            assert!(
                inventory(
                    ambiguous.as_bytes(),
                    index,
                    CaptureVersion::WindowsPinnedPackage
                )
                .is_err()
            );
            let nested = format!("{coordinates}\tsrc/{name}\0");
            assert!(
                inventory(
                    nested.as_bytes(),
                    index,
                    CaptureVersion::WindowsPinnedPackage
                )
                .is_err()
            );
        }
    }
}

#[cfg(all(test, windows, feature = "windows-v8-capture-witness"))]
#[test]
fn admits_the_retained_v8_root_document_without_case_aliases() {
    let oid = "0".repeat(40);
    for coordinates in [format!("100644 blob {oid}"), format!("100644 {oid} 0")] {
        let index = coordinates.ends_with(" 0");
        let document = format!("{coordinates}\tAGENTS.md\0");
        assert!(inventory(document.as_bytes(), index, CaptureVersion::Clean).is_err());
        assert!(
            inventory(
                document.as_bytes(),
                index,
                CaptureVersion::WindowsV8 {
                    physical_flat: false
                }
            )
            .is_ok()
        );
        let ambiguous = format!("{document}{coordinates}\tagents.md\0");
        assert!(
            inventory(
                ambiguous.as_bytes(),
                index,
                CaptureVersion::WindowsV8 {
                    physical_flat: false
                }
            )
            .is_err()
        );
    }
}

#[cfg(all(test, windows, feature = "windows-v8-publication-preview"))]
#[test]
fn recorded_windows_v8_workspace_retains_only_the_exact_read_generation()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let (_, directory) = open_root(root.path())?;
    std::fs::create_dir(root.path().join(".semctx"))?;
    let workspace = directory.child(".semctx")?;
    let config = root.path().join(".semctx/config.json");
    let db = root.path().join(".semctx/semctx.db");
    let state = root.path().join(".semctx/verification-state.json");
    let sidecar = root.path().join(".semctx/semctx.db-wal");
    std::fs::write(&config, b"{}")?;
    assert!(WindowsV8Workspace::retain(&workspace, WindowsV8WorkspaceMode::Recorded).is_err());
    std::fs::write(&db, b"generation")?;
    std::fs::write(&state, b"recorded")?;
    assert!(WindowsV8Workspace::retain(&workspace, WindowsV8WorkspaceMode::ConfigOnly).is_err());

    let recorded = WindowsV8Workspace::retain(&workspace, WindowsV8WorkspaceMode::Recorded)?;
    assert!(std::fs::write(&state, b"changed").is_err());
    assert!(std::fs::rename(&db, db.with_extension("other")).is_err());
    std::fs::write(&sidecar, b"uncommitted")?;
    assert!(recorded.revalidate_recorded(&workspace).is_err());
    std::fs::remove_file(sidecar)?;
    recorded.revalidate_recorded(&workspace)?;
    drop(recorded);
    let intermediate = state.with_file_name("intermediate.json");
    std::fs::rename(&state, &intermediate)?;
    std::fs::rename(
        &intermediate,
        state.with_file_name("VERIFICATION-STATE.JSON"),
    )?;
    assert!(WindowsV8Workspace::retain(&workspace, WindowsV8WorkspaceMode::Recorded).is_err());
    Ok(())
}

#[cfg(all(test, windows, feature = "windows-v8-publication-preview"))]
#[test]
fn windows_physical_topology_requires_paired_flat_sources_and_inert_compiler_inputs() {
    let source = |text: &str| CapturedFile::Text(text.to_owned());
    let mut files = [
        ("source/value.ts", "export type Value = string;"),
        ("test/value.ts", "import type {Value} from '../source/value.js';"),
        ("notes.md", "# Notes"),
        ("tsconfig.json", r#"{"extends":"@sindresorhus/tsconfig","include":["source"],"compilerOptions":{"rootDir":"source"}}"#),
        ("test/tsconfig.json", r#"{"extends":"@sindresorhus/tsconfig","include":["."],"compilerOptions":{"rootDir":"..","noEmit":true,"types":["node"]}}"#),
        ("package.json", r#"{"type":"module","exports":{"types":"./distribution/index.d.ts","default":"./distribution/index.js"},"files":["distribution"]}"#),
    ].into_iter().map(|(path, text)| (path.to_owned(), source(text))).collect();
    check_windows_physical_topology(&files).unwrap();
    for path in [
        "source/nested/file.ts",
        "src/other.ts",
        "source/root.d.ts",
        "test/package.json",
        "distribution/index.ts",
        "docs/notes.md",
    ] {
        files.insert(path.to_owned(), source(""));
        assert!(check_windows_physical_topology(&files).is_err(), "{path}");
        files.remove(path);
    }
    let test = files
        .insert(
            "test/tsconfig.json".to_owned(),
            source(r#"{"extends":"../tsconfig.json"}"#),
        )
        .unwrap();
    assert!(check_windows_physical_topology(&files).is_err());
    files.insert("test/tsconfig.json".to_owned(), test);
    files.remove("test/value.ts");
    assert!(check_windows_physical_topology(&files).is_err());
}

#[cfg(all(test, windows, feature = "windows-v8-publication-preview"))]
#[test]
#[ignore = "requires the hosted physical dependency ledger and two clean Windows Git checkouts"]
fn windows_v8_topology_collects_two_distinct_clean_heads() -> Result<(), Box<dyn std::error::Error>>
{
    let parameter =
        |key| std::env::var_os(key).ok_or("missing Windows physical topology witness parameter");
    let sdk = std::fs::read(parameter("SEMCTX_WINDOWS_TOPOLOGY_SDK")?)?;
    let metadata = std::fs::read_to_string(parameter("SEMCTX_WINDOWS_TOPOLOGY_LEDGER")?)?;
    let metadata = metadata
        .strip_suffix('\n')
        .ok_or("missing physical ledger terminator")?;
    let mut heads = BTreeSet::new();
    let mut trees = BTreeSet::new();
    for key in [
        "SEMCTX_WINDOWS_TOPOLOGY_ROOT_A",
        "SEMCTX_WINDOWS_TOPOLOGY_ROOT_B",
    ] {
        let root = PathBuf::from(parameter(key)?);
        let before = windows_v8_git_coordinate(&root, "HEAD")?;
        assert!(heads.insert(before.clone()));
        assert!(trees.insert(windows_v8_git_coordinate(&root, "HEAD^{tree}")?));
        let capture = |root: &Path| {
            windows::require_literal_topology_drive(root)?;
            RetainedWindowsV8::capture(
                root,
                sdk.clone(),
                WINDOWS_V8_DIAGNOSTIC_CLOCK,
                CaptureVersion::WindowsV8TopologyWitness,
                Some(metadata),
                WindowsV8WorkspaceMode::ConfigOnly,
            )
        };
        let attributes = root.join(".git").join("info").join("attributes");
        assert!(!attributes.exists());
        let index = root.join(".git").join("index");
        let index_before = std::fs::read(&index)?;
        let (retained, _) = capture(&root)?;
        assert_eq!(retained.source_head(), before);
        retained.revalidate_inputs()?;
        retained.revalidate_local()?;
        std::fs::write(&attributes, b"* text=auto eol=lf\n")?;
        let late = retained.revalidate_local();
        std::fs::remove_file(&attributes)?;
        assert_eq!(
            late.unwrap_err().to_string(),
            "local Git conversion attributes refused"
        );
        drop(retained);
        let leaf = root
            .file_name()
            .and_then(|leaf| leaf.to_str())
            .ok_or("missing Windows physical topology fixture basename")?;
        let alias = root.with_file_name(leaf.to_ascii_uppercase());
        assert_ne!(root.as_os_str(), alias.as_os_str());
        assert_eq!(root.canonicalize()?, alias.canonicalize()?);
        assert_eq!(
            capture(&alias)
                .err()
                .ok_or("unexpected admission of root case alias")?
                .to_string(),
            "Windows physical topology requires exact normalized root spelling",
        );
        if let Some(short) = windows::topology_short_alias(&root)? {
            assert_eq!(root.canonicalize()?, short.canonicalize()?);
            assert_eq!(
                capture(&short)
                    .err()
                    .ok_or("unexpected admission of short root alias")?
                    .to_string(),
                "Windows physical topology requires exact normalized root spelling",
            );
            println!("{key}: short path alias observed and refused");
        } else {
            println!("{key}: short path alias unavailable");
        }
        if key == "SEMCTX_WINDOWS_TOPOLOGY_ROOT_A" {
            use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

            let system_root = PathBuf::from(parameter("SystemRoot")?);
            let subst = system_root.join("System32").join("subst.exe");
            let drives = unsafe { GetLogicalDrives() };
            assert_ne!(drives, 0);
            let letter = (b'R'..=b'Z')
                .rev()
                .find(|&letter| drives & (1u32 << (letter - b'A')) == 0)
                .ok_or("no available drive letter for topology SUBST witness")?;
            let drive = format!("{}:", char::from(letter));
            let mapped = std::process::Command::new(&subst)
                .arg(&drive)
                .arg(&root)
                .output()?;
            if !mapped.status.success() {
                return Err(
                    format!("cannot mount topology test drive: {:?}", mapped.status).into(),
                );
            }
            let result = std::panic::catch_unwind(|| -> Result<(), Box<dyn std::error::Error>> {
                let alias = PathBuf::from(format!("{drive}\\"));
                if std::fs::read(alias.join(".git").join("index"))? != index_before {
                    return Err("SUBST fixture is not the expected checkout".into());
                }
                let refused = capture(&alias)
                    .err()
                    .ok_or("unexpected admission of substituted drive")?;
                if refused.to_string()
                    != "Windows physical topology requires an ordinary fixed volume"
                {
                    return Err(format!("unexpected topology SUBST refusal: {refused}").into());
                }
                Ok(())
            });
            let cleanup = std::process::Command::new(&subst)
                .arg(&drive)
                .arg("/D")
                .output()?;
            if !cleanup.status.success() {
                return Err(
                    format!("cannot remove topology test drive: {:?}", cleanup.status).into(),
                );
            }
            match result {
                Ok(observed) => observed?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
            println!("{key}: substituted drive observed and refused");
        }
        std::fs::write(&attributes, b"* text=auto eol=lf\n")?;
        let rejected = capture(&root)
            .err()
            .ok_or("unexpected admission with local attributes");
        std::fs::remove_file(&attributes)?;
        assert_eq!(
            rejected?.to_string(),
            "local Git conversion attributes refused"
        );
        assert_eq!(std::fs::read(index)?, index_before);
        assert_eq!(windows_v8_git_coordinate(&root, "HEAD")?, before);
    }
    Ok(())
}

#[cfg(all(test, windows, feature = "windows-v8-publication-preview"))]
#[test]
fn windows_v8_profile_refuses_distinct_commits_with_the_same_tree()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path();
    git(root, &["init", "--quiet"])?;
    git(
        root,
        &[
            "-c",
            "user.name=Semctx",
            "-c",
            "user.email=semctx@example.invalid",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "original",
        ],
    )?;
    let head = windows_v8_git_coordinate(root, "HEAD")?;
    let tree = windows_v8_git_coordinate(root, "HEAD^{tree}")?;
    assert!(matches_windows_v8_profile(root, &head, &tree)?);

    git(
        root,
        &[
            "-c",
            "user.name=Semctx",
            "-c",
            "user.email=semctx@example.invalid",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "same tree",
        ],
    )?;
    assert_eq!(windows_v8_git_coordinate(root, "HEAD^{tree}")?, tree);
    assert!(!matches_windows_v8_profile(root, &head, &tree)?);
    Ok(())
}
