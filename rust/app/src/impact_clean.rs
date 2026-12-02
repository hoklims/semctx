use crate::{index_read, report_output};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use semctx_canonical::digest_canonical;
use semctx_cli_args::parse_args;
use semctx_index_snapshot::{decode_sql_facts, read_checkpointed_index_health_snapshot};
use semctx_verification_state_native::capture_clean_git_state;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub(crate) enum Outcome {
    Report(String),
    LinkedOutput {
        destination: PathBuf,
        linked: PathBuf,
    },
    OutputFailed(io::Error),
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Report(report) => {
                println!("{report}");
                0
            }
            Self::LinkedOutput {
                destination,
                linked,
            } => {
                let color = index_read::color_enabled();
                let error = index_read::paint("ERROR", 31, color);
                eprintln!(
                    "{error} [IO_ERROR] refusing to write through an existing symlink: {}",
                    linked.display()
                );
                let details = format!("{:#}", json!({"path": destination}));
                println!("{}", index_read::paint(&details, 2, color));
                1
            }
            Self::OutputFailed(error) => {
                let label = index_read::paint("ERROR", 31, index_read::color_enabled());
                eprintln!("{label} [IO_ERROR] failed to write impact report: {error}");
                1
            }
        }
    }
}

struct Source<'a> {
    base: Option<&'a str>,
    head: &'a str,
    staged: bool,
}

impl Source<'_> {
    fn kind(&self) -> &'static str {
        if self.base.is_some() {
            "range"
        } else if self.staged {
            "staged"
        } else {
            "working-tree"
        }
    }

    fn is_same_commit(&self, head_oid: &str) -> bool {
        let matches_head = |revision: &str| revision == "HEAD" || revision == head_oid;
        matches_head(self.head) && self.base.is_none_or(matches_head)
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let output = args.flag_string("output");
    let has = |name| args.flags().iter().any(|(key, _)| *key == name);
    let base = args.flag_string("base");
    let head = args.flag_string("head");
    let staged = args.flag_bool("staged");
    if args.positionals() != ["impact", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "json" | "format" | "root" | "output" | "base" | "head" | "staged"
            )
        })
        || output.is_some()
            && (!cfg!(feature = "native-only") || has("base") || has("head") || has("staged"))
        || has("base") && base.is_none()
        || has("head") && head.is_none()
        || has("staged") && (!staged || base.is_some())
    {
        return None;
    }
    let as_json = match args.flag_string("format") {
        Some("json") => true,
        Some("text") => false,
        Some(_) => return None,
        None => args.flag_bool("json"),
    };
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let source = Source {
        base,
        head: head.unwrap_or("HEAD"),
        staged,
    };
    let report = observe_empty_impact(root, source)?;
    let json = if as_json || output.is_some() {
        Some(serde_json::to_string_pretty(&report).ok()?)
    } else {
        None
    };
    let stdout = if as_json {
        json.as_ref()?.clone()
    } else {
        render_empty_text(&report, index_read::color_enabled())?
    };
    if let Some(output) = output {
        let destination = report_output::absolute(Path::new(output)).ok()?;
        destination.to_str()?;
        let contents = format!("{}\n", json.as_deref()?);
        match report_output::replace(root, &destination, contents.as_bytes()) {
            Ok(()) => (),
            Err(report_output::OutputError::Linked(linked)) => {
                return Some(Outcome::LinkedOutput {
                    destination,
                    linked,
                });
            }
            Err(report_output::OutputError::Io(error)) => {
                return Some(Outcome::OutputFailed(error));
            }
        }
    }
    Some(Outcome::Report(stdout))
}

