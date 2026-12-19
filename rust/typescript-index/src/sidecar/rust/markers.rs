//! Project the Rust extractor's documentation markers onto proven symbols.
use super::{Result, Value, array, json, text};

pub(super) fn emit<'a>(
    members: impl Iterator<Item = &'a Value>,
    owner: &str,
    mut evidence_for: impl FnMut(&'a Value) -> Value,
    facts: &mut Vec<Value>,
) -> Result<Vec<&'a str>> {
    let mut tags = Vec::new();
    for member in members {
        for marker in array(member, "markers")? {
            let slug = text(marker, "slug")?;
            let (prefix, kind, relation) = match text(marker, "tag")? {
                "tag" => {
                    tags.push(slug);
                    continue;
                }
                "capability" => ("cap", "capability", "implements_capability"),
                "invariant" => ("inv", "invariant", "constrained_by"),
                "contract" => ("contract", "contract", "declares"),
                "risk" => ("risk", "risk", "related_to"),
                "boundedContext" => ("bc", "bounded_context", "belongs_to"),
                _ => return Err("unknown Rust documentation marker".into()),
            };
            // The extractor accepts only [A-Za-z0-9][A-Za-z0-9_-]*. Apply
            // core/ids.ts slugify to this ASCII subset, preserving the name.
            let mut key = slug
                .split(['-', '_'])
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-");
            key.make_ascii_lowercase();
            key.truncate(60);
            let id = format!("{prefix}:{key}");
            let evidence = [evidence_for(marker)];
            let mut metadata = json!({});
            if marker.get("statement").is_some() {
                metadata["statement"] = json!(text(marker, "statement")?);
            }
            // Composition needs every occurrence to detect disagreements,
            // including two impl blocks merged into a single symbol.
            facts.push(json!({"factType":"node","id":id,"kind":kind,"name":slug,
                "tags":["from-code"],"metadata":metadata,"evidence":evidence}));
            facts.push(
                json!({"factType":"edge","from":owner,"to":id,"kind":relation,
                "metadata":{},"evidence":evidence}),
            );
        }
    }
    tags.sort_unstable();
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::super::{Result, RustSource, Value, extract, facts, json, layout::Membership};

    const PATH: &str = "src/lib.rs";

    fn symbols(source: &str) -> Result<Vec<Value>> {
        let mut files = extract(
            &[RustSource {
                rel_path: PATH.into(),
                source: source.into(),
            }],
            true,
        )?;
        Ok(files.remove(PATH).unwrap().symbols)
    }

    fn ordinary(source: &str) -> Result<Vec<Value>> {
        let mut budget = super::super::MAX_RUST_MARKER_EXCERPT_BYTES;
        facts(
            PATH,
            "repo:example",
            Some(&Membership::default()),
            &symbols(source)?,
            Some(source),
            &mut budget,
        )
    }

    fn node<'a>(rows: &'a [Value], id: &str) -> &'a Value {
        rows.iter()
            .find(|f| f["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}"))
    }

    #[test]
    fn projects_all_markers_with_their_own_utf16_evidence() -> Result<()> {
        let source = concat!(
            "// 🦀 @risk ignored\n",
            "/// @tag critical\n",
            "/** @capability Pay__Card-: Débiter 💳 */\n",
            "#[doc = \"@contract public_api\"]\n",
            "/// @boundedContext billing\n",
            "/// @invariant paid-once: Une fois\n",
            "/// @risk retry\n",
            "pub fn pay() {}\n",
        );
        let rows = ordinary(source)?;
        let owner = "sym:function:src/lib.rs:pay";
        let symbol = node(&rows, owner);
        assert_eq!(symbol["tags"], json!(["critical"]));
        assert!(symbol.get("boundedContext").is_none());
        assert_eq!(symbol["evidence"][0]["excerpt"], "pub fn pay() {}");
        let prefix = source.split_once("pub fn").unwrap().0;
        assert_eq!(
            symbol["metadata"]["startOffset"],
            prefix.encode_utf16().count()
        );
        assert_eq!(symbol["metadata"]["startByte"], prefix.len());
        assert_eq!(rows.len(), 14);
        for (id, kind, name, relation, first, last, excerpt, metadata) in [
            (
                "cap:pay-card",
                "capability",
                "Pay__Card-",
                "implements_capability",
                3,
                3,
                "/** @capability Pay__Card-: Débiter 💳 */",
                json!({"statement":"Débiter 💳"}),
            ),
            (
                "contract:public-api",
                "contract",
                "public_api",
                "declares",
                4,
                4,
                "#[doc = \"@contract public_api\"]",
                json!({}),
            ),
            (
                "bc:billing",
                "bounded_context",
                "billing",
                "belongs_to",
                5,
                6,
                "/// @boundedContext billing\n",
                json!({}),
            ),
            (
                "inv:paid-once",
                "invariant",
                "paid-once",
                "constrained_by",
                6,
                7,
                "/// @invariant paid-once: Une fois\n",
                json!({"statement":"Une fois"}),
            ),
            (
                "risk:retry",
                "risk",
                "retry",
                "related_to",
                7,
                8,
                "/// @risk retry\n",
                json!({}),
            ),
        ] {
            let evidence = json!([{"filePath":PATH, "sourceKind":"code", "startLine":first,
                "endLine":last, "excerpt":excerpt}]);
            assert_eq!(
                node(&rows, id),
                &json!({"factType":"node","id":id,"kind":kind,
                "name":name,"tags":["from-code"],"evidence":evidence,"metadata":metadata})
            );
            assert!(
                rows.contains(&json!({"factType":"edge","kind":relation,"from":owner,
                "to":id,"metadata":{},"evidence":evidence})),
                "{id}"
            );
        }
        Ok(())
    }

    #[test]
    fn merged_impls_retain_tags_and_every_statement_for_composition() -> Result<()> {
        let rows = ordinary(concat!(
            "struct Slot;\n",
            "/// @tag zeta\n/// @invariant unique: First\nimpl Slot {}\n",
            "/// @tag critical\n/// @tag statement-divergent\n",
            "/// @invariant unique: Second\nimpl Slot {}\n",
        ))?;
        let owner = "sym:symbol:src/lib.rs:impl Slot";
        let symbol = node(&rows, owner);
        assert_eq!(
            symbol["tags"],
            json!(["critical", "statement-divergent", "zeta"])
        );
        assert_eq!(symbol["evidence"].as_array().unwrap().len(), 2);
        assert!(symbol["metadata"].get("startOffset").is_none());
        let occurrences = rows
            .iter()
            .filter(|r| r["id"] == "inv:unique")
            .collect::<Vec<_>>();
        assert_eq!(occurrences.len(), 2);
        for (occurrence, statement) in occurrences.iter().zip(["First", "Second"]) {
            assert_eq!(occurrence["metadata"]["statement"], statement);
            assert_eq!(occurrence["tags"], json!(["from-code"]));
            assert!(rows.iter().any(|r| r["kind"] == "constrained_by"
                && r["from"] == owner
                && r["to"] == "inv:unique"
                && r["evidence"] == occurrence["evidence"]));
        }
        Ok(())
    }

    #[test]
    fn repeated_markers_do_not_multiply_large_comment_excerpts() -> Result<()> {
        let source = format!("/**{} */\npub fn charge() {{}}\n", " @risk p".repeat(1024));
        assert!(source.len() < 9 * 1024);
        assert!(
            matches!(ordinary(&source), Err(e) if e == "repeated Rust excerpts exceed the capture byte limit"),
            "a single comment would be copied into more than 16 MiB of evidence"
        );
        let comment = "/** @risk one @risk two */";
        let small = format!("{comment}\npub fn charge() {{}}\n");
        let items = symbols(&small)?;
        let mut left = 2 * comment.len();
        let member = Membership::default();
        let project = |left: &mut usize| {
            facts(
                PATH,
                "repo:example",
                Some(&member),
                &items,
                Some(&small),
                left,
            )
        };
        assert!(project(&mut left).is_ok());
        assert_eq!(left, 0);
        assert_eq!(
            project(&mut left).unwrap_err(),
            "repeated Rust excerpts exceed the capture byte limit"
        );
        Ok(())
    }

    #[test]
    fn no_arbitrary_excerpt_for_a_shared_line_identity() -> Result<()> {
        let rows = ordinary(concat!(
            "/** @risk one */ /** @risk two */ pub fn a() {}\n",
            "/** @risk three @contract shared */\npub fn b() {}\n",
        ))?;
        for id in ["risk:one", "risk:two", "sym:function:src/lib.rs:a"] {
            assert_eq!(
                node(&rows, id)["evidence"],
                json!([{"filePath":PATH,
                "startLine":1,"endLine":1,"sourceKind":"code"}])
            );
        }
        for id in ["risk:three", "contract:shared"] {
            assert_eq!(
                node(&rows, id)["evidence"][0]["excerpt"],
                "/** @risk three @contract shared */"
            );
        }
        Ok(())
    }

    #[test]
    fn normalizes_before_truncation_and_rejects_split_surrogates() -> Result<()> {
        let name = format!("{}__tail", "A".repeat(59));
        let doc = format!("/// @RISK {name}\r\n");
        let source = format!("// 💳\r\n{doc}pub fn pay() {{}}\r\n");
        let mut items = symbols(&source)?;
        let project = |items: &[Value]| {
            let mut budget = super::super::MAX_RUST_MARKER_EXCERPT_BYTES;
            facts(
                PATH,
                "repo:example",
                Some(&Membership::default()),
                items,
                Some(&source),
                &mut budget,
            )
        };
        let rows = project(&items)?;
        let marker = node(&rows, &format!("risk:{}-", "a".repeat(59)));
        assert_eq!(marker["name"], name);
        assert_eq!(marker["evidence"][0]["excerpt"], doc);
        items[0]["markers"][0]["range"]["startOffset"] = json!(4);
        assert_eq!(project(&items).unwrap_err(), "invalid Rust symbol offset");
        Ok(())
    }

    #[test]
    fn test_context_is_preserved_and_unproven_declarations_stay_out() -> Result<()> {
        let source = concat!(
            "#[cfg(feature=\"x\")] mod hidden {\n/// @risk hidden\npub fn f() {}\n}\n",
            "/// @risk maybe\n#[cfg_attr(test, ignore)] fn another() {}\n",
            "#[cfg(test)] mod tests {\n/// @contract inline\npub fn helper() {}\n}\n",
            "/// @invariant check\n#[test] fn check() {}\n",
            "/// @tag critical\n/// @risk direct\npub fn g() {}\n",
        );
        let observations = symbols(source)?;
        let member = Membership::default();
        let project = |member, mode| {
            let mut budget = super::super::MAX_RUST_MARKER_EXCERPT_BYTES;
            facts(
                PATH,
                "repo:example",
                member,
                &observations,
                mode,
                &mut budget,
            )
        };
        let rows = project(Some(&member), Some(source))?;
        for id in ["risk:hidden", "risk:maybe"] {
            assert!(!rows.iter().any(|r| r["id"] == id || r["to"] == id));
        }
        for id in ["contract:inline", "inv:check"] {
            assert_eq!(node(&rows, id)["evidence"][0]["sourceKind"], "test");
        }
        assert_eq!(
            node(&rows, "risk:direct")["evidence"][0]["sourceKind"],
            "code"
        );
        let test = Membership {
            test: true,
            ..Membership::default()
        };
        let test_rows = project(Some(&test), Some(source))?;
        assert_eq!(
            node(&test_rows, "risk:direct")["evidence"][0]["sourceKind"],
            "test"
        );
        let ambiguous = Membership {
            ambiguous: true,
            ..Membership::default()
        };
        for rows in [
            project(Some(&ambiguous), Some(source))?,
            project(None, Some(source))?,
            project(Some(&member), None)?,
        ] {
            assert!(
                !rows
                    .iter()
                    .any(|r| r["tags"] == json!(["from-code"]) || r["to"] == "risk:direct")
            );
            assert_eq!(node(&rows, "sym:function:src/lib.rs:g")["tags"], json!([]));
        }
        Ok(())
    }

    #[test]
    fn enclosing_attributes_control_declarations_without_a_parent_symbol() -> Result<()> {
        let rows = ordinary(concat!(
            "#[cfg(any())] const _: () = {\n",
            "/// @risk phantom\nfn helper() {}\n};\n",
            "/// @risk live\npub fn charge() {}\n",
        ))?;
        assert!(rows.iter().any(|r| r["id"] == "risk:live"));
        assert!(!rows.iter().any(|row| row["id"] == "risk:phantom"
            || row["to"] == "risk:phantom"
            || row["name"] == "helper"));
        let tests = ordinary("#![cfg(test)]\n/// @risk onlytest\npub fn help() {}\n")?;
        assert_eq!(
            node(&tests, "risk:onlytest")["evidence"][0]["sourceKind"],
            "test"
        );
        assert_eq!(
            node(&tests, "sym:function:src/lib.rs:help")["exported"],
            false
        );
        let gated = ordinary("#![cfg(any())]\n/// @risk gated\npub fn absent() {}\n")?;
        assert!(
            !gated
                .iter()
                .any(|r| r["id"] == "risk:gated" || r["name"] == "absent")
        );
        let annotated =
            ordinary("#[cfg(/* scope */test)]\n/// @risk helper\npub fn fixture() {}\n")?;
        assert_eq!(
            node(&annotated, "risk:helper")["evidence"][0]["sourceKind"],
            "test"
        );
        Ok(())
    }

    #[test]
    fn ordinary_batches_honor_test_roles_without_admitting_failed_or_ambiguous_sources()
    -> Result<()> {
        use super::super::{ArtifactScopes, Coordinates, SidecarParts, append};
        let temp = tempfile::tempdir().unwrap();
        let root = crate::acquire::normal_root(temp.path().canonicalize().unwrap())?;
        std::fs::write(
            root.join("Cargo.toml"),
            concat!(
                "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
                "[[bin]]\nname='a'\npath='shared.rs'\n",
                "[[bin]]\nname='b'\npath='shared.rs'\n",
            ),
        )
        .unwrap();
        let mut candidates = vec![json!({"relPath":"Cargo.toml","language":"unknown",
            "selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"INCLUDE_MISS"})];
        let mut files = Vec::new();
        for (path, role, content) in [
            (PATH, "source", "pub mod helper;"),
            (
                "src/helper.rs",
                "test",
                "/// @risk helper\npub fn help() {}\npub mod nested;",
            ),
            (
                "src/helper/nested.rs",
                "source",
                "/// @risk nested\npub fn f() {}",
            ),
            ("tests/auto.rs", "source", "/// @risk auto\npub fn run() {}"),
            ("shared.rs", "test", "/// @risk ambiguous\nfn main() {}"),
            ("src/orphan.rs", "test", "/// @risk orphan\nfn orphan() {}"),
            ("src/main.rs", "source", "/// @risk broken\nfn main( {"),
        ] {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
            candidates.push(json!({"relPath":path,"language":"rust","selectionDecision":"selected","reason":"SELECTED"}));
            files.push(json!({"relPath":path,"role":role,"language":"rust","content":content}));
        }
        let config = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1",
            "languages":{"rust":"on"},"testGlobs":["src/helper.rs","src/orphan.rs","shared.rs"]});
        let discovery = json!({"candidates":candidates,"files":files,"dependencies":[]});
        let capture = crate::acquire::retain_mixed(&root, &config, &discovery, true, false)?;
        let mut parts = SidecarParts::default();
        let mut sources = Default::default();
        append(
            &mut parts,
            &mut sources,
            &ArtifactScopes {
                repository: "repo:sample",
                units: None,
                root_package: false,
            },
            &Coordinates {
                config: "cfg".into(),
                schema: "schema".into(),
                producer: json!({}),
            },
            &discovery,
            &capture,
        )?;
        assert_eq!(parts.batches.len(), 4);
        let path = "tests/auto.rs";
        assert_eq!(sources[path]["role"], "source");
        let mut test = sources[path].clone();
        test["role"] = json!("test");
        let digest = semctx_canonical::digest_canonical(&test)?;
        let batch = parts
            .batches
            .iter()
            .find(|b| b["scope"]["selectedPaths"] == json!([path]))
            .unwrap();
        assert_eq!(batch["sourceDigest"], digest);
        assert_eq!(batch["scope"]["sourceStateDigest"], digest);
        for entries in [&parts.ledger, &parts.profiles] {
            assert!(entries.iter().any(|e| e["scope"] == batch["scope"]));
        }
        for (path, reason, outcome) in [
            ("shared.rs", "RUST_TARGET_WORLD_AMBIGUOUS", "unsupported"),
            (
                "src/orphan.rs",
                "RUST_CRATE_MEMBERSHIP_UNPROVEN",
                "unsupported",
            ),
            ("src/main.rs", "PRODUCER_FAILED", "failed"),
        ] {
            assert!(
                parts.ledger.iter().any(|entry| entry["candidateIdentity"]
                    == format!("rust:{path}")
                    && entry["analysisOutcome"] == outcome
                    && entry["analysisReasons"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(reason))),
                "{path}"
            );
        }
        assert!(parts.profiles.iter().any(|p| p["factKind"] == "risk"));
        assert!(
            parts
                .profiles
                .iter()
                .all(|p| p["resolutionSemantics"] == "rust-structural-v1"
                    && p["completenessClaim"] == "partial"
                    && p["negativeEvidenceEligible"] == false)
        );
        let rows = parts
            .batches
            .iter()
            .flat_map(|b| b["facts"].as_array().unwrap())
            .cloned()
            .collect::<Vec<_>>();
        for id in ["risk:helper", "risk:auto"] {
            assert_eq!(node(&rows, id)["evidence"][0]["sourceKind"], "test", "{id}");
        }
        assert!(rows.iter().any(|r| r["from"] == "mod:src/lib.rs"
            && r["kind"] == "imports"
            && r["to"] == "test:src/helper.rs"));
        assert!(rows.iter().any(|r| r["from"] == "test:src/helper.rs"
            && r["kind"] == "imports"
            && r["to"] == "mod:src/helper/nested.rs"
            && r["evidence"][0]["sourceKind"] == "test"));
        assert_eq!(
            node(&rows, "risk:nested")["evidence"][0]["sourceKind"],
            "code"
        );
        assert_eq!(
            node(&rows, "sym:function:src/helper.rs:help")["exported"],
            false
        );
        Ok(())
    }
}
