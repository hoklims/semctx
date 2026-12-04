use super::{
    Capture, CapturedFile, Directory, LocalSourceFence, local_source_fence, open_root, read_file,
    require, typescript_python_v2_config,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

type Failure = Box<dyn std::error::Error>;

pub struct RetainedTypeScriptPythonV2 {
    root: PathBuf,
    directory: Directory,
    workspace: Directory,
    config_file: HeldInput,
    compiler_config: HeldInput,
    typescript: HeldInput,
    python: HeldInput,
    all_sources: LocalSourceFence,
    config: Value,
}

impl RetainedTypeScriptPythonV2 {
    pub(super) fn capture(
        root: &Path,
        observed_root: &Directory,
        capture: &Capture<'_>,
    ) -> Result<Self, Failure> {
        let (root, directory) = open_root(root)?;
        require(
            directory.same_identity(observed_root)?,
            "mixed v2 physical repository root changed",
        )?;
        let workspace = directory.child(".semctx")?;
        let config_file = HeldInput::open(&workspace, "config.json")?;
        let mut config = typescript_python_v2_config()?;
        require(
            serde_json::from_str::<Value>(&config_file.text)? == config,
            "Semctx config outside the observed TypeScript and Python v2 profile",
        )?;
        config["repositoryRoot"] = json!(root);
        let compiler_config = bound_input(&directory, capture, "tsconfig.json")?;
        let typescript_path = single_source(capture, "TypeScript", |path| {
            path.strip_prefix("src/").is_some_and(|name| {
                !name.contains('/') && name.ends_with(".ts") && !name.ends_with(".d.ts")
            })
        })?;
        let python_path = single_source(capture, "Python", |path| path.ends_with(".py"))?;
        let typescript = bound_input(&directory, capture, typescript_path)?;
        let python = bound_input(&directory, capture, python_path)?;
        let all_sources = local_source_fence(capture, &config_file.text);
        Ok(Self {
            root,
            directory,
            workspace,
            config_file,
            compiler_config,
            typescript,
            python,
            all_sources,
            config,
        })
    }

    pub(super) fn raw_config(&self) -> &str {
        &self.config_file.text
    }

    pub fn config(&self) -> &Value {
        &self.config
    }

    pub fn python_source(&self) -> (&str, &str) {
        (&self.python.path, &self.python.text)
    }

    pub fn revalidate(&self) -> Result<(), Failure> {
        self.all_sources.revalidate(&self.root)?;
        self.require_current()
    }

    pub(super) fn require_current(&self) -> Result<(), Failure> {
        let (_, directory) = open_root(&self.root)?;
        let workspace = directory.child(".semctx")?;
        require(
            directory.same_identity(&self.directory)?
                && workspace.same_identity(&self.workspace)?,
            "mixed v2 physical repository root or workspace changed",
        )?;
        self.config_file.require_current(&workspace)?;
        for input in [&self.compiler_config, &self.typescript, &self.python] {
            input.require_current(&directory)?;
        }
        Ok(())
    }

    fn discovered(&self) -> [Value; 2] {
        [&self.python, &self.typescript].map(|input| {
            json!({"relPath":input.path,"absPath":self.root.join(&input.path),"role":"source",
                "language":if input.path.ends_with(".py") {"python"} else {"typescript"},"content":input.text})
        })
    }

    fn manifest(&self) -> Value {
        let mut sources = [&self.python, &self.typescript];
        sources.sort_by(|left, right| left.path.cmp(&right.path));
        json!({
            "config": self.config(),
            "configurationInputs": [{"path":"tsconfig.json","contentHash":hash_text("analysis-input-content", &self.compiler_config.text)}],
            "files": sources.map(|input| json!({"path":input.path,"role":"source","contentHash":hash_text("analysis-input-content", &input.text)})),
        })
    }

    pub(crate) fn bind_observation(&self, observation: &Value) -> Result<(), Failure> {
        require_observation(observation, &self.discovered(), self.manifest())
    }
}

fn require_observation(
    observation: &Value,
    expected: &[Value],
    manifest: Value,
) -> Result<(), Failure> {
    let files = observation["discovery"]["files"]
        .as_array()
        .ok_or("missing mixed v2 discovery")?;
    require(
        files.len() == expected.len() && expected.iter().all(|file| files.contains(file)),
        "mixed v2 discovered inputs differ from retained sources",
    )?;
    require(
        observation["analysisInputHash"] == manifest_hash(manifest),
        "mixed v2 analysis manifest differs from retained inputs",
    )?;
    let graph_hash = &observation["repositoryGraphHash"];
    require(
        observation["claimVerdict"] == "direct-types"
            && observation["references"]["references"] == json!([])
            && observation["snapshot"]["workspace"]["diagnostics"] == json!([])
            && graph_hash
                .as_str()
                .and_then(|hash| hash.strip_prefix("sha256:"))
                .is_some_and(|digest| {
                    digest.len() == 64
                        && digest
                            .bytes()
                            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                })
            && observation["snapshot"]["repositoryGraphHash"] == *graph_hash,
        "unsupported mixed v2 observation binding",
    )?;
    Ok(())
}

fn manifest_hash(mut manifest: Value) -> String {
    manifest.sort_all_objects();
    hash_text("analysis-input-manifest", &manifest.to_string())
}

fn hash_text(domain: &str, text: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(format!("semctx:{domain}:v1\0"));
    digest.update(text.replace("\r\n", "\n").as_bytes());
    format!("sha256:{:x}", digest.finalize())
}

fn single_source<'a>(
    capture: &'a Capture<'_>,
    language: &str,
    selected: impl Fn(&str) -> bool,
) -> Result<&'a str, Failure> {
    let mut matches = capture.files.keys().filter(|path| selected(path));
    let path = matches
        .next()
        .ok_or_else(|| format!("missing mixed v2 {language} source"))?;
    require(
        matches.next().is_none(),
        format!("expected one mixed v2 {language} source"),
    )?;
    Ok(path)
}

