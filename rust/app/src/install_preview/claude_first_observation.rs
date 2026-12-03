use crate::plugin_status::metadata::{
    DIRECTORY_FLAGS, open_ordinary_path, unique_json_object_keys,
};
use rustix::fs::OFlags;
use serde_json::{Map, Value};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) const PLUGIN: &str = "semctx@semctx-stable";
const MARKETPLACE: &str = "semctx-stable";
const SETTINGS_ERROR: &str =
    "cannot inspect Claude enablement safely: a settings layer is malformed, unreadable, or linked";
pub(super) const INVENTORY_ERROR: &str = "cannot inspect Claude declarative plugin metadata safely";
const FINAL_ERROR: &str = "cannot inspect final Claude declarative plugin metadata safely";
const FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const LIMIT: u64 = 256 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Evidence(Vec<ObservedFile>);

#[derive(Debug, PartialEq, Eq)]
struct ObservedFile {
    identity: Vec<Option<(u64, u64)>>,
    bytes: Option<Vec<u8>>,
}

impl Evidence {
    fn observe(&mut self, path: &Path, flags: OFlags) -> io::Result<Option<&[u8]>> {
        let mut identity = Vec::new();
        let entry = open_ordinary_path(path, flags, None, |_, entry| {
            let item = entry.map(File::metadata).transpose()?;
            identity.push(item.map(|data| (data.dev(), data.ino())));
            Ok(())
        })?;
        let bytes = entry
            .map(|entry| read_entry(File::from(entry), flags))
            .transpose()?;
        self.0.push(ObservedFile { identity, bytes });
        Ok(self
            .0
            .last()
            .and_then(|observation| observation.bytes.as_deref()))
    }

    fn object(&mut self, path: &Path) -> Option<Option<Map<String, Value>>> {
        let Some(bytes) = self.observe(path, FILE).ok()? else {
            return Some(None);
        };
        if unique_json_object_keys(bytes) != Some(true) {
            return None;
        }
        serde_json::from_slice(bytes).ok().map(Some)
    }

    fn is_directory(&mut self, path: &Path) -> bool {
        matches!(self.observe(path, DIRECTORY_FLAGS), Ok(Some(_)))
    }

    fn absent(&mut self, path: &Path) -> bool {
        matches!(self.observe(path, DIRECTORY_FLAGS), Ok(None))
    }
}

