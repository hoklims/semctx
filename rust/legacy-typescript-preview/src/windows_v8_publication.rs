#[path = "v8_worker/windows.rs"]
mod worker;

#[doc(hidden)]
pub use crate::capture::matches_physical_flat_test_profile;
use crate::capture::{
    RetainedWindowsV8, WindowsV8WorkspaceMode, retain_windows_v8_physical_flat_capture,
};
use crate::with_windows_v8_capture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const ASSETS: [&str; 8] = [
    "builtin-modules.json",
    "compiler.js",
    "crypto.js",
    "fs.js",
    "globals.js",
    "posix.js",
    "runtime-setup.js",
    "win32.js",
];
const MANIFEST_LIMIT: u64 = 1024 * 1024;
const SDK_PIN: &str = "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc";

const EMPTY_REFERENCES: &str =
    "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";

fn coverage_pin() -> &'static str {
    include_str!("../tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256").trim()
}

struct PackageInputs {
    assets: PathBuf,
    frozen: PathBuf,
    _hold: Vec<File>,
}

enum PackageProof {
    Direct,
    PhysicalTestCoverage,
}

fn package_inputs(
    member: &Path,
    assets_sha256: [u8; 32],
    proof: PackageProof,
) -> Result<PackageInputs, Box<dyn std::error::Error>> {
    let mut hold = worker::member_directories(member)?;
    let parent = member
        .parent()
        .ok_or("missing Windows V8 package directory")?;
    let assets = parent.join("v8-host-assets");
    let frozen = parent.join("v8-inputs");
    hold.push(worker::open(&assets, true)?);
    hold.push(worker::open(&frozen, true)?);
    let mut manifest = String::new();
    for name in ASSETS {
        let file = worker::open(&assets.join(name), false)?;
        let mut bytes = Vec::new();
        (&file).take(MANIFEST_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MANIFEST_LIMIT {
            return Err("oversized Windows V8 host asset".into());
        }
        manifest.push_str(&format!("{:x} {name}\n", Sha256::digest(bytes)));
        hold.push(file);
    }
    if <[u8; 32]>::from(Sha256::digest(manifest.as_bytes())) != assets_sha256 {
        return Err("Windows V8 host asset digest mismatch".into());
    }
    for name in ["analyzer.js", "typescript.js", "sdk.json"] {
        hold.push(worker::open(&frozen.join(name), false)?);
    }
    if matches!(proof, PackageProof::PhysicalTestCoverage) {
        hold.push(worker::open(member, false)?);
        hold.push(worker::open(&frozen.join("flat-test-coverage.js"), false)?);
        crate::read_frozen_input(&frozen.join("flat-test-coverage.js"), coverage_pin())?;
    }
    Ok(PackageInputs {
        assets,
        frozen,
        _hold: hold,
    })
}

pub fn observe_direct_types(
    root: &Path,
    at: &str,
    member: &Path,
    length: u64,
    member_sha256: [u8; 32],
    assets_sha256: [u8; 32],
) -> Result<(Value, [u8; 32]), Box<dyn std::error::Error>> {
    let package = package_inputs(member, assets_sha256, PackageProof::Direct)?;
    let sdk = crate::read_frozen_input(&package.frozen.join("sdk.json"), SDK_PIN)?;
    let profile = format!(
        "{:x}",
        Sha256::digest(include_bytes!(
            "../tests/native-v8-windows/driver/direct-types-profile.json"
        ))
    );
    let result = with_windows_v8_capture(root, &sdk, Some(at), |capture| {
        let source_digest = Sha256::digest(serde_json::to_string(&capture)?.as_bytes()).into();
        let reply = worker::observe(
            worker::VerifiedMember {
                path: member,
                length,
                sha256: member_sha256,
            },
            &package.assets,
            root,
            &package.frozen,
            &profile,
            serde_json::to_vec(&json!({"capture":capture}))?,
        )
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                return std::io::Error::other("missing Windows V8 worker member");
            }
            error
        })?;
        if !reply.status.success() {
            return Err("Windows V8 direct-type worker refused observation".into());
        }
        let trace: Value = serde_json::from_slice(&reply.stderr)?;
        if trace["engine"] != "12.4.254.13" || trace["reads"] != json!([]) {
            return Err("unexpected Windows V8 direct-type worker trace".into());
        }
        let rows: Value = serde_json::from_slice(&reply.stdout)?;
        if rows["claimVerdict"] != "direct-types" {
            return Err("Windows V8 did not produce direct-type claims".into());
        }
        Ok((rows, source_digest))
    });
    drop(package);
    result
}

