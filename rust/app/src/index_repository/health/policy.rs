use serde_json::{Value, json};

const TYPESCRIPT: &[&str] = &[
    "module",
    "test",
    "function",
    "class",
    "interface",
    "type",
    "enum",
    "migration",
    "capability",
    "invariant",
    "contract",
    "risk",
    "bounded_context",
    "belongs_to",
    "declares",
    "imports",
    "calls",
    "tested_by",
    "covers",
    "implements_capability",
    "constrained_by",
    "related_to",
];
const PYTHON: &[&str] = &[
    "module",
    "test",
    "function",
    "class",
    "capability",
    "invariant",
    "contract",
    "risk",
    "bounded_context",
    "belongs_to",
    "declares",
    "imports",
    "implements_capability",
    "constrained_by",
    "related_to",
];
// A replay of written declarations and their markers proves no resolved
// call, reference or test edge. Keep these profiles disjoint at admission.
const RUST_STRUCTURAL: &[&str] = &[
    "module",
    "test",
    "function",
    "type",
    "enum",
    "symbol",
    "capability",
    "invariant",
    "contract",
    "risk",
    "bounded_context",
    "belongs_to",
    "declares",
    "implements_capability",
    "constrained_by",
    "related_to",
    "imports",
];
const RUST_NAVIGATION: &[&str] = &["references", "calls", "tested_by", "covers"];
const MARKDOWN: &[&str] = &[
    "document",
    "capability",
    "invariant",
    "decision",
    "bounded_context",
    "belongs_to",
    "documents",
    "decides",
    "contradicts",
];
const SQL: &[&str] = &["migration", "invariant", "belongs_to", "related_to"];

struct AuthorityRegistration {
    config_versions: &'static [u64],
    language: &'static str,
    dialect_versions: &'static [Option<&'static str>],
    fact_kinds: &'static [&'static str],
}

#[cfg(not(feature = "native-analysis-preview"))]
const AUTHORITY_REGISTRATIONS: &[AuthorityRegistration] = &[
    AuthorityRegistration {
        config_versions: &[2],
        language: "rust",
        dialect_versions: &[Some("2018"), Some("2021"), Some("2024")],
        fact_kinds: RUST_STRUCTURAL,
    },
    AuthorityRegistration {
        config_versions: &[2],
        language: "rust",
        dialect_versions: &[Some("2018"), Some("2021"), Some("2024")],
        fact_kinds: RUST_NAVIGATION,
    },
    AuthorityRegistration {
        config_versions: &[1, 2],
        language: "typescript",
        dialect_versions: &[Some("5.9.3")],
        fact_kinds: TYPESCRIPT,
    },
    AuthorityRegistration {
        config_versions: &[2],
        language: "javascript",
        dialect_versions: &[Some("5.9.3")],
        fact_kinds: TYPESCRIPT,
    },
    AuthorityRegistration {
        config_versions: &[2],
        language: "python",
        dialect_versions: &[Some("<=3.12")],
        fact_kinds: PYTHON,
    },
    AuthorityRegistration {
        config_versions: &[1, 2],
        language: "markdown",
        dialect_versions: &[None],
        fact_kinds: MARKDOWN,
    },
    AuthorityRegistration {
        config_versions: &[1, 2],
        language: "sql",
        dialect_versions: &[None],
        fact_kinds: SQL,
    },
];

