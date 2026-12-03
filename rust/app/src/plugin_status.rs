use crate::{
    control_explain_cli::refuse,
    index_read::{color_enabled, paint},
    readiness,
};
#[cfg(unix)]
use rustix::fs::{Access, AtFlags, Mode, OFlags, access, open, openat, statat};
#[cfg(unix)]
use rustix::io::Errno;
use semctx_cli_args::parse_args;
use semctx_git_observation::{git_object_output, git_output};
use serde_json::{Value, json};
#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::OsString;
#[cfg(unix)]
use std::fs::{File, Metadata};
#[cfg(unix)]
use std::io::ErrorKind;
#[cfg(target_os = "linux")]
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::path::Component;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod windows;

const HOSTS: [(&str, &str); 2] = [("codex", "Codex"), ("claude", "Claude Code")];
const RELEASE_MISSING: &str =
    "the public stable release could not be attested; treat delivery state as unknown";
const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;
const MANIFEST_LIMIT: usize = 1024 * 1024;
const BUNDLE_LIMIT: usize = 16 * 1024 * 1024;
const BUNDLES: &[&str] = &[
    "semctx-index-worker.js",
    "semctx-mcp.js",
    "semctx-shared.js",
    "semctx.js",
];
const MIRROR_NEXT: &str = "the local origin/stable mirror is informational only; without an independent public-release attestation, delivery stays unknown even when snapshot and cache match that mirror";
const HEAD_DIFFERS: &str = "the checkout is not at the released commit; merging or building 'main' does not update an installed plugin, which is delivered only through the public 'stable' channel";

enum ReleaseObservation {
    Absent(&'static str),
    LocalMirror { version: String, commit: String },
}

impl ReleaseObservation {
    fn authority(&self) -> &'static str {
        match self {
            Self::Absent(_) => "absent",
            Self::LocalMirror { .. } => "local-mirror",
        }
    }

    fn coordinate(&self) -> (Option<&str>, Option<&str>, Option<&'static str>) {
        match self {
            Self::Absent(_) => (None, None, None),
            Self::LocalMirror { version, commit } => {
                (Some(version), Some(commit), Some("git-remote-tracking-ref"))
            }
        }
    }

    fn reasons(&self) -> Vec<&'static str> {
        match self {
            Self::Absent(reason) => vec![reason, "PUBLIC_RELEASE_UNATTESTED"],
            Self::LocalMirror { .. } => vec![
                "PUBLIC_RELEASE_FRESHNESS_UNATTESTED",
                "PUBLIC_RELEASE_FROM_LOCAL_MIRROR",
                "PUBLIC_RELEASE_UNATTESTED",
            ],
        }
    }
}

const HOST_ABSENT: &str = "HOST_NOT_DETECTED";
#[cfg(unix)]
const HOST_QUERY_FAILED: &str = "HOST_QUERY_FAILED";
const MARKETPLACE_ABSENT: &str = "MARKETPLACE_NOT_CONFIGURED";
const RELEASE_UNRESOLVED: &str = "PUBLIC_RELEASE_UNRESOLVED";

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum InventoryObservation {
    AbsentMarketplace,
    MissingGitBoundary,
    #[cfg(target_os = "linux")]
    EmptyCodexGitRoot {
        home: (u64, u64),
        etc: (u64, u64),
        git: (u64, u64),
        head_file: (u64, u64),
        head: [u8; 32],
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostObservation {
    Omitted,
    Absent,
    #[cfg(unix)]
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
            #[cfg(unix)]
            Self::Detected {
                inventory: InventoryObservation::AbsentMarketplace,
                ..
            } => Some(MARKETPLACE_ABSENT),
            #[cfg(unix)]
            Self::Detected {
                inventory: InventoryObservation::MissingGitBoundary,
                ..
            } => Some(HOST_QUERY_FAILED),
            #[cfg(target_os = "linux")]
            Self::Detected {
                inventory: InventoryObservation::EmptyCodexGitRoot { .. },
                ..
            } => Some(MARKETPLACE_ABSENT),
        }
    }
    fn detected(self) -> bool {
        #[cfg(unix)]
        return matches!(self, Self::Detected { .. });
        #[cfg(windows)]
        false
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
    if cfg!(windows) && !args.flag_bool("json") {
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
    #[cfg(windows)]
    let _root = windows::local_repository(&root)?;
    let observed_root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    let requested = HOSTS.map(|(host, _)| scope == host || matches!(scope, "auto" | "all"));
    let path = std::env::var_os("PATH")?;
    let paths = std::env::split_paths(&path).collect::<Vec<_>>();
    let hosts = observe_hosts(&paths, requested, &root)?;
    let allow_mirror = cfg!(unix) && !hosts.into_iter().any(HostObservation::detected);
    let (release, canonical_origin, head) = observe_repository(&observed_root, allow_mirror)?;
    let (release_version, release_commit, release_source) = release.coordinate();
    let matches_release = head
        .as_deref()
        .zip(release_commit)
        .map(|(head, stable)| head == stable);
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
    let mut next = vec![
        if release_source.is_some() {
            MIRROR_NEXT
        } else {
            RELEASE_MISSING
        }
        .to_owned(),
    ];
    for ((_, label), observation) in HOSTS.into_iter().zip(hosts) {
        if observation == HostObservation::Absent {
            next.push(format!(
                "{label} is not available on PATH; its delivery state stays unknown"
            ));
        }
    }
    if matches_release == Some(false) {
        next.push(HEAD_DIFFERS.to_owned());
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
                    "matchesPublicRelease":matches_release,"conveysDelivery":false},
                "publicRelease": {"authority":release.authority(),"status":"unknown","version":release_version,
                    "commit":release_commit,"source":release_source,"reasons":release.reasons()},
                "hosts": {"codex":host_report(hosts[0]),"claude":host_report(hosts[1])},
                "reasons": reasons,
                "next":next,
            })
        );
    } else {
        render(version, head, &release, hosts, &next);
    }
    Some(3)
}

