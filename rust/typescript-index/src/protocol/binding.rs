//! Independent checks for the ordinary, text-only private compiler request.
//! This path cannot issue a qualification receipt.
use super::{Result, bytes_id};
use crate::{CapturedSources, text};
use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const KINDS: &[&str] = &[
    "node:repository",
    "node:module",
    "node:test",
    "node:function",
    "node:class",
    "node:interface",
    "node:type",
    "node:enum",
    "node:capability",
    "node:invariant",
    "node:contract",
    "node:risk",
    "node:bounded_context",
    "edge:belongs_to",
    "edge:declares",
    "edge:imports",
    "edge:calls",
    "edge:tested_by",
    "edge:covers",
    "edge:implements_capability",
    "edge:constrained_by",
    "edge:related_to",
];

fn relative(path: &str, root: &Path) -> Result<String> {
    Ok(Path::new(path)
        .strip_prefix(root)
        .map_err(|e| e.to_string())?
        .to_str()
        .ok_or("invalid compiler path")?
        .replace('\\', "/"))
}

fn logical_files<'a>(
    files: impl Iterator<Item = (&'a String, &'a str)>,
    root: &Path,
    domain: &str,
    sensitive: bool,
) -> Result<Vec<Value>> {
    let mut entries = BTreeMap::new();
    for (path, content) in files {
        let path = relative(path, root)?;
        let key = if sensitive { path } else { path.to_lowercase() };
        let loc = json!({"domain":domain,"path":key});
        let order = canonical_json(&loc)?;
        let record = if domain == "sdk" {
            json!({"location":loc,"text":content})
        } else {
            json!({"location":loc,"representation":"text","text":content})
        };
        if entries.insert(order, record).is_some() {
            return Err("duplicate compiler input".into());
        }
    }
    Ok(entries.into_values().collect())
}