#[cfg(feature = "native-analysis-preview")]
const AUTHORITY_REGISTRATIONS: &[AuthorityRegistration] = &[
    AuthorityRegistration {
        config_versions: &[2],
        language: "rust",
        dialect_versions: &[Some("2018"), Some("2021"), Some("2024")],
        fact_kinds: RUST_STRUCTURAL,
    },
    AuthorityRegistration {
        config_versions: &[1, 2],
        language: "typescript",
        dialect_versions: &[Some("7.1.0-dev")],
        fact_kinds: TYPESCRIPT,
    },
    AuthorityRegistration {
        config_versions: &[2],
        language: "javascript",
        dialect_versions: &[Some("7.1.0-dev")],
        fact_kinds: TYPESCRIPT,
    },
    AuthorityRegistration {
        config_versions: &[2],
        language: "python",
        dialect_versions: &[Some("<=3.12")],
        fact_kinds: PYTHON,
    },
    AuthorityRegistration {
        config_versions: &[1, 2],
        language: "markdown",
        dialect_versions: &[None],
        fact_kinds: MARKDOWN,
    },
    AuthorityRegistration {
        config_versions: &[1, 2],
        language: "sql",
        dialect_versions: &[None],
        fact_kinds: SQL,
    },
];

pub(super) fn is_operation_admitted(
    config_version: &Value,
    task: &str,
    operation: &str,
    scope: &Value,
    kind: &str,
) -> bool {
    if task != "verify" || operation != "change" {
        return false;
    }
    let Some(version) = config_version.as_u64() else {
        return false;
    };
    let Some(language) = scope["language"].as_str() else {
        return false;
    };
    let dialect = match scope.get("dialectVersion") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => return false,
    };
    AUTHORITY_REGISTRATIONS.iter().any(|entry| {
        entry.config_versions.contains(&version)
            && entry.language == language
            && entry.dialect_versions.contains(&dialect)
            && entry.fact_kinds.contains(&kind)
    })
}

pub(super) struct Evidence {
    pub(super) binding: bool,
    #[cfg(feature = "native-analysis-preview")]
    native: Option<NativeReplay>,
}

#[cfg(feature = "native-analysis-preview")]
enum NativeReplay {
    Compiler {
        config_version: u64,
        version: String,
    },
    AuthoredSql,
}

#[cfg(feature = "native-analysis-preview")]
impl NativeReplay {
    // Nothing claimed by a stored producer suffices. Regenerate the whole
    // snapshot from this build's pinned compiler, including the read ledger.
    fn reproduce(
        plane: &Value,
        observed: &super::status::ObservedStatus,
        config: &Value,
        allow_working_tree: bool,
    ) -> Option<Self> {
        use semctx_canonical::digest_canonical;
        let status = &observed.report;
        let config_version = config["version"].as_u64()?;
        let seal = &status["freshnessSeal"];
        // DIRTY_KNOWN describes the *same* captured working tree, not
        // arbitrary changes since indexing. Range verification has its own
        // checkout proof and never inherits working-tree eligibility.
        let exact_edit = allow_working_tree
            && status["verdict"] == "DIRTY_KNOWN"
            && status["reasons"] == json!(["WORKING_TREE_DIRTY"])
            && seal["workingDiffHash"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && seal["workingDiffHash"] == seal["indexedWorkingDiffHash"];
        if !matches!(config_version, 1 | 2)
            || (config_version == 2 && config["selectionMode"] != "globs-v1")
            || (config_version == 1 && config.get("selectionMode").is_some())
            || config.get("analysisProfile").is_some()
            || status["verdict"] != "FRESH" && !exact_edit
            || status["canRunHighRiskControl"] != true
        {
            return None;
        }
        let head = seal["indexedHeadCommit"].as_str()?;
        if seal["headAtCapture"] != head || seal["indexedAt"] != plane["capturedAt"] {
            return None;
        }
        use super::status::LiveCapture;
        let captured = match observed.capture.as_ref()? {
            LiveCapture::AuthoredSql(sql) => {
                return (status["verdict"] == "FRESH" && sql.matches(plane, config, seal))
                    .then_some(Self::AuthoredSql);
            }
            LiveCapture::Compiler { inputs, .. } => inputs,
        };
        let engine = super::super::backend::pinned().ok()?;
        // A stored hash cannot substitute for a live capture. Use the one
        // taken for this status, then replay all sources with the pinned engine.
        if captured.request["config"] != *config
            || captured.manifest["config"] != *config
            || seal["analysisInputHash"] != captured.input_hash
            || seal["indexedAnalysisInputHash"] != captured.input_hash
            || captured.request["nativePreview"] != captured.manifest["nativePreview"]
            || captured.manifest["nativePreview"]["compiler"] != engine.identity()
        {
            return None;
        }
        let current = engine.extract(&captured.request).ok()?;
        let reproduced = semctx_index_publication::prepare_plane_a_with_head(
            &current.rows,
            &current.sidecar,
            &current.workspace,
            &json!(current.references),
            plane["capturedAt"].as_str()?,
            Some(head),
        )
        .ok()?;
        if reproduced.snapshot_hash != digest_canonical(plane).ok()?
            || seal["planeAIndexSnapshotHash"] != reproduced.snapshot_hash
            || seal["indexedPlaneAIndexSnapshotHash"] != reproduced.snapshot_hash
            || seal["repositoryGraphHash"] != reproduced.graph_hash
            || seal["indexedRepositoryGraphHash"] != reproduced.graph_hash
        {
            return None;
        }
        Some(Self::Compiler {
            config_version,
            version: format!("7.1.0-dev/{}", engine.identity()),
        })
    }
}

impl Evidence {
    #[cfg(feature = "native-analysis-preview")]
    pub(super) fn reproduced(&self) -> bool {
        self.binding && self.native.is_some()
    }

