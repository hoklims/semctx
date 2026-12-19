#[cfg(unix)]
use super::change_inspect::invalid_active;
use super::{change_inspect::change_id, string, values, verify};
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-mcp-change-close-proof"
))]
mod windows_close;
#[cfg(unix)]
use crate::readiness;
use crate::{
    control_explain_cli::refuse,
    index_v2_shared::{color_enabled, paint},
};
use semctx_cli_args::parse_args;
use serde_json::{Value, json};
use std::ffi::OsString;
#[cfg(unix)]
use std::path::PathBuf;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["change", verb @ ("verify" | "close"), rest @ ..] = args.positionals() else {
        return None;
    };
    if cfg!(windows)
        && ((*verb != "verify"
            && !cfg!(all(
                target_arch = "x86_64",
                feature = "windows-mcp-change-close-proof"
            )))
            || !args.flag_bool("json")
            || rest.len() > 1
            || args
                .flags()
                .iter()
                .any(|(name, _)| !matches!(*name, "root" | "json")))
    {
        return None;
    }
    let closing = *verb == "close";
    let close_text = closing && !args.flag_bool("json");
    if !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            if closing {
                !matches!(*name, "root" | "json")
            } else {
                !matches!(*name, "root" | "json" | "format" | "fail-on")
            }
        })
        || (closing && rest.len() > 1)
        || (close_text
            && (rest.len() != 1
                || args
                    .flags()
                    .iter()
                    .any(|(name, _)| *name != "root" || args.flag_string("root").is_none())))
    {
        return None;
    }
    let Some(raw) = rest.first() else {
        return Some(refuse(&format!("usage: semctx change {verb} <id>"), None));
    };
    let Some(id) = change_id(raw)? else {
        return Some(refuse(&format!("invalid change id: {raw}"), None));
    };
    #[cfg(unix)]
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    #[cfg(unix)]
    if !readiness::ordinary_path(&root) {
        return None;
    }
    #[cfg(unix)]
    let observed_root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    #[cfg(windows)]
    let anchor = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => {
            semctx_index_write::FirstIndexWorkspace::from_root(std::path::Path::new(root)).ok()
        }
        None if !args.flags().iter().any(|(name, _)| *name == "root") => {
            semctx_index_write::FirstIndexWorkspace::from_current_dir().ok()
        }
        _ => None,
    }?;
    #[cfg(windows)]
    let observed_root =
        semctx_index_publication::canonical_repository_path(anchor.root_path()).ok()?;
    #[cfg(unix)]
    let use_clean_recording = (closing || args.flag_bool("json"))
        && args
            .flags()
            .iter()
            .all(|(name, _)| matches!(*name, "root" | "json"))
        && rest.len() == 1;
    #[cfg(unix)]
    let report = if use_clean_recording {
        verify::report_with_clean_recording(&observed_root, &id).or_else(|| {
            (!closing)
                .then(|| verify::report_verified_without_pointer(&observed_root, &id))
                .flatten()
        })?
    } else {
        verify::report(&observed_root, &id)?
    };
    #[cfg(windows)]
    let report = if closing {
        #[cfg(all(target_arch = "x86_64", feature = "windows-mcp-change-close-proof"))]
        {
            verify::report_with_clean_recording(&observed_root, &id)?
        }
        #[cfg(not(all(target_arch = "x86_64", feature = "windows-mcp-change-close-proof")))]
        return None;
    } else {
        verify::report(&observed_root, &id)?
    };
    if close_text && report["readinessError"].is_string() {
        return None;
    }
    let color = color_enabled();
    match report["readinessError"].as_str() {
        Some("INVALID_TASK_INPUT") => {
            let suffix = if closing { "" } else { " (open it first)" };
            eprintln!(
                r#"{} no change contract "{id}"{suffix}"#,
                paint("ERROR", 31, color)
            );
            return Some(1);
        }
        #[cfg(unix)]
        Some("CONFIG_INVALID") if !closing => {
            return invalid_active(&root, &observed_root);
        }
        #[cfg(unix)]
        Some("STORE_WAL_ACTIVE") if use_clean_recording => {
            let display_root = root
                .components()
                .filter(|component| *component != std::path::Component::CurDir)
                .collect::<PathBuf>();
            let database = display_root.join(".semctx/semctx.db");
            let database = database.to_str()?;
            eprintln!(
                "{} [STORE_ERROR] repository store has active WAL sidecars at {database}",
                paint("ERROR", 31, color),
            );
            println!(
                "{:#}",
                json!({
                    "dbPath": database,
                    "reason": "close the writer and checkpoint the database before opening an immutable reader",
                })
            );
            return Some(1);
        }
        Some(_) => return None,
        None => {}
    }
    let verdict = report["verdict"].as_str()?;
    if closing {
        #[cfg(unix)]
        if verdict == "VERIFIED" && report["changeId"] == id {
            let output = if close_text {
                CloseOutput::Text
            } else {
                CloseOutput::Json
            };
            return close_verified(&root, &observed_root, &id, &report, output);
        }
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "windows-mcp-change-close-proof"
        ))]
        if verdict == "VERIFIED" && report["changeId"] == id {
            use windows_close::ClosePublication;

            let observed = super::ObservedModel::read(&observed_root).ok()?;
            return match publish_closing_contract(
                &observed_root,
                &id,
                &observed,
                CloseBasis::Verified(&report),
                |publish| publish(),
            )? {
                Ok(_) => {
                    println!("{:#}", json!({"closed": id, "lifecycle": "verified"}));
                    Some(0)
                }
                Err(ClosePublication::Unsupported) => None,
                Err(ClosePublication::Publication) => {
                    Some(crate::control_explain_cli::control_error(
                        "STORE_ERROR",
                        "change contract could not be published",
                        None,
                        1,
                    ))
                }
            };
        }
        return (verdict == "PARTIAL" && report["changeId"] == id).then(|| {
            refuse(
                &format!(r#"cannot close "{id}" as verified: composed verification is PARTIAL"#),
                Some(&json!({"changeId":id,"verdict":"PARTIAL"})),
            )
        });
    }
    if args.flag_string("format") == Some("json") || args.flag_bool("json") {
        println!("{report:#}");
    } else {
        render(&report, color)?;
    }
    let fail_on = args.flag_string("fail-on");
    Some(
        if fail_on != Some("none")
            && (matches!(verdict, "BLOCKED" | "STALE")
                || (verdict == "PARTIAL" && fail_on == Some("partial")))
        {
            3
        } else {
            0
        },
    )
}