#[cfg(windows)]
use windows::observe_hosts;
#[cfg(windows)]
pub(crate) use windows::observe_windows_install_inputs;

#[cfg(unix)]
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

#[cfg(unix)]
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
                let (project, inventory) =
                    match absent_directory_entries(root, project_entries, ancestors) {
                        Some(project) => (project, inventory),
                        #[cfg(target_os = "linux")]
                        None if host == "codex" => observe_empty_codex_git_root(root)?,
                        None => return None,
                    };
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

#[cfg(unix)]
fn absent_directory_entries(
    path: &Path,
    names: &[&str],
    ancestor_entry: Option<&str>,
) -> Option<(u64, u64)> {
    let directory = open_ordinary_directory(path, ancestor_entry)?;
    if !names.iter().all(|name| absent_entry(&directory, name)) {
        return None;
    }
    Some(identity(&File::from(directory).metadata().ok()?))
}

#[cfg(unix)]
fn absent_entry(directory: &rustix::fd::OwnedFd, name: &str) -> bool {
    statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).is_err_and(|error| error == Errno::NOENT)
}

#[cfg(unix)]
const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[cfg(unix)]
fn open_ordinary_directory(
    path: &Path,
    ancestor_entry: Option<&str>,
) -> Option<rustix::fd::OwnedFd> {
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
    let mut directory = open("/", DIRECTORY_FLAGS, Mode::empty()).ok()?;
    for (depth, component) in path.components().skip(1).enumerate() {
        if ancestor_entry.is_some_and(|name| depth >= 127 || !absent_entry(&directory, name)) {
            return None;
        }
        let Component::Normal(name) = component else {
            return None;
        };
        directory = openat(&directory, name, DIRECTORY_FLAGS, Mode::empty()).ok()?;
    }
    if ancestor_entry.is_some_and(|name| !absent_entry(&directory, name)) {
        return None;
    }
    Some(directory)
}