#[doc(hidden)]
pub struct ProvedWindowsFlat {
    retained: RetainedWindowsV8,
    observation: Value,
    configuration: Value,
    request_digest: [u8; 32],
    _package: PackageInputs,
}

impl ProvedWindowsFlat {
    pub fn head(&self) -> &str {
        self.retained.source_head()
    }

    pub fn root(&self) -> &Path {
        self.retained.root()
    }

    pub fn observation(&self) -> &Value {
        &self.observation
    }

    pub fn config(&self) -> &Value {
        &self.configuration
    }

    pub fn request_digest(&self) -> [u8; 32] {
        self.request_digest
    }

    pub fn revalidate_local(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.retained.revalidate_local()
    }
}

#[doc(hidden)]
pub fn prove_physical_flat_test_coverage(
    root: &Path,
    at: &str,
    member: &Path,
    length: u64,
    member_sha256: [u8; 32],
    assets_sha256: [u8; 32],
    metadata: &str,
) -> Result<ProvedWindowsFlat, Box<dyn std::error::Error>> {
    prove_physical_flat(
        root,
        at,
        worker::VerifiedMember {
            path: member,
            length,
            sha256: member_sha256,
        },
        assets_sha256,
        metadata,
        WindowsV8WorkspaceMode::ConfigOnly,
    )
}

#[doc(hidden)]
pub fn prove_recorded_physical_flat_test_coverage(
    root: &Path,
    at: &str,
    member: &Path,
    length: u64,
    member_sha256: [u8; 32],
    assets_sha256: [u8; 32],
    metadata: &str,
) -> Result<ProvedWindowsFlat, Box<dyn std::error::Error>> {
    prove_physical_flat(
        root,
        at,
        worker::VerifiedMember {
            path: member,
            length,
            sha256: member_sha256,
        },
        assets_sha256,
        metadata,
        WindowsV8WorkspaceMode::Recorded,
    )
}

fn prove_physical_flat(
    root: &Path,
    at: &str,
    member: worker::VerifiedMember<'_>,
    assets_sha256: [u8; 32],
    metadata: &str,
    workspace_mode: WindowsV8WorkspaceMode,
) -> Result<ProvedWindowsFlat, Box<dyn std::error::Error>> {
    let package = package_inputs(
        member.path,
        assets_sha256,
        PackageProof::PhysicalTestCoverage,
    )?;
    let sdk = crate::read_frozen_input(&package.frozen.join("sdk.json"), SDK_PIN)?;
    let (retained, mut request) =
        retain_windows_v8_physical_flat_capture(root, sdk, at, metadata, workspace_mode)?;
    request["physicalFlatTestCoverage"] = Value::Bool(true);
    let bytes = serde_json::to_vec(&request)?;
    let request_hash = Sha256::digest(&bytes);
    let request_pin = format!("{request_hash:x}");
    let ledger_pin = format!("{:x}", Sha256::digest(metadata.as_bytes()));
    let wire = worker::observe(
        member,
        &package.assets,
        retained.root(),
        &package.frozen,
        &ledger_pin,
        bytes,
    )?;
    if !wire.status.success() {
        return Err("retained Windows V8 test coverage worker refused observation".into());
    }
    let trace: Value = serde_json::from_slice(&wire.stderr)?;
    let dto: Value = serde_json::from_slice(&wire.stdout)?;
    validate_physical_proof(
        &retained,
        &request["overlay"]["contents"],
        &trace,
        &wire.stdout,
        &request_pin,
        &ledger_pin,
    )?;
    validate_physical_dto(retained.publication_capture(), &dto, at)?;
    let configuration: Value = serde_json::from_str(fixture_read(
        retained.publication_capture(),
        ".semctx/config.json",
    )?)?;
    retained.revalidate_inputs()?;
    Ok(ProvedWindowsFlat {
        retained,
        observation: dto,
        configuration,
        request_digest: request_hash.into(),
        _package: package,
    })
}

