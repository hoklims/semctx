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
    snapshot["metadata"] = serde_json::to_value(metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;

    FirstIndexWorkspace::from_root(&shadow)?.publish_first_if(&snapshot, |stage| {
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
    Ok(())
}

#[cfg(not(all(unix, feature = "native-only")))]
fn main() {
    std::process::exit(2);
}
