//! Evidence for the two TS7 tools moved out of the product suite.
use semctx_gates::{
    Result, digest, plan,
    receipt::{OUTPUT_CAP, STEP_BUDGET_MS, Step},
    rust_workspace::{COUNTED_ORACLES, Report},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

const HOSTS: [(&str, &str, &str); 3] = [
    ("ubuntu-latest", "linux", "x86_64"),
    ("windows-latest", "windows", "x86_64"),
    ("macos-15", "macos", "aarch64"),
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema: u32,
    plan_id: String,
    subject: plan::Subject,
    repository: String,
    run: String,
    attempt: String,
    runner: String,
    host_os: String,
    host_arch: String,
    result: Report,
}

fn github(key: &str) -> Result<String> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty() && !v.chars().any(char::is_whitespace))
        .ok_or_else(|| format!("missing CI context: {key}"))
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

fn package(path: &str) -> Result<&str> {
    if !COUNTED_ORACLES.contains(&path) {
        return Err("unknown oracle".into());
    }
    path.strip_prefix("tools/")
        .and_then(|v| v.strip_suffix("/Cargo.toml"))
        .ok_or_else(|| "invalid oracle path".into())
}

pub(crate) fn check_report(r: &Report, path: &str) -> Result<()> {
    let pkg = package(path)?;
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

pub(crate) fn wrap(plan: &plan::Plan, r: Report) -> Result<serde_json::Value> {
    let runner = github("SEMCTX_ORACLE_RUNNER")?;
    if !HOSTS.contains(&(
        runner.as_str(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )) {
        return Err("oracle runner does not match local OS and architecture".into());
    }
    serde_json::to_value(Envelope {
        schema: 1,
        plan_id: plan.plan_id.clone(),
        subject: plan.subject.clone(),
        repository: github("GITHUB_REPOSITORY")?,
        run: github("GITHUB_RUN_ID")?,
        attempt: github("GITHUB_RUN_ATTEMPT")?,
        runner,
        host_os: std::env::consts::OS.into(),
        host_arch: std::env::consts::ARCH.into(),
        result: r,
    })
    .map_err(|e| e.to_string())
}

fn require_entry(path: &Path, directory: bool) -> Result<()> {
    let m = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points are not receipt directories.
        if m.file_attributes() & 0x400 != 0 {
            return Err("unexpected reparse point".into());
        }
    }
    if (directory && !m.is_dir()) || (!directory && !m.is_file()) {
        return Err("unexpected receipt entry".into());
    }
    Ok(())
}

fn listing(dir: &Path, folders: bool) -> Result<BTreeSet<String>> {
    require_entry(dir, true)?;
    std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|e| {
            let e = e.map_err(|e| e.to_string())?;
            require_entry(&e.path(), folders)?;
            e.file_name()
                .into_string()
                .map_err(|_| "invalid filename".into())
        })
        .collect()
}

pub(crate) fn verify(plan: &plan::Plan, dir: &Path) -> Result<usize> {
    let hosts = HOSTS
        .iter()
        .map(|(host, _, _)| format!("ts7-oracle-tests-{host}"))
        .collect();
    if listing(dir, true)? != hosts {
        return Err("unexpected or incomplete host matrix".into());
    }
    let mut seen = BTreeSet::new();
    for (host, os, arch) in HOSTS {
        let root = dir.join(format!("ts7-oracle-tests-{host}"));
        let mut files = BTreeSet::new();
        for path in COUNTED_ORACLES {
            let name = format!(
                "{}.json",
                package(path)?
                    .strip_prefix("t00-")
                    .ok_or("invalid package")?
            );
            files.insert(name.clone());
            let file = root.join(name);
            require_entry(&file, false)?;
            let e: Envelope = super::read_json(&file)?;
            if e.schema != 1
                || e.subject != plan.subject
                || e.plan_id != plan.plan_id
                || e.host_os != os
                || e.runner != host
                || e.host_arch != arch
                || e.repository != github("GITHUB_REPOSITORY")?
                || e.run != github("GITHUB_RUN_ID")?
                || !seen.insert((os, *path))
            {
                return Err("mismatched or duplicate oracle proof".into());
            }
            if e.attempt != github("GITHUB_RUN_ATTEMPT")? {
                return Err(
                    "mixed CI attempts: re-run all jobs to regenerate the six oracle receipts"
                        .into(),
                );
            }
            check_report(&e.result, path)?;
        }
        if listing(&root, false)? != files {
            return Err("foreign proof".into());
        }
    }
    Ok(seen.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_runners_match_the_unconditional_ci_matrix() {
        let ci = include_str!("../../../.github/workflows/ci.yml").replace("\r\n", "\n");
        let runners: Vec<_> = HOSTS.iter().map(|(name, _, _)| *name).collect();
        let matrix = format!("        os: [{}]\n", runners.join(", "));
        let native = ci
            .split_once("\n  rust-gates:\n")
            .unwrap()
            .1
            .split_once("\n  rust-product-gates:\n")
            .unwrap()
            .0;
        assert_eq!(native.matches(&matrix).count(), 1);
        assert!(native.contains(&format!("      matrix:\n{matrix}    defaults:")));
    }
}
