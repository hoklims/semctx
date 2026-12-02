use crate::{
    control_explain_cli::refuse,
    index_read::{color_enabled, paint},
    readiness,
};
use semctx_cli_args::parse_args;
use semctx_git_observation::{git_object_output, git_output};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const HOSTS: [(&str, &str); 2] = [("codex", "Codex"), ("claude", "Claude Code")];
const RELEASE_MISSING: &str =
    "the public stable release could not be attested; treat delivery state as unknown";
const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;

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
    let root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    let requested = HOSTS.map(|(host, _)| scope == host || matches!(scope, "auto" | "all"));
    let path = std::env::var_os("PATH")?;
    let paths = std::env::split_paths(&path).collect::<Vec<_>>();
    require_hosts_absent(&paths, requested)?;
    let (release_reason, canonical_origin, head) = observe_repository(&root)?;
    require_hosts_absent(&paths, requested)?;
    let requested = if scope == "auto" {
        [false; 2]
    } else {
        requested
    };
    let manifest: Value =
        serde_json::from_str(include_str!("../../../apps/cli/package.json")).ok()?;
    let version = manifest["version"].as_str()?;
    let mut next = vec![RELEASE_MISSING.to_owned()];
    for ((_, label), requested) in HOSTS.into_iter().zip(requested) {
        if requested {
            next.push(format!(
                "{label} is not available on PATH; its delivery state stays unknown"
            ));
        }
    }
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
                "hosts": {"codex":absent_host(requested[0]),"claude":absent_host(requested[1])},
                "reasons": if requested.contains(&true) {
                    vec!["HOST_NOT_DETECTED", "PUBLIC_RELEASE_UNRESOLVED"]
                } else { vec!["PUBLIC_RELEASE_UNRESOLVED"] },
                "next":next,
            })
        );
    } else {
        render(version, head, requested, &next);
    }
    Some(3)
}

fn require_hosts_absent(paths: &[PathBuf], requested: [bool; 2]) -> Option<()> {
    for directory in paths {
        if !directory.is_absolute()
            || !readiness::ordinary_path(directory)
            || directory.to_str().is_none()
        {
            return None;
        }
        for ((host, _), requested) in HOSTS.into_iter().zip(requested) {
            if requested
                && !std::fs::symlink_metadata(directory.join(host))
                    .is_err_and(|error| error.kind() == ErrorKind::NotFound)
            {
                return None;
            }
        }
    }
    Some(())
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

fn absent_host(requested: bool) -> Value {
    json!({
        "requested":requested, "detected":false,
        "marketplace":{"name":"semctx-stable","configured":null,"source":null,"ref":null,"matchesSemctx":null},
        "snapshot":{"commit":null,"version":null,"path":null},
        "installed":{"version":null,"path":null,"installed":null,"enabled":null,
            "contentMatchesSnapshot":null,"contentMatchesPublicRelease":null},
        "session":{"status":"unknown","version":null,"reason":null},
        "updateAvailable":null,"delivery":"UNKNOWN","verdict":"UNKNOWN",
        "reasons":if requested { vec!["HOST_NOT_DETECTED"] } else { vec![] },
        "convergence":[],"activation":null,
    })
}

fn render(version: &str, head: Option<String>, requested: [bool; 2], next: &[String]) {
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
    for ((_, label), requested) in HOSTS.into_iter().zip(requested) {
        if requested {
            println!("  {} {label:<7} UNKNOWN", dim("??"));
            println!("             {}", dim("not detected on PATH"));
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