fn fixture_read<'a>(capture: &'a Value, path: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    let root = capture["root"]
        .as_str()
        .ok_or("missing retained Windows root")?;
    let absolute = format!("{root}\\{}", path.replace('/', "\\"));
    capture["fixtureReads"][absolute.as_str()]
        .as_str()
        .ok_or_else(|| format!("missing retained Windows input: {path}").into())
}

fn validate_physical_proof(
    retained: &RetainedWindowsV8,
    contents: &Value,
    trace: &Value,
    stdout: &[u8],
    request_pin: &str,
    ledger: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let physical = &trace["windowsPhysicalFlatReadObservation"];
    let proof = &trace["flatTestCoverageProof"];
    let stdout_pin = format!("{:x}", Sha256::digest(stdout));
    let config_hash = |path| -> Result<String, Box<dyn std::error::Error>> {
        Ok(format!(
            "{:x}",
            Sha256::digest(fixture_read(retained.publication_capture(), path)?.as_bytes())
        ))
    };
    let wants = json!({
        "requestSha256": request_pin, "stdoutSha256": stdout_pin,
        "ledgerSha256": ledger, "proofModuleSha256": coverage_pin(),
        "verdict": "direct-types-with-zero-test-coverage",
        "configurations": {
            "tsconfig.json": config_hash("tsconfig.json")?,
            "test/tsconfig.json": config_hash("test/tsconfig.json")?,
        },
        "calls": proof["calls"], "reads": proof["reads"],
    });
    let governing = [
        "node_modules/@sindresorhus/tsconfig/package.json",
        "node_modules/@sindresorhus/tsconfig/tsconfig.json",
    ];
    if trace["engine"] != "12.4.254.13"
        || physical["requestSha256"] != request_pin
        || physical["stdoutSha256"] != stdout_pin
        || proof != &wants
        || proof["calls"]
            .as_array()
            .is_none_or(|calls| calls.len() > 4096)
        || !proof["reads"].as_array().is_some_and(|reads| {
            governing
                .iter()
                .all(|path| reads.iter().any(|entry| entry == *path))
        })
    {
        return Err("unbound retained Windows physical test coverage proof".into());
    }
    retained.verify_dependency_probes(&physical["probes"], &trace["reads"], contents)?;
    retained.verify_dependency_probes(&proof["calls"], &proof["reads"], contents)?;
    Ok(())
}

fn validate_physical_dto(
    capture: &Value,
    dto: &Value,
    at: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let digest = |value: &Value| {
        value
            .as_str()
            .and_then(|text| text.strip_prefix("sha256:"))
            .is_some_and(|text| {
                text.len() == 64
                    && text
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            })
    };
    let snapshot = &dto["snapshot"];
    let references = &dto["references"];
    let rows = &dto["rows"];
    if dto["claimVerdict"] != "direct-types"
        || !rows["claims"].as_array().is_some_and(|claims| {
            !claims.is_empty()
                && claims.iter().all(|claim| {
                    claim["kind"] == "contract"
                        && claim["verificationStatus"] == "statically_verified"
                })
        })
        || !rows["graph"]["nodes"].is_array()
        || !rows["graph"]["edges"].as_array().is_some_and(|edges| {
            edges
                .iter()
                .all(|edge| !matches!(edge["kind"].as_str(), Some("covers" | "tested_by")))
        })
        || !rows["evidence"].is_array()
        || !digest(&dto["repositoryGraphHash"])
        || !digest(&dto["analysisInputHash"])
        || snapshot["schemaVersion"] != 1
        || snapshot["capturedAt"] != at
        || snapshot["repositoryGraphHash"] != dto["repositoryGraphHash"]
        || snapshot["workspace"]["diagnostics"] != json!([])
        || references["schemaVersion"] != 1
        || references["kind"] != "plane_a_unresolved_reference_index"
        || references["indexHash"] != EMPTY_REFERENCES
        || snapshot["unresolvedReferenceIndexHash"] != references["indexHash"]
        || references["references"] != json!([])
    {
        return Err("invalid retained Windows physical publication facts".into());
    }
    validate_physical_discovery(capture, &dto["discovery"])
}

