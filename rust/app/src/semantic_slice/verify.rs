use std::io::ErrorKind;
use std::path::Path;

use semctx_config_projection::{ConfigProjection, project_config};
use serde_json::{Value, json};

use super::{ObservedModel, parse_document, string, values};
use crate::{index_read, index_record};

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-change-close-verification-proof"
))]
pub(super) mod windows_clean_recording;

#[derive(Clone, Copy)]
enum BaselineScope {
    Missing,
    #[cfg(any(
        all(unix, feature = "native-only"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-change-close-verification-proof"
        )
    ))]
    SameIndexRecording,
    #[cfg(all(unix, feature = "native-only"))]
    VerifiedWithoutPointer,
}

pub(crate) fn report(root: &Path, raw_id: &str) -> Option<Value> {
    report_in_scope(root, raw_id, BaselineScope::Missing, None)
}

pub(crate) fn report_with_provided_diff(root: &Path, raw_id: &str, diff: &str) -> Option<Value> {
    let patch = if diff
        .trim_matches(crate::mcp_read_only::ecmascript_trim_character)
        .is_empty()
    {
        b"".as_slice()
    } else {
        diff.as_bytes()
    };
    let report = report_in_scope(root, raw_id, BaselineScope::Missing, Some(patch))?;
    if report["readinessError"].is_string() {
        return Some(report);
    }
    block_provided(report)
}

fn block_provided(mut report: Value) -> Option<Value> {
    let underlying = &mut report["underlying"];
    index_record::block_provided_sql(underlying)?;
    report["verdict"] = json!("BLOCKED");
    report["findings"].as_array_mut()?.insert(
        0,
        json!({
            "kind":"underlying_block", "severity":"block",
            "message":"verify diff returned BLOCK (1 blocking finding(s))", "refs":[]
        }),
    );
    Some(report)
}

#[cfg(any(
    all(unix, feature = "native-only"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-change-close-verification-proof"
    )
))]
pub(super) fn report_with_clean_recording(root: &Path, raw_id: &str) -> Option<Value> {
    report_in_scope(root, raw_id, BaselineScope::SameIndexRecording, None)
}

#[cfg(all(unix, feature = "native-only"))]
pub(super) fn report_verified_without_pointer(root: &Path, raw_id: &str) -> Option<Value> {
    report_in_scope(root, raw_id, BaselineScope::VerifiedWithoutPointer, None)
}

fn report_in_scope(
    root: &Path,
    raw_id: &str,
    baseline_scope: BaselineScope,
    provided: Option<&[u8]>,
) -> Option<Value> {
    let id = bounded_change_id(raw_id)?;
    let observed = match ObservedModel::read(root) {
        Ok(model) => model,
        Err(error) => return error.report(),
    };
    if !observed.model.changes.contains_key(&id) {
        return observed
            .still_matches(root)
            .then(|| json!({"readinessError":"INVALID_TASK_INPUT"}));
    }
    let lifecycle = match baseline_scope {
        #[cfg(all(unix, feature = "native-only"))]
        BaselineScope::VerifiedWithoutPointer => "verified",
        _ => "active",
    };
    let (versioned, evidence) = admitted_semantics(&observed, &id, lifecycle)?;
    #[cfg(any(
        all(unix, feature = "native-only"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-change-close-verification-proof"
        )
    ))]
    if match baseline_scope {
        BaselineScope::SameIndexRecording => true,
        #[cfg(unix)]
        BaselineScope::VerifiedWithoutPointer => true,
        BaselineScope::Missing => false,
    } {
        use semctx_index_snapshot::{ReadinessError, check_no_active_wal_sidecars};

        let wal_blocks_read = || {
            matches!(
                check_no_active_wal_sidecars(root),
                Err(ReadinessError::ActiveSidecars)
            )
        };
        if wal_blocks_read() {
            return (observed.still_matches(root) && wal_blocks_read())
                .then(|| json!({"readinessError":"STORE_WAL_ACTIVE"}));
        }
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-change-close-verification-proof"
    ))]
    let custody = if matches!(baseline_scope, BaselineScope::SameIndexRecording) {
        Some(windows_clean_recording::Custody::hold(root)?)
    } else {
        None
    };
    let binding =
        AuthoredSqlBinding::observe(root, &observed.inputs, &versioned, false, baseline_scope)?;
    let underlying = match provided {
        Some(patch) if !patch.is_empty() => {
            index_record::verify_provided_sql(patch, &binding.capture, &binding.rows)
        }
        _ => index_record::verify_worktree(root, &binding.git, &binding.capture, &binding.rows),
    }
    .ok()?
    .report;
    if underlying["verdict"] != "PASS" {
        return None;
    }
    #[cfg(any(
        unix,
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-change-close-verification-proof"
        )
    ))]
    binding.require_recorded_pass(&underlying)?;
    let proved = evidence["status"] == "tested";
    let finding = (!proved).then(|| json!({
        "kind":"required_evidence_pending", "severity":"warn",
        "message": format!("required evidence \"{}\" is not yet proven (status: proposed)", evidence["id"].as_str().unwrap_or_default()),
        "refs":[evidence["id"]]
    }));
    let state = json!({
        "id":evidence["id"], "statement":evidence["statement"],
        "proved":proved, "status":evidence["status"],
    });
    let report = json!({
        "schemaVersion": 1, "changeId": id, "lifecycle": lifecycle,
        "verdict": if proved { "VERIFIED" } else { "PARTIAL" },
        "underlying": underlying, "preserved": [],
        "provedEvidence": if proved { vec![state.clone()] } else { vec![] },
        "pendingEvidence": if proved { vec![] } else { vec![state] },
        "openUnknowns": [], "stale": [], "findings": finding.into_iter().collect::<Vec<_>>(),
    });
    if !binding.still_matches(root) || !observed.still_matches(root) {
        return None;
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-change-close-verification-proof"
    ))]
    if let Some(custody) = custody {
        custody.require_current(root, &binding.capture, &observed)?;
    }
    Some(report)
}