#[cfg(unix)]
enum CloseOutput {
    Text,
    Json,
}

#[cfg(unix)]
fn close_verified(
    requested: &std::path::Path,
    root: &std::path::Path,
    id: &str,
    report: &Value,
    output: CloseOutput,
) -> Option<i32> {
    use crate::change_open::ClosePublication;

    match publish_verified_contract(root, id, report, |publish| publish())? {
        Ok(_) => {
            match output {
                CloseOutput::Json => {
                    println!("{:#}", json!({"closed": id, "lifecycle": "verified"}))
                }
                CloseOutput::Text => {
                    let color = color_enabled();
                    println!(
                        "{} closed change {} [verified]",
                        paint("OK", 32, color),
                        paint(id, 1, color)
                    );
                }
            }
            Some(0)
        }
        Err(ClosePublication::Unsupported) => None,
        Err(ClosePublication::Clear(error)) => {
            let path = requested
                .components()
                .filter(|component| *component != std::path::Component::CurDir)
                .collect::<PathBuf>()
                .join(".semctx/working/active-change.sem");
            if error.raw_os_error() == Some(rustix::io::Errno::ACCESS.raw_os_error()) {
                eprintln!(
                    "{} Error: EACCES: permission denied, rm '{}'",
                    paint("ERROR", 31, color_enabled()),
                    path.display()
                );
                Some(1)
            } else {
                Some(crate::control_explain_cli::control_error(
                    "STORE_ERROR",
                    &error.to_string(),
                    None,
                    1,
                ))
            }
        }
        Err(error) => Some(crate::control_explain_cli::control_error(
            "STORE_ERROR",
            &error.to_string(),
            None,
            1,
        )),
    }
}