fn validate_physical_discovery(
    capture: &Value,
    discovery: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut expected = BTreeMap::new();
    for file in capture["files"]
        .as_array()
        .ok_or("missing retained Windows source files")?
    {
        let path = file["relPath"]
            .as_str()
            .ok_or("missing retained Windows source coordinate")?;
        let absolute = file["absPath"]
            .as_str()
            .ok_or("missing retained Windows source path")?;
        let content = file["content"]
            .as_str()
            .ok_or("missing retained Windows source contents")?;
        let role = if path.starts_with("test/") {
            "test"
        } else {
            "source"
        };
        if expected
            .insert(path, (absolute.to_owned(), content, role))
            .is_some()
        {
            return Err("duplicate retained Windows source coordinate".into());
        }
    }
    let root = capture["root"]
        .as_str()
        .ok_or("missing retained Windows root")?;
    let prefix = format!("{root}\\");
    for (absolute, content) in capture["fixtureReads"]
        .as_object()
        .ok_or("missing retained Windows fixture reads")?
    {
        let path = absolute
            .strip_prefix(&prefix)
            .ok_or("retained Windows fixture read is outside the root")?;
        if path.contains('\\')
            || !(path.ends_with(".md") || path.ends_with(".mdx"))
            || ["node_modules", "dist", ".semctx", ".git", "coverage"]
                .iter()
                .any(|&excluded| path.contains(excluded))
        {
            continue;
        }
        let content = content
            .as_str()
            .ok_or("missing retained Windows document contents")?;
        if expected
            .insert(path, (absolute.to_owned(), content, "document"))
            .is_some()
        {
            return Err("duplicate retained Windows document coordinate".into());
        }
    }
    for file in discovery["files"]
        .as_array()
        .ok_or("missing Windows physical discovery")?
    {
        let path = file["relPath"]
            .as_str()
            .ok_or("missing Windows discovered source coordinate")?;
        let (absolute, content, role) = expected
            .remove(path)
            .ok_or("unexpected Windows discovered file")?;
        if file["absPath"] != absolute
            || file["content"] != content
            || file["role"] != role
            || file.get("language").is_some()
        {
            return Err("Windows physical discovery differs from retained inputs".into());
        }
    }
    if !expected.is_empty() {
        return Err("incomplete Windows physical discovery".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_physical_discovery_requires_all_held_documents_sources_and_roles() {
        let docs = [("notes.md", "# Notes"), ("guide.mdx", "# Fixture")];
        let files = [
            (
                r"source\index.ts",
                "source/index.ts",
                "export type Alias = string;",
                "source",
            ),
            (
                r"test\index.ts",
                "test/index.ts",
                "import '../source/index.js';",
                "test",
            ),
        ];
        let root = r"C:\Fixture Tree";
        let capture = json!({
            "root": root,
            "files": files.map(|(absolute, relative, content, _)| json!({
                "absPath": format!("{root}\\{absolute}"), "relPath": relative, "content": content,
            })),
            "fixtureReads": docs.into_iter().chain([("tsconfig.json", "{}"), ("dist-notes.md", "excluded")]).map(|(name, body)|
                (format!("{root}\\{name}"), body)
            ).collect::<BTreeMap<_, _>>(),
        });
        let mut discovered = files
            .map(|(absolute, relative, content, role)| {
                json!({
                    "absPath": format!("{root}\\{absolute}"), "relPath": relative,
                    "content": content, "role": role,
                })
            })
            .to_vec();
        discovered.extend(docs.map(|(name, body)| {
            json!({
                "absPath": format!("{root}\\{name}"), "relPath": name,
                "content": body, "role": "document",
            })
        }));
        let discovery = json!({"files": discovered});
        validate_physical_discovery(&capture, &discovery).unwrap();
        for (coordinate, invalid) in [
            (
                "/files/0/absPath",
                json!(r"D:\Fixture Tree\source\index.ts"),
            ),
            ("/files/1/role", json!("source")),
            ("/files/2/content", json!("# Changed notes")),
            ("/files/3/role", json!("source")),
        ] {
            let mut changed = discovery.clone();
            *changed.pointer_mut(coordinate).unwrap() = invalid;
            assert!(validate_physical_discovery(&capture, &changed).is_err());
        }
        let mut omitted = discovery;
        omitted["files"].as_array_mut().unwrap().pop();
        assert_eq!(
            validate_physical_discovery(&capture, &omitted)
                .unwrap_err()
                .to_string(),
            "incomplete Windows physical discovery"
        );
    }
}