pub(crate) struct PlanningObservation {
    pub(crate) change_id: String,
    pub(crate) evidence: Value,
    pub(crate) rows: Value,
    pub(crate) status: Value,
}

pub(crate) fn planning_observation(root: &Path) -> Option<PlanningObservation> {
    let observed = ObservedModel::read(root).ok()?;
    let change_id = observed.active_change()?["id"].as_str()?.to_owned();
    let (versioned, evidence) = admitted_semantics(&observed, &change_id, "active")?;
    if evidence["provenance"] != "author" {
        return None;
    }
    let binding = AuthoredSqlBinding::read_for_query(root, &observed.inputs, &versioned)?;
    if !binding.still_matches(root) || !observed.still_matches(root) {
        return None;
    }
    let stale = binding.stale_status().cloned();
    let stale_rows = stale.as_ref().map(|_| binding.reconstructed.rows.clone());

    let (rows, seal) = binding.into_facts();
    let status = match stale {
        Some(status) => status,
        None => index_read::status_report(seal).ok()?,
    };
    Some(PlanningObservation {
        change_id,
        evidence,
        rows: stale_rows.unwrap_or(rows),
        status,
    })
}

pub(super) struct AuthoredSqlBinding {
    git: (Value, Vec<u8>),
    capture: Value,
    reconstructed: semctx_sql_index::PreparedIndex,
    rows: Value,
    stale: Option<Value>,
    #[cfg(any(
        unix,
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-change-close-verification-proof"
        )
    ))]
    baseline: Option<semctx_verification_state_native::PriorBaseline>,
}

impl AuthoredSqlBinding {
    pub(super) fn head(&self) -> Option<&str> {
        self.git.0["headCommit"].as_str()
    }

    pub(super) fn read(
        root: &Path,
        inputs: &super::source_tree::ModelInputs,
        versioned: &Value,
    ) -> Option<Self> {
        Self::observe(root, inputs, versioned, false, BaselineScope::Missing)
    }

    pub(super) fn read_for_query(
        root: &Path,
        inputs: &super::source_tree::ModelInputs,
        versioned: &Value,
    ) -> Option<Self> {
        Self::observe(root, inputs, versioned, true, BaselineScope::Missing)
    }