#[cfg(any(
    unix,
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-change-close-proof"
    )
))]
struct ClosingContract<'a> {
    contract: Value,
    filename: String,
    versioned: &'a str,
    active: &'a str,
    replacement: String,
}

#[cfg(any(
    unix,
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-change-close-proof"
    )
))]
fn closing_contract<'a>(
    observed: &'a super::ObservedModel,
    id: &str,
    basis: CloseBasis<'_>,
) -> Option<ClosingContract<'a>> {
    let mut contract = observed.active_change()?.clone();
    if contract["id"] != id
        || contract["lifecycle"] != "active"
        || (basis.requires_recording() && contract["provenance"] != "author")
    {
        return None;
    }
    let filename = format!("{id}.sem");
    let relative = format!(".semctx/semantic/changes/{filename}");
    let document = observed.change_source(id).ok()??;
    if document.path != relative {
        return None;
    }
    let versioned = document.text;
    let active = observed.inputs.active.as_deref()?;
    // This writer replaces the whole file. A mixed document must use
    // the source-preserving CLI path or refuse publication.
    let declarations = super::parse_document(&relative, versioned)?;
    let [(true, prior)] = declarations.as_slice() else {
        return None;
    };
    if prior["id"] != id || prior["lifecycle"] != "active" {
        return None;
    }
    contract["lifecycle"] = json!(basis.lifecycle());
    let replacement = super::format_cli::canonical_source(vec![(true, contract.clone())]);
    Some(ClosingContract {
        contract,
        filename,
        versioned,
        active,
        replacement,
    })
}

#[cfg(any(
    unix,
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-change-close-proof"
    )
))]
#[derive(Clone, Copy)]
enum CloseBasis<'a> {
    Verified(&'a Value),
    #[cfg(any(
        all(unix, feature = "unix-mcp-change-close-proof"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-mcp-change-close-proof"
        )
    ))]
    Superseded,
}

#[cfg(any(
    unix,
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-change-close-proof"
    )
))]
impl CloseBasis<'_> {
    fn lifecycle(self) -> &'static str {
        match self {
            Self::Verified(_) => "verified",
            #[cfg(any(
                all(unix, feature = "unix-mcp-change-close-proof"),
                all(
                    windows,
                    target_arch = "x86_64",
                    feature = "windows-mcp-change-close-proof"
                )
            ))]
            Self::Superseded => "superseded",
        }
    }

    fn requires_recording(self) -> bool {
        matches!(self, Self::Verified(_))
    }

    fn still_matches(self, root: &std::path::Path, id: &str) -> bool {
        match self {
            Self::Verified(report) => {
                verify::report_with_clean_recording(root, id).as_ref() == Some(report)
            }
            #[cfg(any(
                all(unix, feature = "unix-mcp-change-close-proof"),
                all(
                    windows,
                    target_arch = "x86_64",
                    feature = "windows-mcp-change-close-proof"
                )
            ))]
            Self::Superseded => true,
        }
    }
}

#[cfg(unix)]
fn publish_verified_contract(
    root: &std::path::Path,
    id: &str,
    report: &Value,
    cutoff: impl FnOnce(&mut dyn FnMut() -> std::io::Result<()>) -> std::io::Result<()>,
) -> Option<Result<Value, crate::change_open::ClosePublication>> {
    let observed = super::ObservedModel::read(root).ok()?;
    publish_closing_contract(root, id, &observed, CloseBasis::Verified(report), cutoff)
}