fn render_empty_text(report: &Value, color: bool) -> Option<String> {
    use std::fmt::Write as _;

    let heading = |text: &str| index_read::paint(text, 1, color);
    let dim = |text: &str| index_read::paint(text, 2, color);
    let subject = &report["subject"];
    let source = subject["source"].as_str()?;
    let title = match subject["base"].as_str() {
        Some(base) => format!(
            "Change impact ({source} {base}..{})",
            subject["head"].as_str()?
        ),
        None => format!("Change impact ({source})"),
    };
    let analysis = &report["analysis"];
    let confidence = &analysis["confidence"];
    let binding = &analysis["binding"];
    let coverage = &analysis["fileCoverage"];
    let reasons = confidence["reasons"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?
        .join(", ");
    let mut output = format!(
        "\n{}\n  binding    : {} ({} side)\n  confidence : {} ({})\n  blast      : {}\n  semantic   : {}\n  coverage   : {}/{} files analyzed\n",
        heading(&title),
        binding["status"].as_str()?,
        binding["rangeSide"].as_str()?,
        confidence["level"].as_str()?,
        reasons,
        report["blastRadius"]["scope"].as_str()?,
        analysis["semanticLayer"].as_str()?,
        coverage["analyzed"].as_u64()?,
        coverage["files"].as_u64()?,
    );
    writeln!(
        output,
        "\n{}",
        heading(&format!(
            "Changed ({} files)",
            report["changes"]["files"].as_array()?.len()
        )),
    )
    .ok()?;
    for (title, key) in [
        ("Directly affected", "directlyAffected"),
        ("Transitively affected", "transitivelyAffected"),
        (
            "Possibly affected (structural link only)",
            "possiblyAffected",
        ),
    ] {
        writeln!(
            output,
            "\n{}\n{}",
            heading(&format!("{title} ({})", report[key].as_array()?.len())),
            dim("  none found (not a statement of absence)"),
        )
        .ok()?;
    }
    output.push_str(&dim("\nNothing absent from these tiers is shown to be unaffected. semctx decides no proof, test or gate."));
    Some(output)
}

#[derive(PartialEq, Eq)]
struct IndexInputs {
    snapshot: String,
    facts: String,
    control: Value,
}

fn index_inputs(root: &Path) -> Option<IndexInputs> {
    let snapshot = read_checkpointed_index_health_snapshot(root).ok()?;
    let control = snapshot.control_index_snapshot.clone()?;
    let parsed = serde_json::from_str(&control).ok()?;
    let snapshot_hash = digest_canonical(&Value::String(control)).ok()?;
    let facts_hash =
        semctx_sql_index::repository_facts_hash(&decode_sql_facts(snapshot).ok()?).ok()?;
    Some(IndexInputs {
        snapshot: snapshot_hash,
        facts: facts_hash,
        control: parsed,
    })
}

fn baseline(root: &Path) -> Option<Option<Vec<u8>>> {
    let path = root.join(".semctx/verification-state.json");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Some(None),
        Ok(metadata) if metadata.is_file() && metadata.len() < 4096 => {
            Some(Some(fs::read(path).ok()?))
        }
        _ => None,
    }
}

fn semantic_input_hash(
    semantic_model_hash: &str,
    observed_baseline: Option<&[u8]>,
) -> Option<String> {
    let baseline_hash = digest_canonical(&json!({
        "kind": "verification_baseline_observation_v1",
        "status": if observed_baseline.is_some() { "valid" } else { "missing" },
        "bytes": observed_baseline.map(|bytes| STANDARD.encode(bytes)),
    }))
    .ok()?;
    let lifecycle_hash = digest_canonical(&json!({
        "pointer": {"state": "missing", "diagnostics": []}, "baseline": baseline_hash,
    }))
    .ok()?;
    digest_canonical(&json!({
        "semanticModelHash": semantic_model_hash, "lifecycleInputHash": lifecycle_hash,
    }))
    .ok()
}

fn observe_empty_impact(root: &Path, source: Source<'_>) -> Option<Value> {
    let before = capture_clean_git_state(root).ok()?;
    let head = before["headCommit"].as_str()?;
    if !source.is_same_commit(head) {
        return None;
    }
    let capture_before = semctx_sql_index::capture(root).ok()?;
    let tree_patch: Vec<u8> =
        serde_json::from_value(capture_before["trackedPatch"].clone()).ok()?;
    if !tree_patch.is_empty() {
        return None;
    }
    let index = index_inputs(root)?;
    let recorded_baseline = baseline(root)?;
    let status = index_read::mcp_status(root)?;
    let seal = &status["freshnessSeal"];
    if status["verdict"] != "FRESH"
        || seal["headAtCapture"] != before["headCommit"]
        || seal["repositoryGraphHash"] != index.facts
        || seal["analysisInputHash"]
            != semctx_sql_index::analysis_input_hash(&capture_before).ok()?
    {
        return None;
    }
    let config_hash = digest_canonical(&capture_before["config"]).ok()?;
    let semantic_model_hash = seal["semanticModelHash"].as_str()?;
    let semantic_input = semantic_input_hash(semantic_model_hash, recorded_baseline.as_deref())?;
    let control = &index.control;
    if control["headCommit"] != seal["indexedHeadCommit"]
        || control["capturedAt"] != seal["indexedAt"]
        || control["repositoryGraphHash"] != seal["indexedRepositoryGraphHash"]
        || control["analysisInputHash"] != seal["indexedAnalysisInputHash"]
        || control["semanticModelHash"] != seal["indexedSemanticModelHash"]
        || control["workingDiffHash"] != seal["indexedWorkingDiffHash"]
        || control["planeAIndexSnapshotHash"] != seal["indexedPlaneAIndexSnapshotHash"]
    {
        return None;
    }
    if capture_clean_git_state(root).ok()? != before
        || semctx_sql_index::capture(root).ok()? != capture_before
        || baseline(root)? != recorded_baseline
        || semctx_index_publication::observe_empty_model(root).ok()? != semantic_model_hash
        || index_inputs(root)? != index
    {
        return None;
    }
    Some(empty_impact_report(
        source,
        head,
        &format!("sha256:{:x}", Sha256::digest(&tree_patch)),
        index,
        &config_hash,
        &semantic_input,
    ))
}