    #[cfg(feature = "native-analysis-preview")]
    pub(super) fn reproduced_by_compiler(&self) -> bool {
        self.binding && matches!(self.native, Some(NativeReplay::Compiler { .. }))
    }

    pub(super) fn for_snapshot(
        binding: bool,
        _plane: &Value,
        _observed: &super::status::ObservedStatus,
        _config: &Value,
        #[cfg(feature = "native-analysis-preview")] allow_working_tree: bool,
    ) -> Self {
        Self {
            binding,
            #[cfg(feature = "native-analysis-preview")]
            native: if binding {
                NativeReplay::reproduce(_plane, _observed, _config, allow_working_tree)
            } else {
                None
            },
        }
    }

    pub(super) fn admitted(&self, version: &Value, scope: &Value, kind: &str) -> bool {
        #[cfg(feature = "native-analysis-preview")]
        match &self.native {
            Some(NativeReplay::AuthoredSql) => {
                return self.binding
                    && version == 1
                    && scope["language"] == "sql"
                    && scope["dialectVersion"].is_null()
                    && SQL.contains(&kind);
            }
            Some(NativeReplay::Compiler { config_version, .. })
                if self.binding && version == *config_version => {}
            _ => return false,
        }
        let dialect = &scope["dialectVersion"];
        #[cfg(feature = "native-analysis-preview")]
        if matches!(version.as_u64(), Some(1 | 2))
            && matches!(
                scope["language"].as_str(),
                Some("javascript" | "typescript")
            )
        {
            return (version == 2 || scope["language"] == "typescript")
                && dialect == "7.1.0-dev"
                && TYPESCRIPT.contains(&kind);
        }
        if version != 1 && version != 2 {
            return false;
        }
        match scope["language"].as_str() {
            Some("typescript") => dialect == "5.9.3" && TYPESCRIPT.contains(&kind),
            Some("javascript") => version == 2 && dialect == "5.9.3" && TYPESCRIPT.contains(&kind),
            Some("python") => version == 2 && dialect == "<=3.12" && PYTHON.contains(&kind),
            Some("rust") => {
                version == 2
                    && matches!(dialect.as_str(), Some("2018" | "2021" | "2024"))
                    && (RUST_STRUCTURAL.contains(&kind)
                        || (!cfg!(feature = "native-analysis-preview")
                            && RUST_NAVIGATION.contains(&kind)))
            }
            Some("markdown") => dialect.is_null() && MARKDOWN.contains(&kind),
            Some("sql") => dialect.is_null() && SQL.contains(&kind),
            _ => false,
        }
    }

