//! Discover native product tests from tracked manifests, including crates added after this gate.
//! Cargo owns workspace membership; no hand-maintained product-crate allowlist is authoritative.
use crate::{
    Result, digest, plan, process,
    receipt::{Action, OUTPUT_CAP, STEP_BUDGET_MS, Step},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const TOOL_MANIFESTS: &[&str] = &[
    "tools/gates/Cargo.toml",
    "tools/qualification/Cargo.toml",
    "tools/rust-ts-r0/Cargo.toml",
];
// These two tools previously ran under the positive libtest requirement.
// Preserve the same tracked workspace, lock and per-package execution proof.
const EXTRACTION: &str = "tools/t00-ts7-oracle-q-extraction/Cargo.toml";
const SEM_C: &str = "tools/t00-ts7-oracle-sem-c/Cargo.toml";
pub const COUNTED_ORACLES: &[&str] = &[EXTRACTION, SEM_C];
pub(crate) const EXPERIMENTAL_TOOL_MANIFESTS: &[&str] = &[
    "tools/rust-ts-r0-ts7-experimental/Cargo.toml",
    "tools/t00-ts7-oracle-emit-helpers/Cargo.toml",
    EXTRACTION,
    "tools/t00-ts7-oracle-q-semantic/Cargo.toml",
    "tools/t00-ts7-oracle-q-syntax/Cargo.toml",
    SEM_C,
];
fn is_tool_manifest(manifest: &str) -> bool {
    TOOL_MANIFESTS.contains(&manifest) || EXPERIMENTAL_TOOL_MANIFESTS.contains(&manifest)
}
#[derive(Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub schema: u32,
    pub status: String,
    pub message: String,
    pub manifests: Vec<String>,
    pub discovery: Vec<Step>,
    pub runs: Vec<Step>,
}
fn tracked(root: &Path) -> Result<BTreeSet<String>> {
    let bytes = plan::git(root, &["ls-files", "-z"])?;
    if !bytes.is_empty() && bytes.last() != Some(&0) {
        return Err("malformed tracked file list".into());
    }
    String::from_utf8(bytes)
        .map_err(|_| "non-UTF8 tracked paths".into())
        .map(|s| {
            s.split('\0')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
}
fn confined(root: &Path, path: &Path) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!(
            "Cargo path escapes source root: {}",
            path.display()
        ));
    }
    Ok(canonical)
}
fn relative(root: &Path, path: &Path) -> Result<String> {
    path.strip_prefix(root)
        .map_err(|_| "Cargo path escapes source root".to_owned())?
        .components()
        .map(|p| p.as_os_str().to_str().ok_or("non-UTF8 Cargo path"))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map(|parts| parts.join("/"))
        .map_err(str::to_owned)
}
fn require_tracked(root: &Path, path: &Path, tracked: &BTreeSet<String>) -> Result<PathBuf> {
    let path = confined(root, path)?;
    let relative = relative(root, &path)?;
    if !tracked.contains(&relative) {
        return Err(format!("Cargo path must be tracked: {relative}"));
    }
    Ok(path)
}
fn has_ancestor_lock(root: &Path, manifest: &Path, tracked: &BTreeSet<String>) -> bool {
    let mut parent = manifest.parent();
    while let Some(directory) = parent {
        if !directory.starts_with(root) {
            break;
        }
        if relative(root, &directory.join("Cargo.lock")).is_ok_and(|p| tracked.contains(&p)) {
            return true;
        }
        parent = directory.parent();
    }
    false
}
fn command(label: String, argv: Vec<String>, timeout_ms: u64) -> Action {
    Action {
        label,
        argv,
        timeout_ms,
        output_cap: OUTPUT_CAP,
    }
}

pub fn test(root: &Path) -> Result<Report> {
    test_selected(root, None)
}

