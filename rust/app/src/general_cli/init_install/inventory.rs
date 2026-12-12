//! Declarative inventory for ordinary, stable user installations. Never invoke a
//! host to plan mutations or infer that unreadable metadata represents a fresh profile.
use super::{CLAUDE_PLUGIN, CODEX_PLUGIN};
use crate::{plugin_status::metadata::unique_json_object_keys, setup_native::read_regular};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

const MARKET: &str = "semctx-stable";
const SOURCE: &str = "https://github.com/hoklims/semctx.git";
const INVALID: &str = "failed";
const CONFLICT: &str = "conflict";
type Check<T> = Result<T, &'static str>;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Inventory {
    pub source: Option<String>,
    pub version: Option<String>,
    fingerprint: [u8; 32],
}

fn physical(path: &Path) -> Check<bool> {
    if !path.is_absolute()
        || !crate::readiness::ordinary_path(path)
        || super::super::has_linked_or_reparse_ancestor(path)
    {
        return Err(INVALID);
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() || meta.is_file() => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(INVALID),
    }
}

fn absent(path: &Path) -> Check<()> {
    if physical(path)? {
        return Err(CONFLICT);
    }
    Ok(())
}

#[derive(Default)]
struct Observation(Sha256);

impl Observation {
    fn file(&mut self, path: &Path) -> Check<Option<String>> {
        let text = if physical(path)? {
            Some(read_regular(path, 1024 * 1024).map_err(|_| INVALID)?)
        } else {
            None
        };
        self.0.update(path.as_os_str().as_encoded_bytes());
        self.0.update([0, u8::from(text.is_some())]);
        self.0.update(text.as_deref().unwrap_or_default());
        self.0.update([0]);
        Ok(text)
    }

    fn json(&mut self, path: &Path) -> Check<Option<Value>> {
        let Some(text) = self.file(path)? else {
            return Ok(None);
        };
        let value: Value = serde_json::from_str(&text).map_err(|_| INVALID)?;
        if !value.is_object() || unique_json_object_keys(text.as_bytes()) != Some(true) {
            return Err(INVALID);
        }
        Ok(Some(value))
    }

    fn manifest(&mut self, cache: &Path, host: &str, plugin: &str, version: &str) -> Check<()> {
        let path = cache.join(format!(".{host}-plugin/plugin.json"));
        let manifest = self.json(&path)?.ok_or(INVALID)?;
        if manifest["version"] != version || manifest["name"] != plugin {
            return Err(INVALID);
        }
        Ok(())
    }