fn bound_input(root: &Directory, capture: &Capture<'_>, path: &str) -> Result<HeldInput, Failure> {
    let held = HeldInput::open(root, path)?;
    require(
        capture.files.get(path).and_then(CapturedFile::as_text) == Some(&held.text),
        format!("mixed v2 tracked input changed during capture: {path}"),
    )?;
    Ok(held)
}

struct HeldInput {
    path: String,
    file: File,
    original: Metadata,
    text: String,
}

impl HeldInput {
    fn open(root: &Directory, path: &str) -> io::Result<Self> {
        let file = root.read_relative_file(path)?;
        let original = file.metadata()?;
        let text = String::from_utf8(read_file(&file, path)?).map_err(io::Error::other)?;
        let held = Self {
            path: path.into(),
            file,
            original,
            text,
        };
        held.require_current(root)?;
        Ok(held)
    }

    fn require_current(&self, root: &Directory) -> io::Result<()> {
        let named = root.read_relative_file(&self.path)?;
        require(
            same_snapshot(&self.original, &self.file.metadata()?)
                && same_snapshot(&self.original, &named.metadata()?),
            format!(
                "retained mixed v2 input changed: {}",
                self.path.rsplit('/').next().unwrap_or(&self.path)
            ),
        )
    }
}

fn same_snapshot(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev()
        && left.ino() == right.ino()
        && left.mode() == right.mode()
        && left.len() == right.len()
        && left.mtime() == right.mtime()
        && left.mtime_nsec() == right.mtime_nsec()
        && left.ctime() == right.ctime()
        && left.ctime_nsec() == right.ctime_nsec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unbound_manifest_discovery_and_graph_coordinate() {
        let discovered = json!([{"relPath":"step.py","content":"pass\n"}]);
        let manifest =
            json!({"configurationInputs":[{"path":"tsconfig.json","contentHash":"retained"}]});
        let graph_hash = format!("sha256:{}", "a".repeat(64));
        let observation = json!({
            "analysisInputHash":manifest_hash(manifest.clone()),
            "repositoryGraphHash":graph_hash,
            "snapshot":{"repositoryGraphHash":graph_hash,"workspace":{"diagnostics":[]}},
            "references":{"references":[]},
            "claimVerdict":"direct-types",
            "discovery":{"files":discovered}
        });
        let check = |value: &Value| {
            require_observation(value, discovered.as_array().unwrap(), manifest.clone())
        };
        check(&observation).unwrap();
        for (pointer, value, reason) in [
            (
                "/analysisInputHash",
                json!(manifest_hash(json!({}))),
                "analysis manifest",
            ),
            (
                "/discovery/files/0/content",
                json!("changed"),
                "discovered inputs",
            ),
            (
                "/snapshot/repositoryGraphHash",
                json!("another-snapshot"),
                "observation binding",
            ),
        ] {
            let mut forged = observation.clone();
            *forged.pointer_mut(pointer).unwrap() = value;
            assert!(check(&forged).unwrap_err().to_string().contains(reason));
        }
    }
}