pub fn test_oracle(root: &Path, manifest: &str) -> Result<Report> {
    if !COUNTED_ORACLES.contains(&manifest) {
        return Err("unknown counted oracle manifest".into());
    }
    let mut report = test_selected(root, Some(manifest))?;
    if report.status == "passed"
        && let Err(error) = check_oracle_report(&report, manifest)
    {
        eprintln!("[semctx-gates] {manifest}: {error}");
        report.status = "failed".into();
        report.message = error;
    }
    Ok(report)
}

fn selected(path: &str, oracle: Option<&str>) -> bool {
    match oracle {
        Some(expected) => expected == path,
        None => !is_tool_manifest(path),
    }
}

fn test_selected(root: &Path, oracle: Option<&str>) -> Result<Report> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let tracked = tracked(&root)?;
    let manifests = tracked
        .iter()
        .filter(|p| {
            (p.as_str() == "Cargo.toml" || p.ends_with("/Cargo.toml")) && selected(p, oracle)
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut report = Report {
        schema: 1,
        status: "no_product".into(),
        message: "no native product crates yet".into(),
        manifests: manifests.clone(),
        discovery: vec![],
        runs: vec![],
    };
    if manifests.is_empty() {
        if let Some(path) = oracle {
            return Err(format!("missing tracked oracle manifest: {path}"));
        }
        return Ok(report);
    }
    let workspaces = discover_workspaces(&root, &tracked, &mut report, oracle)?;
    if oracle.is_some() && workspaces.values().map(Vec::len).sum::<usize>() != 1 {
        return Err("expected exactly one tracked oracle package".into());
    }
    if workspaces.is_empty() {
        return Ok(report);
    }
    report.status = "passed".into();
    let suite = if oracle.is_some() {
        report.message = "experimental oracle test suite executed".into();
        "experimental oracle"
    } else {
        report.message = "native product test suites executed; tooling suites are separate".into();
        "native product"
    };
    'workspaces: for (manifest, members) in workspaces {
        let relative = relative(&root, &manifest)?;
        for member in members {
            // Execute each selected member exactly once. A workspace-wide positive summary
            // cannot establish that every member actually ran tests.
            let argv = vec![
                "cargo".into(),
                "test".into(),
                "--package".into(),
                member.clone(),
                "--locked".into(),
                "--manifest-path".into(),
                relative.clone(),
            ];
            let action = command(
                format!("{suite} tests: {relative} ({member})"),
                argv,
                STEP_BUDGET_MS,
            );
            eprintln!("[semctx-gates] START {}", action.label);
            let outcome = process::run(&action.argv, &root, action.timeout_ms, action.output_cap)?;
            eprint!("{}{}", outcome.stdout, outcome.stderr);
            let executed_tests = outcome.stdout.lines().any(|line| {
                line.strip_prefix("test result: ok. ")
                    .and_then(|summary| summary.split_once(" passed;"))
                    .and_then(|(count, _)| count.parse::<u64>().ok())
                    .is_some_and(|count| count > 0)
            });
            let passed =
                outcome.kind == "success" && outcome.exit_code == Some(0) && executed_tests;
            report.runs.push(Step { action, outcome });
            if !passed {
                report.status = "failed".into();
                report.message = if executed_tests {
                    format!("{suite} tests failed: {relative} ({member})")
                } else {
                    format!(
                        "{suite} test execution unproven (no passing libtest cases): {relative} ({member})"
                    )
                };
                break 'workspaces;
            }
        }
    }
    Ok(report)
}