    fn codex(&mut self, profile: &Path, root: &Path) -> Check<(Option<String>, Option<String>)> {
        // The installer runs the host from the Git top level. Do not walk into
        // unrelated profiles above the project boundary.
        if root.join(".codex") != profile {
            absent(&root.join(".codex/config.toml"))?;
        }
        absent(&root.join("config.toml"))?;
        #[cfg(windows)]
        let policy =
            PathBuf::from(std::env::var_os("PROGRAMDATA").ok_or(INVALID)?).join("OpenAI/Codex");
        #[cfg(target_os = "macos")]
        let policy = PathBuf::from("/private/etc/codex");
        #[cfg(all(unix, not(target_os = "macos")))]
        let policy = PathBuf::from("/etc/codex");
        for name in ["config.toml", "requirements.toml", "managed_config.toml"] {
            absent(&policy.join(name))?;
            if name != "config.toml" {
                absent(&profile.join(name))?;
            }
        }
        let text = self.file(&profile.join("config.toml"))?.unwrap_or_default();
        let config = text.parse::<toml::Table>().map_err(|_| INVALID)?;
        if config.contains_key("profile")
            || config.contains_key("profiles")
            || config.get("features").is_some_and(|features| {
                features.as_table().is_none_or(|flags| {
                    flags
                        .get("plugins")
                        .is_some_and(|v| v.as_bool() != Some(true))
                })
            })
        {
            return Err(CONFLICT);
        }
        let table = |key: &str| match config.get(key) {
            None => Ok(None),
            Some(v) => v.as_table().map(Some).ok_or(INVALID),
        };
        let markets = table("marketplaces")?;
        let plugins = table("plugins")?;
        for legacy in ["personal", "semctx"] {
            if plugins.is_some_and(|t| t.contains_key(&format!("semctx-control@{legacy}"))) {
                return Err(CONFLICT);
            }
        }
        let checkout = profile.join(".tmp/marketplaces/semctx-stable");
        let cache = profile.join("plugins/cache/semctx-stable/semctx-control");
        let registration = plugins.and_then(|t| t.get(CODEX_PLUGIN));
        let Some(market) = markets.and_then(|t| t.get(MARKET)) else {
            absent(&checkout)?;
            absent(&cache)?;
            return if registration.is_some() {
                Err(CONFLICT)
            } else {
                Ok((None, None))
            };
        };
        let source = market
            .get("source")
            .and_then(toml::Value::as_str)
            .ok_or(INVALID)?;
        if market.get("source_type").and_then(toml::Value::as_str) != Some("git")
            || !matches!(
                source,
                SOURCE | "https://github.com/hoklims/semctx" | "hoklims/semctx"
            )
            || market.get("ref").and_then(toml::Value::as_str) != Some("stable")
            || market
                .get("sparse_paths")
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        {
            return Err(CONFLICT);
        }
        if let Some(sidecar) = self.json(&checkout.join(".codex-marketplace-install.json"))? {
            if sidecar["source_type"] != "git"
                || sidecar["source"] != source
                || sidecar["ref_name"] != "stable"
                || !sidecar["sparse_paths"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
                || !sidecar["revision"].as_str().is_some_and(|s| {
                    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
                })
            {
                return Err(CONFLICT);
            }
        } else {
            // Recent Codex checkouts can omit the sidecar. Verify the actual checkout.
            if self
                .file(&checkout.join(".git/HEAD"))?
                .as_deref()
                .map(str::trim_end)
                != Some("ref: refs/heads/stable")
                || self.file(&checkout.join(".git/config"))?.is_none()
            {
                return Err(INVALID);
            }
            let origin = semctx_git_observation::git_output(
                &checkout,
                &[
                    "config",
                    "--local",
                    "--no-includes",
                    "--get-all",
                    "remote.origin.url",
                ],
                4096,
            )
            .map_err(|_| INVALID)?;
            if !origin.status.success()
                || !origin.stderr.is_empty()
                || std::str::from_utf8(&origin.stdout).ok().map(str::trim_end) != Some(source)
            {
                return Err(CONFLICT);
            }
        }
        let Some(registration) = registration else {
            absent(&cache)?;
            return Ok((Some(source.into()), None));
        };
        if registration.get("enabled").and_then(toml::Value::as_bool) != Some(true)
            || !physical(&cache)?
        {
            return Err(CONFLICT);
        }
        let mut versions = Vec::new();
        for entry in fs::read_dir(&cache).map_err(|_| INVALID)? {
            let entry = entry.map_err(|_| INVALID)?;
            if versions.len() >= 128
                || !entry.file_type().map_err(|_| INVALID)?.is_dir()
                || !physical(&entry.path())?
            {
                return Err(INVALID);
            }
            let version = entry.file_name().into_string().map_err(|_| INVALID)?;
            if version == "local" {
                return Err(CONFLICT);
            }
            versions.push((release(&version)?, version));
        }
        let (_, version) = versions.into_iter().max().ok_or(INVALID)?;
        self.manifest(&cache.join(&version), "codex", "semctx-control", &version)?;
        Ok((Some(source.into()), Some(version)))
    }

    fn claude(&mut self, profile: &Path, root: &Path) -> Check<(Option<String>, Option<String>)> {
        let plugins = profile.join("plugins");
        let markets = self
            .json(&plugins.join("known_marketplaces.json"))?
            .unwrap_or_else(|| json!({}));
        let installed = self
            .json(&plugins.join("installed_plugins.json"))?
            .unwrap_or_else(|| json!({"version":2,"plugins":{}}));
        let registry = installed["plugins"].as_object().ok_or(INVALID)?;
        if installed["version"] != 2 {
            return Err(INVALID);
        }
        if registry.contains_key("semctx@semctx") {
            return Err(CONFLICT);
        }
        for path in [
            root.join(".claude/settings.json"),
            root.join(".claude/settings.local.json"),
        ] {
            if path == profile.join("settings.json") {
                continue;
            }
            let Some(settings) = self.json(&path)? else {
                continue;
            };
            for key in ["enabledPlugins", "extraKnownMarketplaces"] {
                let Some(entries) = settings.get(key) else {
                    continue;
                };
                let entries = entries.as_object().ok_or(INVALID)?;
                if entries.contains_key(CLAUDE_PLUGIN) || entries.contains_key(MARKET) {
                    return Err(CONFLICT);
                }
            }
        }
        let settings = self
            .json(&profile.join("settings.json"))?
            .unwrap_or_else(|| json!({}));
        if settings
            .get("extraKnownMarketplaces")
            .is_some_and(|v| v.as_object().is_none_or(|o| o.contains_key(MARKET)))
            || settings.get("enabledPlugins").is_some_and(|v| {
                v.as_object()
                    .is_none_or(|o| o.values().any(|b| !b.is_boolean()))
            })
        {
            return Err(CONFLICT);
        }
        let enabled = settings["enabledPlugins"].get(CLAUDE_PLUGIN);
        let checkout = plugins.join("marketplaces/semctx-stable");
        let cache = plugins.join("cache/semctx-stable/semctx");
        let registration = registry.get(CLAUDE_PLUGIN);
        let Some(market) = markets.get(MARKET) else {
            absent(&checkout)?;
            absent(&cache)?;
            return if registration.is_some() || enabled.is_some() {
                Err(CONFLICT)
            } else {
                Ok((None, None))
            };
        };
        let origin = &market["source"];
        let source = match origin["source"].as_str() {
            Some("github") if origin["repo"] == "hoklims/semctx" && origin.get("url").is_none() => {
                "hoklims/semctx"
            }
            Some("git") if origin["url"] == SOURCE && origin.get("repo").is_none() => SOURCE,
            _ => return Err(CONFLICT),
        };
        if origin["ref"] != "stable"
            || market["installLocation"].as_str().map(Path::new) != Some(checkout.as_path())
            || !physical(&checkout)?
            || !checkout.is_dir()
        {
            return Err(CONFLICT);
        }
        let Some(registration) = registration else {
            absent(&cache)?;
            return if enabled.is_some() {
                Err(CONFLICT)
            } else {
                Ok((Some(source.into()), None))
            };
        };
        let [row] = registration.as_array().ok_or(INVALID)?.as_slice() else {
            return Err(CONFLICT);
        };
        let version = row["version"].as_str().ok_or(INVALID)?;
        release(version)?;
        let installed_path = cache.join(version);
        if row["scope"] != "user"
            || enabled != Some(&Value::Bool(true))
            || row["installPath"].as_str().map(Path::new) != Some(installed_path.as_path())
        {
            return Err(CONFLICT);
        }
        self.manifest(&installed_path, "claude", "semctx", version)?;
        Ok((Some(source.into()), Some(version.into())))
    }
}

// Stable releases have numeric X.Y.Z directories. Refuse aliases, pre-releases,
// and unexpected cache layouts rather than guessing which version is selected.
fn release(version: &str) -> Check<[u64; 3]> {
    let mut parts = version.split('.');
    let mut out = [0; 3];
    for number in &mut out {
        let value = parts.next().ok_or(INVALID)?;
        *number = value.parse().map_err(|_| INVALID)?;
        if number.to_string() != value {
            return Err(INVALID);
        }
    }
    if parts.next().is_some() {
        return Err(INVALID);
    }
    Ok(out)
}

pub(super) fn observe(host: &str, root: &Path) -> Check<Inventory> {
    let (key, folder) = if host == "codex" {
        ("CODEX_HOME", ".codex")
    } else {
        ("CLAUDE_CONFIG_DIR", ".claude")
    };
    let profile = std::env::var_os(key)
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(folder)))
        .ok_or(INVALID)?;
    if physical(&profile)? && !profile.is_dir() {
        return Err(INVALID);
    }
    let mut observation = Observation::default();
    let (source, version) = if host == "codex" {
        observation.codex(&profile, root)?
    } else {
        observation.claude(&profile, root)?
    };
    Ok(Inventory {
        source,
        version,
        fingerprint: observation.0.finalize().into(),
    })
}