fn check_inputs(
    batch: &Value,
    capture: &CapturedSources,
    sdk: &Value,
    subjects: &Value,
) -> Result<()> {
    let sensitive = capture.case_sensitive;
    let project = logical_files(
        capture.files.iter().map(|(k, v)| (k, v.as_str())),
        capture.root(),
        "repository",
        sensitive,
    )?;
    let libraries = sdk["files"].as_object().ok_or("missing SDK files")?;
    let texts = libraries
        .iter()
        .map(|(k, v)| v.as_str().map(|s| (k, s)).ok_or("invalid SDK source"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let libs = logical_files(texts.into_iter(), Path::new("/sdk/lib"), "sdk", sensitive)?;
    let input = digest_canonical(&json!({"domain":"T00-logical-input-v2","project":project,
        "sdk":{"domain":"T00-logical-sdk-v2","version":sdk["version"],"archive_sha256":sdk["archive_sha256"],"files":libs}}))?;
    let id = digest_canonical(
        &json!({"domain":"T00-logical-capture-v2","repository_root":"T00_REPOSITORY_ROOT","case_sensitive":sensitive,"project":project}),
    )?;
    let snapshot = digest_canonical(
        &json!({"domain":"T00-captured-snapshot-v2","input_manifest_id":input,"capture_id":id}),
    )?;
    let scope = digest_canonical(
        &json!({"profile":"ordinary","repository_root":capture.root(),"sdk_directory":"/sdk/lib","retained":true,"effective_options":capture.options,"subjects":subjects}),
    )?;
    if batch["input_manifest_id"] != input
        || batch["capture_id"] != id
        || batch["snapshot_id"] != snapshot
        || batch["scope_id"] != scope
    {
        return Err("unbound native request, snapshot or scope".into());
    }
    let mut unread = capture
        .roots
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    for read in batch["input_observations"]
        .as_array()
        .ok_or("missing compiler reads")?
    {
        if read["context"] != "captured-filesystem" || !read["found"].is_boolean() {
            return Err("unknown input observation".into());
        }
        let path = text(read, "path")?;
        match text(read, "operation")? {
            "read_file" if read["found"] == true => {
                let content = match capture.files.get(path) {
                    Some(value) => {
                        unread.remove(path);
                        value.as_str()
                    }
                    None => libraries
                        .get(path)
                        .and_then(Value::as_str)
                        .ok_or("read outside native capture")?,
                };
                if read["content_id"] != bytes_id(content) {
                    return Err("compiler read different input bytes".into());
                }
            }
            "read_file" | "file_exists" | "configuration_discovery_file_exists"
                if read["content_id"].is_null()
                    && read["found"]
                        == (capture.files.contains_key(path) || libraries.contains_key(path)) => {}
            "directory_exists" | "directory_entries" | "realpath" | "stat"
                if read["content_id"].is_null() => {}
            "case_sensitive" if read["found"] == sensitive && path.is_empty() => {}
            "captured_cwd" if read["found"] == true && Path::new(path) == capture.root() => {}
            _ => return Err("inconsistent compiler observation".into()),
        }
    }
    if !unread.is_empty() {
        return Err("compiler did not read every selected input".into());
    }
    Ok(())
}

fn shared_marker(node: &Value, entries: &Value, owner: &str, subjects: &Value) -> Result<()> {
    let rows = entries.as_array().ok_or("invalid marker occurrences")?;
    let evidence = node["evidence"]
        .as_array()
        .ok_or("missing marker evidence")?;
    if !matches!(
        text(node, "kind")?,
        "bounded_context" | "invariant" | "risk" | "contract" | "capability"
    ) || node.get("filePath").is_some()
        || rows.len() < 2
        || rows.len() != evidence.len()
        || evidence[0]["filePath"] != owner
    {
        return Err("unbound shared marker".into());
    }
    // A marker may annotate several symbols in one source. Require an
    // exact, one-to-one match between the recorded occurrences and graph
    // evidence, not merely a match on the file that contains them.
    let mut positions = BTreeMap::new();
    for item in evidence {
        let path = text(item, "filePath")?;
        let line = item["startLine"].as_u64().unwrap_or_default();
        if line == 0 || positions.insert((path, line), item).is_some() {
            return Err("invalid or duplicate shared marker position".into());
        }
    }
    let mut statements = BTreeSet::new();
    for row in rows {
        let source = &row["evidence"];
        let path = text(source, "filePath")?;
        let line = source["startLine"].as_u64().unwrap_or_default();
        if row["kind"] != node["kind"]
            || row["name"] != node["name"]
            || subjects.get(path).is_none()
            || source["sourceKind"] != "code"
            || positions.remove(&(path, line)) != Some(source)
        {
            return Err("inconsistent shared marker evidence".into());
        }
        if let Some(statement) = row.get("statement") {
            statements.insert(statement.as_str().ok_or("invalid marker statement")?);
        }
    }
    let divergent = node["tags"]
        .as_array()
        .is_some_and(|tags| tags.iter().any(|tag| tag == "statement-divergent"));
    let merged = node["metadata"].get("statement");
    if divergent != (statements.len() > 1)
        || (statements.len() == 1 && merged.and_then(Value::as_str) != statements.first().copied())
        || (statements.len() != 1 && merged.is_some())
    {
        return Err("shared marker statements do not match the merged graph".into());
    }
    Ok(())
}

fn check_facts(batch: &Value, subjects: &Value) -> Result<()> {
    let facts = batch["facts"].as_array().ok_or("missing native facts")?;
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut modules = BTreeSet::new();
    let mut markers = BTreeSet::new();
    for fact in facts {
        let owner = text(fact, "subject_id")?;
        let source = subjects.get(owner).ok_or("foreign native fact owner")?;
        let payload = &fact["payload"];
        let kind = text(payload, "kind")?;
        let record = text(fact, "record")?;
        let key = format!("{record}:{kind}");
        if fact["fact_kind"] != key || !KINDS.contains(&key.as_str()) {
            return Err("unrecognized native fact".into());
        }
        if record == "node"
            && let Some(entries) = batch["index_markers"].get(text(payload, "id")?)
        {
            if fact["path"] != owner || !markers.insert(text(payload, "id")?) {
                return Err("ambiguous shared marker owner".into());
            }
            shared_marker(payload, entries, owner, subjects)?;
        } else if kind != "repository"
            && (fact["path"] != owner
                || payload["evidence"].as_array().is_none_or(|entries| {
                    entries.is_empty() || entries.iter().any(|entry| entry["filePath"] != owner)
                }))
        {
            return Err("native evidence outside selected subject".into());
        }
        match record {
            "node" if fact["id"] == payload["id"] => {
                if matches!(kind, "module" | "test") {
                    let expected = if source["role"] == "test" {
                        "test"
                    } else {
                        "module"
                    };
                    if kind != expected || payload["filePath"] != owner || !modules.insert(owner) {
                        return Err("misattributed native module".into());
                    }
                }
                nodes.push(payload);
            }
            "edge" if fact["from"] == payload["from"] && fact["to"] == payload["to"] => {
                edges.push(payload)
            }
            _ => return Err("inconsistent native fact record".into()),
        }
    }
    if batch
        .get("index_markers")
        .is_some_and(|m| m.as_object().is_none_or(|obj| obj.len() != markers.len()))
        || modules.len() != subjects.as_object().ok_or("invalid subject set")?.len()
        || batch["facts_id"] != digest_canonical(&batch["facts"])?
        || batch["graph_id"] != digest_canonical(&json!({"nodes":nodes,"edges":edges}))?
    {
        return Err("missing native module or inconsistent facts".into());
    }
    Ok(())
}

fn declaration_is_bound(outline: &Value, digest: &str, coverage: &[Value]) -> bool {
    let statement = |item: &Value| {
        item["kind"].is_string()
            && ["names", "exports"].iter().all(|key| {
                item[key]
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
    };
    outline["digest"] == digest
        && outline["statements"]
            .as_array()
            .is_some_and(|items| items.iter().all(statement))
        && coverage.len() == 1
        && coverage[0]["fact_kind"] == "declaration:top-level"
        && coverage[0]["complete"] == false
        && coverage[0]["negative_evidence_eligible"] == false
}

fn configuration_subject(path: &str) -> bool {
    [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"]
        .iter()
        .any(|suffix| path.ends_with(suffix))
}

fn configuration_limit_is_bound(limit: &Value, digest: &str, coverage: &[Value]) -> bool {
    let Some(reasons) = limit["reasons"].as_array() else {
        return false;
    };
    limit["digest"] == digest
        && (limit["nodeNextEdgesMatched"] == false
            || limit["nodeNextEdgesMatched"] == true
                && reasons.len() == 2
                && reasons.contains(&json!("SOURCE_CONFIGURATION_MODULE_UNSUPPORTED:NodeNext"))
                && reasons.contains(&json!(
                    "SOURCE_CONFIGURATION_RESOLUTION_UNSUPPORTED:NodeNext"
                )))
        && !reasons.is_empty()
        && reasons.iter().all(|r| {
            r.as_str().is_some_and(|s| {
                s.starts_with("SOURCE_CONFIGURATION_INVALID:")
                    || s.starts_with("SOURCE_CONFIGURATION_MODULE_UNSUPPORTED:")
                    || s.starts_with("SOURCE_CONFIGURATION_RESOLUTION_UNSUPPORTED:")
            })
        })
        && coverage.len() == 1
        && coverage[0]["fact_kind"] == "source:syntax-only"
        && coverage[0]["complete"] == false
        && coverage[0]["negative_evidence_eligible"] == false
}

fn validate_javascript_limits(limits: &Value, roots: &BTreeSet<String>, mixed: bool) -> Result<()> {
    let entries = limits
        .as_object()
        .ok_or("missing JavaScript limitation inventory")?;
    if entries.len() != roots.len() {
        return Err("unbound JavaScript limitation inventory".into());
    }
    for path in roots {
        let reasons = entries
            .get(path)
            .and_then(Value::as_array)
            .ok_or("missing JavaScript limitation entry")?;
        let mut last = None;
        for value in reasons {
            let reason = value.as_str().ok_or("invalid JavaScript limitation")?;
            let known = matches!(
                reason,
                "JAVASCRIPT_COMMONJS_UNSUPPORTED"
                    | "JAVASCRIPT_DEFAULT_EXPRESSION_UNSUPPORTED"
                    | "JAVASCRIPT_DYNAMIC_CALL_UNSUPPORTED"
                    | "JAVASCRIPT_DYNAMIC_EVALUATION_UNSUPPORTED"
                    | "JAVASCRIPT_DYNAMIC_IMPORT_UNSUPPORTED"
                    | "JAVASCRIPT_DYNAMIC_SCOPE_UNSUPPORTED"
                    | "JAVASCRIPT_EXPORTED_DESTRUCTURING_UNSUPPORTED"
                    | "JAVASCRIPT_JSDOC_IMPORT_UNSUPPORTED"
                    | "JAVASCRIPT_TAGGED_TEMPLATE_UNSUPPORTED"
                    | "SOURCE_COMMONJS_UNSUPPORTED"
                    | "SOURCE_DEFAULT_EXPRESSION_UNSUPPORTED"
                    | "SOURCE_DYNAMIC_CALL_UNSUPPORTED"
                    | "SOURCE_JSDOC_IMPORT_UNSUPPORTED"
                    | "SOURCE_TAGGED_TEMPLATE_UNSUPPORTED"
            ) || reason
                .strip_prefix("JAVASCRIPT_NATIVE_MODULE_MEMBER_UNSUPPORTED:")
                .is_some_and(|member| !member.is_empty())
                || mixed
                    && reason
                        .strip_prefix("JAVASCRIPT_IMPORT_UNRESOLVED:")
                        .is_some_and(|specifier| !specifier.is_empty());
            if !known || last.is_some_and(|previous| previous >= reason) {
                return Err("unknown, duplicate or unordered JavaScript limitation".into());
            }
            last = Some(reason);
        }
    }
    Ok(())
}

pub(super) fn validate(
    batch: &Value,
    capture: &CapturedSources,
    artifact: &str,
    sdk: &Value,
) -> Result<()> {
    // A recovered partial syntax tree cannot support a completed index.
    // Preserve the compiler's diagnostic and identify the affected file.
    if !capture.partial()
        && batch["terminal"] == "refused"
        && let Some(diagnostics) = batch["diagnostics"].as_array()
    {
        for diagnostic in diagnostics {
            let Some(code) = diagnostic["code"].as_str() else {
                continue;
            };
            if code.starts_with("SOURCE_PARSE_ERROR:")
                || code.starts_with("JAVASCRIPT_PARSE_ERROR:")
            {
                let path = text(diagnostic, "subject_id")?;
                return Err(format!(
                    "invalid source syntax in {path} ({code}). Correct the source and reindex."
                ));
            }
        }
    }
    let mut parse_failures = BTreeMap::new();
    if capture.partial() {
        for issue in batch["diagnostics"]
            .as_array()
            .ok_or("missing diagnostic ledger")?
        {
            let id = text(issue, "subject_id")?;
            let outcome = match text(issue, "code")? {
                code if code.starts_with("SOURCE_PARSE_ERROR:") => "failed",
                code if code.starts_with("SOURCE_CONFIGURATION_") && configuration_subject(id) => {
                    "failed"
                }
                _ => return Err("unsupported partial compiler diagnosis".into()),
            };
            if issue["code"] != issue["message"] {
                return Err("unsupported partial compiler diagnosis".into());
            }
            parse_failures.insert(id, outcome);
        }
    }
    let terminal = if parse_failures.is_empty() {
        "complete"
    } else {
        "refused"
    };
    let expected_id = if capture.partial() {
        "native-partial-preview"
    } else if capture.mixed() {
        "native-mixed-preview"
    } else {
        "native-ordinary-preview"
    };
    if batch["schema_version"] != 1
        || batch["case_id"] != expected_id
        || batch["request_id"] != batch["case_id"]
        || batch["producer_artifact_id"] != artifact
        || batch["profile"] != "ordinary"
        || batch["complete"] != true
        || batch["terminal"] != terminal
        || (!capture.partial() && batch["diagnostics"] != json!([]))
        || !batch["producer_claimed_ownership"].is_null()
    {
        return Err(format!(
            "incomplete or unsupported native batch: {}",
            batch["diagnostics"]
        ));
    }
    let mut expected = json!({});
    let mut declaration_inputs = BTreeMap::new();
    let mut limited_inputs = BTreeMap::new();
    let mut javascript_roots = BTreeSet::new();
    let limits = if capture.mixed() {
        Some(
            batch["configurationLimits"]
                .as_object()
                .ok_or("missing configuration observations")?,
        )
    } else {
        None
    };
    for path in &capture.roots {
        let name = relative(path, capture.root())?;
        let role = capture.roles.get(&name).copied().unwrap_or("source");
        if capture.multi_language()
            && matches!(
                name.rsplit_once('.').map(|(_, ext)| ext),
                Some("js" | "jsx" | "cjs" | "mjs")
            )
            && !parse_failures.contains_key(name.as_str())
            && (!limits.is_some_and(|items| items.contains_key(&name))
                || batch["configurationLimits"][&name]["nodeNextEdgesMatched"] == true)
        {
            javascript_roots.insert(name.clone());
        }
        if capture.multi_language()
            && [".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|s| name.ends_with(s))
            && !parse_failures.contains_key(name.as_str())
        {
            declaration_inputs.insert(
                name.clone(),
                bytes_id(capture.files.get(path).ok_or("missing declaration file")?),
            );
        } else if limits.is_some_and(|items| items.contains_key(&name)) {
            if !configuration_subject(&name) {
                return Err("unsupported limited source".into());
            }
            if batch["configurationLimits"][&name]["reasons"]
                .as_array()
                .is_some_and(|reasons| {
                    reasons
                        .iter()
                        .any(|r| r == "SOURCE_CONFIGURATION_OUTSIDE_REPOSITORY")
                })
            {
                return Err(format!("SOURCE_CONFIGURATION_OUTSIDE_REPOSITORY: {name}"));
            }
            limited_inputs.insert(
                name.clone(),
                bytes_id(capture.files.get(path).ok_or("missing configured source")?),
            );
        }
        expected[name] = json!({"selection":"selected","role":role});
    }
    if limits.is_some_and(|entries| entries.len() != limited_inputs.len()) {
        return Err("foreign configuration observation".into());
    }
    if capture.multi_language()
        && batch["declarations"]
            .as_object()
            .is_none_or(|m| m.len() != declaration_inputs.len())
    {
        return Err("unbound declaration inventory".into());
    }
    let mut seen = BTreeSet::new();
    for subject in batch["subjects"]
        .as_array()
        .ok_or("missing compiler subjects")?
    {
        let id = text(subject, "subject_id")?;
        let coverage = subject["coverage"]
            .as_array()
            .ok_or("missing subject coverage")?;
        if let Some(outcome) = parse_failures.remove(id) {
            if subject["selection"] != "selected"
                || subject["outcome"] != outcome
                || !coverage.is_empty()
                || expected.get(id).is_none()
                || !seen.insert(id)
            {
                return Err("inconsistent partial parse failure".into());
            }
            continue;
        }
        if let Some(digest) = limited_inputs.remove(id) {
            if !seen.insert(id)
                || subject["selection"] != "selected"
                || subject["outcome"] != "analyzed"
                || !configuration_limit_is_bound(
                    &batch["configurationLimits"][id],
                    &digest,
                    coverage,
                )
            {
                return Err("unbound configuration observation or overstated coverage".into());
            }
            continue;
        }
        if let Some(digest) = declaration_inputs.remove(id) {
            let outline = &batch["declarations"][id];
            if !seen.insert(id)
                || subject["selection"] != "selected"
                || subject["outcome"] != "analyzed"
                || !declaration_is_bound(outline, &digest, coverage)
            {
                return Err("unbound declaration outline or overstated coverage".into());
            }
            continue;
        }
        let kinds = coverage
            .iter()
            .map(|c| text(c, "fact_kind"))
            .collect::<Result<BTreeSet<_>>>()?;
        if expected.get(id).is_none()
            || !seen.insert(id)
            || subject["selection"] != "selected"
            || subject["outcome"] != "analyzed"
            || coverage.len() != KINDS.len()
            || !KINDS.iter().all(|k| kinds.contains(k))
            || coverage
                .iter()
                .any(|c| c["complete"] != true || c["negative_evidence_eligible"] != false)
        {
            return Err("inconsistent compiler subject coverage".into());
        }
    }
    if seen.len() != capture.roots.len()
        || !parse_failures.is_empty()
        || !declaration_inputs.is_empty()
        || !limited_inputs.is_empty()
    {
        return Err("missing native subject".into());
    }
    if capture.multi_language() {
        validate_javascript_limits(
            &batch["javascriptLimits"],
            &javascript_roots,
            capture.mixed(),
        )?;
    }
    check_facts(batch, &expected)?;
    check_inputs(batch, capture, sdk, &expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acquire::{normal_root, retain_discovery};
    use std::fs;

    #[test]
    fn javascript_diagnostics_are_bound_to_analyzed_roots_and_known_reasons() {
        let roots = BTreeSet::from(["a.js".to_string()]);
        let reason = "JAVASCRIPT_COMMONJS_UNSUPPORTED";
        for mixed in [true, false] {
            validate_javascript_limits(&json!({"a.js":[reason]}), &roots, mixed).unwrap();
            validate_javascript_limits(&json!({"a.js":[]}), &roots, mixed).unwrap();
            for bad in [
                json!(null),
                json!({}),
                json!({"a.js":[],"b.js":[]}),
                json!({"b.js":[]}),
                json!({"a.js":null}),
                json!({"a.js":[23]}),
                json!({"a.js":["UNKNOWN"]}),
                json!({"a.js":["JAVASCRIPT_IMPORT_UNRESOLVED:"]}),
                json!({"a.js":[reason,reason]}),
                json!({"a.js":["SOURCE_COMMONJS_UNSUPPORTED",reason]}),
            ] {
                assert!(validate_javascript_limits(&bad, &roots, mixed).is_err());
            }
        }
    }

    fn sample() -> (CapturedSources, Value, Value) {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        fs::write(root.join("a.ts"), "export const a=1;").unwrap();
        let discovery = json!({"candidates":[{"relPath":"a.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"}],
            "files":[{"relPath":"a.ts","role":"source","content":"export const a=1;"}]});
        let capture =
            retain_discovery(&root, &json!({"repositoryRoot":root}), &discovery, true).unwrap();
        let sdk = json!({"version":"5.9.3","archive_sha256":"test","files":{"/sdk/lib/lib.d.ts":"declare const x: number;"}});
        let project = json!([{"location":{"domain":"repository","path":"a.ts"},"representation":"text","text":"export const a=1;"}]);
        let input=digest_canonical(&json!({"domain":"T00-logical-input-v2","project":project,"sdk":{"domain":"T00-logical-sdk-v2",
            "version":"5.9.3","archive_sha256":"test","files":[{"location":{"domain":"sdk","path":"lib.d.ts"},"text":"declare const x: number;"}]}})).unwrap();
        let id=digest_canonical(&json!({"domain":"T00-logical-capture-v2","repository_root":"T00_REPOSITORY_ROOT","case_sensitive":true,"project":project})).unwrap();
        let snapshot = digest_canonical(
            &json!({"domain":"T00-captured-snapshot-v2","input_manifest_id":input,"capture_id":id}),
        )
        .unwrap();
        let scope=digest_canonical(&json!({"profile":"ordinary","repository_root":root,"sdk_directory":"/sdk/lib","retained":true,
            "effective_options":capture.options,"subjects":{"a.ts":{"role":"source","selection":"selected"}}})).unwrap();
        let module = json!({"id":"mod:a.ts","filePath":"a.ts","kind":"module","evidence":[{"filePath":"a.ts"}]});
        let facts = json!([{"record":"node","subject_id":"a.ts","path":"a.ts","id":"mod:a.ts","fact_kind":"node:module","payload":module}]);
        let coverage = KINDS
            .iter()
            .map(
                |kind| json!({"fact_kind":kind,"complete":true,"negative_evidence_eligible":false}),
            )
            .collect::<Vec<_>>();
        let batch = json!({"schema_version":1,"case_id":"native-ordinary-preview","request_id":"native-ordinary-preview",
            "complete":true,"profile":"ordinary","terminal":"complete","producer_artifact_id":"compiler","diagnostics":[],
            "subjects":[{"subject_id":"a.ts","selection":"selected","outcome":"analyzed","coverage":coverage}],
            "input_manifest_id":input,"capture_id":id,"snapshot_id":snapshot,"scope_id":scope,"facts":facts,
            "facts_id":digest_canonical(&facts).unwrap(),"graph_id":digest_canonical(&json!({"nodes":[module],"edges":[]})).unwrap(),
            "input_observations":[{"context":"captured-filesystem","operation":"read_file","path":capture.roots[0],"found":true,"content_id":bytes_id("export const a=1;")},
            {"context":"captured-filesystem","operation":"read_file","path":"/sdk/lib/lib.d.ts","found":true,"content_id":bytes_id("declare const x: number;")}]});
        (capture, sdk, batch)
    }

    #[test]
    fn missing_configuration_cannot_establish_complete_coverage() {
        let mut limit = json!({"digest":"sha256:a","reasons":["SOURCE_CONFIGURATION_INVALID:5083:missing"],"nodeNextEdgesMatched":false});
        let mut coverage = [
            json!({"fact_kind":"source:syntax-only","complete":false,"negative_evidence_eligible":false}),
        ];
        assert!(configuration_limit_is_bound(&limit, "sha256:a", &coverage));
        assert!(!configuration_limit_is_bound(&limit, "sha256:b", &coverage));
        coverage[0]["complete"] = json!(true);
        assert!(!configuration_limit_is_bound(&limit, "sha256:a", &coverage));
        coverage[0]["complete"] = json!(false);
        limit["reasons"] = json!(["SOURCE_PARSE_ERROR:1003:invalid"]);
        assert!(!configuration_limit_is_bound(&limit, "sha256:a", &coverage));
    }

    #[test]
    fn declaration_requires_structural_coverage_and_same_bytes() {
        let value = json!({"digest":"sha256:a","statements":[{"kind":"interface","names":["Value"],"exports":["Value"]}]});
        let coverage = [
            json!({"fact_kind":"declaration:top-level","complete":false,"negative_evidence_eligible":false}),
        ];
        assert!(declaration_is_bound(&value, "sha256:a", &coverage));
        assert!(!declaration_is_bound(&value, "sha256:b", &coverage));
        assert!(!declaration_is_bound(&value, "sha256:a", &[]));
        for field in ["complete", "negative_evidence_eligible"] {
            let mut altered = coverage.clone();
            altered[0][field] = json!(true);
            assert!(!declaration_is_bound(&value, "sha256:a", &altered));
        }
        let mut malformed = value.clone();
        malformed["statements"][0]["exports"] = json!([42]);
        assert!(!declaration_is_bound(&malformed, "sha256:a", &coverage));
    }

    #[test]
    fn shared_statements_require_distinct_selected_evidence_and_preserve_disagreement() {
        let subjects = json!({"a.ts":{}, "b.ts":{}});
        let a = json!({"sourceKind":"code","filePath":"a.ts","startLine":1});
        let b = json!({"sourceKind":"code","filePath":"b.ts","startLine":3});
        let node = json!({"kind":"invariant","id":"inv:limit","name":"limit","evidence":[a,b],
            "tags":["from-code","statement-divergent"],"metadata":{}});
        let entries = json!([{"kind":"invariant","name":"limit","statement":"first","evidence":a},
            {"kind":"invariant","name":"limit","statement":"second","evidence":b}]);
        let check = |items: &Value| shared_marker(&node, items, "a.ts", &subjects);
        check(&entries).unwrap();
        let mut local = entries.clone();
        let mut merged = node.clone();
        local[1]["evidence"]["filePath"] = json!("a.ts");
        merged["evidence"][1] = local[1]["evidence"].clone();
        shared_marker(&merged, &local, "a.ts", &subjects).unwrap();
        let mut duplicate = local.clone();
        duplicate[1]["evidence"] = duplicate[0]["evidence"].clone();
        assert!(shared_marker(&merged, &duplicate, "a.ts", &subjects).is_err());
        merged["evidence"][1] = merged["evidence"][0].clone();
        assert!(shared_marker(&merged, &duplicate, "a.ts", &subjects).is_err());
        assert!(shared_marker(&node, &entries, "a.ts", &json!({"a.ts":{}})).is_err());
        assert!(shared_marker(&node, &entries, "b.ts", &subjects).is_err());
        for (pointer, value) in [
            ("/1/evidence/filePath", json!("a.ts")),
            ("/1/evidence/startLine", json!(4)),
            ("/1/name", json!("other")),
            ("/1/statement", json!("first")),
            ("/0/kind", json!("module")),
        ] {
            let mut altered = entries.clone();
            *altered.pointer_mut(pointer).unwrap() = value;
            assert!(check(&altered).is_err(), "{pointer}");
        }
    }

    #[test]
    fn rejects_drift_across_every_compiler_binding() {
        let (capture, sdk, batch) = sample();
        validate(&batch, &capture, "compiler", &sdk).unwrap();
        for pointer in [
            "/facts_id",
            "/graph_id",
            "/input_manifest_id",
            "/scope_id",
            "/snapshot_id",
            "/capture_id",
            "/case_id",
            "/request_id",
            "/producer_artifact_id",
            "/terminal",
            "/subjects/0/selection",
            "/subjects/0/outcome",
            "/subjects/0/subject_id",
            "/subjects/0/coverage/0/fact_kind",
            "/input_observations/0/content_id",
            "/input_observations/1/content_id",
            "/input_observations/1/path",
        ] {
            let mut changed = batch.clone();
            *changed.pointer_mut(pointer).unwrap() = json!("different");
            assert!(
                validate(&changed, &capture, "compiler", &sdk).is_err(),
                "{pointer}"
            );
        }
        let mut stale = sdk.clone();
        stale["files"]["/sdk/lib/lib.d.ts"] = json!("changed");
        assert!(validate(&batch, &capture, "compiler", &stale).is_err());
    }

    #[test]
    fn refuses_false_existence_observations() {
        let (capture, sdk, batch) = sample();
        for (operation, path, found) in [
            ("file_exists", "/missing.ts", true),
            (
                "configuration_discovery_file_exists",
                "/other/tsconfig.json",
                true,
            ),
            ("read_file", capture.roots[0].as_str(), false),
            ("read_file", "/sdk/lib/lib.d.ts", false),
        ] {
            let mut changed = batch.clone();
            changed["input_observations"].as_array_mut().unwrap().push(json!({
                "context":"captured-filesystem","operation":operation,"path":path,"found":found,"content_id":null
            }));
            assert!(
                validate(&changed, &capture, "compiler", &sdk).is_err(),
                "{operation}: {path}"
            );
        }
    }

    #[test]
    fn refuses_false_success_missing_coverage_and_partial_results() {
        let (capture, sdk, batch) = sample();
        for (path, value) in [
            (
                "/subjects/0/coverage/0/negative_evidence_eligible",
                json!(true),
            ),
            ("/subjects/0/coverage/0/complete", json!(false)),
            ("/subjects/0/coverage", json!([])),
            ("/subjects", json!([])),
            ("/diagnostics", json!([{"code":"unsupported"}])),
            ("/input_observations", json!([])),
            ("/complete", json!(false)),
            ("/terminal", json!("refused")),
        ] {
            let mut changed = batch.clone();
            *changed.pointer_mut(path).unwrap() = value;
            assert!(
                validate(&changed, &capture, "compiler", &sdk).is_err(),
                "{path}"
            );
        }
        let mut no_modules = batch;
        no_modules["facts"] = json!([]);
        no_modules["facts_id"] = json!(digest_canonical(&json!([])).unwrap());
        no_modules["graph_id"] = json!(digest_canonical(&json!({"nodes":[],"edges":[]})).unwrap());
        assert!(validate(&no_modules, &capture, "compiler", &sdk).is_err());
    }
}
