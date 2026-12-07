use super::retained_overlay::{HeldFile, Ledger, hash, readable_dependency};
use super::{Directory, Entry, open_root, require};
use serde_json::{Value, json};
#[cfg(all(
    feature = "linux-x64-flat-v8-witness",
    target_os = "linux",
    target_arch = "x86_64"
))]
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

type Failure = Box<dyn std::error::Error>;

const REQUEST_LIMIT: usize = 17 * 1024 * 1024;
const MAX_MEMBERS: usize = 1024;
const MAX_TREE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PATH: usize = 1024;
const MAX_DEPTH: usize = 32;

pub struct RetainedFlatDependencies {
    root: PathBuf,
    root_identity: Directory,
    directories: BTreeMap<String, Directory>,
    files: Vec<HeldFile>,
    ledger: Ledger,
    metadata: String,
    contents: BTreeMap<String, String>,
}

impl RetainedFlatDependencies {
    pub fn capture(root: &Path) -> Result<Self, Failure> {
        let (root, root_identity) = open_root(root)?;
        let mut captured = Self {
            directories: BTreeMap::new(),
            files: Vec::new(),
            ledger: Ledger {
                files: BTreeMap::new(),
                dirs: BTreeSet::new(),
            },
            metadata: String::new(),
            contents: BTreeMap::new(),
            root,
            root_identity,
        };
        let dependencies = captured.root_identity.child("node_modules")?;
        let mut bytes = 0;
        captured.visit("node_modules", dependencies, 1, &mut bytes)?;
        captured.validate_packages()?;
        captured.metadata = serde_json::to_string(&json!({
            "directories": captured.ledger.dirs,
            "files": captured.ledger.files,
        }))?;
        captured.revalidate()?;
        Ok(captured)
    }

    pub fn metadata(&self) -> &str {
        &self.metadata
    }

    pub fn ledger_digest(&self) -> String {
        hash(self.metadata.as_bytes())
    }

    pub fn overlay(&self) -> Result<Value, Failure> {
        let overlay = json!({"metadata": self.metadata, "contents": self.contents});
        require(
            serde_json::to_vec(&overlay)?.len() <= REQUEST_LIMIT,
            "retained dependency overlay exceeds request limit",
        )?;
        Ok(overlay)
    }

