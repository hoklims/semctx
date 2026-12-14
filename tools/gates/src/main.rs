mod oracle_receipts;
use semctx_gates::{Result, plan, process, receipt, rust_workspace};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

fn options(args: &[String]) -> Result<BTreeMap<String, String>> {
    if !args.len().is_multiple_of(2) {
        return Err("options require --name value pairs".into());
    }
    let mut result = BTreeMap::new();
    for pair in args.chunks(2) {
        if !pair[0].starts_with("--") || result.insert(pair[0].clone(), pair[1].clone()).is_some() {
            return Err("invalid/duplicate option".into());
        }
    }
    Ok(result)
}
fn take(options: &mut BTreeMap<String, String>, key: &str) -> Result<String> {
    options.remove(key).ok_or(format!("missing {key}"))
}
fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if metadata.len() > 256 * 1024 * 1024 {
        return Err("JSON artifact exceeds 256 MiB".into());
    }
    serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}
fn main_result(args: &[String]) -> Result<u8> {
    let (operation, args) = args
        .split_first()
        .ok_or("expected ci-plan, ci-run, aggregate")?;
    process::install_cancellation();
    if operation == "verify-pr" {
        return verify_pr(args);
    }
    if operation == "verify-release-group" {
        return verify_release_group(args);
    }
    let mut opts = options(args)?;
    let root = PathBuf::from(take(&mut opts, "--root")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let (value, code) = match operation.as_str() {
        "rust-test" | "rust-oracle-test" => native_tests(&root, operation, opts)?,
        "verify-oracle-receipts" => {
            let plan: plan::Plan = read_json(Path::new(&take(&mut opts, "--plan")?))?;
            let dir = PathBuf::from(take(&mut opts, "--reports")?);
            if !opts.is_empty() {
                return Err("unknown option".into());
            }
            plan::validate(&root, &plan)?;
            let runs = oracle_receipts::verify(&plan, &dir)?;
            (
                serde_json::json!({"status":"passed","plan":plan.plan_id,"runs":runs}),
                0,
            )
        }
        "ci-plan" => {
            let base = take(&mut opts, "--base")?;
            let head = take(&mut opts, "--head")?;
            let output = PathBuf::from(take(&mut opts, "--output")?);
            if !opts.is_empty() {
                return Err("unknown option".into());
            }
            let plan = plan::create(&root, &base, &head)?;
            write_json(&output, &plan)?;
            (serde_json::to_value(plan).map_err(|e| e.to_string())?, 0)
        }
        "ci-run" => {
            let plan_path = PathBuf::from(take(&mut opts, "--plan")?);
            let lane: usize = take(&mut opts, "--lane")?
                .parse()
                .map_err(|_| "invalid lane index")?;
            let output = PathBuf::from(take(&mut opts, "--receipt")?);
            if !opts.is_empty() {
                return Err("unknown option".into());
            }
            let plan: plan::Plan = read_json(&plan_path)?;
            let receipt = receipt::execute(&root, &plan, lane);
            write_json(&output, &receipt)?;
            let code = if receipt.status == "passed" { 0 } else { 1 };
            (
                serde_json::to_value(receipt).map_err(|e| e.to_string())?,
                code,
            )
        }
        "aggregate" => {
            let plan_path = PathBuf::from(take(&mut opts, "--plan")?);
            let dir = PathBuf::from(take(&mut opts, "--receipts")?);
            if !opts.is_empty() {
                return Err("unknown option".into());
            }
            let plan: plan::Plan = read_json(&plan_path)?;
            plan::validate(&root, &plan)?;
            let mut receipts = vec![];
            for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if !entry.file_type().map_err(|e| e.to_string())?.is_file()
                    || entry.path().extension().and_then(|x| x.to_str()) != Some("json")
                {
                    return Err("unexpected receipt directory entry".into());
                }
                receipts.push(read_json(&entry.path())?);
            }
            receipt::admit(&plan, &receipts)?;
            (
                serde_json::json!({"schema":1,"status":"passed","plan_id":plan.plan_id,"lanes":receipts.len()}),
                0,
            )
        }
        _ => return Err("unknown operation".into()),
    };
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    serde_json::to_writer(&mut lock, &value).map_err(|e| e.to_string())?;
    writeln!(lock).map_err(|e| e.to_string())?;
    lock.flush().map_err(|e| e.to_string())?;
    Ok(code)
}
fn native_tests(
    root: &Path,
    op: &str,
    mut opts: BTreeMap<String, String>,
) -> Result<(serde_json::Value, u8)> {
    let oracle = op == "rust-oracle-test";
    let select = if oracle {
        Some(take(&mut opts, "--manifest-path")?)
    } else {
        None
    };
    let plan = if oracle {
        opts.remove("--plan")
            .map(|p| checked_plan(root, Path::new(&p)))
            .transpose()?
    } else {
        None
    };
    if !opts.is_empty() {
        return Err("unknown option".into());
    }
    let mut report = match &select {
        Some(path) => rust_workspace::test_oracle(root, path)?,
        None => rust_workspace::test(root)?,
    };
    if let Some(path) = select
        && report.status == "passed"
        && let Err(error) = oracle_receipts::check_report(&report, &path)
    {
        eprintln!("[semctx-gates] {path}: {error}");
        report.status = "failed".into();
        report.message = error;
    }
    let code = if report.status == "failed" { 1 } else { 0 };
    let value = if let Some(plan) = plan {
        plan::validate(root, &plan)?;
        oracle_receipts::wrap(&plan, report)?
    } else {
        serde_json::to_value(report).map_err(|e| e.to_string())?
    };
    Ok((value, code))
}
fn checked_plan(root: &Path, file: &Path) -> Result<plan::Plan> {
    let plan = read_json(file)?;
    plan::validate(root, &plan)?;
    Ok(plan)
}
fn verify_pr(args: &[String]) -> Result<u8> {
    let mut root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut base = std::env::var("SEMCTX_VERIFY_BASE").unwrap_or_else(|_| "origin/main".into());
    let mut skip = false;
    let mut shard = String::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--skip-diff" => skip = true,
            "--root" | "--base" | "--test-shard" => {
                let value = args.get(index + 1).ok_or("missing option value")?;
                match args[index].as_str() {
                    "--root" => root = value.into(),
                    "--base" => base = value.clone(),
                    _ => shard = value.clone(),
                }
                index += 1;
            }
            _ => return Err("unknown verify-pr option".into()),
        }
        index += 1;
    }
    if base.is_empty() || base.starts_with('-') {
        return Err("invalid base".into());
    }
    if !shard.is_empty() {
        let valid = shard.split_once('/').is_some_and(|(i, n)| matches!((i.parse::<u32>(), n.parse::<u32>()), (Ok(i), Ok(n)) if i > 0 && i <= n));
        if !valid {
            return Err("invalid test shard".into());
        }
    }
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    if !skip && !plan::git(&root, &["ls-files", "--others", "--exclude-standard", "-z"])?.is_empty()
    {
        return Err("untracked source files must be staged".into());
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let actions = receipt::local_verification(
        &base,
        skip,
        &shard,
        executable.to_str().ok_or("non-UTF8 gate executable path")?,
        root.to_str().ok_or("non-UTF8 source root")?,
    );
    let code = execute_actions(&root, actions, false)?;
    if code == 0 {
        println!("[verify:pr] PASS  all checks");
    }
    Ok(code)
}