#[cfg(unix)]
fn publish_closing_contract(
    root: &std::path::Path,
    id: &str,
    observed: &super::ObservedModel,
    basis: CloseBasis<'_>,
    cutoff: impl FnOnce(&mut dyn FnMut() -> std::io::Result<()>) -> std::io::Result<()>,
) -> Option<Result<Value, crate::change_open::ClosePublication>> {
    let contract = closing_contract(observed, id, basis)?;
    Some(
        crate::change_open::publish_close(
            root,
            crate::change_open::CloseTarget {
                filename: &contract.filename,
                versioned: contract.versioned,
                active: contract.active,
                stage: match basis {
                    CloseBasis::Verified(_) => crate::change_open::CloseStage::GitIgnored,
                    #[cfg(feature = "unix-mcp-change-close-proof")]
                    CloseBasis::Superseded => crate::change_open::CloseStage::Local,
                },
            },
            &contract.replacement,
            || observed.still_matches(root) && basis.still_matches(root, id),
            cutoff,
        )
        .map(|()| contract.contract),
    )
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-mcp-change-close-proof"
))]
use windows_close::publish_closing_contract;

#[cfg(any(
    all(unix, feature = "unix-mcp-change-close-proof"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-change-close-proof"
    )
))]
pub(crate) enum CloseMode {
    Verified,
    Superseded,
}

#[cfg(any(
    all(unix, feature = "unix-mcp-change-close-proof"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-change-close-proof"
    )
))]
pub(crate) fn mcp_close_ordinary(
    root: &std::path::Path,
    id: &str,
    mode: CloseMode,
    cancellation: &semctx_mcp_stdio::Cancellation,
) -> Option<Result<Value, &'static str>> {
    #[cfg(unix)]
    use crate::change_open::ClosePublication;
    #[cfg(windows)]
    use windows_close::ClosePublication;

    if cancellation.is_cancelled() {
        return None;
    }
    let Some(Some(id)) = change_id(id) else {
        return Some(Err("INVALID_TASK_INPUT"));
    };
    let report;
    let basis = match mode {
        CloseMode::Superseded => CloseBasis::Superseded,
        CloseMode::Verified => {
            report = verify::report_with_clean_recording(root, &id)?;
            match report["readinessError"].as_str() {
                Some("INVALID_TASK_INPUT") => return Some(Err("INVALID_TASK_INPUT")),
                Some("STORE_WAL_ACTIVE") => return Some(Err("STORE_ERROR")),
                Some(_) => return None,
                None => {}
            }
            if report["changeId"] != id {
                return None;
            }
            match report["verdict"].as_str()? {
                "PARTIAL" => return Some(Err("INVALID_TASK_INPUT")),
                "VERIFIED" => CloseBasis::Verified(&report),
                _ => return None,
            }
        }
    };
    if cancellation.is_cancelled() {
        return None;
    }
    let observed = super::ObservedModel::read(root).ok()?;
    if !observed.model.changes.contains_key(&id) && observed.still_matches(root) {
        return Some(Err("INVALID_TASK_INPUT"));
    }
    match publish_closing_contract(root, &id, &observed, basis, |publish| {
        cancellation
            .publish_if_active(publish)
            .unwrap_or_else(|| Err(std::io::Error::from(std::io::ErrorKind::Interrupted)))
    })? {
        Ok(contract) => Some(Ok(contract)),
        Err(ClosePublication::Unsupported) => None,
        Err(_) => Some(Err("INTERNAL_ERROR")),
    }
}