    fn observe(
        root: &Path,
        inputs: &super::source_tree::ModelInputs,
        versioned: &Value,
        allow_head_mismatch: bool,
        baseline_scope: BaselineScope,
    ) -> Option<Self> {
        #[cfg(any(
            unix,
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-change-close-verification-proof"
            )
        ))]
        let baseline = match baseline_scope {
            #[cfg(all(unix, feature = "native-only"))]
            BaselineScope::VerifiedWithoutPointer => {
                Some(semctx_verification_state_native::capture_baseline(root).ok()?)
            }
            #[cfg(unix)]
            _ if baseline_missing(root) => None,
            #[cfg(any(
                all(unix, feature = "native-only"),
                all(
                    windows,
                    target_arch = "x86_64",
                    feature = "windows-change-close-verification-proof"
                )
            ))]
            BaselineScope::SameIndexRecording => {
                Some(semctx_verification_state_native::capture_baseline(root).ok()?)
            }
            #[cfg(windows)]
            BaselineScope::Missing if baseline_missing(root) => None,
            BaselineScope::Missing => return None,
        };
        #[cfg(not(any(
            unix,
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-change-close-verification-proof"
            )
        )))]
        match baseline_scope {
            BaselineScope::Missing if baseline_missing(root) => (),
            _ => return None,
        }
        let (git, capture) = capture_authored_sql_inputs(root, inputs, versioned)?;
        let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
        let control: Value =
            serde_json::from_str(snapshot.control_index_snapshot.as_deref()?).ok()?;
        let captured_at = control["capturedAt"]
            .as_str()
            .filter(|value| index_read::canonical_recorded_time(value))?;
        let version = index_read::tool_version()?;
        let reconstructed = semctx_sql_index::reconstruct_authored_clean_index(
            root,
            &capture,
            captured_at,
            &version,
            versioned,
        )
        .ok()?;
        if git.0["headCommit"] != reconstructed.seal["indexedHeadCommit"] {
            return None;
        }
        let (rows, stale) = match index_record::check_rebuilt_index(root, &reconstructed) {
            Ok(rows) => (rows, None),
            Err(_) if allow_head_mismatch => {
                let status = index_read::authored_query_status(root, &reconstructed, &git.0)?;
                if status["verdict"] != "STALE" || status["reasons"] != json!(["HEAD_MISMATCH"]) {
                    return None;
                }
                (Value::Null, Some(status))
            }
            Err(_) => return None,
        };
        Some(Self {
            git,
            capture,
            reconstructed,
            rows,
            stale,
            #[cfg(any(
                unix,
                all(
                    windows,
                    target_arch = "x86_64",
                    feature = "windows-change-close-verification-proof"
                )
            ))]
            baseline,
        })
    }

    #[cfg(any(
        unix,
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-change-close-verification-proof"
        )
    ))]
    fn require_recorded_pass(&self, report: &Value) -> Option<()> {
        let Some(baseline) = &self.baseline else {
            return Some(());
        };
        let recorded_at = self.reconstructed.seal["indexedAt"].as_str()?;
        let input = json!({
            "before": self.git.0,
            "after": self.git.0,
            "analyzedSourceHash": self.git.0["analyzedSourceHash"],
            "verdict": report["verdict"],
            "recordedAt": recorded_at,
        });
        (semctx_verification_state_native::verification_state_bytes(&input.to_string()).ok()?
            == baseline.bytes())
        .then_some(())
    }

    fn baseline_still_matches(&self, root: &Path) -> bool {
        #[cfg(any(
            unix,
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-change-close-verification-proof"
            )
        ))]
        if let Some(baseline) = &self.baseline {
            return baseline.revalidate(root).is_ok();
        }
        baseline_missing(root)
    }

    pub(super) fn stale_status(&self) -> Option<&Value> {
        self.stale.as_ref()
    }

    pub(super) fn into_facts(self) -> (Value, Value) {
        (self.rows, self.reconstructed.seal)
    }

    pub(super) fn still_matches(&self, root: &Path) -> bool {
        semctx_verification_state_native::capture_recordable_git_observation(root)
            .ok()
            .as_ref()
            == Some(&self.git)
            && semctx_sql_index::capture(root).ok().as_ref() == Some(&self.capture)
            && match &self.stale {
                Some(status) => {
                    index_read::authored_query_status(root, &self.reconstructed, &self.git.0)
                        .as_ref()
                        == Some(status)
                }
                None => {
                    index_record::check_rebuilt_index(root, &self.reconstructed)
                        .ok()
                        .as_ref()
                        == Some(&self.rows)
                }
            }
            && self.baseline_still_matches(root)
    }
}

pub(super) fn capture_authored_sql_inputs(
    root: &Path,
    inputs: &super::source_tree::ModelInputs,
    versioned: &Value,
) -> Option<((Value, Vec<u8>), Value)> {
    let documents = versioned["changes"]
        .as_array()?
        .iter()
        .chain(versioned["nodes"].as_array()?);
    #[cfg(not(feature = "native-analysis-preview"))]
    let git = {
        let git =
            semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
        if !git.1.is_empty() {
            return None;
        }
        let head = git.0["headCommit"].as_str()?;
        for document in documents {
            let name = document["sourceRefs"][0]["file"].as_str()?;
            let (_, source) = inputs.versioned.iter().find(|(path, _)| path == name)?;
            require_committed_source(root, head, name, source)?;
        }
        git
    };
    let capture = semctx_sql_index::capture(root).ok()?;
    let ConfigProjection::Parsed(default) = project_config(include_str!(
        "../../../../packages/core/src/config-defaults-v1.json"
    )) else {
        return None;
    };
    let mut config = capture["config"].clone();
    config.as_object_mut()?.shift_remove("repositoryRoot");
    if config != default.into_json()
        || !capture["files"]
            .as_array()?
            .iter()
            .all(|file| string(file, "relPath").ends_with(".sql"))
    {
        return None;
    }
    #[cfg(feature = "native-analysis-preview")]
    let git = {
        // Use the very checkout bytes that supplied the model and SQL. The
        // clean Git reader checks conversion and tracks relation-only or
        // empty documents too. Never silently omit a declaration's source.
        let mut required: std::collections::BTreeMap<_, _> = inputs
            .versioned
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        if required.len() != inputs.versioned.len() {
            return None;
        }
        for document in documents {
            required.get(document["sourceRefs"][0]["file"].as_str()?)?;
        }
        for file in capture["files"].as_array()? {
            let path = file["relPath"].as_str()?;
            if required.insert(path, file["content"].as_str()?).is_some() {
                return None;
            }
        }
        let state =
            semctx_verification_state_native::capture_clean_git_inputs(root, required).ok()?;
        (state, Vec::new())
    };
    Some((git, capture))
}