fn verify_release_group(args: &[String]) -> Result<u8> {
    let mut opts = options(args)?;
    let group = take(&mut opts, "--group")?;
    let index = take(&mut opts, "--index")?
        .parse()
        .map_err(|_| "invalid group index")?;
    let total = take(&mut opts, "--total")?
        .parse()
        .map_err(|_| "invalid group count")?;
    let output = PathBuf::from(take(&mut opts, "--receipt")?);
    if !opts.is_empty() || output.try_exists().map_err(|e| e.to_string())? {
        return Err("invalid release options or existing output".into());
    }
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let actions = receipt::release_verification(
        &group,
        index,
        total,
        executable.to_str().ok_or("non-UTF8 gate executable path")?,
        root.to_str().ok_or("non-UTF8 source root")?,
    )?;
    if group == "rust-tools" {
        let helper = std::env::var_os("SEMCTX_PROCESS_HELPER")
            .ok_or("missing SEMCTX_PROCESS_HELPER for release Rust tests")?;
        if Path::new(&helper)
            .canonicalize()
            .map_err(|e| e.to_string())?
            != executable.canonicalize().map_err(|e| e.to_string())?
        {
            return Err("SEMCTX_PROCESS_HELPER must be the current release gate".into());
        }
    }
    let sha = std::env::var("GITHUB_SHA").map_err(|_| "missing release SHA")?;
    let check = || -> Result<()> {
        let head = plan::git(&root, &["rev-parse", "HEAD"])?;
        if head.trim_ascii() != sha.as_bytes()
            || !plan::git(&root, &["diff", "--name-only", "HEAD", "--"])?.is_empty()
        {
            return Err("release checkout differs from the tagged source".into());
        }
        Ok(())
    };
    check()?;
    let code = execute_actions(&root, actions, true)?;
    if code != 0 {
        return Ok(code);
    }
    check()?;
    write_json(
        &output,
        &serde_json::json!({"schema":1,"group":group,"index":index,"total":total,"sha":sha,"status":"passed"}),
    )?;
    println!("[verify-release-group] PASS {group}");
    Ok(0)
}

fn report_routing_failures(stdout: &str) {
    let Ok(report) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return;
    };
    for key in ["failures", "errors", "skipped"] {
        let Some(items) = report[key].as_array() else {
            continue;
        };
        eprintln!("[index routing] {key}: {}", items.len());
        for item in items.iter().take(12) {
            if let Some(id) = item.as_str().or_else(|| item["id"].as_str())
                && id.len() <= 240
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
            {
                eprintln!("  {id}");
            }
        }
    }
}