fn read_entry(file: File, flags: OFlags) -> io::Result<Vec<u8>> {
    if flags == DIRECTORY_FLAGS {
        return Ok(Vec::new());
    }
    let before = file.metadata()?;
    if !before.is_file() || before.len() > LIMIT {
        return Err(io::Error::other("unsupported observation file"));
    }
    let mut bytes = Vec::new();
    (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if bytes.len() as u64 != before.len()
        || before.mtime() != after.mtime()
        || before.mtime_nsec() != after.mtime_nsec()
        || before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
    {
        return Err(io::Error::other("observation changed while reading"));
    }
    Ok(bytes)
}

struct Settings {
    enablement: Option<(bool, &'static str)>,
    pristine: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    First,
    Failed(&'static str),
    Conflict(&'static str),
    OutsideScope,
}

pub(super) struct Observation<'a> {
    pub root: &'a Path,
    pub profile: &'a Path,
}

impl Observation<'_> {
    pub fn first(&self) -> (Admission, Evidence) {
        let mut before = Evidence::default();
        let initial = self.inspect(&mut before);
        let mut after = Evidence::default();
        let repeated = self.inspect(&mut after);
        if initial == repeated && before == after {
            (initial, before)
        } else {
            (Admission::Failed(INVENTORY_ERROR), Evidence::default())
        }
    }

    fn inspect(&self, evidence: &mut Evidence) -> Admission {
        let Some((markets, registry)) = self.inventories(evidence) else {
            return Admission::Failed(INVENTORY_ERROR);
        };
        let Some(settings) = self.settings(evidence) else {
            return Admission::Failed(SETTINGS_ERROR);
        };
        if let Some(record) = markets.get(MARKETPLACE) {
            let directory = record["source"]["path"].as_str().map(Path::new);
            return if markets.len() == 1
                && registry.is_empty()
                && record["source"]["source"] == "directory"
                && record["lastUpdated"].is_string()
                && directory.is_some_and(|path| evidence.is_directory(path))
                && record["installLocation"]
                    .as_str()
                    .map(Path::new)
                    .is_some_and(|path| evidence.is_directory(path))
            {
                Admission::Conflict(
                    "Claude marketplace \"semctx-stable\" already points to another source",
                )
            } else {
                Admission::OutsideScope
            };
        }
        match settings.enablement {
            Some((false, "local")) => {
                return Admission::Conflict(
                    "Claude plugin is disabled by an explicit local settings override; change that override before installing or updating Semctx",
                );
            }
            Some((false, "project")) => {
                return Admission::Conflict(
                    "Claude plugin is disabled by an explicit project settings override; change that override before installing or updating Semctx",
                );
            }
            Some(_) => return Admission::OutsideScope,
            None => (),
        }
        if markets.is_empty()
            && registry.is_empty()
            && settings.pristine
            && evidence.absent(&self.profile.join("plugins/marketplaces/semctx-stable"))
            && evidence.absent(&self.profile.join("plugins/cache/semctx-stable"))
        {
            Admission::First
        } else {
            Admission::OutsideScope
        }
    }

    pub fn verify(&self, version: &str) -> Option<String> {
        let mut before = Evidence::default();
        let first = self.installed(&mut before);
        let mut after = Evidence::default();
        let second = self.installed(&mut after);
        if first != second || before != after {
            return Some(FINAL_ERROR.to_owned());
        }
        match first {
            None => Some(FINAL_ERROR.to_owned()),
            Some((None, _)) => Some("user-scoped plugin is not installed".to_owned()),
            Some((Some(_), false)) => Some("plugin is installed but not enabled".to_owned()),
            Some((Some(found), true)) if found != version => {
                Some(format!("expected plugin v{version}, found v{found}"))
            }
            Some((Some(_), true)) => None,
        }
    }

    fn inventories(
        &self,
        evidence: &mut Evidence,
    ) -> Option<(Map<String, Value>, Map<String, Value>)> {
        let marketplaces =
            evidence.object(&self.profile.join("plugins/known_marketplaces.json"))?;
        let installed = evidence.object(&self.profile.join("plugins/installed_plugins.json"))?;
        let plugins = match installed {
            Some(record) if record.get("version") == Some(&Value::from(2)) => {
                record.get("plugins")?.as_object()?.clone()
            }
            Some(_) => return None,
            None => Map::new(),
        };
        Some((marketplaces.unwrap_or_default(), plugins))
    }

    fn settings(&self, evidence: &mut Evidence) -> Option<Settings> {
        let mut outcome = Settings {
            enablement: None,
            pristine: true,
        };
        for (path, scope) in [
            (self.profile.join("settings.json"), "user"),
            (self.root.join(".claude/settings.json"), "project"),
            (self.root.join(".claude/settings.local.json"), "local"),
        ] {
            let Some(settings) = evidence.object(&path)? else {
                continue;
            };
            outcome.pristine &= settings.is_empty();
            let Some(entries) = settings.get("enabledPlugins") else {
                continue;
            };
            let entries = entries.as_object()?;
            if !entries
                .iter()
                .all(|(id, value)| !id.is_empty() && value.is_boolean())
            {
                return None;
            }
            if let Some(value) = entries.get(PLUGIN).and_then(Value::as_bool) {
                outcome.enablement = Some((value, scope));
            }
        }
        Some(outcome)
    }

    pub fn added_marketplace(&self) -> bool {
        let inspect = |evidence: &mut Evidence| {
            self.inventories(evidence)
                .is_some_and(|(markets, registry)| {
                    registry.is_empty()
                        && self.canonical_marketplace(&markets, evidence)
                        && self
                            .settings(evidence)
                            .is_some_and(|settings| settings.enablement.is_none())
                        && evidence.absent(&self.profile.join("plugins/cache/semctx-stable"))
                })
        };
        let mut before = Evidence::default();
        let mut after = Evidence::default();
        inspect(&mut before) && inspect(&mut after) && before == after
    }

    fn canonical_marketplace(&self, markets: &Map<String, Value>, evidence: &mut Evidence) -> bool {
        let Some(market) = markets.get(MARKETPLACE) else {
            return false;
        };
        let path = self.profile.join("plugins/marketplaces/semctx-stable");
        markets.len() == 1
            && market["source"]["source"] == "github"
            && market["source"]["repo"] == "hoklims/semctx"
            && market["source"]["ref"] == "stable"
            && market["lastUpdated"].is_string()
            && market["installLocation"].as_str().map(Path::new) == Some(path.as_path())
            && evidence.is_directory(&path)
    }

    fn installed(&self, evidence: &mut Evidence) -> Option<(Option<String>, bool)> {
        let (markets, registry) = self.inventories(evidence)?;
        if !self.canonical_marketplace(&markets, evidence) {
            return None;
        }
        let enabled = self
            .settings(evidence)?
            .enablement
            .is_some_and(|(value, _)| value);
        let Some(registrations) = registry.get(PLUGIN) else {
            return Some((None, enabled));
        };
        let [registration] = registrations.as_array()?.as_slice() else {
            return None;
        };
        let version = registration["version"].as_str()?;
        if registry.len() != 1 || registration["scope"] != "user" || !safe_leaf(version) {
            return None;
        }
        let cache = self
            .profile
            .join("plugins/cache/semctx-stable/semctx")
            .join(version);
        if registration["installPath"].as_str().map(Path::new) != Some(cache.as_path())
            || !evidence.is_directory(&cache)
        {
            return None;
        }
        Some((Some(version.to_owned()), enabled))
    }
}

fn safe_leaf(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
}
