#[cfg(unix)]
use std::ffi::OsString;
use std::path::Path;

use crate::index_read;
#[cfg(unix)]
use crate::verify_clean;
#[cfg(unix)]
use semctx_cli_args::{FlagValue, parse_args};
#[cfg(unix)]
use semctx_index_health_projection::project_index_health_data;
#[cfg(unix)]
use serde_json::json;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::run;

#[cfg(unix)]
pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    let command = *parsed.positionals().first()?;
    let explicit = parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "rust-index-preview");
    #[cfg(feature = "rust-ordinary-record-preview")]
    if !explicit && let Some(result) = ordinary_recorded_read(&parsed) {
        return Some(result);
    }
    let ordinary = cfg!(feature = "rust-ordinary-record-preview")
        && !explicit
        && command == "index"
        && parsed.flag_bool("record");
    if !matches!(command, "index" | "status" | "index-health" | "verify")
        || (!explicit && !ordinary)
    {
        return None;
    }
    if command == "verify" {
        return Some(verification(&parsed));
    }
    let valid_flags = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "rust-index-preview" => *value == FlagValue::Present,
        "summary" => {
            command == "index-health" && parsed.flag_bool("json") && *value == FlagValue::Present
        }
        "record" => command == "index" && *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    let as_json = parsed.flag_bool("json");
    let args_match = parsed.positionals() == [command]
        && parsed.duplicate_flags().is_empty()
        && (command != "index" || as_json || ordinary)
        && valid_flags;
    if !args_match {
        if ordinary {
            return None;
        }
        let usage = if command == "status" {
            "status --rust-index-preview [--json] [--root <path>]"
        } else if command == "index-health" {
            "index-health --rust-index-preview [--json [--summary]] [--root <path>]"
        } else {
            "index --json --rust-index-preview [--record] [--root <path>]"
        };
        eprintln!("semctx: expected {usage}");
        return Some(2);
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let Some(version) = index_read::tool_version() else {
        eprintln!("semctx: Rust {command} preview: missing app services version");
        return Some(1);
    };
    if command == "status" {
        return Some(status(root, &version, as_json));
    }
    if command == "index-health" {
        return Some(health(root, &version, as_json, parsed.flag_bool("summary")));
    }
    #[cfg(feature = "rust-ordinary-record-preview")]
    if ordinary {
        use crate::index_record::Outcome;
        use semctx_rust_markdown_observe::FirstRecordOutcome;

        let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
        let config = open_rust_config(&anchor).ok()?;
        let repeated = open_rust_repeat_database(&anchor).and_then(|database| {
            semctx_rust_markdown_observe::try_repeat_same_head(
                &anchor,
                &database,
                &config.bytes,
                || verify_rust_config(&anchor, &config),
                &version,
                index_read::canonical_recorded_time,
            )
        });
        let result = if let Some(repeated) = repeated {
            repeated
        } else {
            semctx_rust_markdown_observe::try_index_first_record(
                anchor,
                &config.bytes,
                |anchor| verify_rust_config(anchor, &config),
                &version,
            )?
        };
        return Some(match result {
            Ok(FirstRecordOutcome::Recorded {
                payload,
                destination,
            }) => Outcome::Recorded {
                payload,
                destination,
                json: as_json,
            }
            .write(),
            Ok(FirstRecordOutcome::IndexPublishedWithoutEvidence(error)) => {
                Outcome::Rebuilt(error.to_string()).write()
            }
            Err(error) => {
                eprintln!("semctx: Rust index preview: {error}");
                1
            }
        });
    }
    let result = if parsed.flag_bool("record") {
        semctx_rust_markdown_observe::index_first_record(root, &version)
    } else {
        semctx_rust_markdown_observe::index_first(root, &version)
    };
    Some(match result {
        Ok(payload) => {
            println!("{payload:#}");
            if payload["verification"]["report"]["verdict"] == "BLOCK" {
                3
            } else {
                0
            }
        }
        Err(error) => {
            eprintln!("semctx: Rust index preview: {error}");
            1
        }
    })
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
fn open_rust_repeat_database(
    anchor: &semctx_index_write::FirstIndexWorkspace,
) -> Option<std::fs::File> {
    use rustix::fs::{AtFlags, Mode, OFlags, openat, statat};

    let workspace = anchor.current_workspace().ok()?;
    statat(
        workspace,
        "verification-state.json",
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .ok()?;
    openat(
        workspace,
        "semctx.db",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
    .map(std::fs::File::from)
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
fn open_rust_config(
    anchor: &semctx_index_write::FirstIndexWorkspace,
) -> std::io::Result<crate::anchored_local_read::RetainedInput> {
    crate::anchored_local_read::RetainedInput::open(
        anchor.current_workspace()?,
        std::ffi::OsStr::new("config.json"),
    )
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
fn verify_rust_config(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    retained: &crate::anchored_local_read::RetainedInput,
) -> std::io::Result<()> {
    if !retained.matches(open_rust_config(anchor)?)? {
        return Err(std::io::Error::other(
            "Rust configuration changed during observation",
        ));
    }
    Ok(())
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
fn ordinary_recorded_read(parsed: &semctx_cli_args::ParsedArgs<'_>) -> Option<i32> {
    let (command, strict) = match parsed.positionals() {
        ["status"] => ("status", false),
        ["index-health"] => ("index-health", false),
        ["verify", "diff"] => ("verify", true),
        _ => return None,
    };
    if !parsed.duplicate_flags().is_empty()
        || !parsed.flags().iter().all(|(name, value)| match *name {
            "json" => *value == FlagValue::Present,
            "strict" => strict && *value == FlagValue::Present,
            "root" => value
                .as_str()
                .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
            _ => false,
        })
    {
        return None;
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let as_json = parsed.flag_bool("json");
    let observed = observe_ordinary_recorded_reads(root)?;
    match command {
        "status" => print_status(observed.seal, as_json),
        "index-health" => {
            let status = index_read::status_report(observed.seal).ok()?;
            let health = index_read::ordinary_rust_index_health(&status, &observed.plane).ok()?;
            let exit = match health["coverage"]["status"].as_str()? {
                "partial" => 2,
                "insufficient" => 3,
                _ => return None,
            };
            let output = if as_json {
                serde_json::to_string_pretty(&health).ok()?
            } else {
                index_read::render_health_text(&health, index_read::color_enabled())?
            };
            println!("{output}");
            Some(exit)
        }
        _ => {
            let fail_on = if parsed.flag_bool("strict") {
                "warn"
            } else {
                "block"
            };
            print_verification(&observed.verification, as_json, fail_on)
        }
    }
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
pub(crate) struct OrdinaryRecordedReads {
    pub(crate) seal: serde_json::Value,
    pub(crate) plane: serde_json::Value,
    pub(crate) verification: serde_json::Value,
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
pub(crate) fn observe_ordinary_recorded_reads(root: &Path) -> Option<OrdinaryRecordedReads> {
    let version = index_read::tool_version()?;
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let retained = open_rust_config(&anchor).ok()?;
    let observed = semctx_rust_markdown_observe::observe_recorded_first_reads(
        &anchor,
        &retained.bytes,
        || verify_rust_config(&anchor, &retained),
        &version,
        index_read::canonical_recorded_time,
    )
    .ok()?;
    Some(OrdinaryRecordedReads {
        seal: observed.seal,
        plane: observed.plane,
        verification: observed.verification,
    })
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
pub(crate) fn provided_rust_report(root: &Path, patch: &[u8]) -> Option<serde_json::Value> {
    use semctx_rust_markdown_observe::RecordedProvidedVerification;
    use serde_json::json;

    let version = index_read::tool_version()?;
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let retained = open_rust_config(&anchor).ok()?;
    let observed = semctx_rust_markdown_observe::observe_recorded_provided_diff(
        &anchor,
        &retained.bytes,
        || verify_rust_config(&anchor, &retained),
        &version,
        index_read::canonical_recorded_time,
        patch,
        |seal, plane| {
            let status = index_read::status_report(seal.clone()).ok()?;
            let health = index_read::ordinary_rust_index_health(&status, plane).ok()?;
            Some(move |path: &str, potentially_selected| {
                provided_coverage(&health, path, potentially_selected)
            })
        },
    );
    match observed {
        Ok(Some(RecordedProvidedVerification::Report(report))) => Some(report),
        Ok(Some(RecordedProvidedVerification::RepoNotIndexed)) => {
            Some(json!({"readinessError":"REPO_NOT_INDEXED"}))
        }
        Ok(Some(RecordedProvidedVerification::Malformed)) => {
            Some(json!({"readinessError":"INVALID_TASK_INPUT"}))
        }
        Ok(Some(RecordedProvidedVerification::Unsupported) | None) => None,
        _ => Some(json!({"readinessError":"INTERNAL_ERROR"})),
    }
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
fn provided_coverage(
    health: &serde_json::Value,
    path: &str,
    potentially_selected: bool,
) -> Option<semctx_verify_diff::ProvidedPathCoverage> {
    use semctx_verify_diff::ProvidedPathCoverage;

    if health["binding"]["status"] != "valid"
        || health["freshness"]["canRunHighRiskControl"] != true
    {
        return None;
    }
    let mut candidates = health["candidates"]
        .as_array()?
        .iter()
        .filter(|candidate| candidate["path"] == path);
    let Some(candidate) = candidates.next() else {
        return (!potentially_selected).then_some(ProvidedPathCoverage::Excluded);
    };
    if candidates.next().is_some() {
        return None;
    }
    if candidate["selectionDecision"] == "excluded" {
        return Some(ProvidedPathCoverage::Excluded);
    }
    if candidate["selectionDecision"] != "selected" || candidate["analysisOutcome"] != "analyzed" {
        return None;
    }
    let mut evaluated = false;
    let mut partial = candidate["negativeEvidenceEligible"] == false
        || !candidate["analysisReasons"].as_array()?.is_empty();
    for decision in health["evaluations"]["decisions"]
        .as_array()?
        .iter()
        .filter(|decision| decision["candidateIdentity"] == candidate["candidateIdentity"])
    {
        if decision["decisionKind"] != "exact_subject"
            || [
                "discoveryAndScope",
                "bindingAndIntegrity",
                "currentFreshness",
                "capabilityMatch",
                "taskRelativeAuthority",
            ]
            .iter()
            .any(|gate| decision["gates"][*gate] != "passed")
        {
            return None;
        }
        evaluated = true;
        partial |= decision["gates"]["negativeCompleteness"] == "failed";
    }
    (evaluated && partial).then_some(ProvidedPathCoverage::Partial)
}

fn status(root: &Path, version: &str, as_json: bool) -> i32 {
    let seal = match semctx_rust_markdown_observe::observe_sealed_status(
        root,
        version,
        index_read::canonical_recorded_time,
    ) {
        Ok(seal) => seal,
        Err(error) => {
            eprintln!("semctx: Rust status preview: {error}");
            return 1;
        }
    };
    print_status(seal, as_json).unwrap_or_else(|| {
        eprintln!("semctx: Rust status preview: invalid status report");
        1
    })
}

fn print_status(seal: serde_json::Value, as_json: bool) -> Option<i32> {
    let (report, warning, code) = index_read::status_report(seal)
        .ok()
        .and_then(|report| index_read::render_status(&report, as_json))?;
    println!("{report}");
    if let Some(warning) = warning {
        eprintln!("{warning}");
    }
    Some(code)
}

#[cfg(unix)]
fn health(root: &Path, version: &str, as_json: bool, summary: bool) -> i32 {
    let report = || {
        let (seal, plane) = semctx_rust_markdown_observe::observe_sealed_health_inputs(
            root,
            version,
            index_read::canonical_recorded_time,
        )?;
        render_health(seal, plane, as_json, summary)
    };
    match report() {
        Ok(rendered) => {
            println!("{rendered}");
            2
        }
        Err(error) => {
            eprintln!("semctx: Rust index-health preview: {error}");
            1
        }
    }
}

#[cfg(unix)]
fn render_health(
    seal: serde_json::Value,
    plane: serde_json::Value,
    as_json: bool,
    summary: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let status = index_read::status_report(seal)?;
    let health = index_read::rust_index_health(&status, &plane)?;
    if health["coverage"]["status"] != "partial" {
        return Err("unsupported Rust index-health coverage".into());
    }
    if summary {
        let projected = project_index_health_data(health, json!({}))?;
        return Ok(semctx_canonical::canonical_json(&projected["report"])?);
    }
    if as_json {
        return Ok(serde_json::to_string_pretty(&health)?);
    }
    index_read::render_health_text(&health, index_read::color_enabled())
        .ok_or_else(|| "invalid index-health report".into())
}

#[cfg(unix)]
fn verification(parsed: &semctx_cli_args::ParsedArgs<'_>) -> i32 {
    let flags_valid = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "strict" | "rust-index-preview" => *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    if parsed.positionals() != ["verify", "diff"]
        || !parsed.duplicate_flags().is_empty()
        || !flags_valid
    {
        eprintln!(
            "semctx: expected verify diff --rust-index-preview [--json] [--strict] [--root <path>]"
        );
        return 2;
    }
    let Some(version) = index_read::tool_version() else {
        eprintln!("semctx: Rust verify diff preview: missing app services version");
        return 1;
    };
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let report = match semctx_rust_markdown_observe::observe_recorded_verification(
        root,
        &version,
        index_read::canonical_recorded_time,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("semctx: Rust verify diff preview: {error}");
            return 1;
        }
    };
    if report["verdict"] != "PASS" || report["changedFiles"] != json!([]) {
        eprintln!("semctx: Rust verify diff preview: unsupported clean verification report");
        return 1;
    }
    let fail_on = if parsed.flag_bool("strict") {
        "warn"
    } else {
        "block"
    };
    print_verification(&report, parsed.flag_bool("json"), fail_on).unwrap_or_else(|| {
        eprintln!("semctx: Rust verify diff preview: invalid verification report");
        1
    })
}

#[cfg(unix)]
fn print_verification(report: &serde_json::Value, as_json: bool, fail_on: &str) -> Option<i32> {
    let verdict = report["verdict"].as_str()?;
    let (stdout, stderr) = if as_json {
        (serde_json::to_string_pretty(report).ok()?, None)
    } else {
        verify_clean::render_text(report, 0, index_read::color_enabled())?
    };
    println!("{stdout}");
    if let Some(stderr) = stderr {
        eprintln!("{stderr}");
    }
    Some(verify_clean::verification_exit(verdict, fail_on))
}

#[cfg(all(test, unix))]
mod tests {
    use super::print_verification;
    use serde_json::json;

    #[test]
    fn print_verification_derives_exit_code_from_verdict_and_threshold() {
        let block = json!({"verdict": "BLOCK"});
        let warn = json!({"verdict": "WARN"});
        let pass = json!({"verdict": "PASS"});
        assert_eq!(print_verification(&block, true, "block"), Some(3));
        assert_eq!(print_verification(&block, true, "warn"), Some(3));
        assert_eq!(print_verification(&block, true, "none"), Some(0));
        assert_eq!(print_verification(&warn, true, "block"), Some(0));
        assert_eq!(print_verification(&warn, true, "warn"), Some(3));
        assert_eq!(print_verification(&pass, true, "warn"), Some(0));
        assert_eq!(print_verification(&json!({}), true, "block"), None);
    }
}
