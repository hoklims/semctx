use crate::{
    control_explain_cli::refuse,
    index_read::{color_enabled, paint},
    readiness,
};
use rustix::fs::{Access, AtFlags, Mode, OFlags, access, open, openat, statat};
use rustix::io::Errno;
use semctx_cli_args::parse_args;
use semctx_git_observation::{git_object_output, git_output};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

const HOSTS: [(&str, &str); 2] = [("codex", "Codex"), ("claude", "Claude Code")];
const RELEASE_MISSING: &str =
    "the public stable release could not be attested; treat delivery state as unknown";
const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;

const HOST_ABSENT: &str = "HOST_NOT_DETECTED";
const HOST_QUERY_FAILED: &str = "HOST_QUERY_FAILED";
const MARKETPLACE_ABSENT: &str = "MARKETPLACE_NOT_CONFIGURED";
const RELEASE_UNRESOLVED: &str = "PUBLIC_RELEASE_UNRESOLVED";

#[derive(Clone, Copy, PartialEq, Eq)]
enum InventoryObservation {
    AbsentMarketplace,
    MissingGitBoundary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostObservation {
    Omitted,
    Absent,
    Detected {
        executable: (u64, u64),
        profile: (u64, u64),
        project: (u64, u64),
        inventory: InventoryObservation,
    },
}

impl HostObservation {
    fn reason(self) -> Option<&'static str> {
        match self {
            Self::Omitted => None,
            Self::Absent => Some(HOST_ABSENT),
            Self::Detected {
                inventory: InventoryObservation::AbsentMarketplace,
                ..
            } => Some(MARKETPLACE_ABSENT),
            Self::Detected {
                inventory: InventoryObservation::MissingGitBoundary,
                ..
            } => Some(HOST_QUERY_FAILED),
        }
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["plugin-status"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "host" | "root" | "json"))
    {
        return None;
    }
    let scope = match args.flag_string("host") {
        None if args.flags().iter().any(|(name, _)| *name == "host") => {
            return Some(refuse(
                "--host requires auto|codex|claude|all",
                Some(&json!({"host":null})),
            ));
        }
        None => "auto",
        Some(scope @ ("auto" | "all" | "codex" | "claude")) => scope,
        Some(raw) => {
            return Some(refuse(
                &format!("--host must be auto|codex|claude|all, got \"{raw}\""),
                Some(&json!({"host":raw})),
            ));
        }
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    let observed_root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    let requested = HOSTS.map(|(host, _)| scope == host || matches!(scope, "auto" | "all"));
    let path = std::env::var_os("PATH")?;
    let paths = std::env::split_paths(&path).collect::<Vec<_>>();
    let hosts = observe_hosts(&paths, requested, &root)?;
    let (release_reason, canonical_origin, head) = observe_repository(&observed_root)?;
    if observe_hosts(&paths, requested, &root)? != hosts {
        return None;
    }
    let hosts = hosts.map(|state| {
        if scope == "auto" && state == HostObservation::Absent {
            HostObservation::Omitted
        } else {
            state
        }
    });
    let manifest: Value =
        serde_json::from_str(include_str!("../../../apps/cli/package.json")).ok()?;
    let version = manifest["version"].as_str()?;
    let mut next = vec![RELEASE_MISSING.to_owned()];
    for ((_, label), observation) in HOSTS.into_iter().zip(hosts) {
        if observation == HostObservation::Absent {
            next.push(format!(
                "{label} is not available on PATH; its delivery state stays unknown"
            ));
        }
    }
    let mut reasons: Vec<_> = hosts
        .into_iter()
        .filter_map(HostObservation::reason)
        .chain([RELEASE_UNRESOLVED])
        .collect();
    reasons.sort_unstable();
    reasons.dedup();
    if args.flag_bool("json") {
        println!(
            "{:#}",
            json!({
                "schemaVersion": 2, "kind":"plugin_delivery_status",
                "verdict":"UNKNOWN", "delivery":"UNKNOWN",
                "repository": {"version":version,"commit":head,"originIsSemctx":canonical_origin,
                    "matchesPublicRelease":null,"conveysDelivery":false},
                "publicRelease": {"authority":"absent","status":"unknown","version":null,
                    "commit":null,"source":null,"reasons":[release_reason,"PUBLIC_RELEASE_UNATTESTED"]},
                "hosts": {"codex":host_report(hosts[0]),"claude":host_report(hosts[1])},
                "reasons": reasons,
                "next":next,
            })
        );
    } else {
        render(version, head, hosts, &next);
    }
    Some(3)
}

fn observe_hosts(
    paths: &[PathBuf],
    requested: [bool; 2],
    root: &Path,
) -> Option<[HostObservation; 2]> {
    Some([
        observe_host(paths, requested[0], "codex", root)?,
        observe_host(paths, requested[1], "claude", root)?,
    ])
}

fn observe_host(
    paths: &[PathBuf],
    requested: bool,
    host: &str,
    root: &Path,
) -> Option<HostObservation> {
    if !requested {
        return Some(HostObservation::Omitted);
    }
    for directory in paths {
        if !directory.is_absolute()
            || !readiness::ordinary_path(directory)
            || directory.to_str().is_none()
        {
            return None;
        }
        let candidate = directory.join(host);
        match std::fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Ok(_) => {
                let executable = std::fs::metadata(&candidate).ok()?;
                if !executable.is_file() || access(&candidate, Access::EXEC_OK).is_err() {
                    return None;
                }
                let (profile_var, profile_entries, project_entries, ancestors, inventory) =
                    match host {
                        "claude" => (
                            "CLAUDE_CONFIG_DIR",
                            ["plugins", "settings.json"].as_slice(),
                            [".claude"].as_slice(),
                            None,
                            InventoryObservation::AbsentMarketplace,
                        ),
                        "codex" => (
                            "CODEX_HOME",
                            ["config.toml", "plugins", ".tmp", "requirements.toml"].as_slice(),
                            [].as_slice(),
                            Some(".git"),
                            InventoryObservation::MissingGitBoundary,
                        ),
                        _ => return None,
                    };
                let profile = std::env::var_os(profile_var)?;
                let profile = absent_directory_entries(Path::new(&profile), profile_entries, None)?;
                let project = absent_directory_entries(root, project_entries, ancestors)?;
                return Some(HostObservation::Detected {
                    executable: identity(&executable),
                    profile,
                    project,
                    inventory,
                });
            }
            _ => return None,
        }
    }
    Some(HostObservation::Absent)
}