#[cfg(any(
    all(unix, feature = "unix-mcp-step-authorization-proof"),
    all(windows, feature = "windows-mcp-step-authorization-proof")
))]
pub(crate) mod authored_attestation;

fn baseline_missing(root: &Path) -> bool {
    root.join(".semctx/verification-state.json")
        .symlink_metadata()
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

pub(crate) fn require_committed_source(
    root: &Path,
    head: &str,
    path: &str,
    source: &str,
) -> Option<()> {
    let canonical = root.canonicalize().ok()?;
    let top = semctx_git_observation::git_object_output(
        &canonical,
        &["rev-parse", "--show-toplevel"],
        4096,
    )
    .ok()?;
    if !top.status.success() || !top.stderr.is_empty() {
        return None;
    }
    let top_path = std::str::from_utf8(&top.stdout)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    if Path::new(top_path).canonicalize().ok()? != canonical {
        return None;
    }
    let output = semctx_git_observation::git_object_output(
        &canonical,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "-r",
            "-z",
            "--full-tree",
            head,
            "--",
            path,
        ],
        512,
    )
    .ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }
    let record = std::str::from_utf8(&output.stdout)
        .ok()?
        .strip_suffix('\0')?;
    let (header, listed_path) = record.split_once('\t')?;
    let fields = header.split(' ').collect::<Vec<_>>();
    let [mode, "blob", object] = fields.as_slice() else {
        return None;
    };
    if listed_path != path
        || !matches!(*mode, "100644" | "100755")
        || object.len() != head.len()
        || !object
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let bytes = semctx_git_observation::read_local_git_blob(root, object, source.len() + 1).ok()?;
    (bytes == source.as_bytes()).then_some(())
}

fn bounded_change_id(raw: &str) -> Option<String> {
    let edge = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let valid = |part: &str| {
        part.bytes().next().is_some_and(edge)
            && part.bytes().last().is_some_and(edge)
            && part.bytes().all(|byte| edge(byte) || byte == b'-')
    };
    if let Some(body) = raw.strip_prefix("change.") {
        return body.split('.').all(valid).then(|| raw.to_owned());
    }
    let kind = raw.split_once('.').map(|(prefix, _)| prefix);
    if matches!(
        kind,
        Some("goal" | "invariant" | "decision" | "assumption" | "evidence" | "proof" | "unknown")
    ) {
        return None;
    }
    raw.split('.').all(valid).then(|| format!("change.{raw}"))
}

fn admitted_semantics(
    observed: &ObservedModel,
    id: &str,
    lifecycle: &str,
) -> Option<(Value, Value)> {
    if observed.inputs.active.is_some() != (lifecycle == "active") {
        return None;
    }
    let mut declarations = Vec::new();
    for (name, source) in &observed.inputs.versioned {
        declarations.extend(parse_document(name, source)?);
    }
    let mut evidence = None;
    let mut change = None;
    for (is_change, item) in declarations {
        match (is_change, item["kind"].as_str()) {
            (true, _) if change.is_none() => change = Some(item),
            (false, Some("evidence")) if evidence.is_none() => evidence = Some(item),
            _ => return None,
        }
    }
    let evidence = evidence?;
    let change = change?;
    let mut selected = observed.model.changes.get(id)?.clone();
    let mut comparable = change.clone();
    selected.as_object_mut()?.shift_remove("sourceRefs");
    comparable.as_object_mut()?.shift_remove("sourceRefs");
    if selected != comparable
        || change["lifecycle"] != lifecycle
        || change["requiresEvidence"] != json!([evidence["id"]])
        || !matches!(evidence["status"].as_str(), Some("tested" | "proposed"))
        || !string(&evidence, "id").starts_with("evidence.")
        || [
            "serves",
            "preserves",
            "openUnknowns",
            "repositoryLinks",
            "tags",
        ]
        .iter()
        .any(|key| values(&change, key).next().is_some())
        || ["relations", "repositoryLinks", "tags"]
            .iter()
            .any(|key| values(&evidence, key).next().is_some())
    {
        return None;
    }
    Some((
        json!({"nodes":[evidence],"changes":[change],"refinementRelations":[]}),
        evidence,
    ))
}

#[path = "reconciliation.rs"]
pub(crate) mod reconciliation;
