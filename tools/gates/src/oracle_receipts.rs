//! Evidence for the two TS7 tools moved out of the product suite.
use semctx_gates::{
    Result, plan,
    rust_workspace::{COUNTED_ORACLES, Report, check_oracle_report},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

const HOSTS: [(&str, &str, &str); 2] = [
    ("ubuntu-latest", "linux", "x86_64"),
    ("windows-latest", "windows", "x86_64"),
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
            let stem = path
                .strip_prefix("tools/t00-")
                .and_then(|name| name.strip_suffix("/Cargo.toml"))
                .ok_or("invalid package")?;
            let name = format!("{stem}.json");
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
                    "mixed CI attempts: re-run all jobs to regenerate all oracle receipts".into(),
                );
            }
            check_oracle_report(&e.result, path)?;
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