fn absent_directory_entries(
    path: &Path,
    names: &[&str],
    ancestor_entry: Option<&str>,
) -> Option<(u64, u64)> {
    let source = path.to_str()?;
    let normalized: PathBuf = path.components().collect();
    if !path.is_absolute()
        || path.parent().is_none()
        || normalized.as_os_str() != path.as_os_str()
        || source.contains('\\')
        || source.chars().any(char::is_control)
    {
        return None;
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = open("/", flags, Mode::empty()).ok()?;
    let absent = |directory: &rustix::fd::OwnedFd, name: &str| {
        statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).is_err_and(|error| error == Errno::NOENT)
    };
    for (depth, component) in path.components().skip(1).enumerate() {
        if ancestor_entry.is_some_and(|name| depth >= 127 || !absent(&directory, name)) {
            return None;
        }
        let Component::Normal(name) = component else {
            return None;
        };
        directory = openat(&directory, name, flags, Mode::empty()).ok()?;
    }
    if ancestor_entry.is_some_and(|name| !absent(&directory, name))
        || !names.iter().all(|name| absent(&directory, name))
    {
        return None;
    }
    Some(identity(&File::from(directory).metadata().ok()?))
}

fn identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn observe_repository(root: &Path) -> Option<(&'static str, bool, Option<String>)> {
    let origin = git_output(
        root,
        &["config", "--get", "remote.origin.url"],
        CAPTURE_LIMIT,
    )
    .ok()?;
    if !origin.stderr.is_empty() {
        return None;
    }
    let canonical = match origin.status.code()? {
        0 => canonical_origin(std::str::from_utf8(&origin.stdout).ok()?.trim())?,
        1 if origin.stdout.is_empty() => false,
        _ => return None,
    };
    let reason = if canonical {
        let partial = git_output(
            root,
            &["config", "--get", "extensions.partialclone"],
            CAPTURE_LIMIT,
        )
        .ok()?;
        if partial.status.code() != Some(1)
            || !partial.stdout.is_empty()
            || !partial.stderr.is_empty()
        {
            return None;
        }
        let stable = git_object_output(
            root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "refs/remotes/origin/stable",
            ],
            CAPTURE_LIMIT,
        )
        .ok()?;
        if stable.status.code() != Some(1) || !stable.stdout.is_empty() || !stable.stderr.is_empty()
        {
            return None;
        }
        "PUBLIC_RELEASE_REF_ABSENT"
    } else {
        "PUBLIC_RELEASE_ORIGIN_NOT_SEMCTX"
    };
    let head = git_object_output(root, &["rev-parse", "HEAD"], CAPTURE_LIMIT).ok()?;
    let commit = if head.status.success() && head.stderr.is_empty() {
        let value = std::str::from_utf8(&head.stdout).ok()?.trim();
        if !matches!(value.len(), 40 | 64)
            || !value
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        Some(value.to_owned())
    } else if head.status.code() == Some(128) && matches!(head.stdout.as_slice(), b"" | b"HEAD\n") {
        None
    } else {
        return None;
    };
    Some((reason, canonical, commit))
}

