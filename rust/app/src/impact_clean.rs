use crate::{index_read, index_record, report_output};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use semctx_canonical::digest_canonical;
use semctx_cli_args::parse_args;
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_markdown_relation_facts, decode_sql_facts,
    read_checkpointed_index_health_snapshot,
};
use semctx_verification_state_native::{
    capture_clean_git_state, capture_recordable_git_observation,
};
use semctx_verify_diff::{DiffHunk, legacy_modified_hunks};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) mod rust_v2;
#[cfg(all(feature = "native-only", any(unix, windows)))]
mod typescript;

pub(crate) enum Outcome {
    Report(String),
    RangeRefused(crate::verify_clean::range::Refusal),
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
            Self::RangeRefused(refusal) => refusal.outcome().write(),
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
    let surfaces = args.flag_string("surfaces");
    let has = |name| args.flags().iter().any(|(key, _)| *key == name);
    let base = args.flag_string("base");
    let head = args.flag_string("head");
    let staged = args.flag_bool("staged");
    if args.positionals() != ["impact", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "json" | "format" | "root" | "output" | "base" | "head" | "staged" | "surfaces"
            )
        })
        || has("surfaces") && surfaces.is_none()
        || output.is_some()
            && !cfg!(feature = "native-only")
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
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(result) = rust_v2::observe(root, &source, surfaces.map(Path::new)) {
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                let label = index_read::paint("ERROR", 31, index_read::color_enabled());
                eprintln!("{label} [{}] {}", error.code, error.message);
                return Some(Outcome::OutputFailed(io::Error::other(error.message)));
            }
        };
        let json = serde_json::to_string_pretty(&report).ok()?;
        let stdout = if as_json {
            json.clone()
        } else {
            render_text(&report, index_read::color_enabled())?
        };
        if let Some(output) = output {
            let destination = report_output::absolute(Path::new(output)).ok()?;
            destination.to_str()?;
            let contents = format!("{json}\n");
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
        return Some(Outcome::Report(stdout));
    }
    if surfaces.is_some() || output.is_some() && (has("base") || has("head") || has("staged")) {
        return None;
    }
    let report = observe_empty_impact(root, &source, decode_sql_facts, index_read::mcp_status)
        .or_else(|| {
            observe_empty_impact(root, &source, decode_markdown_relation_facts, |root| {
                let (status, _) =
                    index_read::assess_markdown_relations(root, &index_read::tool_version()?)
                        .ok()?;
                Some(status)
            })
        })
        .or_else(|| {
            if output.is_some() {
                return None;
            }
            #[cfg(all(unix, feature = "python-index-first-record-preview"))]
            if let Some(report) = observe_empty_python_impact(root, &source)
                .or_else(|| observe_bound_python_impact(root, &source))
            {
                return Some(report);
            }
            if source.base.is_some() || source.staged {
                return None;
            }
            observe_dirty_sql_impact(root, &source)
        });
    let report = match report {
        Some(report) => report,
        None => {
            let result = observe_committed_sql_addition(root, &source);
            #[cfg(all(feature = "native-only", any(unix, windows)))]
            let result = result.or_else(|| typescript::observe(root, &source).map(Ok));
            match result? {
                Ok(report) => report,
                Err(refusal) => return Some(Outcome::RangeRefused(refusal)),
            }
        }
    };
    let json = if as_json || output.is_some() {
        Some(serde_json::to_string_pretty(&report).ok()?)
    } else {
        None
    };
    let stdout = if as_json {
        json.as_ref()?.clone()
    } else {
        render_text(&report, index_read::color_enabled())?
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

fn render_text(report: &Value, color: bool) -> Option<String> {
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
        "\n{}\n  binding    : {} ({} side)\n  confidence : {} ({})\n  blast      : {}{}\n  semantic   : {}\n  coverage   : {}/{} files analyzed\n",
        heading(&title),
        binding["status"].as_str()?,
        binding["rangeSide"].as_str().unwrap_or("none"),
        confidence["level"].as_str()?,
        reasons,
        report["blastRadius"]["scope"].as_str()?,
        if report["blastRadius"]["complete"].as_bool()? {
            ""
        } else {
            " (reach incomplete)"
        },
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
    for file in report["changes"]["files"].as_array()? {
        let path = file["path"].as_str()?;
        let status = file["status"].as_str()?;
        let language = file["coverage"]["language"].as_str()?;
        let cov_status = file["coverage"]["status"].as_str().unwrap_or("analyzed");
        writeln!(
            output,
            "  {path} {}",
            dim(&format!("[{status}, {language} {cov_status}]"))
        )
        .ok()?;
    }
    if let Some(units) = report["changes"]["units"].as_array() {
        for unit in units {
            let marker = index_read::paint("*", 33, color);
            let names = unit["names"]
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?
                .join(", ");
            let subject = if names.is_empty() {
                unit["file"].as_str()?
            } else {
                &names
            };
            writeln!(output, "  {marker} {} {subject}", unit["kind"].as_str()?).ok()?;
        }
    } else {
        writeln!(output, "{}", dim("  units not computed (binding broken)")).ok()?;
    }
    for (title, key) in [
        ("Directly affected", "directlyAffected"),
        ("Transitively affected", "transitivelyAffected"),
        (
            "Possibly affected (structural link only)",
            "possiblyAffected",
        ),
    ] {
        let Some(targets) = report[key].as_array() else {
            writeln!(output, "\n{}", heading(&format!("{title} (unavailable)"))).ok()?;
            writeln!(output, "{}", dim("  not computed (binding broken)")).ok()?;
            continue;
        };
        writeln!(
            output,
            "\n{}",
            heading(&format!("{title} ({})", targets.len()))
        )
        .ok()?;
        if targets.is_empty() {
            writeln!(
                output,
                "{}",
                dim("  none found (not a statement of absence)")
            )
            .ok()?;
        }
        for target in targets {
            let name = target["name"].as_str()?;
            let file = target["file"]
                .as_str()
                .map(|path| dim(&format!(" {path}")))
                .unwrap_or_default();
            let reason = target["reason"].as_str()?;
            let distance = target["distance"].as_u64()?;
            writeln!(
                output,
                "  {name}{file} {}",
                dim(&format!("[{reason}, d={distance}]"))
            )
            .ok()?;
        }
    }
    let claims = report["exposedClaims"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if !claims.is_empty() {
        writeln!(output, "\n{}", heading("Exposed claims")).ok()?;
        for claim in claims {
            let id = claim["id"].as_str()?;
            let source = claim["source"].as_str()?;
            let exposure = claim["exposure"].as_str()?;
            writeln!(output, "  {id} {}", dim(&format!("[{source}, {exposure}]"))).ok()?;
        }
    }
    let unresolved = report["unresolved"].as_array()?;
    if !unresolved.is_empty() {
        writeln!(
            output,
            "\n{}",
            heading("Unresolved (where the modeled reach stops)")
        )
        .ok()?;
        for gap in unresolved {
            let at = gap["file"]
                .as_str()
                .or_else(|| gap["nodeId"].as_str())
                .map(|location| format!(" {location}"))
                .unwrap_or_default();
            writeln!(
                output,
                "  {} {}{at} {}",
                dim("?"),
                gap["code"].as_str()?,
                dim(&format!("— {}", gap["detail"].as_str()?))
            )
            .ok()?;
        }
    }
    output.push_str(&dim("\nNothing absent from these tiers is shown to be unaffected. semctx decides no proof, test or gate."));
    Some(output)
}

#[derive(PartialEq, Eq)]
struct IndexInputs {
    snapshot: String,
    facts: String,
    control: Value,
    plane: Option<String>,
}

fn index_inputs(
    root: &Path,
    decode: impl FnOnce(IndexHealthSnapshot) -> Result<Value, Box<dyn std::error::Error>>,
) -> Option<IndexInputs> {
    let snapshot = read_checkpointed_index_health_snapshot(root).ok()?;
    let control = snapshot.control_index_snapshot.clone()?;
    let plane = snapshot.plane_a_index_snapshot.clone();
    let parsed = serde_json::from_str(&control).ok()?;
    let snapshot_hash = digest_canonical(&Value::String(control)).ok()?;
    let facts_hash = semctx_sql_index::repository_facts_hash(&decode(snapshot).ok()?).ok()?;
    Some(IndexInputs {
        snapshot: snapshot_hash,
        facts: facts_hash,
        control: parsed,
        plane,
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
    baseline_status: &str,
) -> Option<String> {
    let baseline_hash = digest_canonical(&json!({
        "kind": "verification_baseline_observation_v1",
        "status": baseline_status,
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

fn observe_empty_impact(
    root: &Path,
    source: &Source<'_>,
    decode: impl Fn(IndexHealthSnapshot) -> Result<Value, Box<dyn std::error::Error>>,
    read_status: impl FnOnce(&Path) -> Option<Value>,
) -> Option<Value> {
    observe_clean_impact(root, source, |_| true, decode, read_status)
}

fn observe_clean_impact(
    root: &Path,
    source: &Source<'_>,
    accepts_capture: impl FnOnce(&Value) -> bool,
    decode: impl Fn(IndexHealthSnapshot) -> Result<Value, Box<dyn std::error::Error>>,
    read_status: impl FnOnce(&Path) -> Option<Value>,
) -> Option<Value> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::is_v2_config(root) {
        return None;
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return None;
    }
    let index = index_inputs(root, &decode)?;
    let before = capture_clean_git_state(root).ok()?;
    let head = before["headCommit"].as_str()?;
    if !source.is_same_commit(head) {
        return None;
    }
    let capture_before = semctx_sql_index::capture(root).ok()?;
    let tree_patch: Vec<u8> =
        serde_json::from_value(capture_before["trackedPatch"].clone()).ok()?;
    if !tree_patch.is_empty() || !accepts_capture(&capture_before) {
        return None;
    }
    let recorded_baseline = baseline(root)?;
    let status = read_status(root)?;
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
    let baseline_status = if recorded_baseline.is_some() {
        "valid"
    } else {
        "missing"
    };
    let semantic_input = semantic_input_hash(
        semantic_model_hash,
        recorded_baseline.as_deref(),
        baseline_status,
    )?;
    if !matches_index(&index, seal) {
        return None;
    }
    if capture_clean_git_state(root).ok()? != before
        || semctx_sql_index::capture(root).ok()? != capture_before
        || baseline(root)? != recorded_baseline
        || semctx_index_publication::observe_empty_model(root).ok()? != semantic_model_hash
        || index_inputs(root, &decode)? != index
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

fn observe_committed_sql_addition(
    root: &Path,
    source: &Source<'_>,
) -> Option<Result<Value, crate::verify_clean::range::Refusal>> {
    use crate::verify_clean::range::{observe_impact as observe, require_local_history};

    let base = source.base?;
    require_local_history(root)?;
    let range = match observe(root, base, source.head)? {
        Ok(range) => range,
        Err(refusal) => {
            observe_clean_impact(
                root,
                &Source {
                    base: None,
                    head: "HEAD",
                    staged: false,
                },
                |capture| capture["config"]["version"] == 1,
                decode_plain_sql_range_facts,
                index_read::mcp_status,
            )?;
            if !refusal.names_reference()
                || observe(root, base, source.head)?.err()? != refusal
                || require_local_history(root).is_none()
            {
                return None;
            }
            return Some(Err(refusal));
        }
    };
    let diff = legacy_modified_hunks(&range.diff).ok()?;
    let (&path, hunks) = diff.first_key_value()?;
    if diff.len() != 1 {
        return None;
    }
    let [hunk] = hunks.as_slice() else {
        return None;
    };
    if !path.ends_with(".sql") || hunk.old.lines != 0 || hunk.new.lines != 1 {
        return None;
    }

    let id = format!("mig:{path}");
    let pinned = Source {
        base: None,
        head: &range.head,
        staged: false,
    };
    let mut report = observe_clean_impact(
        root,
        &pinned,
        |capture| capture["config"]["version"] == 1,
        |snapshot| {
            let facts = decode_plain_sql_range_facts(snapshot)?;
            if !facts["graph"]["nodes"].as_array().is_some_and(|nodes| {
                nodes
                    .iter()
                    .any(|node| node["id"] == id && node["filePath"] == path)
            }) {
                return Err(
                    std::io::Error::other("range path is outside the SQL impact profile").into(),
                );
            }
            Ok(facts)
        },
        index_read::mcp_status,
    )?;
    if observe(root, base, source.head)?.ok()? != range || require_local_history(root).is_none() {
        return None;
    }
    let subject = &mut report["subject"];
    subject["source"] = json!(source.kind());
    subject["base"] = json!(base);
    subject["head"] = json!(source.head);
    subject["mergeBaseOid"] = json!(range.merge_base);
    subject["diffDigest"] = json!(format!("sha256:{:x}", Sha256::digest(&range.diff)));
    report["analysis"]["binding"]["rangeSide"] = json!("new");
    report["analysis"]["fileCoverage"]["files"] = json!(1);
    report["analysis"]["fileCoverage"]["analyzed"] = json!(1);
    report["changes"] = json!({
        "files": [{"path": path, "status": "modified", "hunks": 1,
            "coverage": {"status": "analyzed", "language": "sql"}}],
        "units": [{"id": id, "kind": "file", "file": path, "side": "new",
            "lines": [{"start": hunk.new.start, "end": hunk.new.start}],
            "names": [], "declarationKind": "migration", "behavioral": true}],
    });
    report["blastRadius"]["known"]["files"] = json!([path]);
    report["blastRadius"]["rationale"] = json!(["WITHIN_CHANGED_FILES"]);
    Some(Ok(report))
}

fn decode_plain_sql_range_facts(
    snapshot: IndexHealthSnapshot,
) -> Result<Value, Box<dyn std::error::Error>> {
    let facts = decode_sql_facts(snapshot)?;
    let nodes = facts["graph"]["nodes"].as_array();
    let edges = facts["graph"]["edges"].as_array();
    if !nodes.is_some_and(|nodes| {
        nodes
            .iter()
            .all(|node| matches!(node["kind"].as_str(), Some("repository" | "migration")))
    }) || facts["claims"] != json!([])
        || !edges.is_some_and(|edges| edges.iter().all(|edge| edge["kind"] == "belongs_to"))
    {
        return Err(std::io::Error::other("range graph is outside the SQL impact profile").into());
    }
    Ok(facts)
}

fn matches_index(index: &IndexInputs, seal: &Value) -> bool {
    let control = &index.control;
    control["headCommit"] == seal["indexedHeadCommit"]
        && control["capturedAt"] == seal["indexedAt"]
        && control["repositoryGraphHash"] == seal["indexedRepositoryGraphHash"]
        && control["analysisInputHash"] == seal["indexedAnalysisInputHash"]
        && control["semanticModelHash"] == seal["indexedSemanticModelHash"]
        && control["workingDiffHash"] == seal["indexedWorkingDiffHash"]
        && control["planeAIndexSnapshotHash"] == seal["indexedPlaneAIndexSnapshotHash"]
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn observe_empty_python_impact(root: &Path, source: &Source<'_>) -> Option<Value> {
    use semctx_index_snapshot::decode_index_facts;

    let version = index_read::tool_version()?;
    let index = index_inputs(root, decode_index_facts)?;
    let observed = index_read::observe_python_index(root, &version).ok()?;
    let seal = &observed.status["freshnessSeal"];
    let head = seal["headAtCapture"].as_str()?;
    if observed.baseline.is_none()
        || observed.status["verdict"] != "FRESH"
        || observed.status["canRunHighRiskControl"] != true
        || seal["workingDiffHash"] != index_read::CLEAN_WORKING_DIFF
        || observed.inputs.git["headCommit"] != head
        || !source.is_same_commit(head)
        || seal["repositoryGraphHash"] != index.facts
        || !matches_index(&index, seal)
        || observed != index_read::observe_python_index(root, &version).ok()?
        || index_inputs(root, decode_index_facts)? != index
    {
        return None;
    }
    let config_hash = observed.plane["sidecar"]["producerConfigurationDigest"].as_str()?;
    Some(empty_impact_report(
        source,
        head,
        &format!("sha256:{:x}", Sha256::digest([])),
        index,
        config_hash,
        &observed.semantic_input_hash,
    ))
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn observe_bound_python_impact(root: &Path, source: &Source<'_>) -> Option<Value> {
    use semctx_index_snapshot::decode_index_facts;

    if source.base.is_some() || source.staged || source.head != "HEAD" {
        return None;
    }
    let version = index_read::tool_version()?;
    let index = index_inputs(root, decode_index_facts)?;
    let observed = index_read::observe_python_recovery_replacements(root, &version).ok()?;
    let patch = observed.inputs.replacement_patch()?;
    let seal = &observed.status["freshnessSeal"];
    let head = seal["headAtCapture"].as_str()?;
    if observed.baseline.is_none()
        || observed.status["verdict"] != "DIRTY_KNOWN"
        || observed.status["canRunHighRiskControl"] != true
        || seal["workingDiffHash"] == index_read::CLEAN_WORKING_DIFF
        || observed.inputs.git["headCommit"] != head
        || observed.inputs.git["indexStateHash"] != observed.inputs.git["headTreeHash"]
        || seal["repositoryGraphHash"] != index.facts
        || !matches_index(&index, seal)
        || observed.plane["workspace"]["nodes"] != json!([])
        || observed.plane["workspace"]["edges"] != json!([])
    {
        return None;
    }
    let diff = legacy_modified_hunks(patch).ok()?;
    let (&path, hunks) = diff.first_key_value()?;
    let [hunk] = hunks.as_slice() else {
        return None;
    };
    if diff.len() != 1
        || hunk.new.lines != 1
        || hunk.old.lines != 1
        || hunk.new.start != hunk.old.start
    {
        return None;
    }
    semctx_verify_diff::compute_verified_python_replacement(
        patch,
        &observed.rows,
        &observed.config,
        &[],
    )
    .ok()?;
    let nodes = observed.rows["graph"]["nodes"].as_array()?;
    if nodes.len() != 3 {
        return None;
    }
    let symbol = nodes
        .iter()
        .find(|node| node["kind"] == "function" && node["filePath"] == path)?;
    let id = symbol["id"].as_str()?;
    let name = symbol["name"].as_str()?;
    let [location] = symbol["evidence"].as_array()?.as_slice() else {
        return None;
    };
    let line = u64::from(hunk.new.start);
    if location["startLine"].as_u64()? >= line || location["endLine"].as_u64()? < line {
        return None;
    }
    if observed != index_read::observe_python_recovery_replacements(root, &version).ok()?
        || index_inputs(root, decode_index_facts)? != index
    {
        return None;
    }

    let config_hash = observed.plane["sidecar"]["producerConfigurationDigest"].as_str()?;
    let mut report = empty_impact_report(
        source,
        head,
        &format!("sha256:{:x}", Sha256::digest(patch)),
        index,
        config_hash,
        &observed.semantic_input_hash,
    );
    let reason = "REVERSE_REACH_NOT_MODELED";
    report["analysis"]["binding"]["rangeSide"] = json!("new");
    report["analysis"]["binding"]["freshness"] = json!({
        "verdict": "DIRTY_KNOWN", "reasons": ["WORKING_TREE_DIRTY"]
    });
    report["analysis"]["confidence"] = json!({"level": "low", "reasons": [reason]});
    report["analysis"]["fileCoverage"]["files"] = json!(1);
    report["analysis"]["fileCoverage"]["analyzed"] = json!(1);
    report["changes"] = json!({
        "files": [{"path": path, "status": "modified", "hunks": 1,
            "coverage": {"status": "analyzed", "language": "python"}}],
        "units": [{"id": id, "kind": "symbol", "file": path, "side": "new",
            "lines": [{"start": line, "end": line}], "names": [name],
            "declarationKind": "function", "exported": null, "behavioral": true}]
    });
    report["blastRadius"]["scope"] = json!("unknown");
    report["blastRadius"]["complete"] = json!(false);
    report["blastRadius"]["known"]["files"] = json!([path]);
    report["blastRadius"]["rationale"] = json!([reason]);
    report["unresolved"] = json!([{
        "code": reason, "scope":"node", "nodeId": id, "file": path, "affects":"reach",
        "detail":"cause=language_has_no_call_edges: dependents outside this file are listed only as importers (possible tier)"
    }]);
    Some(report)
}

fn observe_dirty_sql_impact(root: &Path, source: &Source<'_>) -> Option<Value> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::is_v2_config(root) {
        return None;
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return None;
    }
    let git = capture_recordable_git_observation(root).ok()?;
    let head = git.0["headCommit"].as_str()?;
    if git.1.is_empty() || !source.is_same_commit(head) {
        return None;
    }
    let capture = semctx_sql_index::capture(root).ok()?;
    let paths = index_record::validate_change_scope(&git.1, &capture).ok()?;
    let diff = legacy_modified_hunks(&git.1).ok()?;
    let index = index_inputs(root, decode_sql_facts)?;
    if index.control["headCommit"] != head
        || index.control["workingDiffHash"] != index_read::CLEAN_WORKING_DIFF
        || index.control["repositoryGraphHash"] != index.facts
    {
        return None;
    }
    let plane: Value = serde_json::from_str(index.plane.as_deref()?).ok()?;
    if plane["workspace"]["nodes"] != json!([]) || plane["workspace"]["edges"] != json!([]) {
        return None;
    }
    let recorded_baseline = baseline(root)??;
    let state: Value = serde_json::from_slice(&recorded_baseline).ok()?;
    if state["headTreeHash"] != state["repositoryStateHash"]
        || state["headTreeHash"] != state["indexStateHash"]
    {
        return None;
    }
    let version = index_read::tool_version()?;
    let stale = index_read::read_stale_sql_index(root, &git.0, &capture, &version).ok()?;
    if index.facts != semctx_sql_index::repository_facts_hash(&stale.rows).ok()? {
        return None;
    }
    let semantic_model_hash = index.control["semanticModelHash"].as_str()?;
    let config_hash = digest_canonical(&capture["config"]).ok()?;
    let semantic_input =
        semantic_input_hash(semantic_model_hash, Some(&recorded_baseline), "stale")?;
    let (changes, claims) = dirty_sql_changes(&diff, &stale.rows)?;
    if capture_recordable_git_observation(root).ok()? != git
        || semctx_sql_index::capture(root).ok()? != capture
        || baseline(root)?? != recorded_baseline
        || semctx_index_publication::observe_empty_model(root).ok()? != semantic_model_hash
        || index_read::read_stale_sql_index(root, &git.0, &capture, &version).ok()? != stale
        || index_inputs(root, decode_sql_facts)? != index
    {
        return None;
    }
    let mut report = empty_impact_report(
        source,
        head,
        &format!("sha256:{:x}", Sha256::digest(&git.1)),
        index,
        &config_hash,
        &semantic_input,
    );
    report["analysis"]["binding"]["freshness"] = json!({
        "verdict": "UNSEALED", "reasons": ["SEMANTIC_LIFECYCLE_INVALID"]
    });
    report["analysis"]["fileCoverage"]["files"] = json!(paths.len());
    report["analysis"]["fileCoverage"]["analyzed"] = json!(paths.len());
    report["changes"] = changes;
    report["exposedClaims"] = json!(claims);
    report["blastRadius"]["known"]["files"] = json!(paths);
    report["blastRadius"]["rationale"] = json!(["WITHIN_CHANGED_FILES"]);
    Some(report)
}

fn dirty_sql_changes(
    diff: &BTreeMap<&str, Vec<DiffHunk>>,
    rows: &Value,
) -> Option<(Value, Vec<Value>)> {
    let mut nodes = HashMap::new();
    let mut repository = None;
    for node in rows["graph"]["nodes"].as_array()? {
        let id = node["id"].as_str()?;
        match node["kind"].as_str()? {
            "repository" if repository.is_none() && node.get("filePath").is_none() => {
                repository = Some(id)
            }
            "migration"
                if node["filePath"]
                    .as_str()
                    .is_some_and(|path| path.ends_with(".sql") && id == format!("mig:{path}")) => {}
            "invariant" if node.get("filePath").is_none() => (),
            _ => return None,
        }
        if nodes.insert(id, node).is_some() {
            return None;
        }
    }
    let repository = repository?;
    let mut relations = HashMap::<_, Vec<_>>::new();
    for edge in rows["graph"]["edges"].as_array()? {
        let from = edge["from"].as_str()?;
        let to = edge["to"].as_str()?;
        if nodes.get(from)?["kind"] != "migration" {
            return None;
        }
        match edge["kind"].as_str()? {
            "belongs_to" if to == repository => (),
            "related_to" if nodes.get(to)?["kind"] == "invariant" => {
                relations.entry(from).or_default().push(to)
            }
            _ => return None,
        }
    }

    let mut files = Vec::new();
    let mut units = Vec::new();
    let mut anchors = BTreeMap::<_, Vec<_>>::new();
    for (&path, hunks) in diff {
        let id = format!("mig:{path}");
        if nodes.get(id.as_str())?["filePath"] != path {
            return None;
        }
        let mut lines: Vec<(u32, u32)> = Vec::new();
        for hunk in hunks {
            let start = hunk.old.start;
            let end = start.checked_add(hunk.old.lines.saturating_sub(1))?;
            if let Some(last) = lines.last_mut()
                && start <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(end);
            } else {
                lines.push((start, end));
            }
        }
        let lines: Vec<_> = lines
            .into_iter()
            .map(|(start, end)| json!({"start": start, "end":end}))
            .collect();
        files.push(
            json!({"path": path, "status": "modified", "hunks": hunks.len(),
            "coverage": {"status": "analyzed", "language": "sql"}}),
        );
        units.push(
            json!({"id": id, "kind": "file", "file": path, "side": "old", "lines": lines,
            "names": [], "declarationKind": "migration", "behavioral": true}),
        );
        if let Some(targets) = relations.get(id.as_str()) {
            for target in targets {
                let sources = anchors.entry(*target).or_default();
                if sources.last() != Some(&id) {
                    sources.push(id.clone());
                }
            }
        }
    }
    let exposed = anchors
        .into_iter()
        .map(|(id, sources)| {
            let node = nodes[id];
            let mut tags = node["tags"]
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?;
            tags.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
            let mut claim = json!({"id":id, "source":"marker", "kind":"invariant"});
            if let Some(statement) = node["metadata"]["statement"].as_str() {
                claim["statement"] = json!(statement);
            }
            claim["tags"] = json!(tags);
            claim["exposure"] = json!("possible");
            claim["anchors"] = json!(
                sources
                    .into_iter()
                    .map(
                        |node| json!({"nodeId":node,"exposure":"possible","relation":"related_to"})
                    )
                    .collect::<Vec<_>>()
            );
            Some(claim)
        })
        .collect::<Option<Vec<_>>>()?;
    let changes = json!({"files":files, "units":units});
    Some((changes, exposed))
}

fn empty_impact_report(
    source: &Source<'_>,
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