fn rust_failure_output<'a>(action: &receipt::Action, stdout: &'a str) -> std::borrow::Cow<'a, str> {
    if action
        .argv
        .get(1)
        .is_some_and(|op| op == "rust-oracle-test")
        && let Ok(report) = serde_json::from_str::<rust_workspace::Report>(stdout)
    {
        return report
            .runs
            .into_iter()
            .map(|step| step.outcome.stdout)
            .collect::<Vec<_>>()
            .join("\n")
            .into();
    }
    stdout.into()
}

fn report_rust_failures(action: &receipt::Action, stdout: &str) {
    let stdout = rust_failure_output(action, stdout);
    let manifest = action
        .argv
        .windows(2)
        .find(|pair| pair[0] == "--manifest-path")
        .map_or("product workspaces", |pair| pair[1].as_str());
    eprintln!("[rust tests] {manifest}");
    for name in stdout
        .lines()
        .filter_map(|line| line.strip_prefix("test ")?.strip_suffix(" ... FAILED"))
        .filter(|name| {
            name.len() <= 240
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'_'))
        })
        .take(12)
    {
        eprintln!("  {name}");
    }
}

fn execute_actions(root: &Path, actions: Vec<receipt::Action>, release: bool) -> Result<u8> {
    for action in actions {
        if release || process::interactive_progress() {
            eprintln!("[verify:pr] START {}", action.label);
        }
        let outcome =
            process::run_logged(&action.argv, root, action.timeout_ms, action.output_cap)?;
        if outcome.kind != "success" {
            if release && action.label == "index routing regressions" {
                report_routing_failures(&outcome.stdout);
            }
            if release && action.label == "Rust tests" {
                report_rust_failures(&action, &outcome.stdout);
            }
            let _ = writeln!(
                std::io::stderr(),
                "[verify:pr] FAIL {} ({}, exit={})",
                action.label,
                outcome.kind,
                outcome
                    .exit_code
                    .map_or_else(|| "none".into(), |code| code.to_string())
            );
            return Ok(outcome
                .exit_code
                .filter(|c| *c > 0 && *c < 256)
                .unwrap_or(1) as u8);
        }
        if action
            .argv
            .get(1)
            .is_some_and(|op| op == "rust-oracle-test")
        {
            let mut args = options(&action.argv[2..])?;
            let path = take(&mut args, "--manifest-path")?;
            let report: rust_workspace::Report =
                serde_json::from_str(&outcome.stdout).map_err(|e| e.to_string())?;
            oracle_receipts::check_report(&report, &path)?;
        }
        if release && action.label == "native product tests" {
            let report: serde_json::Value =
                serde_json::from_str(&outcome.stdout).map_err(|e| e.to_string())?;
            if report["status"] != "passed" || report["runs"].as_array().is_none_or(Vec::is_empty) {
                return Err("release requires executed native product tests".into());
            }
        }
    }
    Ok(0)
}
fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if matches!(
        args.first().map(String::as_str),
        Some("__exec" | "__exec-stream")
    ) {
        let result = if args[0] == "__exec-stream" {
            process::helper_stream(&args[1..])
        } else {
            process::helper(&args[1..])
        };
        match result {
            Ok(code) => {
                let _ = std::io::stdout().flush();
                let _ = std::io::stderr().flush();
                // ExitCode accepts only u8. Preserve Windows NTSTATUS/32-bit failure values
                // through the internal helper; clamping them can turn a crash into exit 0.
                #[cfg(windows)]
                // SAFETY: Win32 ExitProcess accepts the complete child status and never returns.
                unsafe {
                    windows_sys::Win32::System::Threading::ExitProcess(code as u32);
                }
                #[cfg(not(windows))]
                return ExitCode::from(code as u8);
            }
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "supervisor child error: {error}");
                return ExitCode::from(125);
            }
        }
    }
    match main_result(&args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                serde_json::json!({"schema":1,"status":"refused","error":error})
            );
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod oracle_diagnostics {
    use super::*;

    #[test]
    fn nested_oracle_test_names_reach_release_diagnostics() {
        let mut action = receipt::Action {
            label: "Rust tests".into(),
            argv: vec!["gate".into(), "rust-oracle-test".into()],
            timeout_ms: 60_000,
            output_cap: 1024,
        };
        let failing = "test projection::exact_span ... FAILED\n";
        let value = serde_json::json!({"schema":1,"status":"failed","message":"suite failed","manifests":[],"discovery":[],"runs":[{"action":action,"outcome":{
            "kind":"exit","exit_code":101,"duration_ms":42,"stdout":failing,"stderr":"",
            "stdout_bytes":failing.len(),"stderr_bytes":0,"stdout_hash":semctx_gates::digest(failing),"stderr_hash":semctx_gates::digest("")
        }}]}).to_string();
        assert_eq!(rust_failure_output(&action, &value), failing);
        action.argv = vec!["cargo".into(), "test".into()];
        assert_eq!(rust_failure_output(&action, failing), failing);
    }
}
