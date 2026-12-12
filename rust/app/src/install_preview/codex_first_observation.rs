use super::codex_first::FirstInventory;
use crate::plugin_status::metadata::{
    DIRECTORY_FLAGS as DIRECTORY, open_ordinary_path, unique_json_object_keys,
};
use rustix::fs::OFlags;
#[cfg(target_os = "macos")]
use semctx_git_observation::command_output;
use semctx_git_observation::git_output;
use serde_json::Value;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(target_os = "macos")]
use std::time::Duration;

const FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const LIMIT: u64 = 256 * 1024;
const MARKETPLACE: &str = "semctx-stable";
const PLUGIN: &str = "semctx-control";
const PLUGIN_ID: &str = "semctx-control@semctx-stable";
const RECHECK_FAILED: &str =
    "cannot re-read Codex declarative plugin metadata safely after installation";
#[cfg(target_os = "macos")]
const MANAGED_PREFERENCES: &str = r#"
ObjC.import('Foundation');
ObjC.bindFunction('CFPreferencesCopyAppValue', ['id', ['id', 'id']]);
var domain = $('com.openai.codex');
var keys = ['config_toml_base64', 'requirements_toml_base64'];
keys.some(function(key) { return !$.CFPreferencesCopyAppValue($(key), domain).isNil(); }) ? 'present' : 'absent';
"#;

type EntryObservation = (String, Option<(u64, u64)>, Vec<u8>);

#[derive(Default, Debug, PartialEq, Eq)]
struct Evidence(Vec<EntryObservation>);

#[derive(Clone, Copy)]
enum ProfileAdmission {
    Required,
    MayBeAbsent,
}

pub(super) struct Observation<'a> {
    pub(super) root: &'a Path,
    pub(super) home: &'a Path,
    pub(super) profile: &'a Path,
    admitted: Option<Evidence>,
    boundary: Option<Evidence>,
}

impl<'a> Observation<'a> {
    pub(super) fn new(root: &'a Path, home: &'a Path, profile: &'a Path) -> Self {
        Self {
            root,
            home,
            profile,
            admitted: None,
            boundary: None,
        }
    }

    pub(super) fn empty_plan(&self) -> bool {
        let admission = ProfileAdmission::MayBeAbsent;
        match self.inspect(admission) {
            Some(before @ (Inventory::Empty, _, _)) => self.inspect(admission) == Some(before),
            _ => false,
        }
    }

    pub(super) fn inventory(&mut self) -> FirstInventory {
        let Some((before, left, boundary)) = self.inspect(ProfileAdmission::Required) else {
            return FirstInventory::Unreadable;
        };
        let Some((after, right, right_boundary)) = self.inspect(ProfileAdmission::Required) else {
            return FirstInventory::Unreadable;
        };
        if left != right
            || boundary != right_boundary
            || before != after
            || self.admitted.as_ref().is_some_and(|prior| *prior != right)
            || self
                .boundary
                .as_ref()
                .is_some_and(|prior| *prior != right_boundary)
        {
            return FirstInventory::Unreadable;
        }
        if before == Inventory::Empty {
            self.admitted = Some(right);
            self.boundary = Some(boundary);
        }
        match before {
            Inventory::Empty => FirstInventory::Empty,
            Inventory::LocalConflict => FirstInventory::ConflictingMarketplace,
            Inventory::Other => FirstInventory::Other,
        }
    }

    pub(super) fn after(&self, source: &str, reference: &str, version: &str) -> Option<String> {
        let paired = self
            .installed(source, reference, version)
            .and_then(|before| {
                self.installed(source, reference, version)
                    .map(|after| (before, after))
            });
        match paired {
            Some((before, after)) if before == after => None,
            _ => Some(RECHECK_FAILED.to_owned()),
        }
    }