#[cfg(target_os = "linux")]
fn observe_empty_codex_git_root(root: &Path) -> Option<((u64, u64), InventoryObservation)> {
    let home = std::env::var_os("HOME")?;
    let home = absent_directory_entries(
        Path::new(&home),
        &[".agents", ".claude-plugin", ".cursor-plugin"],
        None,
    )?;
    let etc = absent_directory_entries(Path::new("/etc"), &["codex"], None)?;
    let project = open_ordinary_directory(root, None)?;
    let git = openat(&project, ".git", DIRECTORY_FLAGS, Mode::empty()).ok()?;
    let file = File::from(
        openat(
            &git,
            "HEAD",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    let head_file = file.metadata().ok()?;
    if !head_file.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(257).read_to_end(&mut bytes).ok()?;
    let head = std::str::from_utf8(&bytes).ok()?;
    let branch = head.strip_suffix('\n')?.strip_prefix("ref: refs/heads/")?;
    if bytes.len() > 256
        || branch.is_empty()
        || (branch.contains("..") || branch.contains("//"))
        || branch.ends_with('/')
        || !branch
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/'))
    {
        return None;
    }
    Some((
        identity(&File::from(project).metadata().ok()?),
        InventoryObservation::EmptyCodexGitRoot {
            home,
            etc,
            git: identity(&File::from(git).metadata().ok()?),
            head_file: identity(&head_file),
            head: Sha256::digest(&bytes).into(),
        },
    ))
}

#[cfg(unix)]
fn identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn observe_repository(
    root: &Path,
    allow_mirror: bool,
) -> Option<(ReleaseObservation, bool, Option<String>)> {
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
    let release = if canonical {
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
        match stable_commit(root)? {
            None => ReleaseObservation::Absent("PUBLIC_RELEASE_REF_ABSENT"),
            Some(commit) if allow_mirror => {
                let version = observe_mirror_version(root, &commit)?;
                ReleaseObservation::LocalMirror { version, commit }
            }
            Some(_) => return None,
        }
    } else {
        ReleaseObservation::Absent("PUBLIC_RELEASE_ORIGIN_NOT_SEMCTX")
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
    if let ReleaseObservation::LocalMirror { commit, .. } = &release {
        let ending_origin = git_output(
            root,
            &["config", "--get", "remote.origin.url"],
            CAPTURE_LIMIT,
        )
        .ok()?;
        if (
            ending_origin.status,
            ending_origin.stdout,
            ending_origin.stderr,
        ) != (origin.status, origin.stdout, origin.stderr)
            || stable_commit(root)?.as_ref() != Some(commit)
        {
            return None;
        }
    }
    Some((release, canonical, commit))
}

fn stable_commit(root: &Path) -> Option<Option<String>> {
    let output = git_object_output(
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
    if !output.stderr.is_empty() {
        return None;
    }
    match output.status.code()? {
        1 if output.stdout.is_empty() => Some(None),
        0 => {
            let commit = std::str::from_utf8(&output.stdout).ok()?.trim();
            (commit.len() == 40
                && commit
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Some(commit.to_owned()))
        }
        _ => None,
    }
}

fn observe_mirror_version(root: &Path, commit: &str) -> Option<String> {
    let published = mirror_manifest(root, commit, "apps/cli/package.json")?;
    let version = published["version"].as_str()?;
    let parts: Vec<_> = version.split('.').collect();
    if parts.len() != 3
        || !parts.iter().all(|part| {
            part.bytes().all(|byte| byte.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u64>().is_ok()
        })
    {
        return None;
    }
    for (host, manifest) in [
        ("semctx-control", ".codex-plugin"),
        ("claude-code", ".claude-plugin"),
    ] {
        let metadata = mirror_manifest(
            root,
            commit,
            &format!("plugins/{host}/{manifest}/plugin.json"),
        )?;
        if metadata["version"].as_str() != Some(version)
            || (host == "semctx-control" && metadata["name"] != host)
        {
            return None;
        }
        for bundle in BUNDLES {
            mirror_blob(
                root,
                commit,
                &format!("plugins/{host}/dist/{bundle}"),
                BUNDLE_LIMIT,
            )?;
        }
    }
    Some(version.to_owned())
}

fn mirror_blob(root: &Path, commit: &str, path: &str, limit: usize) -> Option<Vec<u8>> {
    let object = format!("{commit}:{path}");
    let output = git_object_output(root, &["cat-file", "blob", &object], limit + 1).ok()?;
    (output.status.success()
        && output.stderr.is_empty()
        && !output.stdout.is_empty()
        && output.stdout.len() <= limit)
        .then_some(output.stdout)
}

fn mirror_manifest(root: &Path, commit: &str, path: &str) -> Option<Value> {
    let bytes = mirror_blob(root, commit, path, MANIFEST_LIMIT)?;
    let manifest: Value = serde_json::from_slice(&bytes).ok()?;
    if !manifest.is_object() || !unique_json_object_keys(&bytes)? {
        return None;
    }
    Some(manifest)
}

fn unique_json_object_keys(bytes: &[u8]) -> Option<bool> {
    let mut objects = Vec::<Option<BTreeSet<String>>>::new();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'{' => objects.push(Some(BTreeSet::new())),
            b'[' => objects.push(None),
            b'}' | b']' => {
                objects.pop()?;
            }
            b'"' => {
                let start = index;
                index += 1;
                while *bytes.get(index)? != b'"' {
                    if bytes[index] == b'\\' {
                        index += 1;
                    }
                    index += 1;
                }
                let next = bytes[index + 1..]
                    .iter()
                    .find(|byte| !byte.is_ascii_whitespace());
                if next == Some(&b':') {
                    let key: String = serde_json::from_slice(&bytes[start..=index]).ok()?;
                    if !objects.last_mut()?.as_mut()?.insert(key) {
                        return Some(false);
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    Some(objects.is_empty())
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
    let detected = observation.detected();
    let configured = (observation.reason() == Some(MARKETPLACE_ABSENT)).then_some(false);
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

fn render(
    version: &str,
    head: Option<String>,
    release: &ReleaseObservation,
    hosts: [HostObservation; 2],
    next: &[String],
) {
    let color = color_enabled();
    let dim = |text: &str| paint(text, 2, color);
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
    let (stable_version, stable_commit, stable_source) = release.coordinate();
    println!(
        "  stable       {} @ {}{}\n",
        stable_version.unwrap_or("unknown"),
        stable_commit.unwrap_or("unknown"),
        dim(&format!(
            " [{}] ({})",
            release.authority(),
            stable_source.unwrap_or("unknown")
        ))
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