    pub(super) fn requirement(
        &self,
        version: &Value,
        config_digest: &str,
        scope: &Value,
        kind: &str,
        completeness: &Value,
    ) -> Option<Value> {
        if !self.admitted(version, scope, kind) {
            return None;
        }
        #[cfg(feature = "native-analysis-preview")]
        if self.reproduced()
            && version == 2
            && matches!(scope["language"].as_str(), Some("python" | "rust"))
        {
            let (identity, resolution) = match scope["language"].as_str()? {
                "python"
                    if matches!(completeness.as_str(), Some("partial" | "producer-declared")) =>
                {
                    (
                        "@semantic-context/python-extract/experimental-native",
                        "python-static-local-imports-v1",
                    )
                }
                "rust" if completeness == "partial" => (
                    "@semantic-context/rust-extract/experimental-native",
                    "rust-structural-v1",
                ),
                _ => return None,
            };
            let schema =
                json!({"schemaVersion":1,"facts":["node","edge"],"evidence":"source-lines-v1"});
            return Some(json!({
                "language":scope["language"],"dialectVersion":scope["dialectVersion"],
                "producer":{"identity":identity,"version":env!("CARGO_PKG_VERSION")},
                "producerConfigurationDigest":config_digest,
                "factSchemaDigest":semctx_canonical::digest_canonical(&schema).ok()?,
                "evidenceContract":"source-lines-v1","resolutionSemantics":resolution,
                "soundnessClaim":"best-effort-static","completenessClaim":completeness
            }));
        }
        #[cfg(feature = "native-analysis-preview")]
        if matches!(self.native, Some(NativeReplay::Compiler { .. }))
            && matches!(scope["language"].as_str(), Some("markdown" | "sql"))
        {
            if completeness != "producer-declared" {
                return None;
            }
            let language = scope["language"].as_str()?;
            let schema =
                json!({"schemaVersion":1,"facts":["node","edge"],"evidence":"source-lines-v1"});
            return Some(json!({
                "language":language,"dialectVersion":null,
                "producer":{"identity":format!("@semantic-context/{language}-index/experimental-native"),"version":env!("CARGO_PKG_VERSION")},
                "producerConfigurationDigest":config_digest,
                "factSchemaDigest":semctx_canonical::digest_canonical(&schema).ok()?,
                "evidenceContract":"source-lines-v1","resolutionSemantics":"structural-source-v1",
                "soundnessClaim":"best-effort-static","completenessClaim":"producer-declared"
            }));
        }
        #[cfg(feature = "native-analysis-preview")]
        if let Some(NativeReplay::Compiler {
            version: producer_version,
            ..
        }) = &self.native
            && matches!(
                scope["language"].as_str(),
                Some("javascript" | "typescript")
            )
        {
            if completeness != "producer-declared" {
                return None;
            }
            let schema =
                json!({"schemaVersion":1,"facts":["node","edge"],"evidence":"source-lines-v1"});
            return Some(json!({
                "language":scope["language"],"dialectVersion":"7.1.0-dev",
                "producer":{"identity":"@semantic-context/ts-analyzer/experimental-native-r0","version":producer_version},
                "producerConfigurationDigest":config_digest,
                "factSchemaDigest":semctx_canonical::digest_canonical(&schema).ok()?,
                "evidenceContract":"source-lines-v1",
                "resolutionSemantics":if scope["language"]=="javascript" {"javascript-static-r0-v1"} else {"typescript-static-r0-v1"},
                "soundnessClaim":"best-effort-static","completenessClaim":"producer-declared"
            }));
        }
        let language = scope["language"].as_str()?;
        let (identity, resolution, claims): (&str, &str, &[&str]) = match language {
            "typescript" => (
                "@semantic-context/ts-analyzer",
                "typescript-static-v1",
                &["producer-declared"],
            ),
            "javascript" => (
                "@semantic-context/ts-analyzer/javascript",
                "javascript-static-esm-v1",
                &["producer-declared"],
            ),
            "python" => (
                "@semantic-context/python-analyzer",
                "python-static-local-imports-v1",
                &["producer-declared", "partial"],
            ),
            "rust" => (
                "@semantic-context/rust-analyzer",
                match kind {
                    "imports" => "rust-module-imports-partial-v1",
                    _ if RUST_NAVIGATION.contains(&kind) => "rust-navigation-test-v1",
                    _ => "rust-source-structure-v1",
                },
                &["partial"],
            ),
            "markdown" | "sql" => (
                "@semantic-context/ts-analyzer",
                "structural-source-v1",
                &["producer-declared"],
            ),
            _ => return None,
        };
        if !claims.contains(&completeness.as_str()?) {
            return None;
        }
        let mut schema =
            json!({"schemaVersion":1, "facts":["node", "edge"], "evidence":"source-lines-v1"});
        if version == 2 {
            schema["languages"] = json!(["typescript", "python", "rust", "markdown", "sql"]);
        }
        Some(json!({
            "language":scope["language"], "dialectVersion":scope["dialectVersion"],
            "producer":{"identity":identity, "version":"0.1.0"},
            "producerConfigurationDigest":config_digest,
            "factSchemaDigest":semctx_canonical::digest_canonical(&schema).ok()?,
            "evidenceContract":"source-lines-v1", "resolutionSemantics":resolution,
            "soundnessClaim":"best-effort-static", "completenessClaim":completeness,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_native_identity_never_grants_a_capability_by_itself() {
        let scope = json!({"language":"javascript","dialectVersion":"7.1.0-dev"});
        let plane = json!({"scope":scope,"producer":{"identity":"@semantic-context/ts-analyzer/experimental-native-r0"}});
        for (binding, status, mode) in [
            (false, "FRESH", "globs-v1"),
            (true, "STALE", "globs-v1"),
            (true, "FRESH", "qualified-static-v1"),
            (true, "FRESH", "globs-v1"),
        ] {
            let evidence = Evidence::for_snapshot(
                binding,
                &plane,
                &super::super::status::ObservedStatus {
                    report: json!({"verdict":status,"canRunHighRiskControl":true}),
                    semantic_input_hash: None,
                    #[cfg(feature = "native-analysis-preview")]
                    capture: None,
                },
                &json!({"version":2,"selectionMode":mode}),
                #[cfg(feature = "native-analysis-preview")]
                false,
            );
            assert!(!evidence.admitted(&json!(2), &scope, "function"));
        }
    }

    #[cfg(feature = "native-analysis-preview")]
    #[test]
    fn authored_migrations_never_grant_a_compiler_capability() {
        let evidence = Evidence {
            binding: true,
            native: Some(NativeReplay::AuthoredSql),
        };
        let requirement = |language: &str, version: u8, kind: &str, dialect: Value| {
            evidence.requirement(
                &json!(version),
                "config",
                &json!({"language":language,"dialectVersion":dialect}),
                kind,
                &json!("producer-declared"),
            )
        };
        let contract = requirement("sql", 1, "migration", Value::Null).unwrap();
        assert_eq!(
            contract["producer"]["identity"],
            "@semantic-context/ts-analyzer"
        );
        assert_eq!(contract["resolutionSemantics"], "structural-source-v1");
        assert!(requirement("sql", 2, "migration", Value::Null).is_none());
        assert!(requirement("sql", 1, "function", Value::Null).is_none());
        assert!(requirement("sql", 1, "migration", json!("7.1.0-dev")).is_none());
        assert!(requirement("typescript", 1, "function", json!("7.1.0-dev")).is_none());
        assert!(requirement("markdown", 1, "document", Value::Null).is_none());
    }

    #[cfg(feature = "native-analysis-preview")]
    #[test]
    fn v1_structural_capabilities_require_a_matching_native_replay() {
        for (language, kind) in [("markdown", "document"), ("sql", "migration")] {
            let scope = json!({"language":language,"dialectVersion":null});
            for version in [None, Some(2), Some(1)] {
                let evidence = Evidence {
                    binding: true,
                    native: version.map(|config_version| NativeReplay::Compiler {
                        config_version,
                        version: "pinned".into(),
                    }),
                };
                let expected = version == Some(1);
                assert_eq!(evidence.admitted(&json!(1), &scope, kind), expected);
                let profile = evidence.requirement(
                    &json!(1),
                    "config",
                    &scope,
                    kind,
                    &json!("producer-declared"),
                );
                assert_eq!(profile.is_some(), expected);
                if let Some(profile) = profile {
                    assert_eq!(
                        profile["producer"]["identity"],
                        format!("@semantic-context/{language}-index/experimental-native")
                    );
                }
            }
        }
    }

    #[cfg(feature = "native-analysis-preview")]
    #[test]
    fn rust_marker_requirements_only_cover_replayed_structural_facts() {
        let mut evidence = Evidence {
            binding: true,
            native: Some(NativeReplay::Compiler {
                config_version: 2,
                version: "pinned".into(),
            }),
        };
        let scope = json!({"language":"rust","dialectVersion":"2021"});
        let contract = |proof: &Evidence, kind: &str, claim: &str| {
            proof.requirement(&json!(2), "config", &scope, kind, &json!(claim))
        };
        for kind in [
            "capability",
            "invariant",
            "contract",
            "risk",
            "bounded_context",
            "implements_capability",
            "constrained_by",
            "declares",
            "related_to",
            "belongs_to",
        ] {
            let profile = contract(&evidence, kind, "partial")
                .unwrap_or_else(|| panic!("missing structural Rust requirement for {kind}"));
            assert_eq!(
                profile["producer"]["identity"],
                "@semantic-context/rust-extract/experimental-native"
            );
            assert_eq!(profile["producerConfigurationDigest"], "config");
            assert_eq!(profile["resolutionSemantics"], "rust-structural-v1");
            assert_eq!(profile["completenessClaim"], "partial");
            assert!(contract(&evidence, kind, "complete").is_none());
            assert!(contract(&evidence, kind, "producer-declared").is_none());
        }
        for kind in [
            "references",
            "calls",
            "tested_by",
            "covers",
            "migration",
            "tag",
        ] {
            assert!(!evidence.admitted(&json!(2), &scope, kind), "{kind}");
            assert!(contract(&evidence, kind, "partial").is_none());
        }
        assert!(!evidence.admitted(&json!(1), &scope, "invariant"));
        let invalid = json!({"language":"rust","dialectVersion":"unknown"});
        assert!(!evidence.admitted(&json!(2), &invalid, "invariant"));
        evidence.binding = false;
        assert!(contract(&evidence, "invariant", "partial").is_none());
        evidence.binding = true;
        evidence.native = None;
        assert!(contract(&evidence, "invariant", "partial").is_none());
    }

    #[cfg(not(feature = "native-analysis-preview"))]
    #[test]
    fn registered_rust_navigation_retains_its_separate_resolution_contract() {
        let evidence = Evidence { binding: true };
        let scope = json!({"language":"rust","dialectVersion":"2021"});
        for kind in ["references", "calls", "tested_by", "covers"] {
            let profile = evidence
                .requirement(&json!(2), "config", &scope, kind, &json!("partial"))
                .unwrap();
            assert_eq!(profile["resolutionSemantics"], "rust-navigation-test-v1");
        }
    }

    #[test]
    fn authority_policy_table_is_independent_and_fails_closed() {
        for edition in ["2018", "2021", "2024"] {
            let rust = json!({"language":"rust","dialectVersion":edition});
            assert!(is_operation_admitted(
                &json!(2),
                "verify",
                "change",
                &rust,
                "function"
            ));
            assert_eq!(
                is_operation_admitted(&json!(2), "verify", "change", &rust, "calls"),
                !cfg!(feature = "native-analysis-preview")
            );
            assert!(!is_operation_admitted(
                &json!(1),
                "verify",
                "change",
                &rust,
                "function"
            ));
            assert!(!is_operation_admitted(
                &json!(2),
                "deploy",
                "change",
                &rust,
                "function"
            ));
            assert!(!is_operation_admitted(
                &json!(2),
                "verify",
                "delete",
                &rust,
                "function"
            ));
            assert!(!is_operation_admitted(
                &json!(2),
                "verify",
                "change",
                &rust,
                "runtime_execution"
            ));
        }
        assert!(!is_operation_admitted(
            &json!(2),
            "verify",
            "change",
            &json!({"language":"rust","dialectVersion":"2099"}),
            "function"
        ));
        assert!(!is_operation_admitted(
            &json!(2),
            "verify",
            "change",
            &json!({"language":"rust","dialectVersion":2021}),
            "function"
        ));
        assert!(!is_operation_admitted(
            &json!(2),
            "verify",
            "change",
            &json!({"language":"unknown","dialectVersion":null}),
            "function"
        ));
        let md = json!({"language":"markdown"});
        assert!(is_operation_admitted(
            &json!(1),
            "verify",
            "change",
            &md,
            "document"
        ));
        let sql = json!({"language":"sql","dialectVersion":null});
        assert!(is_operation_admitted(
            &json!(2),
            "verify",
            "change",
            &sql,
            "migration"
        ));
        assert!(!is_operation_admitted(
            &json!(2),
            "verify",
            "change",
            &json!({"language":"sql","dialectVersion":"16"}),
            "migration"
        ));
        let js_dialect = if cfg!(feature = "native-analysis-preview") {
            "7.1.0-dev"
        } else {
            "5.9.3"
        };
        assert!(is_operation_admitted(
            &json!(2),
            "verify",
            "change",
            &json!({"language":"javascript","dialectVersion":js_dialect}),
            "function"
        ));
        assert!(!is_operation_admitted(
            &json!(1),
            "verify",
            "change",
            &json!({"language":"javascript","dialectVersion":js_dialect}),
            "function"
        ));
    }

    #[cfg(feature = "native-analysis-preview")]
    #[test]
    fn replay_uses_a_distinct_dialect_and_preserves_partial_coverage() {
        let version = format!("7.1.0-dev/sha256:{}", "a".repeat(64));
        let evidence = Evidence {
            binding: true,
            native: Some(NativeReplay::Compiler {
                config_version: 2,
                version: version.clone(),
            }),
        };
        for language in ["javascript", "typescript"] {
            let scope = json!({"language":language,"dialectVersion":"7.1.0-dev"});
            let requirement = |claim: &str| {
                evidence.requirement(&json!(2), "config", &scope, "function", &json!(claim))
            };
            let actual = requirement("producer-declared").unwrap();
            assert_eq!(actual["producer"]["version"], version);
            assert_eq!(
                actual["producer"]["identity"],
                "@semantic-context/ts-analyzer/experimental-native-r0"
            );
            assert_eq!(
                actual["resolutionSemantics"],
                format!("{language}-static-r0-v1")
            );
            assert_eq!(actual["soundnessClaim"], "best-effort-static");
            assert!(requirement("complete").is_none());
            assert!(requirement("partial").is_none());
            assert!(!evidence.admitted(&json!(1), &scope, "function"));
            assert!(!evidence.admitted(&json!(2), &scope, "unknown"));
            let old = json!({"language":language,"dialectVersion":"5.9.3"});
            assert!(!evidence.admitted(&json!(2), &old, "function"));
        }
    }
}