fn canonical_origin(value: &str) -> Option<bool> {
    if !value.is_ascii()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || value.contains('\\')
    {
        return None;
    }
    let value = value.to_ascii_lowercase();
    let value = if let Some(repository) = value.strip_prefix("git@github.com:") {
        format!("https://github.com/{repository}")
    } else {
        value
    };
    if value.contains('@') {
        return None;
    }
    let value = value.trim_end_matches('/');
    let normalized = value.strip_suffix(".git").unwrap_or(value);
    Some(matches!(
        normalized,
        "https://github.com/hoklims/semctx" | "hoklims/semctx"
    ))
}

fn host_report(observation: HostObservation) -> Value {
    let detected = matches!(observation, HostObservation::Detected { .. });
    let configured = matches!(
        observation,
        HostObservation::Detected {
            inventory: InventoryObservation::AbsentMarketplace,
            ..
        }
    )
    .then_some(false);
    let mut reasons: Vec<_> = observation.reason().into_iter().collect();
    if detected {
        reasons.push(RELEASE_UNRESOLVED);
    }
    json!({
        "requested":observation != HostObservation::Omitted, "detected":detected,
        "marketplace":{"name":"semctx-stable","configured":configured,"source":null,"ref":null,"matchesSemctx":null},
        "snapshot":{"commit":null,"version":null,"path":null},
        "installed":{"version":null,"path":null,"installed":null,"enabled":null,
            "contentMatchesSnapshot":null,"contentMatchesPublicRelease":null},
        "session":{"status":"unknown","version":null,"reason":null},
        "updateAvailable":null,"delivery":"UNKNOWN","verdict":"UNKNOWN",
        "reasons": reasons,
        "convergence":[],"activation":null,
    })
}

fn render(version: &str, head: Option<String>, hosts: [HostObservation; 2], next: &[String]) {
    let color = color_enabled();
    let dim = |text| paint(text, 2, color);
    println!(
        "\n{}",
        paint(
            &format!("semctx plugin-status  {}  delivery UNKNOWN", dim("·")),
            1,
            color
        )
    );
    println!(
        "  repository   {version} @ {}{}",
        head.as_deref().unwrap_or("unknown"),
        dim("  (informative; merging main delivers nothing)")
    );
    println!(
        "  stable       unknown @ unknown{}\n",
        dim(" [absent] (unknown)")
    );
    for ((_, label), observation) in HOSTS.into_iter().zip(hosts) {
        if observation == HostObservation::Omitted {
            continue;
        }
        println!("  {} {label:<7} UNKNOWN", dim("??"));
        if observation == HostObservation::Absent {
            println!("             {}", dim("not detected on PATH"));
            continue;
        }
        println!("      marketplace  semctx-stable ref unknown (unverified source)");
        println!("      snapshot     unknown @ unknown");
        println!("      installed    unknown (content unproven) {}", dim(""));
        println!("      session      unknown");
        if let Some(reason) = observation.reason() {
            println!("      reasons      {reason}, {RELEASE_UNRESOLVED}");
        }
    }
    println!(
        "\n  overall      UNKNOWN {}",
        dim("(delivery + activation)")
    );
    for step in next {
        println!("{}", paint(&format!("Next: {step}"), 2, color));
    }
}