fn render(report: &Value, color: bool) -> Option<()> {
    let verdict = report["verdict"].as_str()?;
    if !matches!(verdict, "VERIFIED" | "PARTIAL")
        || ["preserved", "openUnknowns", "stale"]
            .iter()
            .any(|field| values(report, field).next().is_some())
    {
        return None;
    }
    let heading = |text: &str| println!("\n{}", paint(text, 1, color));
    heading(&format!(
        "Δ {}  [{}]",
        string(report, "changeId"),
        string(report, "lifecycle")
    ));
    println!(
        "  underlying verify diff: {}",
        string(&report["underlying"], "verdict")
    );
    heading("preserved");
    println!("{}", paint("  (none)", 2, color));
    heading("proved");
    if values(report, "provedEvidence").next().is_none() {
        println!("{}", paint("  (none)", 2, color));
    }
    let evidence_line = |mark: &str, evidence: &Value| {
        let status = paint(&format!("[{}]", string(evidence, "status")), 2, color);
        println!("  {mark} {} {status}", string(evidence, "id"));
    };
    for evidence in values(report, "provedEvidence") {
        evidence_line("⊢", evidence);
    }
    if values(report, "pendingEvidence").next().is_some() {
        heading("pending proof");
        let glyph = paint("⊢", 33, color);
        for evidence in values(report, "pendingEvidence") {
            evidence_line(&glyph, evidence);
        }
    }
    println!(
        "\nverdict: {}",
        paint(verdict, if verdict == "VERIFIED" { 32 } else { 33 }, color)
    );
    if verdict == "PARTIAL" {
        let remaining = values(report, "pendingEvidence")
            .map(|evidence| string(evidence, "id"))
            .collect::<Vec<_>>()
            .join(", ");
        let remaining = if remaining.is_empty() {
            "(policy)"
        } else {
            &remaining
        };
        eprintln!("{} unproven / open: {remaining}", paint("WARN", 33, color));
    }
    Some(())
}

#[cfg(all(
    test,
    any(
        all(unix, feature = "unix-mcp-change-close-proof"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-mcp-change-close-proof"
        )
    )
))]
#[test]
fn superseded_close_without_git_or_recording_uses_only_the_authored_model() -> std::io::Result<()> {
    use std::{cell::Cell, fs, io};

    for (provenance, cancel_before) in [("agent", true), ("agent", false), ("author", false)] {
        let scratch = tempfile::tempdir()?;
        let root = semctx_index_publication::canonical_repository_path(scratch.path())?;
        let workspace = root.join(".semctx");
        let target = workspace
            .join("semantic")
            .join("changes")
            .join("change.fixture.sem");
        let active = workspace.join("working").join("active-change.sem");
        let declaration = format!(
            "change change.fixture\n  statement: Before\n  status: active\n  provenance: {provenance}\n"
        );
        for path in [&target, &active] {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, &declaration)?;
        }
        let model = super::ObservedModel::read(&root).ok().unwrap();
        let reached = Cell::new(false);
        let result = publish_closing_contract(
            &root,
            "change.fixture",
            &model,
            CloseBasis::Superseded,
            |publish| {
                reached.set(true);
                assert_eq!(fs::read_to_string(&target)?, declaration);
                assert_eq!(fs::read_to_string(&active)?, declaration);
                if cancel_before {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                publish()?;
                assert_eq!(fs::read_to_string(&active)?, declaration);
                Ok(())
            },
        );
        assert!(reached.get(), "{provenance}: {result:?}");
        if cancel_before {
            assert!(result.unwrap().is_err());
            assert_eq!(fs::read_to_string(&target)?, declaration);
            assert_eq!(fs::read_to_string(&active)?, declaration);
        } else {
            let contract = result.unwrap().unwrap();
            assert_eq!(contract["lifecycle"], "superseded");
            assert_eq!(contract["provenance"], provenance);
            assert_eq!(
                fs::read_to_string(&target)?,
                declaration.replace("status: active", "status: superseded")
            );
            assert!(!active.exists());
        }
        assert!(!workspace.join("semctx.db").exists());
        assert!(!workspace.join("verification-state.json").exists());
        assert_eq!(fs::read_dir(&workspace)?.count(), 2);
    }
    Ok(())
}