    fn boundaries(&self, admission: ProfileAdmission) -> Option<Evidence> {
        let mut evidence = Evidence::default();
        for path in [self.root, self.home] {
            present(path, DIRECTORY, &mut evidence).ok()??;
        }
        if present(self.profile, DIRECTORY, &mut evidence)
            .ok()?
            .is_none()
            && matches!(admission, ProfileAdmission::Required)
        {
            return None;
        }
        let head = present(&self.root.join(".git/HEAD"), FILE, &mut evidence).ok()??;
        if !valid_head(&head) || !managed_absent(self.root) {
            return None;
        }
        for file in ["config.toml", "requirements.toml", "managed_config.toml"] {
            let directory = if cfg!(target_os = "macos") {
                "/private/etc/codex"
            } else {
                "/etc/codex"
            };
            absent(&Path::new(directory).join(file), &mut evidence)?;
        }
        for name in [".agents", ".claude-plugin", ".cursor-plugin"] {
            absent(&self.home.join(name), &mut evidence)?;
        }
        absent(&self.profile.join("requirements.toml"), &mut evidence)?;
        absent(&self.profile.join("managed_config.toml"), &mut evidence)?;
        Some(evidence)
    }

    fn inspect(&self, admission: ProfileAdmission) -> Option<(Inventory, Evidence, Evidence)> {
        let boundary = self.boundaries(admission)?;
        let mut evidence = Evidence::default();
        let config = match present(&self.profile.join("config.toml"), FILE, &mut evidence).ok()? {
            Some(bytes) => parse_config(&bytes)?,
            None => toml::Table::new(),
        };
        absent(&self.profile.join("plugins"), &mut evidence)?;
        if config.is_empty() {
            absent(&self.profile.join(".tmp"), &mut evidence)?;
            return Some((Inventory::Empty, evidence, boundary));
        }
        let Some(entry) = marketplace_only(&config) else {
            return Some((Inventory::Other, evidence, boundary));
        };
        if entry.get("source_type")?.as_str()? != "local" {
            return Some((Inventory::Other, evidence, boundary));
        }
        if entry.contains_key("ref")
            || entry
                .get("sparse_paths")
                .is_some_and(|paths| paths.as_array().is_none_or(|paths| !paths.is_empty()))
        {
            return None;
        }
        absent(
            &self.profile.join(".tmp/marketplaces").join(MARKETPLACE),
            &mut evidence,
        )?;
        let path = PathBuf::from(entry.get("source")?.as_str()?);
        validate_manifest(&path, &mut evidence)?;
        absent(&path.join(".codex-marketplace-install.json"), &mut evidence)?;
        Some((Inventory::LocalConflict, evidence, boundary))
    }

    pub(super) fn added_marketplace(&self, source: &str, reference: &str) -> bool {
        let inspect = || {
            let boundary = self.boundaries(ProfileAdmission::Required)?;
            if self.boundary.as_ref()? != &boundary {
                return None;
            }
            let mut evidence = Evidence::default();
            let config_path = self.profile.join("config.toml");
            let before = present(&config_path, FILE, &mut evidence).ok()??;
            let config = parse_config(&before)?;
            marketplace_only(&config)?;
            self.marketplace_checkout(&config, source, reference, &mut evidence, Catalogue::Added)?;
            let after = present(&config_path, FILE, &mut evidence).ok()??;
            if before != after {
                return None;
            }
            if open_entry(&self.profile.join("plugins"), DIRECTORY, &mut evidence)
                .ok()?
                .is_some()
            {
                return None;
            }
            Some(evidence)
        };
        inspect().is_some_and(|before| inspect().as_ref() == Some(&before))
    }