fn empty_impact_report(
    source: Source<'_>,
    head: &str,
    diff_digest: &str,
    index: IndexInputs,
    config_hash: &str,
    semantic_input: &str,
) -> Value {
    json!({
        "schemaVersion": 1,
        "kind": "change_impact",
        "subject": {
            "source": source.kind(), "base": source.base, "head": source.head, "headOid": head,
            "mergeBaseOid": source.base.map(|_| head), "diffDigest": diff_digest,
            "inputs": {
                "indexSnapshotHash": index.snapshot, "repositoryFactsHash": index.facts,
                "configHash": config_hash, "semanticInputHashes": [semantic_input], "semanticModelHash": null,
                "surfaceMap": null,
            },
        },
        "analysis": {
            "binding": {"status": "bound", "rangeSide": if source.base.is_some() { "new" } else { "old" }, "breaks": [], "freshness": {"verdict": "FRESH", "reasons": []}},
            "confidence": {"level": "moderate", "reasons": ["STATIC_REACH_CEILING"]},
            "bounds": {"maxDistance": 4, "maxTargets": 250}, "semanticLayer": "absent",
            "limits": [
                {"code": "NO_NEGATIVE_EVIDENCE", "detail": "No producer is negative-evidence eligible (ADR 0010): a node absent from every tier is not shown to be unaffected."},
                {"code": "STATIC_REACH_ONLY", "detail": "Reach follows statically resolved calls, same-file references, test imports and file imports; dynamic dispatch, reflection, configuration, data and runtime state are not modeled."},
                {"code": "CALLS_UNIQUELY_RESOLVED_ONLY", "detail": "A `calls` edge exists only where the call site resolved to exactly one declaration; an ambiguous call is absent, not disproven."},
                {"code": "FUNCTION_VALUES_NOT_FOLLOWED", "detail": "A function used as a value (callback, stored reference) forms no `calls` edge: such uses are covered only as importers of the changed declarations' own files (possible tier), not for functions further along the reach."},
                {"code": "TEST_LINK_IS_IMPORT_BY_NAME", "detail": "A test is linked when it imports a symbol by name: it names the symbol, it is not shown to exercise the changed behaviour."},
                {"code": "CROSS_FILE_READS_ARE_FILE_LEVEL", "detail": "Reads of exported constants, types and values across files are only visible as file imports, reported in the possible tier."},
                {"code": "MODULE_LINKS_BY_LITERAL_PATH", "detail": "Re-exports, namespace imports, import() and require() are followed when their specifier is a relative path to an indexed file or a workspace package name; through path aliases and external packages only the imports the indexer resolved are followed, and a namespace import is not seen to read its module whole."},
            ],
            "fileCoverage": {"files": 0, "analyzed": 0, "notAnalyzed": 0, "reasons": {}},
        },
        "changes": {"files": [], "units": []}, "directlyAffected": [], "transitivelyAffected": [],
        "possiblyAffected": [], "explicitlyUnaffected": [], "exposedClaims": [], "surfaces": null,
        "blastRadius": {
            "scope": "local", "complete": true,
            "known": {"files": [], "packages": [], "surfaces": []},
            "possible": {"files": 0, "packages": [], "surfaces": [], "omitted": 0},
            "rationale": ["NO_BEHAVIORAL_CHANGE"],
        },
        "unresolved": [], "authorityInvariants": [],
    })
}