    pub fn revalidate(&self) -> Result<(), Failure> {
        let (_, current) = open_root(&self.root)?;
        self.revalidate_in(&current)
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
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
    pub(super) fn inventory(&self) -> Value {
        json!({"files": self.ledger.files.keys().collect::<Vec<_>>(), "dirs": self.ledger.dirs})
    }

    pub(super) fn revalidate_in(&self, current: &Directory) -> Result<(), Failure> {
        require(
            current.same_identity(&self.root_identity)?,
            "retained dependency root replaced",
        )?;
        self.ledger.check_tree(current)?;
        for (path, directory) in &self.directories {
            let named = open_directory(current, path)?;
            require(
                named.same_identity(directory)?,
                "retained dependency directory replaced",
            )?;
        }
        for file in &self.files {
            file.check(current)?;
        }
        Ok(())
    }

    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "macos-closed-v8-worker"
    ))]
    pub fn observe_darwin(
        &self,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
        source: Value,
    ) -> Result<[Vec<u8>; 3], Failure> {
        let request = self.request(source)?;
        let (stdout, stderr) =
            worker.observe_flat_dependencies(&self.root, frozen, &request, self.ledger_digest())?;
        self.validate_trace(&request, &stdout, &stderr)?;
        self.revalidate()?;
        Ok([request, stdout, stderr])
    }

    #[cfg(all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    pub fn observe_linux_x64(
        &self,
        worker: &Path,
        worker_size: u64,
        worker_sha256: [u8; 32],
        frozen: &Path,
        source: Value,
    ) -> Result<[Vec<u8>; 3], Failure> {
        use crate::v8_worker::{ObservationMode, VerifiedMember, observe_publication};
        require(
            worker_size <= 64 * 1024 * 1024,
            "flat diagnostic worker exceeds x64 size bound",
        )?;
        let request = self.request(source)?;
        let output = observe_publication(
            VerifiedMember {
                path: worker,
                length: worker_size,
                sha256: worker_sha256,
            },
            &self.root,
            frozen,
            sha2::Sha256::digest(self.metadata.as_bytes()).into(),
            request.clone(),
            ObservationMode::FlatDependencyDiagnostic,
        )?;
        require(
            output.status.success(),
            String::from_utf8_lossy(&output.stderr),
        )?;
        self.validate_trace(&request, &output.stdout, &output.stderr)?;
        self.revalidate()?;
        Ok([request, output.stdout, output.stderr])
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-witness",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    fn request(&self, mut source: Value) -> Result<Vec<u8>, Failure> {
        require(
            source["root"].as_str() == self.root.to_str(),
            "unbound flat dependency source root",
        )?;
        self.revalidate()?;
        source["retainedDependencyInventory"] = json!({
            "files": self.ledger.files.keys().collect::<Vec<_>>(),
            "dirs": self.ledger.dirs,
        });
        let request = serde_json::to_vec(&json!({"capture": source, "overlay": self.overlay()?}))?;
        Ok(request)
    }

    pub(super) fn validate_trace(
        &self,
        request: &[u8],
        stdout: &[u8],
        stderr: &[u8],
    ) -> Result<(), Failure> {
        let trace: Value = serde_json::from_slice(stderr)?;
        let observation = &trace["flatFilesystemProbeObservation"];
        let calls = observation["calls"]
            .as_array()
            .ok_or("missing flat dependency probes")?;
        require(
            trace["engine"] == "15.8.62.23-rusty"
                && trace["wasmGlobalAbsent"] == true
                && trace.get("installedZodClaimProof").is_none()
                && trace.get("closedClaimlessProof").is_none()
                && trace.get("closedDirectTypesProof").is_none()
                && trace.get("dependencyFreeClaimShadow").is_none()
                && trace.get("zodFilesystemProbeObservation").is_none()
                && observation["requestSha256"] == hash(request)
                && observation["stdoutSha256"] == hash(stdout)
                && observation["ledgerSha256"] == self.ledger_digest()
                && !calls.is_empty()
                && calls.len() <= 4096,
            "unbound flat dependency probe receipt",
        )?;
        self.validate_probe_set(calls, &trace["reads"])?;
        let _: Value = serde_json::from_slice(stdout)?;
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
    pub(super) fn validate_test_coverage_trace(
        &self,
        request: &[u8],
        stdout: &[u8],
        stderr: &[u8],
    ) -> Result<(), Failure> {
        let trace: Value = serde_json::from_slice(stderr)?;
        let proof = &trace["flatTestCoverageProof"];
        let calls = proof["calls"]
            .as_array()
            .ok_or("missing flat test coverage probes")?;
        let pin =
            include_str!("../../../tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256")
                .trim();
        let source: Value = serde_json::from_slice(request)?;
        let fixture_reads = source["capture"]["fixtureReads"]
            .as_object()
            .ok_or("missing retained TypeScript configuration inputs")?;
        let root = self
            .root
            .to_str()
            .ok_or("invalid flat test workspace root")?;
        let local = |path| {
            fixture_reads
                .get(&format!("{root}/{path}"))
                .and_then(Value::as_str)
                .map(str::as_bytes)
        };
        let inherited_package = super::flat_test_configuration_inherits_package(
            local("tsconfig.json"),
            local("test/tsconfig.json"),
        )?;
        if inherited_package {
            let reads = proof["reads"]
                .as_array()
                .ok_or("missing retained package config reads")?;
            require(
                [
                    "node_modules/@sindresorhus/tsconfig/package.json",
                    "node_modules/@sindresorhus/tsconfig/tsconfig.json",
                ]
                .into_iter()
                .all(|path| {
                    self.contents.contains_key(path) && reads.iter().any(|read| read == path)
                }),
                "inherited TypeScript package config reads not proved",
            )?;
        }
        let configurations = ["tsconfig.json", "test/tsconfig.json"]
            .into_iter()
            .filter_map(|path| {
                fixture_reads
                    .get(&format!("{root}/{path}"))
                    .map(|content| (path, content))
            })
            .map(|(path, content)| {
                content
                    .as_str()
                    .map(|text| (path, hash(text.as_bytes())))
                    .ok_or("invalid retained TypeScript configuration bytes")
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let expected = json!({
            "requestSha256": hash(request), "stdoutSha256": hash(stdout),
            "ledgerSha256": self.ledger_digest(), "proofModuleSha256": pin,
            "verdict": "direct-types-with-zero-test-coverage",
            "configurations": configurations,
            "calls": calls, "reads": proof["reads"],
        });
        require(
            !calls.is_empty()
                && proof["reads"]
                    .as_array()
                    .is_some_and(|reads| !reads.is_empty())
                && proof == &expected
                && trace.get("flatDependencyClaimsProof").is_none(),
            "unbound flat test coverage proof",
        )?;
        self.validate_probe_set(calls, &proof["reads"])
    }

    fn validate_probe_set(&self, calls: &[Value], reported_reads: &Value) -> Result<(), Failure> {
        require(calls.len() <= 4096, "too many flat dependency probes")?;
        let mut seen = BTreeSet::new();
        let mut reads = BTreeSet::new();
        for row in calls {
            let triple = row.as_array().ok_or("invalid flat dependency probe")?;
            let [op, name, outcome] = triple.as_slice() else {
                return Err("invalid flat dependency probe".into());
            };
            let op = op.as_str().ok_or("invalid flat dependency probe kind")?;
            let name = name
                .as_str()
                .filter(|name| {
                    name.len() <= MAX_PATH
                        && contained(name, "node_modules")
                        && !name.contains('\\')
                        && !name.split('/').any(|part| matches!(part, "" | "." | ".."))
                })
                .ok_or("invalid flat dependency probe path")?;
            require(seen.insert((op, name)), "duplicate flat dependency probe")?;
            let exists = self.ledger.files.contains_key(name);
            let dir = self.ledger.dirs.contains(name);
            let unambiguous = match op {
                "fileExists" => outcome == exists,
                "directoryExists" => outcome == dir,
                "realpath" => (exists || dir) && outcome == name,
                "readFile" => {
                    let readable = self.contents.contains_key(name);
                    if readable {
                        reads.insert(name);
                    }
                    outcome == readable && (!exists || readable)
                }
                _ => false,
            };
            require(
                unambiguous,
                format!("flat dependency probe differs from retained inputs: {op} {name}"),
            )?;
        }
        require(
            reported_reads == &json!(reads),
            "flat dependency read trace differs from resolver probes",
        )?;
        Ok(())
    }

    fn validate_packages(&self) -> Result<(), Failure> {
        let mut packages = BTreeSet::new();
        for path in &self.ledger.dirs {
            let Some(name) = path.strip_prefix("node_modules/") else {
                continue;
            };
            let parts = name.split('/').collect::<Vec<_>>();
            if (!name.starts_with('@') && parts.len() == 1)
                || (name.starts_with('@') && parts.len() == 2)
            {
                let key = format!("{path}/package.json");
                let manifest: Value = serde_json::from_str(
                    self.contents
                        .get(&key)
                        .ok_or("missing retained package manifest")?,
                )?;
                require(
                    manifest["name"] == name
                        && manifest["version"]
                            .as_str()
                            .is_some_and(|version| !version.is_empty()),
                    "retained package identity differs from its locator",
                )?;
                packages.insert(path.as_str());
            }
        }
        require(!packages.is_empty(), "expected retained flat packages")?;
        for path in &self.ledger.dirs {
            require(
                packages
                    .iter()
                    .any(|name| contained(path, name) || contained(name, path)),
                "unexpected retained package directory",
            )?;
        }
        for path in self.ledger.files.keys() {
            require(
                packages.iter().any(|name| {
                    path.strip_prefix(name)
                        .is_some_and(|suffix| suffix.starts_with('/'))
                }),
                "dependency file is outside retained package",
            )?;
        }
        Ok(())
    }

    fn visit(
        &mut self,
        prefix: &str,
        directory: Directory,
        depth: usize,
        total: &mut usize,
    ) -> Result<(), Failure> {
        require(
            depth <= MAX_DEPTH && self.ledger.dirs.len() + self.files.len() < MAX_MEMBERS,
            "retained dependency tree exceeds inventory limits",
        )?;
        self.ledger.dirs.insert(prefix.to_owned());
        let mut names = BTreeSet::new();
        let mut entries = Vec::new();
        for name in directory.entries()? {
            let name = name?;
            if matches!(name.as_str(), "." | "..") {
                continue;
            }
            require(
                name.is_ascii()
                    && !name.starts_with('.')
                    && name != "node_modules"
                    && !name
                        .bytes()
                        .any(|byte| matches!(byte, b'\\' | b':' | 0..=32 | 127)),
                "unsupported retained dependency name",
            )?;
            require(
                names.insert(name.to_ascii_lowercase()),
                "case-colliding retained dependency name",
            )?;
            require(
                entries.len() < MAX_MEMBERS,
                "retained dependency directory exceeds inventory limits",
            )?;
            entries.push(name);
        }
        for name in entries {
            let path = format!("{prefix}/{name}");
            require(
                path.len() <= MAX_PATH && self.ledger.dirs.len() + self.files.len() < MAX_MEMBERS,
                "retained dependency tree exceeds inventory limits",
            )?;
            match directory.entry(&name)? {
                Entry::Directory => self.visit(&path, directory.child(&name)?, depth + 1, total)?,
                Entry::Regular => {
                    let (file, bytes) = HeldFile::open(&self.root_identity, &path)?;
                    *total += bytes.len();
                    require(
                        *total <= MAX_TREE_BYTES,
                        "retained dependency tree exceeds byte limit",
                    )?;
                    self.ledger
                        .files
                        .insert(path.clone(), (bytes.len() as u64, file.digest.clone()));
                    if readable_dependency(&path) {
                        self.contents.insert(path, String::from_utf8(bytes)?);
                    }
                    self.files.push(file);
                }
                _ => return Err(format!("unsupported retained dependency entry: {path}").into()),
            }
        }
        self.directories.insert(prefix.to_owned(), directory);
        Ok(())
    }
}

fn open_directory(root: &Directory, path: &str) -> io::Result<Directory> {
    match path.split_once('/') {
        Some((head, tail)) => open_directory(&root.child(head)?, tail),
        None => root.child(path),
    }
}

fn contained(path: &str, parent: &str) -> bool {
    path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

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
    fn refuses_dropped_test_coverage_phase_with_all_pins_intact() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let package = root.join("node_modules/tiny");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("package.json"),
            br#"{"name":"tiny","version":"1.0.0"}"#,
        )
        .unwrap();
        let held = RetainedFlatDependencies::capture(&root).unwrap();
        let source_config = r#"{"include":["."],"compilerOptions":{"noEmit":true}}"#;
        let request = serde_json::to_vec(&json!({"capture":{"fixtureReads":{
            (root.join("test/tsconfig.json").to_str().unwrap()): source_config,
        }}}))
        .unwrap();
        let stdout = b"publication output";
        let path = "node_modules/tiny/package.json";
        let pin =
            include_str!("../../../tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256")
                .trim();
        let trace = json!({"flatTestCoverageProof": {
            "requestSha256": hash(&request), "stdoutSha256": hash(stdout),
            "ledgerSha256": held.ledger_digest(), "proofModuleSha256": pin,
            "verdict": "direct-types-with-zero-test-coverage",
            "configurations": {"test/tsconfig.json": hash(source_config.as_bytes())},
            "calls": [["readFile", path, true]],
            "reads": [path],
        }});
        let validate = |trace: &Value| {
            held.validate_test_coverage_trace(&request, stdout, &serde_json::to_vec(trace).unwrap())
        };
        validate(&trace).unwrap();
        let mut missing_config = trace.clone();
        missing_config["flatTestCoverageProof"]["configurations"] = json!({});
        assert_eq!(
            validate(&missing_config).unwrap_err().to_string(),
            "unbound flat test coverage proof"
        );
        let mut dropped = trace.clone();
        dropped["flatTestCoverageProof"]["calls"] = json!([]);
        dropped["flatTestCoverageProof"]["reads"] = json!([]);
        assert_eq!(
            validate(&dropped).unwrap_err().to_string(),
            "unbound flat test coverage proof"
        );
        dropped["flatTestCoverageProof"]["calls"] = json!([["fileExists", path, true]]);
        assert_eq!(
            validate(&dropped).unwrap_err().to_string(),
            "unbound flat test coverage proof"
        );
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
    fn inherited_test_configuration_requires_both_physical_package_reads() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dir = "node_modules/@sindresorhus/tsconfig";
        fs::create_dir_all(root.join(dir)).unwrap();
        let manifest = "node_modules/@sindresorhus/tsconfig/package.json";
        let config = "node_modules/@sindresorhus/tsconfig/tsconfig.json";
        fs::write(
            root.join(manifest),
            br#"{"name":"@sindresorhus/tsconfig","version":"9.0.0","exports":"./tsconfig.json"}"#,
        )
        .unwrap();
        fs::write(root.join(config), br#"{"compilerOptions":{}}"#).unwrap();
        let held = RetainedFlatDependencies::capture(&root).unwrap();
        let root_config = r#"{"extends":"@sindresorhus/tsconfig","include":["source"],"compilerOptions":{"rootDir":"source"}}"#;
        let test_config = r#"{"extends":"@sindresorhus/tsconfig","include":["."],"compilerOptions":{"noEmit":true,"types":["node"],"rootDir":".."}}"#;
        let request = serde_json::to_vec(&json!({"capture":{"fixtureReads":{
            (root.join("tsconfig.json").to_str().unwrap()): root_config,
            (root.join("test/tsconfig.json").to_str().unwrap()): test_config,
        }}}))
        .unwrap();
        let stdout = b"publication output";
        let pin =
            include_str!("../../../tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256")
                .trim();
        let trace = json!({"flatTestCoverageProof": {
            "requestSha256": hash(&request), "stdoutSha256": hash(stdout),
            "ledgerSha256": held.ledger_digest(), "proofModuleSha256": pin,
            "verdict": "direct-types-with-zero-test-coverage",
            "configurations": {
                "tsconfig.json": hash(root_config.as_bytes()),
                "test/tsconfig.json": hash(test_config.as_bytes()),
            },
            "calls": [["readFile", manifest, true], ["readFile", config, true]],
            "reads": [manifest, config],
        }});
        let validate = |trace: &Value| {
            held.validate_test_coverage_trace(&request, stdout, &serde_json::to_vec(trace).unwrap())
        };
        validate(&trace).unwrap();
        for path in [manifest, config] {
            let mut dropped = trace.clone();
            dropped["flatTestCoverageProof"]["calls"] = json!([["readFile", path, true]]);
            dropped["flatTestCoverageProof"]["reads"] = json!([path]);
            assert_eq!(
                validate(&dropped).unwrap_err().to_string(),
                "inherited TypeScript package config reads not proved"
            );
        }
        let backup = root.join("original-config");
        fs::rename(root.join(config), &backup).unwrap();
        fs::copy(backup, root.join(config)).unwrap();
        assert!(held.revalidate().is_err());
    }

    #[test]
    fn captures_retained_package_bytes_and_refuses_same_byte_directory_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let package = root.join("node_modules/@scope/types");
        fs::create_dir_all(&package).unwrap();
        let manifest = br#"{"name":"@scope/types","version":"1.0.0"}"#;
        fs::write(package.join("package.json"), manifest).unwrap();
        fs::write(package.join("index.d.ts"), "export type Name = string;").unwrap();
        fs::write(package.join("index.js"), &[255, 254]).unwrap();
        let captured = RetainedFlatDependencies::capture(&root).unwrap();
        let overlay = captured.overlay().unwrap();
        assert_eq!(overlay["contents"].as_object().unwrap().len(), 2);
        let ledger: Value = serde_json::from_str(captured.metadata()).unwrap();
        assert_eq!(
            ledger["files"]["node_modules/@scope/types/index.js"][1],
            hash(&[255, 254])
        );
        let moved = root.join("old");
        fs::rename(&package, &moved).unwrap();
        fs::create_dir(&package).unwrap();
        for entry in fs::read_dir(moved).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), package.join(entry.file_name())).unwrap();
        }
        assert_eq!(
            captured.revalidate().unwrap_err().to_string(),
            "retained dependency directory replaced"
        );
    }

    #[test]
    fn refuses_link_nested_installation_and_manifest_locator_alias() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let package = root.join("node_modules/example");
        fs::create_dir_all(&package).unwrap();
        let manifest = package.join("package.json");
        fs::write(&manifest, br#"{"name":"different","version":"1.0.0"}"#).unwrap();
        let error = || {
            RetainedFlatDependencies::capture(&root)
                .err()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            error(),
            "retained package identity differs from its locator"
        );
        fs::write(&manifest, br#"{"name":"example","version":"1.0.0"}"#).unwrap();
        symlink(&manifest, package.join("link")).unwrap();
        assert!(error().contains("unsupported retained dependency entry"));
        fs::remove_file(package.join("link")).unwrap();
        fs::create_dir(package.join("node_modules")).unwrap();
        assert_eq!(error(), "unsupported retained dependency name");
    }
}