    fn installed(&self, source: &str, reference: &str, version: &str) -> Option<Evidence> {
        let boundary = self.boundaries(ProfileAdmission::Required)?;
        if self.boundary.as_ref()? != &boundary {
            return None;
        }
        let mut evidence = Evidence::default();
        let config =
            parse_config(&present(&self.profile.join("config.toml"), FILE, &mut evidence).ok()??)?;
        if config.len() != 2 {
            return None;
        }
        let plugins = config.get("plugins")?.as_table()?;
        let registration = plugins.get(PLUGIN_ID)?.as_table()?;
        if plugins.len() != 1
            || registration.len() != 1
            || registration.get("enabled")?.as_bool() != Some(true)
        {
            return None;
        }
        self.marketplace_checkout(
            &config,
            source,
            reference,
            &mut evidence,
            Catalogue::Installed,
        )?;
        let cache = self
            .profile
            .join("plugins/cache")
            .join(MARKETPLACE)
            .join(PLUGIN);
        let selected = open_entry(&cache, DIRECTORY, &mut evidence).ok()??;
        let mut only_version = false;
        for entry in rustix::fs::Dir::read_from(&selected).ok()? {
            let entry = entry.ok()?;
            if matches!(entry.file_name().to_bytes(), b"." | b"..") {
                continue;
            }
            if only_version || entry.file_name().to_bytes() != version.as_bytes() {
                return None;
            }
            only_version = true;
        }
        if !only_version {
            return None;
        }
        let plugin = cache.join(version).join(".codex-plugin/plugin.json");
        let bytes = present(&plugin, FILE, &mut evidence).ok()??;
        let plugin = read_object(&bytes)?;
        (plugin["name"] == PLUGIN && plugin["version"] == version).then_some(evidence)
    }

    fn marketplace_checkout(
        &self,
        config: &toml::Table,
        source: &str,
        reference: &str,
        evidence: &mut Evidence,
        catalogue: Catalogue,
    ) -> Option<()> {
        let entry = semctx_marketplace(config)?;
        if entry.get("source_type")?.as_str()? != "git"
            || entry.get("source")?.as_str()? != source
            || entry.get("ref")?.as_str()? != reference
            || entry
                .get("sparse_paths")
                .is_some_and(|paths| paths.as_array().is_none_or(|paths| !paths.is_empty()))
        {
            return None;
        }
        let checkout = self.profile.join(".tmp/marketplaces").join(MARKETPLACE);
        let gitdir = checkout.join(".git");
        let git_config = gitdir.join("config");
        let config_before = present(&git_config, FILE, evidence).ok()??;
        let origin = git_output(
            &checkout,
            &["config", "--local", "--get", "remote.origin.url"],
            4096,
        )
        .ok()?;
        let config_after = present(&git_config, FILE, evidence).ok()??;
        if !origin.status.success()
            || !origin.stderr.is_empty()
            || origin.stdout != format!("{source}\n").as_bytes()
            || config_before != config_after
        {
            return None;
        }
        let checkout_head = present(&gitdir.join("HEAD"), FILE, evidence).ok()??;
        if checkout_head != format!("ref: refs/heads/{reference}\n").as_bytes() {
            return None;
        }
        absent(&checkout.join(".codex-marketplace-install.json"), evidence)?;
        validate_manifest_entries(&checkout, evidence, catalogue)?;
        Some(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inventory {
    Empty,
    LocalConflict,
    Other,
}

fn marketplace_only(config: &toml::Table) -> Option<&toml::Table> {
    (config.len() == 1).then_some(())?;
    semctx_marketplace(config)
}

fn semctx_marketplace(config: &toml::Table) -> Option<&toml::Table> {
    let marketplaces = config.get("marketplaces")?.as_table()?;
    let entry = marketplaces.get(MARKETPLACE)?.as_table()?;
    if marketplaces.len() != 1
        || entry.keys().any(|key| {
            !matches!(
                key.as_str(),
                "source_type"
                    | "source"
                    | "ref"
                    | "sparse_paths"
                    | "last_updated"
                    | "last_revision"
            )
        })
    {
        return None;
    }
    for key in ["last_updated", "last_revision"] {
        if entry.get(key).is_some_and(|value| !value.is_str()) {
            return None;
        }
    }
    Some(entry)
}

fn parse_config(bytes: &[u8]) -> Option<toml::Table> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

enum Catalogue {
    Added,
    Installed,
}

fn validate_manifest(root: &Path, evidence: &mut Evidence) -> Option<()> {
    validate_manifest_entries(root, evidence, Catalogue::Installed)
}

fn validate_manifest_entries(
    root: &Path,
    evidence: &mut Evidence,
    catalogue: Catalogue,
) -> Option<()> {
    let bytes = present(
        &root.join(".agents/plugins/marketplace.json"),
        FILE,
        evidence,
    )
    .ok()??;
    let manifest = read_object(&bytes)?;
    if manifest["name"] != MARKETPLACE {
        return None;
    }
    let plugins = manifest["plugins"].as_array()?;
    if matches!(catalogue, Catalogue::Added) && plugins.is_empty() {
        return Some(());
    }
    let [plugin] = plugins.as_slice() else {
        return None;
    };
    if plugin["name"] != PLUGIN
        || plugin["source"]["source"] != "local"
        || plugin["source"]["path"] != "./plugins/semctx-control"
        || plugin["policy"]["installation"] != "AVAILABLE"
        || plugin["policy"]["authentication"] != "ON_INSTALL"
        || plugin["policy"].as_object()?.len() != 2
        || plugin
            .get("category")
            .is_some_and(|category| !category.is_string())
        || manifest.get("interface").is_some_and(|interface| {
            !interface.is_object()
                || interface
                    .get("displayName")
                    .is_some_and(|name| !name.is_string())
        })
    {
        return None;
    }
    present(&root.join("plugins/semctx-control"), DIRECTORY, evidence).ok()??;
    Some(())
}

fn read_object(bytes: &[u8]) -> Option<Value> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if !value.is_object() || !unique_json_object_keys(bytes)? {
        return None;
    }
    Some(value)
}

fn valid_head(bytes: &[u8]) -> bool {
    let Ok(bytes) = std::str::from_utf8(bytes) else {
        return false;
    };
    let bytes = bytes.strip_suffix('\n').unwrap_or(bytes);
    if matches!(bytes.len(), 40 | 64)
        && bytes
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return true;
    }
    bytes.strip_prefix("ref: refs/").is_some_and(|name| {
        !name.is_empty()
            && name.len() < 1024
            && !name.ends_with('/')
            && !name.contains("..")
            && !name.contains("//")
            && name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'/')
            })
    })
}

