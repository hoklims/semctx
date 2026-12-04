#[cfg(all(unix, feature = "native-only"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_index_publication::{
        PublicationInput, observe_clean_status, prepare_plane_a, prepare_publication,
    };
    use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
    use serde_json::{Value, json};
    use std::io::{self, BufRead, Read, Write};
    use std::path::PathBuf;

    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or("missing observed root")?);
    let shadow = PathBuf::from(args.next().ok_or("missing private shadow root")?);
    let at = args
        .next()
        .ok_or("missing comparison clock")?
        .into_string()
        .map_err(|_| "invalid comparison clock")?;
    if args.next().is_some() || root == shadow {
        return Err("expected separate observed and private shadow roots".into());
    }

    let record = std::env::var_os("SEMCTX_SHADOW_V8_RECORD").is_some();
    let before_record = record
        .then(|| semctx_verification_state_native::capture_clean_git_state(&root))
        .transpose()?;
    let mut input = io::stdin().lock();
    let read_response =
        |input: &mut io::StdinLock<'_>| -> Result<Value, Box<dyn std::error::Error>> {
            let mut response = Vec::new();
            let limit = 17 * 1024 * 1024;
            input.take(limit + 1).read_until(b'\n', &mut response)?;
            if response.len() as u64 > limit || response.last() != Some(&b'\n') {
                return Err("worker response exceeds input bound or is incomplete".into());
            }
            Ok(serde_json::from_slice(&response)?)
        };
    #[cfg(all(
        feature = "typescript-v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    let retained = match std::env::var_os("SEMCTX_SHADOW_V8_MEMBER") {
        Some(worker) => {
            let path = |name| {
                std::env::var_os(name)
                    .map(PathBuf::from)
                    .ok_or("missing V8 shadow path")
            };
            let ledger = std::fs::read_to_string(path("SEMCTX_SHADOW_V8_LEDGER")?)?;
            let ledger = ledger
                .strip_suffix('\n')
                .ok_or("invalid V8 shadow ledger")?;
            Some(
                semctx_legacy_ts_observe::observation::observe_overlay_shadow(
                    &root,
                    &at,
                    &PathBuf::from(worker),
                    std::env::var("SEMCTX_SHADOW_V8_LENGTH")?.parse()?,
                    &std::env::var("SEMCTX_SHADOW_V8_SHA256")?,
                    &path("SEMCTX_SHADOW_V8_FROZEN")?,
                    ledger,
                )?,
            )
        }
        None => None,
    };
    #[cfg(all(
        feature = "typescript-v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    let observed = match &retained {
        Some(observation) => observation.observation().clone(),
        None => read_response(&mut input)?,
    };
    #[cfg(not(all(
        feature = "typescript-v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    )))]
    let observed = {
        if std::env::var_os("SEMCTX_SHADOW_V8_MEMBER").is_some() {
            return Err("direct V8 overlay shadow unavailable".into());
        }
        read_response(&mut input)?
    };
    #[cfg(all(
        feature = "typescript-v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    if record && retained.is_none() {
        return Err("record proof requires a fresh retained V8 observation".into());
    }
    #[cfg(not(all(
        feature = "typescript-v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    )))]
    if record {
        return Err("direct V8 overlay record shadow unavailable".into());
    }
    let string = |value: &Value| {
        value
            .as_str()
            .map(str::to_owned)
            .ok_or("missing TypeScript observation")
    };
    let package: Value =
        serde_json::from_str(include_str!("../../../packages/app-services/package.json"))?;
    let version = format!(
        "{}@{}",
        string(&package["name"])?,
        string(&package["version"])?
    );
    let capture = &observed["snapshot"];
    let rows = &observed["rows"];
    let references = &observed["references"]["references"];
    if observed["claimVerdict"] != "direct-types"
        || observed["toolVersion"] != version
        || capture["workspace"]["diagnostics"] != json!([])
        || references != &json!([])
    {
        return Err("unsupported TypeScript overlay observation".into());
    }
    let git_status = || -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let output = semctx_git_observation::git_object_output(
            &root,
            &[
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "--",
                ".",
            ],
            1024 * 1024,
        )?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err("cannot read observed Git status".into());
        }
        Ok(output.stdout)
    };
    let before = git_status()?;
    let head = observe_clean_status(&before).map_err(|error| format!("{error:?}"))?;
    let plane = prepare_plane_a(
        rows,
        &capture["sidecar"],
        &capture["workspace"],
        references,
        &at,
        head,
    )?;
    let mut at_capture = capture.clone();
    at_capture["capturedAt"] = json!(at);
    if plane.graph_hash != observed["repositoryGraphHash"]
        || serde_json::from_str::<Value>(&plane.metadata["plane_a_index_snapshot_v1"])?
            != at_capture
    {
        return Err("TypeScript observations do not bind the same facts".into());
    }
    let control = prepare_publication(
        &root,
        PublicationInput {
            captured_at: at.clone(),
            repository_identity: string(&capture["workspace"]["repositoryId"])?,
            git_status: before.clone(),
            repository_graph_hash: plane.graph_hash,
            analysis_input_hash: string(&observed["analysisInputHash"])?,
            tracked_patch: Vec::new(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: SCHEMA_VERSION.parse()?,
            tool_version: version,
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("{error:?}"))?;
    let mut metadata = plane.metadata;
    metadata.extend(control.metadata);
    let mut snapshot = rows.clone();
    snapshot["metadata"] = serde_json::to_value(&metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;

    let workspace = FirstIndexWorkspace::from_root(&shadow)?;
    workspace.publish_first_if(&snapshot, |stage| {
        if git_status()? != before {
            return Err("retained Git status changed".into());
        }
        println!(
            "{}",
            json!({"database": stage.join("semctx.db"), "seal": control.seal})
        );
        io::stdout().flush()?;
        let mut decision = String::new();
        (&mut input).take(16).read_line(&mut decision)?;
        if decision != "approve\n" {
            return Err("retained input changed".into());
        }
        #[cfg(all(
            feature = "typescript-v8-overlay-shadow-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ))]
        if let Some(observation) = &retained {
            observation
                .revalidate(head)
                .map_err(|error| format!("retained input changed: {error}"))?;
        }
        Ok(())
    })?;
    if let Some(state) = before_record {
        use rustix::fs::{Mode, OFlags, openat};
        use std::{fs::File, os::unix::fs::MetadataExt};
        let config: Value = serde_json::from_slice(include_bytes!(
            "../../../packages/core/src/config-defaults-v1.json"
        ))?;
        metadata.extend([
            ("schema_version".to_owned(), SCHEMA_VERSION.to_owned()),
            (
                "node_count".to_owned(),
                snapshot.graph.nodes.len().to_string(),
            ),
            (
                "edge_count".to_owned(),
                snapshot.graph.edges.len().to_string(),
            ),
        ]);
        let open_database = || -> std::io::Result<File> {
            Ok(openat(
                workspace.current_workspace()?,
                "semctx.db",
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?
            .into())
        };
        let database = open_database()?;
        let identity = |file: &File| -> std::io::Result<_> {
            let stat = file.metadata()?;
            if !stat.is_file() || stat.nlink() != 1 {
                return Err(std::io::Error::other("unexpected shadow database"));
            }
            Ok((
                stat.dev(),
                stat.ino(),
                stat.len(),
                stat.mtime(),
                stat.mtime_nsec(),
                stat.ctime(),
                stat.ctime_nsec(),
            ))
        };
        let expected = identity(&database)?;
        let read_generation = || -> Result<Value, Box<dyn std::error::Error>> {
            let (persisted, raw) = semctx_index_snapshot::read_immutable_checkpointed_index(
                &shadow,
                semctx_index_write::read_checkpointed_generation,
            )?;
            let facts = semctx_index_snapshot::decode_index_fact_rows(
                raw.nodes,
                raw.edges,
                raw.evidence,
                raw.claims,
            )?;
            if persisted != metadata
                || semctx_index_publication::repository_facts_hash(&facts)?
                    != observed["repositoryGraphHash"]
                || identity(&open_database()?)? != expected
                || identity(&database)? != expected
            {
                return Err("shadow index generation changed".into());
            }
            Ok(facts)
        };
        let require_current = || -> Result<(), Box<dyn std::error::Error>> {
            if git_status()? != before
                || semctx_verification_state_native::capture_clean_git_state(&root)? != state
                || semctx_index_publication::observe_empty_model(&root)
                    .map_err(|error| format!("{error:?}"))?
                    != control.seal["semanticModelHash"]
            {
                return Err("record verification coordinates changed".into());
            }
            #[cfg(all(
                feature = "typescript-v8-overlay-shadow-witness",
                target_os = "linux",
                target_arch = "aarch64"
            ))]
            retained
                .as_ref()
                .ok_or("missing retained V8 observation")?
                .revalidate(head)?;
            Ok(())
        };
        require_current()?;
        let facts = read_generation()?;
        let report = semctx_verify_diff::compute_legacy_diff(&[], &facts, &config, &[])?.report;
        if !matches!(report["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK")) {
            return Err("invalid overlay verification verdict".into());
        }
        let v3 = json!({
            "before": state, "after": state, "analyzedSourceHash": state["analyzedSourceHash"],
            "verdict": report["verdict"], "recordedAt": at,
        });
        semctx_verification_state_native::publish_first_in_workspace_if(
            workspace.current_workspace()?,
            &v3.to_string(),
            || {
                println!(
                    "{}",
                    json!({"verification": {"recorded": true, "report": report}})
                );
                io::stdout().flush()?;
                let mut decision = String::new();
                (&mut input).take(16).read_line(&mut decision)?;
                if decision != "approve\n" {
                    return Err(io::Error::other("record verification refused"));
                }
                (|| -> Result<(), Box<dyn std::error::Error>> {
                    require_current()?;
                    if read_generation()? != facts {
                        return Err("shadow facts changed".into());
                    }
                    Ok(())
                })()
                .map_err(|error| io::Error::other(format!("retained input changed: {error}")))
            },
        )?;
    }
    Ok(())
}

#[cfg(not(all(unix, feature = "native-only")))]
fn main() {
    std::process::exit(2);
}