fn discover_workspaces(
    root: &Path,
    tracked: &BTreeSet<String>,
    report: &mut Report,
    oracle: Option<&str>,
) -> Result<BTreeMap<PathBuf, Vec<String>>> {
    let mut covered = BTreeSet::new();
    let mut workspaces = BTreeMap::new();
    for manifest in &report.manifests {
        // Git paths are passed as argv, never interpreted as shell or Cargo options.
        if Path::new(manifest).is_absolute()
            || manifest.contains('\\')
            || manifest.split('/').any(|p| p == ".." || p.is_empty())
        {
            return Err("invalid tracked Cargo path".into());
        }
        let manifest_path = require_tracked(root, &root.join(manifest), tracked)?;
        if covered.contains(&manifest_path) {
            continue;
        }
        if !has_ancestor_lock(root, &manifest_path, tracked) {
            return Err(format!("missing tracked Cargo.lock for {manifest}"));
        }
        let action = command(
            format!("Cargo workspace discovery: {manifest}"),
            vec![
                "cargo".into(),
                "metadata".into(),
                "--no-deps".into(),
                "--locked".into(),
                "--format-version".into(),
                "1".into(),
                "--manifest-path".into(),
                manifest.clone(),
            ],
            60_000,
        );
        let outcome = process::run(&action.argv, root, action.timeout_ms, action.output_cap)?;
        if outcome.kind != "success" || outcome.exit_code != Some(0) {
            return Err(format!(
                "Cargo workspace discovery failed for {manifest}: {}\n{}{}",
                outcome.kind, outcome.stdout, outcome.stderr
            ));
        }
        let metadata: serde_json::Value = serde_json::from_str(&outcome.stdout)
            .map_err(|e| format!("malformed cargo metadata for {manifest}: {e}"))?;
        report.discovery.push(Step { action, outcome });
        let workspace = metadata["workspace_root"]
            .as_str()
            .ok_or("cargo metadata missing workspace_root")?;
        let owner = require_tracked(root, &Path::new(workspace).join("Cargo.toml"), tracked)?;
        require_tracked(
            root,
            &owner
                .parent()
                .ok_or("workspace has no directory")?
                .join("Cargo.lock"),
            tracked,
        )?;
        let members = metadata["workspace_members"]
            .as_array()
            .ok_or("cargo metadata missing workspace_members")?;
        let packages = metadata["packages"]
            .as_array()
            .ok_or("cargo metadata missing packages")?;
        let mut selected_members = vec![];
        for member in members {
            let package = packages
                .iter()
                .find(|p| &p["id"] == member)
                .ok_or("unresolved Cargo workspace member")?;
            let package_manifest = package["manifest_path"]
                .as_str()
                .ok_or("Cargo member missing manifest")?;
            let path = require_tracked(root, Path::new(package_manifest), tracked)?;
            let relative_path = relative(root, &path)?;
            if selected(&relative_path, oracle) {
                selected_members.push(
                    package["name"]
                        .as_str()
                        .ok_or("Cargo member missing name")?
                        .to_owned(),
                );
            }
            covered.insert(path);
        }
        covered.insert(owner.clone());
        if !covered.contains(&manifest_path) {
            return Err(format!("Cargo workspace does not account for {manifest}"));
        }
        selected_members.sort();
        if !selected_members.is_empty()
            && let Some(previous) = workspaces.insert(owner, selected_members.clone())
            && previous != selected_members
        {
            return Err("ambiguous Cargo workspace membership".into());
        }
    }
    Ok(workspaces)
}

fn validate_step(step: &Step, args: &[&str], budget: u64, label: String) -> Result<()> {
    let a = &step.action;
    let o = &step.outcome;
    if a.argv != args
        || a.timeout_ms != budget
        || a.output_cap != OUTPUT_CAP
        || a.label != label
        || o.kind != "success"
        || o.exit_code != Some(0)
        || o.duration_ms > budget
        || o.stdout.len() as u64 != o.stdout_bytes
        || o.stderr.len() as u64 != o.stderr_bytes
        || o.stdout.len() > OUTPUT_CAP
        || o.stderr.len() > OUTPUT_CAP
        || o.stdout_hash != digest(&o.stdout)
        || o.stderr_hash != digest(&o.stderr)
    {
        return Err("unbound oracle operation or damaged trace".into());
    }
    Ok(())
}

fn oracle_package(path: &str) -> Result<&str> {
    if !COUNTED_ORACLES.contains(&path) {
        return Err("unknown oracle".into());
    }
    path.strip_prefix("tools/")
        .and_then(|v| v.strip_suffix("/Cargo.toml"))
        .ok_or_else(|| "invalid oracle path".into())
}