#[cfg(target_os = "macos")]
fn managed_absent(root: &Path) -> bool {
    let mut command = Command::new("/usr/bin/osascript");
    command
        .current_dir(root)
        .args(["-l", "JavaScript", "-e", MANAGED_PREFERENCES]);
    command_output(&mut command, Duration::from_secs(5), 1024).is_ok_and(|output| {
        output.status.success() && output.stderr.is_empty() && output.stdout == b"absent\n"
    })
}

#[cfg(target_os = "linux")]
fn managed_absent(_: &Path) -> bool {
    true
}

fn file_stamp(meta: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

fn absent(path: &Path, evidence: &mut Evidence) -> Option<()> {
    let mut trace = Evidence::default();
    let result = open_entry(path, FILE, &mut trace);
    if matches!(result, Ok(None)) {
        evidence.0.extend(trace.0);
        Some(())
    } else {
        None
    }
}

fn present(path: &Path, flags: OFlags, evidence: &mut Evidence) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = open_entry(path, flags, evidence)? else {
        return Ok(None);
    };
    if flags == DIRECTORY {
        return Ok(Some(Vec::new()));
    }
    let before = file.metadata()?;
    if !before.is_file() || before.len() > LIMIT {
        return Err(io::Error::other("unsupported observation file"));
    }
    let mut bytes = Vec::new();
    (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if bytes.len() as u64 != before.len() || file_stamp(&after) != file_stamp(&before) {
        return Err(io::Error::other("observation changed while reading"));
    }
    evidence.0.push((
        path.to_string_lossy().into_owned(),
        Some((before.dev(), before.ino())),
        bytes.clone(),
    ));
    Ok(Some(bytes))
}

fn open_entry(path: &Path, flags: OFlags, evidence: &mut Evidence) -> io::Result<Option<File>> {
    open_ordinary_path(path, flags, None, |name, opened| {
        let identity = opened
            .map(File::metadata)
            .transpose()?
            .map(|metadata| (metadata.dev(), metadata.ino()));
        evidence
            .0
            .push((name.to_string_lossy().into_owned(), identity, Vec::new()));
        Ok(())
    })
    .map(|opened| opened.map(File::from))
}