/// Check both locally produced reports and reports read back from another
/// process against the same counted oracle contract.
pub fn check_oracle_report(r: &Report, path: &str) -> Result<()> {
    let pkg = oracle_package(path)?;
    if r.schema != 1
        || r.status != "passed"
        || r.manifests != [path]
        || r.discovery.len() != 1
        || r.runs.len() != 1
    {
        return Err("incomplete oracle execution".into());
    }
    let discovery = &r.discovery[0];
    validate_step(
        discovery,
        &[
            "cargo",
            "metadata",
            "--no-deps",
            "--locked",
            "--format-version",
            "1",
            "--manifest-path",
            path,
        ],
        60_000,
        format!("Cargo workspace discovery: {path}"),
    )?;
    let m: serde_json::Value =
        serde_json::from_str(&discovery.outcome.stdout).map_err(|e| e.to_string())?;
    let id = m["workspace_members"][0]
        .as_str()
        .ok_or("no workspace member")?;
    let record = &m["packages"][0];
    let actual = record["manifest_path"]
        .as_str()
        .ok_or("missing package manifest")?
        .replace('\\', "/");
    let owner = m["workspace_root"]
        .as_str()
        .ok_or("missing oracle workspace")?
        .replace('\\', "/");
    if id.is_empty()
        || actual != format!("{owner}/Cargo.toml")
        || m["workspace_members"].as_array().map(Vec::len) != Some(1)
        || m["packages"].as_array().map(Vec::len) != Some(1)
        || record["id"] != id
        || record["name"] != pkg
        || !actual.ends_with(&format!("/{path}"))
    {
        return Err("different oracle package discovered".into());
    }
    let test = &r.runs[0];
    validate_step(
        test,
        &[
            "cargo",
            "test",
            "--package",
            pkg,
            "--locked",
            "--manifest-path",
            path,
        ],
        STEP_BUDGET_MS,
        format!("experimental oracle tests: {path} ({pkg})"),
    )?;
    require_complete_tests(&test.outcome.stdout)
}

// Test and doc targets may individually be empty. Every printed target
// must conclude with an intact, successful, unfiltered libtest summary.
fn count(text: &str) -> Result<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid libtest count".into());
    }
    text.parse().map_err(|_| "invalid libtest count".into())
}

fn summary(line: &str) -> Result<u64> {
    let (passed, elapsed) = line
        .strip_prefix("test result: ok. ")
        .and_then(|s| {
            s.split_once(" passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in ")
        })
        .ok_or("failed, filtered, ignored or malformed oracle summary")?;
    let (seconds, fraction) = elapsed
        .strip_suffix('s')
        .and_then(|n| n.split_once('.'))
        .ok_or("incomplete libtest duration")?;
    count(seconds)?;
    count(fraction)?;
    count(passed)
}

fn require_complete_tests(stdout: &str) -> Result<()> {
    let mut running = None;
    let mut passed = 0u64;
    let mut positive = false;
    for line in stdout.lines() {
        if let Some(text) = line.strip_prefix("running ") {
            let n = text
                .strip_suffix(" tests")
                .or_else(|| text.strip_suffix(" test"))
                .ok_or("invalid libtest start")?;
            if running.replace(count(n)?).is_some() {
                return Err("unfinished oracle test target".into());
            }
            passed = 0;
        } else if line.starts_with("test result:") {
            if running.take() != Some(passed) || summary(line)? != passed {
                return Err("oracle test count mismatch".into());
            }
            positive |= passed > 0;
        } else if line.starts_with("test ") && line.ends_with(" ... ok") {
            if running.is_none() {
                return Err("unexpected oracle test result".into());
            }
            passed += 1;
        } else if line.starts_with("test ")
            && (line.contains(" ... ignored") || line.ends_with(" ... FAILED"))
        {
            return Err("ignored or failed oracle case".into());
        }
    }
    if running.is_some() || !positive {
        return Err("no complete passing oracle tests".into());
    }
    Ok(())
}
