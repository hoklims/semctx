use crate::capture;
use rquickjs::{
    Context, Function, Module, Runtime,
    loader::{BuiltinLoader, BuiltinResolver},
};
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn verified_config(root: &Path) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    capture::verified_config(root).map(|(value, _)| value)
}

pub fn verified_config_source(root: &Path) -> Result<String, Box<dyn std::error::Error>> {
    capture::verified_config(root).map(|(_, source)| source)
}

fn captured_input(
    root: &Path,
    timestamp: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    capture::observe(
        root,
        timestamp,
        include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json")),
    )
}

fn retain_sources(root: &Path, timestamp: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(serde_json::to_string(&captured_input(root, timestamp)?)?)
}

#[cfg(unix)]
pub fn matches_ordinary_record(root: &Path) -> bool {
    captured_input(root, "").is_ok_and(|input| ordinary_record_input(root, &input))
}

#[cfg(unix)]
pub fn matches_ordinary_migration_record(root: &Path) -> bool {
    captured_migration_input(root, "").is_ok_and(|input| ordinary_record_input(root, &input))
}

#[cfg(unix)]
fn captured_migration_input(
    root: &Path,
    timestamp: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    capture::observe_one_migration(
        root,
        timestamp,
        include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json")),
    )
}

#[cfg(unix)]
fn ordinary_record_input(root: &Path, input: &serde_json::Value) -> bool {
    let config_path = root.join(".semctx/config.json");
    let Some(config) = config_path
        .to_str()
        .and_then(|path| input["fixtureReads"][path].as_str())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
    else {
        return false;
    };
    let Some(excludes) = config["exclude"].as_array() else {
        return false;
    };
    input["files"].as_array().is_some_and(|files| {
        files
            .iter()
            .filter_map(|file| file["relPath"].as_str())
            .any(|path| {
                path.strip_prefix("src/").is_some_and(|name| {
                    name.ends_with(".ts")
                        && !name.ends_with(".d.ts")
                        && !name.contains('/')
                        && excludes.iter().all(|pattern| {
                            pattern
                                .as_str()
                                .is_some_and(|pattern| !path.contains(pattern))
                        })
                })
            })
    })
}

#[cfg(unix)]
pub use capture::LocalSourceFence;

#[cfg(unix)]
pub fn retain_local_sources(
    root: &Path,
    timestamp: &str,
    expected: [u8; 32],
) -> Result<LocalSourceFence, Box<dyn std::error::Error>> {
    retain_sources_for_version(root, timestamp, expected, capture::CaptureVersion::Clean)
}

#[cfg(unix)]
pub fn retain_migration_sources(
    root: &Path,
    timestamp: &str,
    expected: [u8; 32],
) -> Result<LocalSourceFence, Box<dyn std::error::Error>> {
    retain_sources_for_version(
        root,
        timestamp,
        expected,
        capture::CaptureVersion::CleanOneMigration,
    )
}

#[cfg(all(unix, feature = "dirty-worktree-witness"))]
pub fn retain_dirty_sources(
    root: &Path,
    timestamp: &str,
    expected: [u8; 32],
) -> Result<LocalSourceFence, Box<dyn std::error::Error>> {
    retain_sources_for_version(
        root,
        timestamp,
        expected,
        capture::CaptureVersion::DirtyWorktree,
    )
}

#[cfg(unix)]
#[derive(Debug)]
pub struct SourceDigestMismatch;

#[cfg(unix)]
impl std::fmt::Display for SourceDigestMismatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TypeScript inputs changed before verification recording")
    }
}

#[cfg(unix)]
impl std::error::Error for SourceDigestMismatch {}

#[cfg(unix)]
fn retain_sources_for_version(
    root: &Path,
    timestamp: &str,
    expected: [u8; 32],
    version: capture::CaptureVersion,
) -> Result<LocalSourceFence, Box<dyn std::error::Error>> {
    let (input, retained) = capture::observe_with_local_fence(
        root,
        timestamp,
        include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json")),
        version,
    )?;
    let actual: [u8; 32] = Sha256::digest(serde_json::to_string(&input)?.as_bytes()).into();
    if actual != expected {
        return Err(SourceDigestMismatch.into());
    }
    Ok(retained)
}

pub fn source_digest(root: &Path, timestamp: &str) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    Ok(Sha256::digest(retain_sources(root, timestamp)?.as_bytes()).into())
}

pub enum Request<'a> {
    SnapshotAt(&'a str),
    #[cfg(all(unix, feature = "dirty-worktree-witness"))]
    DirtySnapshotAt {
        timestamp: &'a str,
        from_head: bool,
    },
    #[cfg(unix)]
    OrdinarySnapshotAt(&'a str),
    PublicationAt(&'a str),
    #[cfg(windows)]
    WindowsOrdinaryFirstRecordAt(&'a str),
    #[cfg(unix)]
    OrdinaryPublicationAt(&'a str),
    #[cfg(unix)]
    OrdinaryFirstRecordAt(&'a str),
    #[cfg(unix)]
    OrdinaryFirstMigrationAt(&'a str),
    #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
    TypeScriptPythonV2At(&'a str),
    CompilerSystemAt(&'a str),
    CapturedEvaluation,
}

#[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
#[doc(hidden)]
pub enum PinnedPackageObservation {
    Rows,
    CompilerSystem,
}

#[cfg(all(windows, feature = "windows-pinned-package-observation-witness"))]
#[doc(hidden)]
pub fn observe_pinned_windows_package(
    root: &Path,
    timestamp: &str,
    mode: PinnedPackageObservation,
) -> Result<Observation, Box<dyn std::error::Error>> {
    let package = capture::PinnedPackage::open(root)?;
    let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
    let observation = observe_input(
        capture::observe_pinned_package(&package, timestamp, sdk)?,
        ObservationMode {
            system_witness: matches!(mode, PinnedPackageObservation::CompilerSystem),
            captured_evaluation: false,
            publication_rows: matches!(mode, PinnedPackageObservation::Rows),
            publication_root_adr: false,
            publication_direct_type_claims: true,
            mixed_v2: false,
        },
    )?;
    let after = serde_json::to_string(&capture::observe_pinned_package(&package, timestamp, sdk)?)?;
    let after_digest: [u8; 32] = Sha256::digest(after.as_bytes()).into();
    if after_digest != observation.source_digest {
        return Err("pinned TypeScript package changed during observation".into());
    }
    package.revalidate()?;
    Ok(observation)
}

pub struct Observation {
    pub json: String,
    pub trace: String,
    pub source_digest: [u8; 32],
}

#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
pub use capture::RetainedTypeScriptPythonV2;

#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
pub fn matches_typescript_python_v2_config(source: &str) -> bool {
    capture::matches_typescript_python_v2_config(source)
}

#[cfg(all(unix, feature = "typescript-python-observation-witness"))]
pub fn observe_retained_typescript_python_v2(
    root: &Path,
    captured_at: &str,
) -> Result<(Observation, RetainedTypeScriptPythonV2), Box<dyn std::error::Error>> {
    let (input, retained) = capture::observe_typescript_python_v2(
        root,
        captured_at,
        include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json")),
    )?;
    let observation = observe_input(
        input,
        ObservationMode {
            system_witness: false,
            captured_evaluation: false,
            publication_rows: true,
            publication_root_adr: false,
            publication_direct_type_claims: true,
            mixed_v2: true,
        },
    )?;
    retained.bind_observation(&serde_json::from_str(&observation.json)?)?;
    retained.revalidate()?;
    Ok((observation, retained))
}

pub fn observe(
    root: &Path,
    request: Request<'_>,
) -> Result<Observation, Box<dyn std::error::Error>> {
    #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
    if let Request::TypeScriptPythonV2At(captured_at) = request {
        return observe_retained_typescript_python_v2(root, captured_at)
            .map(|(observation, _)| observation);
    }
    #[cfg(unix)]
    let publication_root_adr = matches!(request, Request::OrdinaryFirstRecordAt(_));
    #[cfg(not(unix))]
    let publication_root_adr = false;
    #[cfg(windows)]
    let publication_direct_type_claims =
        matches!(request, Request::WindowsOrdinaryFirstRecordAt(_));
    #[cfg(not(windows))]
    let publication_direct_type_claims = true;
    let (timestamp, system_witness, captured_evaluation, publication_rows) = match request {
        Request::SnapshotAt(time) => (time, false, false, false),
        #[cfg(all(unix, feature = "dirty-worktree-witness"))]
        Request::DirtySnapshotAt { timestamp, .. } => (timestamp, false, false, true),
        #[cfg(unix)]
        Request::OrdinarySnapshotAt(time) => (time, false, false, false),
        Request::PublicationAt(time) => (time, false, false, true),
        #[cfg(windows)]
        Request::WindowsOrdinaryFirstRecordAt(time) => (time, false, false, true),
        #[cfg(unix)]
        Request::OrdinaryPublicationAt(time)
        | Request::OrdinaryFirstRecordAt(time)
        | Request::OrdinaryFirstMigrationAt(time) => (time, false, false, true),
        #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
        Request::TypeScriptPythonV2At(time) => (time, false, false, true),
        Request::CompilerSystemAt(time) => (time, true, false, false),
        Request::CapturedEvaluation => ("", false, true, false),
    };
    let input = match request {
        #[cfg(all(unix, feature = "dirty-worktree-witness"))]
        Request::DirtySnapshotAt { from_head, .. } => capture::observe_dirty(
            root,
            timestamp,
            include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json")),
            if from_head {
                capture::CaptureVersion::DirtyHead
            } else {
                capture::CaptureVersion::DirtyWorktree
            },
        )?,
        #[cfg(unix)]
        Request::OrdinaryFirstMigrationAt(_) => captured_migration_input(root, timestamp)?,
        _ => captured_input(root, timestamp)?,
    };
    #[cfg(unix)]
    if matches!(
        request,
        Request::OrdinaryPublicationAt(_)
            | Request::OrdinaryFirstRecordAt(_)
            | Request::OrdinaryFirstMigrationAt(_)
    ) && !ordinary_record_input(root, &input)
    {
        return Err("tracked TypeScript publication inputs changed after route selection".into());
    }
    #[cfg(unix)]
    if matches!(request, Request::OrdinarySnapshotAt(_)) && !ordinary_record_input(root, &input) {
        return Err("unsupported ordinary TypeScript read inputs".into());
    }
    observe_input(
        input,
        ObservationMode {
            system_witness,
            captured_evaluation,
            publication_rows,
            publication_root_adr,
            publication_direct_type_claims,
            mixed_v2: false,
        },
    )
}

struct ObservationMode {
    system_witness: bool,
    captured_evaluation: bool,
    publication_rows: bool,
    publication_root_adr: bool,
    publication_direct_type_claims: bool,
    mixed_v2: bool,
}

fn observe_input(
    input: serde_json::Value,
    ObservationMode {
        system_witness,
        captured_evaluation,
        publication_rows,
        publication_root_adr,
        publication_direct_type_claims,
        mixed_v2,
    }: ObservationMode,
) -> Result<Observation, Box<dyn std::error::Error>> {
    #[cfg(not(all(unix, feature = "typescript-python-observation-witness")))]
    let _ = mixed_v2;
    let capture = serde_json::to_string(&input)?;
    let source_digest = Sha256::digest(capture.as_bytes()).into();
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(192 * 1024 * 1024);
    runtime.set_max_stack_size(4 * 1024 * 1024);
    let analysis_budget = if cfg!(all(target_os = "macos", target_arch = "x86_64"))
        && !system_witness
        && !captured_evaluation
    {
        std::time::Duration::from_secs(16)
    } else {
        std::time::Duration::from_secs(8)
    };
    let deadline = std::time::Instant::now() + analysis_budget;
    runtime.set_interrupt_handler(Some(Box::new(move || {
        std::time::Instant::now() >= deadline
    })));
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        "linux"
    };
    let path_module: &[u8] = if cfg!(windows) {
        include_bytes!("../assets/win32.js")
    } else {
        include_bytes!("../assets/posix.js")
    };
    let modules: &[(&str, &[u8])] = &[
        ("node:path", path_module), ("node:fs",include_bytes!("../assets/fs.js")),
        ("node:crypto",include_bytes!("../assets/crypto.js")), ("typescript",include_bytes!("../assets/compiler.js")),
        ("node:fs/promises", b"const denied = () => { return refuseHost('node:fs/promises'); }; export { denied as lstat, denied as readFile, denied as readdir };"),
        ("node:os", b"export function tmpdir() { return refuseHost('node:os.tmpdir'); }"),
        ("node:child_process", b"const denied = () => { return refuseHost('node:child_process'); }; export { denied as execFileSync, denied as spawnSync, denied as spawn };"),
        ("bun:sqlite", b"export class Database { constructor() { refuseHost('bun:sqlite'); } }"),
        ("node:module",b"export const builtinModules = Object.freeze(JSON.parse(hostBuiltinModules)); export const isBuiltin = () => refuseHost('node:module.isBuiltin');"),
    ];
    let (resolver, loader) = modules.iter().fold(
        (BuiltinResolver::default(), BuiltinLoader::default()),
        |(r, l), (name, code)| (r.with_module(*name), l.with_module(*name, *code)),
    );
    #[cfg(windows)]
    let (resolver, loader) = (
        resolver.with_module("posix.js"),
        loader.with_module("posix.js", include_bytes!("../assets/posix.js").as_slice()),
    );
    runtime.set_loader(resolver, loader);
    let context = Context::full(&runtime)?;
    let observation = context.with(|ctx| -> rquickjs::Result<Observation> {
        ctx.globals().set("fixtureText",capture)?;
        ctx.globals().set("capturedEvaluation",captured_evaluation)?;
        ctx.globals().set("publicationRows",publication_rows)?;
        ctx.globals().set("publicationRootAdr",publication_root_adr)?;
        ctx.globals().set("publicationDirectTypeClaims",publication_direct_type_claims)?;
        ctx.globals().set("hostPlatform",platform)?;
        ctx.globals().set("hostBuiltinModules",include_str!("../assets/builtin-modules.json"))?;
        ctx.globals().set("hostSha", Function::new(ctx.clone(), |text: String| format!("{:x}", Sha256::digest(text.as_bytes())))?)?;
        ctx.eval::<(), _>("globalThis.module = { exports: {} }; globalThis.fixtureInput = JSON.parse(fixtureText); globalThis.process = new Proxy({ platform: hostPlatform, nextTick: undefined, env: new Proxy({}, { get(_target, key) { if (key === \"LOG\") { traceHost(\"process.env.LOG absent\"); return undefined; } return refuseHost(\"process.env.\" + String(key)); } }) }, { get(target,key) { if (Object.hasOwn(target,key)) return target[key]; return refuseHost('process.'+String(key)); } }); globalThis.Bun = new Proxy({ Glob: class { constructor(pattern) { this.pattern=pattern; if (!['**/*.test.ts','**/*.spec.ts','test/**/*.ts'].includes(pattern)) refuseHost('Bun.Glob for '+pattern); } match(path) { if (this.pattern === 'test/**/*.ts') return path.startsWith('test/') && path.endsWith('.ts'); return path.endsWith(this.pattern.slice(4)); } } }, { get(target,key) { if (Object.hasOwn(target,key)) return target[key]; return refuseHost('Bun.'+String(key)); } });")?;
        #[cfg(all(unix, feature = "typescript-python-observation-witness"))]
        if mixed_v2 {
            ctx.eval::<(), _>(include_bytes!("../assets/typescript-python-globs.js").as_slice())?;
        }
        if let Err(error) = ctx.eval::<(), _>(include_bytes!("../assets/globals.js").as_slice()) {
            eprintln!("{:?}", ctx.catch()); return Err(error);
        }
        ctx.eval::<(), _>(include_bytes!(concat!(env!("OUT_DIR"), "/typescript.js")).as_slice())?;
        let entry = if system_witness {
            include_bytes!("../assets/system-witness.js").as_slice()
        } else {
            include_bytes!(concat!(env!("OUT_DIR"), "/analyzer.js")).as_slice()
        };
        let p = match Module::evaluate(ctx.clone(), "analyzer", entry) {
            Ok(promise) => promise, Err(error) => { eprintln!("{:?}",ctx.catch()); return Err(error); }
        };
        let outcome = p.finish::<()>();
        if let Some(reason) = ctx.globals().get::<_, Option<String>>("rejectedHostOperation")? {
            eprintln!("Unimplemented fixture host operation: {reason}");
            return Err(rquickjs::Error::Unknown);
        }
        if let Some(reason) = ctx.globals().get::<_, Option<String>>("rejectedCasePath")? {
            eprintln!("{reason}");
            return Err(rquickjs::Error::Unknown);
        }
        if let Err(e) = outcome { eprintln!("{:?}",ctx.catch()); return Err(e); }
        let trace: String = ctx.eval("JSON.stringify(hostTrace)")?;
        let json = ctx.globals().get("analysis")?;
        Ok(Observation { json, trace, source_digest })
    })?;
    Ok(observation)
}

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]
mod v8_shadow {

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FlatClaimScope {
        Ordinary,
        #[cfg(any(
            all(
                feature = "linux-x64-flat-v8-test-record-preview",
                target_os = "linux",
                target_arch = "x86_64"
            ),
            all(
                feature = "linux-arm64-flat-v8-test-witness",
                target_os = "linux",
                target_arch = "aarch64"
            ),
            all(
                feature = "macos-closed-v8-worker",
                target_os = "macos",
                target_arch = "aarch64"
            )
        ))]
        ExportFreeTests,
    }

    impl FlatClaimScope {
        fn export_free_tests(self) -> bool {
            #[cfg(any(
                all(
                    feature = "linux-x64-flat-v8-test-record-preview",
                    target_os = "linux",
                    target_arch = "x86_64"
                ),
                all(
                    feature = "linux-arm64-flat-v8-test-witness",
                    target_os = "linux",
                    target_arch = "aarch64"
                ),
                all(
                    feature = "macos-closed-v8-worker",
                    target_os = "macos",
                    target_arch = "aarch64"
                )
            ))]
            {
                self == Self::ExportFreeTests
            }
            #[cfg(not(any(
                all(
                    feature = "linux-x64-flat-v8-test-record-preview",
                    target_os = "linux",
                    target_arch = "x86_64"
                ),
                all(
                    feature = "linux-arm64-flat-v8-test-witness",
                    target_os = "linux",
                    target_arch = "aarch64"
                ),
                all(
                    feature = "macos-closed-v8-worker",
                    target_os = "macos",
                    target_arch = "aarch64"
                )
            )))]
            {
                false
            }
        }
    }

    use crate::capture::v8_overlay;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    use crate::v8_worker::{ObservationMode, VerifiedMember, observe_publication};
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    use std::fs;
    use std::{error::Error, path::Path};

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub const DEPENDENCY_FREE_V8_HEAD: &str = v8_overlay::DEPENDENCY_FREE_HEAD;

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub struct OverlayShadowObservation {
        retained: v8_overlay::CapturedOverlay,
        decoded: Value,
        dependency_free_claims_proved: bool,
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    impl OverlayShadowObservation {
        pub fn observation(&self) -> &Value {
            &self.decoded
        }

        pub fn proves_dependency_free_claims(&self) -> bool {
            self.dependency_free_claims_proved
        }

        pub fn config(&self) -> &Value {
            self.retained.config()
        }

        pub fn request_digest(&self) -> [u8; 32] {
            Sha256::digest(self.retained.request()).into()
        }

        pub fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
            self.retained.revalidate_local()
        }

        pub fn revalidate(&self, head: &str) -> Result<(), Box<dyn Error>> {
            if head != self.retained.git_coordinates().0 {
                return Err("overlay publication Git coordinate changed".into());
            }
            self.retained.revalidate()
        }
    }

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    pub struct ClosedWorkspaceObservation {
        retained: v8_overlay::CapturedOverlay,
        decoded: Value,
    }

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    impl ClosedWorkspaceObservation {
        pub fn observation(&self) -> &Value {
            &self.decoded
        }

        pub fn head(&self) -> &str {
            self.retained.git_coordinates().0
        }

        pub fn config(&self) -> &Value {
            self.retained.config()
        }

        pub fn request_digest(&self) -> [u8; 32] {
            Sha256::digest(self.retained.request()).into()
        }

        pub fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
            self.retained.revalidate_local()
        }

        pub fn revalidate(&self) -> Result<(), Box<dyn Error>> {
            self.retained.revalidate()
        }
    }

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    const CLOSED_CLAIMLESS_PROOF_PIN: &str =
        include_str!("../tests/native-v8-musl-arm64/driver/closed-claimless-proof.sha256");

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    const CLOSED_DIRECT_TYPES_PROOF_PIN: &str =
        include_str!("../tests/native-v8-musl-arm64/driver/closed-direct-types-proof.sha256");

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    #[derive(Clone, Copy)]
    pub enum ClosedProof {
        Claimless,
        DirectTypes,
    }

    #[cfg(test)]
    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    fn decode_claimless(
        stdout: &[u8],
        stderr: &[u8],
        root: &Path,
        at: &str,
        retained: &std::collections::BTreeMap<String, [u8; 32]>,
        request: &[u8],
        config: &Value,
    ) -> Result<Value, Box<dyn Error>> {
        decode_closed(
            (stdout, stderr),
            root,
            at,
            retained,
            request,
            config,
            ClosedProof::Claimless,
        )
    }

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    fn decode_closed(
        (stdout, stderr): (&[u8], &[u8]),
        root: &Path,
        at: &str,
        retained: &std::collections::BTreeMap<String, [u8; 32]>,
        request: &[u8],
        config: &Value,
        mode: ClosedProof,
    ) -> Result<Value, Box<dyn Error>> {
        let trace: Value = serde_json::from_slice(stderr)?;
        let (pin, receipt, other, verdict) = match mode {
            ClosedProof::Claimless => (
                CLOSED_CLAIMLESS_PROOF_PIN,
                "closedClaimlessProof",
                "closedDirectTypesProof",
                "claimless",
            ),
            ClosedProof::DirectTypes => (
                CLOSED_DIRECT_TYPES_PROOF_PIN,
                "closedDirectTypesProof",
                "closedClaimlessProof",
                "direct-types",
            ),
        };
        let proof_pin = pin.trim();
        digest_bytes(proof_pin)?;
        let proof = serde_json::json!({
            "requestSha256": format!("{:x}", Sha256::digest(request)),
            "stdoutSha256": format!("{:x}", Sha256::digest(stdout)),
            "proofModuleSha256": proof_pin,
            "verdict": verdict,
        });
        if trace["engine"] != "15.8.62.23-rusty"
            || trace["wasmGlobalAbsent"] != true
            || trace["reads"] != serde_json::json!([])
            || trace.get("dependencyFreeClaimShadow").is_some()
            || trace.get(other).is_some()
            || trace[receipt] != proof
        {
            return Err("unbound closed workspace V8 trace".into());
        }
        let dto: Value = serde_json::from_slice(stdout)?;
        let snapshot = &dto["snapshot"];
        let refs = &dto["references"];
        let claims_admitted = dto["rows"]["claims"]
            .as_array()
            .is_some_and(|claims| match mode {
                ClosedProof::Claimless => claims.is_empty(),
                ClosedProof::DirectTypes => {
                    !claims.is_empty()
                        && claims.iter().all(|claim| {
                            claim["kind"] == "contract"
                                && claim["verificationStatus"] == "statically_verified"
                        })
                }
            });
        if dto["claimVerdict"] != verdict
            || snapshot["schemaVersion"] != 1
            || snapshot["capturedAt"] != at
            || !is_sha256(&dto["repositoryGraphHash"])
            || !is_sha256(&dto["analysisInputHash"])
            || snapshot["repositoryGraphHash"] != dto["repositoryGraphHash"]
            || refs["schemaVersion"] != 1
            || refs["kind"] != "plane_a_unresolved_reference_index"
            || refs["references"] != serde_json::json!([])
            || refs["indexHash"]
                != "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
            || refs["indexHash"] != snapshot["unresolvedReferenceIndexHash"]
            || snapshot["workspace"]["diagnostics"] != serde_json::json!([])
            || !claims_admitted
            || !dto["rows"]["graph"]["nodes"].is_array()
            || !dto["rows"]["graph"]["edges"].is_array()
            || !dto["rows"]["evidence"].is_array()
        {
            return Err("invalid closed workspace V8 observation".into());
        }
        validate_closed_discovery(&dto, root, retained, config, FlatClaimScope::Ordinary)?;
        Ok(dto)
    }

    #[cfg(all(
        test,
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    #[test]
    fn retained_markdown_discovery_rejects_complete_omission_and_consistent_stale_rows() {
        let root = Path::new("/fixture");
        let documents = [
            (
                "src/direct.ts",
                "source",
                "typescript",
                "export type Name = string;",
            ),
            (
                "test/example.ts",
                "test",
                "typescript",
                "const value = 'fixture';",
            ),
            ("AGENTS.md", "document", "markdown", "# Ordinary heading\n"),
        ];
        let held = documents
            .iter()
            .map(|(path, _, _, bytes)| ((*path).into(), Sha256::digest(bytes.as_bytes()).into()))
            .collect();
        let mut files = Vec::new();
        let mut candidates = Vec::new();
        let mut ledger = Vec::new();
        for (path, role, language, content) in documents {
            files.push(serde_json::json!({"relPath":path,"absPath":format!("/fixture/{path}"),"role":role,"content":content}));
            candidates.push(serde_json::json!({"relPath":path,"language":language,"selectionDecision":"selected","reason":"SELECTED"}));
            ledger.push(serde_json::json!({
                "scope":{"selectedPaths":[path],"language":language},
                "selectionDecision":"selected","analysisOutcome":"analyzed","analysisReasons":[],"selectionReasons":[],
            }));
        }
        let dto = |files: &[Value], candidates: &[Value], ledger: &[Value], title: Option<&str>| {
            let evidence =
                serde_json::json!({"filePath":"AGENTS.md","startLine":1,"sourceKind":"document"});
            let graph = title.map_or_else(|| serde_json::json!({"nodes":[],"edges":[]}), |title| serde_json::json!({
                "nodes":[{"id":"doc:AGENTS.md","kind":"document","name":title,"filePath":"AGENTS.md","evidence":[evidence],"tags":[],"metadata":{"type":"doc","deprecated":false}}],
                "edges":[{"id":"edge:belongs_to:test","kind":"belongs_to","from":"doc:AGENTS.md","to":"repo:fixture","evidence":[evidence],"metadata":{}}],
            }));
            let evidence = title.map_or_else(Vec::new, |_| {
                let mut row = evidence;
                row["id"] = serde_json::json!("ev:document:AGENTS.md:1:0");
                vec![row]
            });
            serde_json::json!({
                "discovery":{"files":files,"candidates":candidates},
                "snapshot":{"sidecar":{"discoveryLedger":ledger}},
                "rows":{"graph":graph,"evidence":evidence,"claims":[]},
            })
        };
        let config = serde_json::json!({"exclude":[]});
        let validate = |dto: &Value| {
            validate_closed_discovery(dto, root, &held, &config, FlatClaimScope::ExportFreeTests)
        };
        validate(&dto(&files, &candidates, &ledger, Some("Ordinary heading"))).unwrap();
        let omitted = dto(&files[..2], &candidates[..2], &ledger[..2], None);
        assert_eq!(
            validate(&omitted).unwrap_err().to_string(),
            "incomplete V8 discovery"
        );
        files[2]["content"] = serde_json::json!("# Stale heading\n");
        let stale = dto(&files, &candidates, &ledger, Some("Stale heading"));
        assert_eq!(
            validate(&stale).unwrap_err().to_string(),
            "V8 discovery differs from independently retained input"
        );
    }

    fn flat_test_source(path: &str) -> bool {
        path.strip_prefix("test/")
            .and_then(|path| path.strip_suffix(".ts"))
            .is_some_and(|stem| {
                !stem.is_empty()
                    && stem
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
    }

    fn validate_closed_discovery(
        dto: &Value,
        root: &Path,
        retained: &std::collections::BTreeMap<String, [u8; 32]>,
        config: &Value,
        scope: FlatClaimScope,
    ) -> Result<(), Box<dyn Error>> {
        let snapshot = &dto["snapshot"];
        let exclude = config["exclude"]
            .as_array()
            .ok_or("missing legacy exclusions")?
            .iter()
            .map(|pattern| pattern.as_str().ok_or("invalid legacy exclusion"))
            .collect::<Result<Vec<_>, _>>()?;
        let mut expected = std::collections::BTreeMap::new();
        let mut expected_excluded = std::collections::BTreeSet::new();
        for (path, digest) in retained {
            let ignored = path.split('/').any(|part| {
                matches!(
                    part,
                    "node_modules"
                        | ".git"
                        | ".semctx"
                        | "dist"
                        | "build"
                        | "coverage"
                        | ".turbo"
                        | ".next"
                )
            }) || exclude.iter().any(|pattern| path.contains(*pattern));
            let (language, role) = if path.ends_with(".ts") {
                let role = if scope.export_free_tests() && flat_test_source(path) {
                    "test"
                } else {
                    "source"
                };
                ("typescript", role)
            } else if path == "README.md"
                || (scope.export_free_tests() && crate::capture::unix_root_document(path))
            {
                ("markdown", "document")
            } else {
                if !ignored {
                    expected_excluded.insert(path.as_str());
                }
                continue;
            };
            if ignored {
                return Err("retained V8 source is excluded by legacy discovery".into());
            }
            expected.insert(path.as_str(), (language, role, digest));
        }
        if !expected
            .values()
            .any(|(language, _, _)| *language == "typescript")
        {
            return Err("closed workspace requires retained TypeScript sources".into());
        }
        if scope.export_free_tests() && !expected.values().any(|(_, role, _)| *role == "test") {
            return Err("flat test coverage requires retained tests".into());
        }
        let discovered = dto["discovery"]["files"]
            .as_array()
            .ok_or("missing V8 discovery")?;
        let mut missing = expected.clone();
        for row in discovered {
            let path = row["relPath"].as_str().ok_or("missing V8 discovery path")?;
            let (_, role, digest) = missing.remove(path).ok_or("unexpected V8 discovery path")?;
            let content = row["content"]
                .as_str()
                .ok_or("missing V8 discovery bytes")?;
            if row["role"] != role
                || row["absPath"].as_str().map(Path::new) != Some(root.join(path).as_path())
                || Sha256::digest(content.as_bytes()).as_slice() != digest
                || (role == "source" && !ordinary_source(path, content))
            {
                return Err("V8 discovery differs from independently retained input".into());
            }
        }
        if !missing.is_empty() {
            return Err("incomplete V8 discovery".into());
        }
        let candidates = dto["discovery"]["candidates"]
            .as_array()
            .ok_or("missing V8 candidates")?;
        let mut missing = expected.clone();
        let mut seen = std::collections::BTreeSet::new();
        let mut excluded = expected_excluded.clone();
        for candidate in candidates {
            let path = candidate["relPath"]
                .as_str()
                .ok_or("missing V8 candidate path")?;
            if !seen.insert(path) {
                return Err("duplicate V8 candidate path".into());
            }
            if let Some((language, _, _)) = missing.remove(path) {
                if candidate["language"] != language
                    || candidate["selectionDecision"] != "selected"
                    || candidate["reason"] != "SELECTED"
                    || candidate.get("analysisOutcome").is_some()
                {
                    return Err("unsupported selected V8 candidate".into());
                }
            } else if !excluded.remove(path)
                || candidate["language"] != "unknown"
                || candidate["selectionDecision"] != "excluded"
                || candidate["analysisOutcome"] != "not_applicable"
                || candidate["reason"] != "LEGACY_UNSUPPORTED_EXTENSION"
            {
                return Err("unsupported V8 candidate exclusion".into());
            }
        }
        if !missing.is_empty() || !excluded.is_empty() {
            return Err("incomplete V8 candidate evidence".into());
        }
        let ledger = snapshot["sidecar"]["discoveryLedger"]
            .as_array()
            .ok_or("missing V8 analysis ledger")?;
        let mut analyzed = expected;
        let mut excluded = expected_excluded;
        for row in ledger {
            let paths = row["scope"]["selectedPaths"]
                .as_array()
                .ok_or("missing V8 analysis scope")?;
            let [path] = paths.as_slice() else {
                return Err("ambiguous V8 analysis scope".into());
            };
            let path = path.as_str().ok_or("missing V8 analyzed path")?;
            if row["selectionDecision"] == "excluded" {
                let reason = serde_json::json!(["LEGACY_UNSUPPORTED_EXTENSION"]);
                if !excluded.remove(path)
                    || row["scope"]["language"] != "unknown"
                    || row["analysisOutcome"] != "not_applicable"
                    || row["selectionReasons"] != reason
                    || row["analysisReasons"] != reason
                {
                    return Err("unsupported V8 analysis exclusion".into());
                }
                continue;
            }
            let (language, _, _) = analyzed.remove(path).ok_or("unexpected V8 analyzed path")?;
            if row["scope"]["language"] != language
                || row["selectionDecision"] != "selected"
                || row["analysisOutcome"] != "analyzed"
                || row["analysisReasons"] != serde_json::json!([])
                || row["selectionReasons"] != serde_json::json!([])
            {
                return Err("unconfirmed V8 analysis outcome".into());
            }
        }
        if !analyzed.is_empty() || !excluded.is_empty() {
            return Err("incomplete V8 analysis ledger".into());
        }
        Ok(())
    }

    fn is_sha256(value: &Value) -> bool {
        value
            .as_str()
            .and_then(|value| value.strip_prefix("sha256:"))
            .is_some_and(|digest| {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            })
    }

    fn ordinary_source(path: &str, content: &str) -> bool {
        !path.ends_with(".test.ts")
            && !path.ends_with(".spec.ts")
            && !path.split('/').any(|part| {
                matches!(
                    part,
                    "test" | "tests" | "__tests__" | "migration" | "migrations"
                )
            })
            && !path.starts_with("migrations")
            && ["vitest", "bun:test", "node:test"]
                .iter()
                .all(|token| !content.contains(token))
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub fn observe_closed_workspace_v8(
        root: &Path,
        at: &str,
        worker: &Path,
        length: u64,
        worker_pin: &str,
        frozen: &Path,
    ) -> Result<ClosedWorkspaceObservation, Box<dyn Error>> {
        observe_closed_workspace_v8_with_proof(
            root,
            at,
            worker,
            length,
            worker_pin,
            frozen,
            ClosedProof::Claimless,
        )
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub fn observe_closed_workspace_v8_with_proof(
        root: &Path,
        at: &str,
        worker: &Path,
        length: u64,
        worker_pin: &str,
        frozen: &Path,
        mode: ClosedProof,
    ) -> Result<ClosedWorkspaceObservation, Box<dyn Error>> {
        let retained = capture_closed(root, at)?;
        let output = observe_publication(
            VerifiedMember {
                path: worker,
                length,
                sha256: digest_bytes(worker_pin)?,
            },
            retained.root(),
            frozen,
            Sha256::digest(v8_overlay::EMPTY_LEDGER.as_bytes()).into(),
            retained.request().to_vec(),
            match mode {
                ClosedProof::Claimless => ObservationMode::ClosedClaimless,
                ClosedProof::DirectTypes => ObservationMode::ClosedDirectTypes,
            },
        )?;
        if !output.status.success() {
            return Err("pinned V8 worker refused closed workspace observation".into());
        }
        finish_closed(retained, at, &output.stdout, &output.stderr, mode)
    }

    #[cfg(target_os = "macos")]
    pub fn observe_closed_workspace_darwin_v8(
        root: &Path,
        at: &str,
        member: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
    ) -> Result<ClosedWorkspaceObservation, Box<dyn Error>> {
        observe_closed_workspace_darwin_v8_with_proof(
            root,
            at,
            member,
            frozen,
            ClosedProof::Claimless,
        )
    }

    #[cfg(target_os = "macos")]
    pub fn observe_closed_workspace_darwin_v8_with_proof(
        root: &Path,
        at: &str,
        member: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
        mode: ClosedProof,
    ) -> Result<ClosedWorkspaceObservation, Box<dyn Error>> {
        let retained = capture_closed(root, at)?;
        let (stdout, stderr) = match mode {
            ClosedProof::Claimless => member.observe(retained.root(), frozen, retained.request()),
            ClosedProof::DirectTypes => {
                member.observe_direct_types(retained.root(), frozen, retained.request())
            }
        }?;
        finish_closed(retained, at, &stdout, &stderr, mode)
    }

    #[cfg(target_os = "macos")]
    pub struct ClosedDarwinCandidate(v8_overlay::CapturedOverlay);

    #[cfg(target_os = "macos")]
    impl ClosedDarwinCandidate {
        pub fn capture(root: &Path, at: &str) -> Result<Self, Box<dyn Error>> {
            let retained = capture_closed(root, at)?;
            if !retained
                .retained_source_digests()
                .keys()
                .any(|path| path.ends_with(".ts") && !path.ends_with(".d.ts"))
            {
                return Err("closed workspace requires retained TypeScript sources".into());
            }
            Ok(Self(retained))
        }

        pub fn observe(
            self,
            at: &str,
            member: &crate::ClosedDarwinWorker<'_>,
            frozen: &Path,
        ) -> Result<ClosedWorkspaceObservation, Box<dyn Error>> {
            let retained = self.0;
            let (stdout, stderr) =
                member.observe_closed_auto(retained.root(), frozen, retained.request())?;
            let trace: Value = serde_json::from_slice(&stderr)?;
            let mode = match (
                trace.get("closedClaimlessProof"),
                trace.get("closedDirectTypesProof"),
            ) {
                (Some(_), None) => ClosedProof::Claimless,
                (None, Some(_)) => ClosedProof::DirectTypes,
                _ => return Err("expected exactly one closed workspace proof receipt".into()),
            };
            finish_closed(retained, at, &stdout, &stderr, mode)
        }
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    #[doc(hidden)]
    pub struct FlatWorkspaceObservation {
        retained: v8_overlay::CapturedOverlay,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    impl FlatWorkspaceObservation {
        pub fn head(&self) -> &str {
            self.retained.git_coordinates().0
        }

        pub fn config(&self) -> &Value {
            self.retained.config()
        }

        pub fn request_digest(&self) -> [u8; 32] {
            Sha256::digest(self.retained.request()).into()
        }

        pub fn output(&self) -> (&[u8], &[u8]) {
            (&self.stdout, &self.stderr)
        }

        pub fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
            self.retained.revalidate_local()
        }
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    #[doc(hidden)]
    pub fn observe_flat_workspace_darwin(
        root: &Path,
        at: &str,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
    ) -> Result<FlatWorkspaceObservation, Box<dyn Error>> {
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let retained = v8_overlay::capture_flat_workspace(root, at, sdk)?;
        let [stdout, stderr] = retained.observe_flat(worker, frozen, false)?;
        Ok(FlatWorkspaceObservation {
            retained,
            stdout,
            stderr,
        })
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    pub struct ProvedFlatWorkspace {
        retained: v8_overlay::CapturedOverlay,
        observation: Value,
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    impl ProvedFlatWorkspace {
        pub fn head(&self) -> &str {
            self.retained.git_coordinates().0
        }
        pub fn config(&self) -> &Value {
            self.retained.config()
        }
        pub fn request_digest(&self) -> [u8; 32] {
            Sha256::digest(self.retained.request()).into()
        }
        pub fn observation(&self) -> &Value {
            &self.observation
        }
        pub fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
            self.retained.revalidate_local()
        }
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    pub fn prove_flat_workspace_darwin(
        root: &Path,
        at: &str,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        FlatDarwinCandidate::capture(root, at)?.prove(at, worker, frozen)
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    pub struct FlatDarwinCandidate(v8_overlay::CapturedOverlay);

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    impl FlatDarwinCandidate {
        pub fn capture(root: &Path, at: &str) -> Result<Self, Box<dyn Error>> {
            let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
            Ok(Self(v8_overlay::capture_flat_workspace(root, at, sdk)?))
        }

        pub fn capture_for_test_coverage(root: &Path, at: &str) -> Result<Self, Box<dyn Error>> {
            let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
            Ok(Self(v8_overlay::capture_flat_test_workspace(
                root, at, sdk,
            )?))
        }

        pub fn has_paired_test_project(&self) -> bool {
            has_paired_test_project(&self.0)
        }

        pub fn require_source(&self, path: &str, hash: [u8; 32]) -> Result<(), Box<dyn Error>> {
            if self.0.retained_source_digests().get(path) != Some(&hash) {
                return Err("retained flat TypeScript source differs from selected input".into());
            }
            Ok(())
        }

        pub fn prove(
            self,
            at: &str,
            worker: &crate::ClosedDarwinWorker<'_>,
            frozen: &Path,
        ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
            let retained = self.0;
            let [stdout, stderr] = retained.observe_flat(worker, frozen, true)?;
            finish_flat_publication(retained, at, &stdout, &stderr, FlatClaimScope::Ordinary)
        }

        pub fn prove_zero_test_coverage(
            self,
            at: &str,
            worker: &crate::ClosedDarwinWorker<'_>,
            frozen: &Path,
        ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
            let retained = self.0;
            let [stdout, stderr] = retained.prove_flat_test_coverage(worker, frozen)?;
            finish_flat_publication(
                retained,
                at,
                &stdout,
                &stderr,
                FlatClaimScope::ExportFreeTests,
            )
        }
    }

    #[cfg(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    pub fn prove_flat_workspace_linux_x64(
        root: &Path,
        at: &str,
        worker: &Path,
        worker_length: u64,
        worker_pin: &str,
        frozen: &Path,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        prove_flat_linux_x64_with_scope(
            root,
            at,
            worker,
            worker_length,
            worker_pin,
            frozen,
            FlatClaimScope::Ordinary,
        )
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    fn has_paired_test_project(retained: &v8_overlay::CapturedOverlay) -> bool {
        let paths = retained.retained_source_digests();
        paths.contains_key("tsconfig.json")
            && paths.contains_key("test/tsconfig.json")
            && paths.keys().any(|path| flat_test_source(path))
    }

    #[cfg(all(
        feature = "linux-x64-flat-v8-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    pub struct FlatLinuxX64TestCandidate(v8_overlay::CapturedOverlay);

    #[cfg(all(
        feature = "linux-x64-flat-v8-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    impl FlatLinuxX64TestCandidate {
        pub fn capture(root: &Path, at: &str) -> Result<Self, Box<dyn Error>> {
            let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
            Ok(Self(v8_overlay::capture_flat_test_workspace(
                root, at, sdk,
            )?))
        }

        pub fn has_paired_test_project(&self) -> bool {
            has_paired_test_project(&self.0)
        }

        pub fn prove(
            self,
            at: &str,
            worker: &Path,
            worker_length: u64,
            worker_pin: &str,
            frozen: &Path,
        ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
            prove_captured_flat_linux_x64(
                self.0,
                at,
                worker,
                worker_length,
                worker_pin,
                frozen,
                FlatClaimScope::ExportFreeTests,
            )
        }
    }

    #[cfg(all(
        feature = "linux-x64-flat-v8-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    pub fn prove_flat_test_workspace_linux_x64(
        root: &Path,
        at: &str,
        worker: &Path,
        worker_length: u64,
        worker_pin: &str,
        frozen: &Path,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        FlatLinuxX64TestCandidate::capture(root, at)?.prove(
            at,
            worker,
            worker_length,
            worker_pin,
            frozen,
        )
    }

    #[cfg(all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    pub fn prove_flat_test_workspace_linux_arm64(
        root: &Path,
        at: &str,
        worker: &Path,
        worker_length: u64,
        worker_pin: &str,
        frozen: &Path,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        FlatLinuxArm64TestCandidate::capture(root, at)?.prove(
            at,
            worker,
            worker_length,
            worker_pin,
            frozen,
        )
    }

    #[cfg(all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    pub struct FlatLinuxArm64TestCandidate(v8_overlay::CapturedOverlay);

    #[cfg(all(
        feature = "linux-arm64-flat-v8-test-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    impl FlatLinuxArm64TestCandidate {
        pub fn capture(root: &Path, at: &str) -> Result<Self, Box<dyn Error>> {
            let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
            Ok(Self(v8_overlay::capture_flat_test_workspace(
                root, at, sdk,
            )?))
        }

        pub fn has_paired_test_project(&self) -> bool {
            has_paired_test_project(&self.0)
        }

        pub fn prove(
            self,
            at: &str,
            worker: &Path,
            worker_length: u64,
            worker_pin: &str,
            frozen: &Path,
        ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
            let retained = self.0;
            let member = VerifiedMember {
                path: worker,
                length: worker_length,
                sha256: digest_bytes(worker_pin)?,
            };
            let [stdout, stderr] = retained.prove_flat_linux(member, frozen)?;
            finish_flat_publication(
                retained,
                at,
                &stdout,
                &stderr,
                FlatClaimScope::ExportFreeTests,
            )
        }
    }

    #[cfg(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn prove_flat_linux_x64_with_scope(
        root: &Path,
        at: &str,
        worker: &Path,
        worker_length: u64,
        worker_pin: &str,
        frozen: &Path,
        scope: FlatClaimScope,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let retained = v8_overlay::capture_flat_workspace(root, at, sdk)?;
        prove_captured_flat_linux_x64(
            retained,
            at,
            worker,
            worker_length,
            worker_pin,
            frozen,
            scope,
        )
    }

    #[cfg(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn prove_captured_flat_linux_x64(
        retained: v8_overlay::CapturedOverlay,
        at: &str,
        worker: &Path,
        worker_length: u64,
        worker_pin: &str,
        frozen: &Path,
        scope: FlatClaimScope,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        let member = crate::v8_worker::VerifiedMember {
            path: worker,
            length: worker_length,
            sha256: digest_bytes(worker_pin)?,
        };
        let [stdout, stderr] = retained.prove_flat_linux(member, frozen)?;
        finish_flat_publication(retained, at, &stdout, &stderr, scope)
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    fn finish_flat_publication(
        retained: v8_overlay::CapturedOverlay,
        at: &str,
        stdout: &[u8],
        stderr: &[u8],
        scope: FlatClaimScope,
    ) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
        let observation = decode_flat_publication_in_scope(
            retained.request(),
            at,
            [stdout, stderr],
            retained.root(),
            retained.retained_source_digests(),
            retained.config(),
            scope,
        )?;
        Ok(ProvedFlatWorkspace {
            retained,
            observation,
        })
    }

    #[cfg(all(
        test,
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    fn decode_flat_publication(
        request: &[u8],
        at: &str,
        stdout: &[u8],
        stderr: &[u8],
        root: &Path,
        retained: &std::collections::BTreeMap<String, [u8; 32]>,
        config: &Value,
    ) -> Result<Value, Box<dyn Error>> {
        decode_flat_publication_in_scope(
            request,
            at,
            [stdout, stderr],
            root,
            retained,
            config,
            FlatClaimScope::Ordinary,
        )
    }

    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    fn decode_flat_publication_in_scope(
        request: &[u8],
        at: &str,
        [stdout, stderr]: [&[u8]; 2],
        root: &Path,
        retained: &std::collections::BTreeMap<String, [u8; 32]>,
        config: &Value,
        scope: FlatClaimScope,
    ) -> Result<Value, Box<dyn Error>> {
        let trace: Value = serde_json::from_slice(stderr)?;
        let dto: Value = serde_json::from_slice(stdout)?;
        let probes = &trace["flatFilesystemProbeObservation"];
        let verdict = dto["claimVerdict"]
            .as_str()
            .ok_or("missing flat claim verdict")?;
        let pin =
            include_str!("../tests/native-v8-musl-arm64/driver/flat-claims-proof.sha256").trim();
        let expected = serde_json::json!({
            "requestSha256": format!("{:x}", Sha256::digest(request)),
            "stdoutSha256": format!("{:x}", Sha256::digest(stdout)),
            "ledgerSha256": probes["ledgerSha256"],
            "probesSha256": format!("{:x}", Sha256::digest(serde_json::to_vec(&probes["calls"])?)),
            "proofModuleSha256": pin, "verdict": verdict,
        });
        let Some(claims) = dto["rows"]["claims"].as_array() else {
            return Err("missing flat claims".into());
        };
        let claims_valid = match verdict {
            "claimless" => claims.is_empty(),
            "direct-types" => {
                !claims.is_empty()
                    && claims.iter().all(|claim| {
                        claim["kind"] == "contract"
                            && claim["verificationStatus"] == "statically_verified"
                    })
            }
            _ => false,
        };
        let snapshot = &dto["snapshot"];
        let references = &dto["references"];
        let bound_claims = if scope.export_free_tests() {
            verdict == "direct-types"
                && trace["flatTestCoverageProof"]["verdict"]
                    == "direct-types-with-zero-test-coverage"
                && dto["rows"]["graph"]["edges"]
                    .as_array()
                    .is_some_and(|edges| {
                        edges.iter().all(|edge| {
                            !matches!(edge["kind"].as_str(), Some("covers" | "tested_by"))
                        })
                    })
        } else {
            trace.get("flatTestCoverageProof").is_none()
                && trace["flatDependencyClaimsProof"] == expected
        };
        if !bound_claims
            || !claims_valid
            || snapshot["schemaVersion"] != 1
            || snapshot["capturedAt"] != at
            || !is_sha256(&dto["repositoryGraphHash"])
            || !is_sha256(&dto["analysisInputHash"])
            || snapshot["repositoryGraphHash"] != dto["repositoryGraphHash"]
            || references["schemaVersion"] != 1
            || references["kind"] != "plane_a_unresolved_reference_index"
            || references["indexHash"]
                != "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
            || references["indexHash"] != snapshot["unresolvedReferenceIndexHash"]
            || references["references"] != serde_json::json!([])
            || snapshot["workspace"]["diagnostics"] != serde_json::json!([])
            || !dto["rows"]["graph"]["nodes"].is_array()
            || !dto["rows"]["graph"]["edges"].is_array()
            || !dto["rows"]["evidence"].is_array()
        {
            return Err("unbound flat dependency publication proof".into());
        }
        validate_closed_discovery(&dto, root, retained, config, scope)?;
        Ok(dto)
    }

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    fn capture_closed(
        root: &Path,
        at: &str,
    ) -> Result<v8_overlay::CapturedOverlay, Box<dyn Error>> {
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let retained = v8_overlay::capture_closed_workspace(root, at, sdk)?;
        if !retained.has_empty_dependency_ledger() {
            return Err("nonempty closed workspace dependency ledger".into());
        }
        Ok(retained)
    }

    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    fn finish_closed(
        retained: v8_overlay::CapturedOverlay,
        at: &str,
        stdout: &[u8],
        stderr: &[u8],
        mode: ClosedProof,
    ) -> Result<ClosedWorkspaceObservation, Box<dyn Error>> {
        let decoded = decode_closed(
            (stdout, stderr),
            retained.root(),
            at,
            retained.retained_source_digests(),
            retained.request(),
            retained.config(),
            mode,
        )?;
        retained.revalidate()?;
        Ok(ClosedWorkspaceObservation { retained, decoded })
    }

    #[cfg(test)]
    #[test]
    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    fn closed_workspace_observation_requires_complete_retained_source_and_empty_semantics() {
        let root = Path::new("/fixture");
        let at = "2026-12-06T00:00:00.000Z";
        let content = "const number = 1;\r\n";
        let digest = "sha256:4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
        let config: Value = serde_json::from_str(include_str!(
            "../../../packages/core/src/config-defaults-v1.json"
        ))
        .unwrap();
        let retained = std::collections::BTreeMap::from([
            ("src/main.ts".to_owned(), Sha256::digest(content).into()),
            ("package.json".to_owned(), Sha256::digest(b"{}").into()),
            (".gitignore".to_owned(), Sha256::digest(b"").into()),
        ]);
        let trace =
            serde_json::json!({"engine":"15.8.62.23-rusty","wasmGlobalAbsent":true,"reads":[]});
        let dto = serde_json::json!({
            "claimVerdict":"claimless", "analysisInputHash": digest, "repositoryGraphHash": digest,
            "references":{"schemaVersion":1,"kind":"plane_a_unresolved_reference_index","indexHash":digest,"references":[]},
            "snapshot":{"schemaVersion":1,"capturedAt":at,"repositoryGraphHash":digest,"unresolvedReferenceIndexHash":digest,
                "workspace":{"diagnostics":[]},"sidecar":{"discoveryLedger":[{
                    "scope":{"selectedPaths":["src/main.ts"],"language":"typescript"},
                    "selectionDecision":"selected","analysisOutcome":"analyzed","analysisReasons":[],"selectionReasons":[]
                },{
                    "scope":{"selectedPaths":["package.json"],"language":"unknown"},
                    "selectionDecision":"excluded","analysisOutcome":"not_applicable",
                    "selectionReasons":["LEGACY_UNSUPPORTED_EXTENSION"],"analysisReasons":["LEGACY_UNSUPPORTED_EXTENSION"]
                }]}},
            "rows":{"graph":{"nodes":[],"edges":[]},"evidence":[],"claims":[]},
            "discovery":{"files":[{"relPath":"src/main.ts","absPath":"/fixture/src/main.ts","role":"source","content":content}],
                "candidates":[{"relPath":"src/main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"},
                    {"relPath":"package.json","language":"unknown","selectionDecision":"excluded",
                        "analysisOutcome":"not_applicable","reason":"LEGACY_UNSUPPORTED_EXTENSION"}]}
        });
        let request = b"captured request";
        let decode = |payload: &Value, trace: &Value| {
            let stdout = serde_json::to_vec(payload).unwrap();
            let mut trace = trace.clone();
            trace["closedClaimlessProof"] = serde_json::json!({
                "requestSha256": format!("{:x}", Sha256::digest(request)),
                "stdoutSha256": format!("{:x}", Sha256::digest(&stdout)),
                "proofModuleSha256": CLOSED_CLAIMLESS_PROOF_PIN.trim(),
                "verdict": "claimless",
            });
            decode_claimless(
                &stdout,
                &serde_json::to_vec(&trace).unwrap(),
                root,
                at,
                &retained,
                request,
                &config,
            )
        };
        assert_eq!(decode(&dto, &trace).unwrap(), dto);
        let mut omitted = dto.clone();
        omitted["discovery"]["candidates"]
            .as_array_mut()
            .unwrap()
            .pop();
        omitted["snapshot"]["sidecar"]["discoveryLedger"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(decode(&omitted, &trace).is_err());

        #[cfg(all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        ))]
        {
            let decode_flat = |mut payload: Value| {
                payload["snapshot"]["sidecarDigest"] = serde_json::json!(format!(
                    "sha256:{:x}",
                    Sha256::digest(serde_json::to_vec(&payload["snapshot"]["sidecar"]).unwrap()),
                ));
                let stdout = serde_json::to_vec(&payload).unwrap();
                let mut trace = trace.clone();
                let calls =
                    serde_json::json!([["fileExists", "node_modules/example/package.json", true]]);
                let ledger = format!("{:x}", Sha256::digest(b"retained package ledger"));
                trace["flatFilesystemProbeObservation"] =
                    serde_json::json!({"ledgerSha256": ledger, "calls": calls});
                trace["flatDependencyClaimsProof"] = serde_json::json!({
                    "requestSha256": format!("{:x}", Sha256::digest(request)),
                    "stdoutSha256": format!("{:x}", Sha256::digest(&stdout)),
                    "ledgerSha256": ledger,
                    "probesSha256": format!("{:x}", Sha256::digest(serde_json::to_vec(&calls).unwrap())),
                    "proofModuleSha256": include_str!("../tests/native-v8-musl-arm64/driver/flat-claims-proof.sha256").trim(),
                    "verdict": "claimless",
                });
                decode_flat_publication(
                    request,
                    at,
                    &stdout,
                    &serde_json::to_vec(&trace).unwrap(),
                    root,
                    &retained,
                    &config,
                )
            };
            assert!(decode_flat(dto.clone()).is_ok());
            assert_eq!(
                decode_flat(omitted.clone()).unwrap_err().to_string(),
                "incomplete V8 candidate evidence"
            );
            let mut omitted_analysis = dto.clone();
            omitted_analysis["snapshot"]["sidecar"]["discoveryLedger"]
                .as_array_mut()
                .unwrap()
                .pop();
            assert_eq!(
                decode_flat(omitted_analysis).unwrap_err().to_string(),
                "incomplete V8 analysis ledger"
            );
        }

        let raw = serde_json::to_vec(&dto).unwrap();
        let reply = |trace: &Value, request: &[u8], stdout: &[u8]| {
            decode_claimless(
                stdout,
                &serde_json::to_vec(trace).unwrap(),
                root,
                at,
                &retained,
                request,
                &config,
            )
        };
        assert!(reply(&trace, request, &raw).is_err());
        let mut valid = trace.clone();
        let proof = serde_json::json!({
            "requestSha256": format!("{:x}", Sha256::digest(request)),
            "stdoutSha256": format!("{:x}", Sha256::digest(&raw)),
            "proofModuleSha256": CLOSED_CLAIMLESS_PROOF_PIN.trim(),
            "verdict":"claimless",
        });
        valid["closedClaimlessProof"] = proof;
        assert_eq!(reply(&valid, request, &raw).unwrap(), dto);
        let mut hidden_source = retained.clone();
        hidden_source.insert(
            "src/dist/hidden.ts".to_owned(),
            Sha256::digest(content).into(),
        );
        assert_eq!(
            decode_claimless(
                &raw,
                &serde_json::to_vec(&valid).unwrap(),
                root,
                at,
                &hidden_source,
                request,
                &config
            )
            .unwrap_err()
            .to_string(),
            "retained V8 source is excluded by legacy discovery",
        );

        assert!(reply(&valid, b"other request", &raw).is_err());
        let mut changed_raw = raw.clone();
        changed_raw.push(b' ');
        assert!(reply(&valid, request, &changed_raw).is_err());
        for (key, wrong) in [("proofModuleSha256", "different"), ("verdict", "refused")] {
            let mut changed = valid.clone();
            changed["closedClaimlessProof"][key] = serde_json::json!(wrong);
            assert!(reply(&changed, request, &raw).is_err());
        }

        for (coordinate, replacement) in [
            ("/rows/claims", serde_json::json!([{}])),
            ("/references/references", serde_json::json!([{}])),
            ("/snapshot/workspace/diagnostics", serde_json::json!([{}])),
            (
                "/snapshot/sidecar/discoveryLedger/0/analysisReasons",
                serde_json::json!(["PARTIAL"]),
            ),
            ("/discovery/files", serde_json::json!([])),
            ("/discovery/candidates", serde_json::json!([])),
            (
                "/discovery/files/0/content",
                serde_json::json!("const number = 1;\n"),
            ),
            ("/discovery/files/0/role", serde_json::json!("test")),
            (
                "/discovery/files/0/absPath",
                serde_json::json!("/other/src/main.ts"),
            ),
            (
                "/discovery/files/0/relPath",
                serde_json::json!("src/other.ts"),
            ),
        ] {
            let mut changed = dto.clone();
            *changed.pointer_mut(coordinate).unwrap() = replacement;
            assert!(decode(&changed, &trace).is_err(), "{coordinate}");
        }
        let mut changed = trace.clone();
        changed["reads"] = serde_json::json!(["node_modules/outside/index.d.ts"]);
        assert!(decode(&dto, &changed).is_err());
        let mut changed = trace;
        changed["dependencyFreeClaimShadow"] = serde_json::json!({});
        assert!(decode(&dto, &changed).is_err());
    }

    fn digest_bytes(pin: &str) -> Result<[u8; 32], Box<dyn Error>> {
        if pin.len() != 64 || !pin.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid V8 digest coordinate".into());
        }
        let mut digest = [0; 32];
        for (byte, offset) in digest.iter_mut().zip((0..64).step_by(2)) {
            *byte = u8::from_str_radix(&pin[offset..offset + 2], 16)?;
        }
        Ok(digest)
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    fn decode(
        stdout: &[u8],
        stderr: &[u8],
        at: &str,
        dependency_free_request: Option<&[u8]>,
    ) -> Result<Value, Box<dyn Error>> {
        let trace: Value = serde_json::from_slice(stderr)?;
        let expected_reads = if dependency_free_request.is_some() {
            serde_json::json!([])
        } else {
            serde_json::from_str(include_str!(
                "../tests/native-v8-windows/expected-read-paths.json"
            ))?
        };
        if trace["engine"] != "15.8.62.23-rusty"
            || trace["wasmGlobalAbsent"] != true
            || trace["reads"] != expected_reads
        {
            return Err("V8 dependency trace differs from pinned overlay".into());
        }
        let dto = decode_publication_dto(
            stdout,
            at,
            if dependency_free_request.is_some() {
                "refused"
            } else {
                "direct-types"
            },
        )?;
        if let Some(request) = dependency_free_request {
            let proof_pin = include_str!(
                "../tests/native-v8-musl-arm64/driver/dependency-free-claim-proof.sha256"
            )
            .trim();
            let proof = serde_json::json!({
                "requestSha256": format!("{:x}", Sha256::digest(request)),
                "stdoutSha256": format!("{:x}", Sha256::digest(stdout)),
                "proofModuleSha256": proof_pin,
                "partition": {"contractClaims":20,"behaviorClaims":22,"reciprocalPairs":38},
            });
            if trace["dependencyFreeClaimShadow"] != proof {
                return Err("unbound V8 dependency-free claim proof".into());
            }
            require_zod_claim_partition(&dto)?;
        }
        Ok(dto)
    }

    #[cfg(any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    fn decode_publication_dto(
        stdout: &[u8],
        at: &str,
        expected_verdict: &str,
    ) -> Result<Value, Box<dyn Error>> {
        let dto: Value = serde_json::from_slice(stdout)?;
        if dto["claimVerdict"] != expected_verdict
            || dto["snapshot"]["capturedAt"] != at
            || dto["repositoryGraphHash"]
                .as_str()
                .is_none_or(str::is_empty)
            || dto["analysisInputHash"].as_str().is_none_or(str::is_empty)
            || !dto["rows"]["graph"]["nodes"].is_array()
            || !dto["rows"]["graph"]["edges"].is_array()
            || !dto["rows"]["evidence"].is_array()
            || dto["rows"]["claims"].as_array().is_none_or(Vec::is_empty)
        {
            return Err("invalid V8 publication observation".into());
        }
        Ok(dto)
    }

    #[cfg(any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    fn require_zod_claim_partition(dto: &Value) -> Result<(), Box<dyn Error>> {
        let claims = dto["rows"]["claims"]
            .as_array()
            .ok_or("missing Zod claims")?;
        if claims.len() != 42
            || [
                ("contract", "statically_verified", 20),
                ("behavior", "tested", 22),
            ]
            .iter()
            .any(|(kind, status, count)| {
                claims
                    .iter()
                    .filter(|row| row["kind"] == *kind && row["verificationStatus"] == *status)
                    .count()
                    != *count
            })
        {
            return Err("unbound V8 dependency-free claim proof".into());
        }
        Ok(())
    }

    #[cfg(test)]
    #[test]
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    fn decoder_refuses_a_trace_from_a_different_dependency_observation() {
        let expected_reads: Value = serde_json::from_str(include_str!(
            "../tests/native-v8-windows/expected-read-paths.json"
        ))
        .unwrap();
        let mut trace = serde_json::json!({
            "engine": "15.8.62.23-rusty",
            "wasmGlobalAbsent": true,
            "reads": expected_reads,
        });
        let dto = br#"{
            "claimVerdict":"direct-types",
            "snapshot":{"capturedAt":"clock"},
            "repositoryGraphHash":"graph",
            "analysisInputHash":"input",
            "rows":{"graph":{"nodes":[],"edges":[]},"evidence":[],"claims":[{}]}
        }"#;
        assert!(decode(dto, &serde_json::to_vec(&trace).unwrap(), "clock", None).is_ok());
        trace["reads"].as_array_mut().unwrap().pop().unwrap();
        assert_eq!(
            decode(dto, &serde_json::to_vec(&trace).unwrap(), "clock", None)
                .unwrap_err()
                .to_string(),
            "V8 dependency trace differs from pinned overlay",
        );
    }

    #[cfg(test)]
    #[test]
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    fn dependency_free_decoder_requires_one_exact_bound_claim_receipt() {
        use serde_json::json;

        let mut claims =
            vec![json!({"kind":"contract","verificationStatus":"statically_verified"}); 20];
        claims.extend(vec![
            json!({"kind":"behavior","verificationStatus":"tested"});
            22
        ]);
        let mut dto = json!({
            "claimVerdict":"refused", "snapshot":{"capturedAt":"clock"},
            "repositoryGraphHash":"graph", "analysisInputHash":"input",
            "rows":{"graph":{"nodes":[],"edges":[]},"evidence":[],"claims":claims}
        });
        let request = b"retained-request";
        let stdout = serde_json::to_vec(&dto).unwrap();
        let receipt = json!({
            "requestSha256": format!("{:x}", Sha256::digest(request)),
            "stdoutSha256": format!("{:x}", Sha256::digest(&stdout)),
            "proofModuleSha256": include_str!("../tests/native-v8-musl-arm64/driver/dependency-free-claim-proof.sha256").trim(),
            "partition": {"contractClaims":20,"behaviorClaims":22,"reciprocalPairs":38},
        });
        let mut trace = json!({
            "engine":"15.8.62.23-rusty","wasmGlobalAbsent":true,"reads":[],
            "dependencyFreeClaimShadow": receipt
        });
        let validate = |trace: &Value, stdout: &[u8]| {
            decode(
                stdout,
                &serde_json::to_vec(trace).unwrap(),
                "clock",
                Some(request),
            )
        };
        assert!(validate(&trace, &stdout).is_ok());
        for key in [
            "requestSha256",
            "stdoutSha256",
            "proofModuleSha256",
            "partition",
        ] {
            trace["dependencyFreeClaimShadow"][key] = json!("foreign");
            assert!(validate(&trace, &stdout).is_err(), "{key}");
            trace["dependencyFreeClaimShadow"] = receipt.clone();
        }
        let mut changed_stdout = stdout.clone();
        changed_stdout.push(b'\n');
        assert!(validate(&trace, &changed_stdout).is_err());
        dto["rows"]["claims"][0]["verificationStatus"] = json!("tested");
        let changed_claim = serde_json::to_vec(&dto).unwrap();
        trace["dependencyFreeClaimShadow"]["stdoutSha256"] =
            json!(format!("{:x}", Sha256::digest(&changed_claim)));
        assert!(validate(&trace, &changed_claim).is_err());
        trace
            .as_object_mut()
            .unwrap()
            .remove("dependencyFreeClaimShadow");
        assert!(validate(&trace, &stdout).is_err());
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub fn observe_overlay_shadow(
        root: &Path,
        at: &str,
        worker: &Path,
        length: u64,
        worker_pin: &str,
        frozen: &Path,
        ledger: &str,
    ) -> Result<OverlayShadowObservation, Box<dyn Error>> {
        let retained = v8_overlay::capture(root, at, &fs::read(frozen.join("sdk.json"))?, ledger)?;
        observe_retained(retained, at, worker, length, worker_pin, frozen, false)
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub fn observe_dependency_free_v8_shadow(
        root: &Path,
        at: &str,
        worker: &Path,
        length: u64,
        worker_pin: &str,
        frozen: &Path,
    ) -> Result<OverlayShadowObservation, Box<dyn Error>> {
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let retained = v8_overlay::capture_dependency_free(root, at, sdk)?;
        observe_retained(retained, at, worker, length, worker_pin, frozen, true)
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    pub fn observe_installed_zod_v8(
        root: &Path,
        at: &str,
        worker: &Path,
        length: u64,
        worker_pin: &str,
        frozen: &Path,
        ledger: &str,
    ) -> Result<OverlayShadowObservation, Box<dyn Error>> {
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let retained = v8_overlay::capture_installed_zod(root, at, sdk, ledger)?;
        let output = observe_publication(
            VerifiedMember {
                path: worker,
                length,
                sha256: digest_bytes(worker_pin)?,
            },
            retained.root(),
            frozen,
            digest_bytes(v8_overlay::ZOD_INSTALLED_LEDGER_SHA256)?,
            retained.request().to_vec(),
            ObservationMode::InstalledZod,
        )?;
        if !output.status.success() {
            return Err("pinned V8 worker refused installed Zod observation".into());
        }
        let decoded = decode_installed_zod(&output.stdout, &output.stderr, at, retained.request())?;
        retained.revalidate()?;
        Ok(OverlayShadowObservation {
            retained,
            decoded,
            dependency_free_claims_proved: false,
        })
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub struct InstalledZodDarwinObservation {
        retained: v8_overlay::CapturedOverlay,
        decoded: Value,
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    impl InstalledZodDarwinObservation {
        pub fn observation(&self) -> &Value {
            &self.decoded
        }

        pub fn head(&self) -> &str {
            self.retained.git_coordinates().0
        }

        pub fn config(&self) -> &Value {
            self.retained.config()
        }

        pub fn request_digest(&self) -> [u8; 32] {
            Sha256::digest(self.retained.request()).into()
        }

        pub fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
            self.retained.revalidate_local()
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn observe_installed_zod_darwin(
        root: &Path,
        at: &str,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
    ) -> Result<InstalledZodDarwinObservation, Box<dyn Error>> {
        let ledger = crate::read_frozen_input(
            &frozen.join("installed-zod-inventory.json"),
            v8_overlay::ZOD_INSTALLED_LEDGER_SHA256,
        )?;
        let (observation, _, _) =
            finish_installed_zod_darwin(root, at, worker, frozen, std::str::from_utf8(&ledger)?)?;
        Ok(observation)
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn with_installed_zod_darwin_v8_witness<T>(
        root: &Path,
        at: &str,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
        ledger: &str,
        compare: impl FnOnce(&[u8], &[u8], &[u8]) -> Result<T, Box<dyn Error>>,
    ) -> Result<T, Box<dyn Error>> {
        let (observation, stdout, stderr) =
            finish_installed_zod_darwin(root, at, worker, frozen, ledger)?;
        let result = compare(observation.retained.request(), &stdout, &stderr)?;
        observation.retained.revalidate()?;
        Ok(result)
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    type InstalledZodDarwinReplay = (InstalledZodDarwinObservation, Vec<u8>, Vec<u8>);

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn finish_installed_zod_darwin(
        root: &Path,
        at: &str,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
        ledger: &str,
    ) -> Result<InstalledZodDarwinReplay, Box<dyn Error>> {
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let retained = v8_overlay::capture_installed_zod(root, at, sdk, ledger)?;
        let (stdout, stderr) =
            worker.observe_installed_zod(retained.root(), frozen, retained.request())?;
        let decoded = decode_installed_zod(&stdout, &stderr, at, retained.request())?;
        retained.revalidate()?;
        Ok((
            InstalledZodDarwinObservation { retained, decoded },
            stdout,
            stderr,
        ))
    }

    #[cfg(any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    fn decode_installed_zod(
        stdout: &[u8],
        stderr: &[u8],
        at: &str,
        request: &[u8],
    ) -> Result<Value, Box<dyn Error>> {
        let trace: Value = serde_json::from_slice(stderr)?;
        let proof_pin =
            include_str!("../tests/native-v8-musl-arm64/driver/installed-zod-claim-proof.sha256")
                .trim();
        let ledger_pin = v8_overlay::ZOD_INSTALLED_LEDGER_SHA256;
        let request_pin = format!("{:x}", Sha256::digest(request));
        let stdout_pin = format!("{:x}", Sha256::digest(stdout));
        let proof = serde_json::json!({
            "requestSha256": request_pin, "stdoutSha256": stdout_pin,
            "ledgerSha256": ledger_pin, "proofModuleSha256": proof_pin,
            "partition": {"contractClaims":20,"behaviorClaims":22,"reciprocalPairs":38},
        });
        let probes = &trace["zodFilesystemProbeObservation"];
        if trace["engine"] != "15.8.62.23-rusty"
            || trace["wasmGlobalAbsent"] != true
            || trace.get("dependencyFreeClaimShadow").is_some()
            || trace.get("closedClaimlessProof").is_some()
            || trace["installedZodClaimProof"] != proof
            || probes["requestSha256"] != request_pin
            || probes["stdoutSha256"] != stdout_pin
            || probes["ledgerSha256"] != ledger_pin
        {
            return Err("unbound installed Zod worker observation".into());
        }
        let input: Value = serde_json::from_slice(request)?;
        let metadata = input["overlay"]["metadata"]
            .as_str()
            .ok_or("missing Zod ledger bytes")?;
        if format!("{:x}", Sha256::digest(metadata.as_bytes())) != ledger_pin {
            return Err("unbound installed Zod ledger".into());
        }
        let ledger: Value = serde_json::from_str(metadata)?;
        verify_zod_probes(
            probes,
            &trace["reads"],
            &ledger,
            &input["overlay"]["contents"],
        )?;

        let dto = decode_publication_dto(stdout, at, "refused")?;
        if dto["references"]["references"] != serde_json::json!([])
            || dto["snapshot"]["workspace"]["diagnostics"] != serde_json::json!([])
        {
            return Err("invalid installed Zod publication observation".into());
        }
        require_zod_claim_partition(&dto)?;
        Ok(dto)
    }

    #[cfg(any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    fn verify_zod_probes(
        probes: &Value,
        trace_reads: &Value,
        ledger: &Value,
        contents: &Value,
    ) -> Result<(), Box<dyn Error>> {
        use std::collections::BTreeSet;
        let files = ledger["files"]
            .as_object()
            .ok_or("missing Zod file inventory")?;
        let dirs: BTreeSet<String> = serde_json::from_value(ledger["directories"].clone())?;
        let contents = contents.as_object().ok_or("missing Zod readable inputs")?;
        let calls = probes["calls"]
            .as_array()
            .filter(|calls| calls.len() <= 4096)
            .ok_or("invalid installed Zod probe observations")?;
        let mut seen = BTreeSet::new();
        let mut operations = BTreeSet::new();
        let mut reads = BTreeSet::new();
        let mut observed_missing = false;
        for call in calls {
            let tuple = call.as_array().ok_or("invalid Zod probe")?;
            let [operation, path, outcome] = tuple.as_slice() else {
                return Err("invalid Zod probe".into());
            };
            let operation = operation.as_str().ok_or("invalid Zod probe operation")?;
            let path = path
                .as_str()
                .filter(|path| {
                    path.len() <= 1024
                        && (*path == "node_modules/zod" || path.starts_with("node_modules/zod/"))
                        && !path.contains('\\')
                        && !path.split('/').any(|name| matches!(name, "" | "." | ".."))
                })
                .ok_or("invalid Zod probe path")?;
            if !seen.insert((operation, path)) {
                return Err("duplicate installed Zod probe".into());
            }
            operations.insert(operation);
            let valid = match operation {
                "fileExists" => outcome.as_bool() == Some(files.contains_key(path)),
                "directoryExists" => outcome.as_bool() == Some(dirs.contains(path)),
                "realpath" => {
                    (files.contains_key(path) || dirs.contains(path))
                        && outcome.as_str() == Some(path)
                }
                "readFile" => {
                    let is_readable = contents.contains_key(path);
                    if is_readable {
                        reads.insert(path);
                    }
                    outcome.as_bool() == Some(is_readable)
                }
                _ => false,
            };
            if !valid {
                return Err("installed Zod probe differs from retained inputs".into());
            }
            observed_missing |= operation == "fileExists"
                && path == "node_modules/zod/v3/ZodError.cts"
                && outcome.as_bool() == Some(false);
        }
        if operations != BTreeSet::from(["directoryExists", "fileExists", "readFile", "realpath"])
            || !observed_missing
            || !reads.contains("node_modules/zod/package.json")
            || !reads.contains("node_modules/zod/v3/ZodError.d.cts")
            || *trace_reads != serde_json::json!(reads)
        {
            return Err("incomplete installed Zod probe observation".into());
        }
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    #[test]
    fn installed_zod_probes_reject_false_resolution_receipt() {
        let manifest = "node_modules/zod/package.json";
        let declaration = "node_modules/zod/v3/ZodError.d.cts";
        let absent = "node_modules/zod/v3/ZodError.cts";
        let ledger = serde_json::json!({"files":{(manifest):[], (declaration):[]}, "directories":["node_modules/zod"]});
        let contents =
            serde_json::json!({(manifest):"{}",(declaration):"declare class ZodError {}"});
        let reads = serde_json::json!([manifest, declaration]);
        let mut probes = serde_json::json!({"calls":[
            ["readFile", manifest, true], ["readFile", declaration, true],
            ["directoryExists", "node_modules/zod", true], ["realpath", declaration, declaration],
            ["fileExists", absent, false],
        ]});
        verify_zod_probes(&probes, &reads, &ledger, &contents).unwrap();
        probes["calls"][4][2] = serde_json::json!(true);
        assert!(verify_zod_probes(&probes, &reads, &ledger, &contents).is_err());
        probes["calls"].as_array_mut().unwrap().pop();
        assert!(verify_zod_probes(&probes, &reads, &ledger, &contents).is_err());
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    fn observe_retained(
        retained: v8_overlay::CapturedOverlay,
        at: &str,
        worker: &Path,
        length: u64,
        worker_pin: &str,
        frozen: &Path,
        dependency_free: bool,
    ) -> Result<OverlayShadowObservation, Box<dyn Error>> {
        let ledger = if dependency_free {
            Sha256::digest(v8_overlay::EMPTY_LEDGER.as_bytes()).into()
        } else {
            digest_bytes(v8_overlay::LEDGER_SHA256)?
        };
        let output = observe_publication(
            VerifiedMember {
                path: worker,
                length,
                sha256: digest_bytes(worker_pin)?,
            },
            retained.root(),
            frozen,
            ledger,
            retained.request().to_vec(),
            if dependency_free {
                ObservationMode::DependencyFreeClaimShadow
            } else {
                ObservationMode::Overlay
            },
        )?;
        if !output.status.success() {
            return Err("pinned V8 worker refused overlay observation".into());
        }
        let decoded = decode(
            &output.stdout,
            &output.stderr,
            at,
            dependency_free.then_some(retained.request()),
        )?;
        retained.revalidate()?;
        Ok(OverlayShadowObservation {
            retained,
            decoded,
            dependency_free_claims_proved: dependency_free,
        })
    }
}

#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    target_os = "linux",
    target_arch = "aarch64"
))]
#[doc(hidden)]
pub fn private_v8_first_record_head_for_config(bytes: &[u8]) -> Option<&'static str> {
    crate::capture::v8_overlay::private_record_head_for_config(bytes)
}

#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    target_os = "linux",
    target_arch = "aarch64"
))]
pub use v8_shadow::{
    ClosedProof, ClosedWorkspaceObservation, DEPENDENCY_FREE_V8_HEAD, OverlayShadowObservation,
    observe_closed_workspace_v8, observe_closed_workspace_v8_with_proof,
    observe_dependency_free_v8_shadow, observe_installed_zod_v8, observe_overlay_shadow,
};

#[cfg(all(
    feature = "macos-closed-v8-worker",
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub use v8_shadow::{
    ClosedDarwinCandidate, ClosedProof, ClosedWorkspaceObservation,
    observe_closed_workspace_darwin_v8, observe_closed_workspace_darwin_v8_with_proof,
};

#[cfg(all(
    feature = "macos-closed-v8-worker",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub use v8_shadow::{
    InstalledZodDarwinObservation, observe_installed_zod_darwin,
    with_installed_zod_darwin_v8_witness,
};

#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]
#[doc(hidden)]
pub fn capture_dependency_free_v8_request(
    root: &Path,
    at: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
    let capture = capture::v8_overlay::capture_dependency_free(root, at, sdk)?;
    Ok(capture.request().to_vec())
}

#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]
#[doc(hidden)]
pub fn capture_closed_workspace_v8_request(
    root: &Path,
    at: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
    let capture = capture::v8_overlay::capture_closed_workspace(root, at, sdk)?;
    Ok(capture.request().to_vec())
}

#[cfg(all(
    feature = "macos-closed-v8-worker",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[doc(hidden)]
pub use v8_shadow::{
    FlatDarwinCandidate, FlatWorkspaceObservation, observe_flat_workspace_darwin,
    prove_flat_workspace_darwin,
};

#[cfg(any(
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ),
    all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )
))]
#[doc(hidden)]
pub use v8_shadow::ProvedFlatWorkspace;

#[cfg(all(
    feature = "linux-x64-flat-v8-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
#[doc(hidden)]
pub use v8_shadow::prove_flat_workspace_linux_x64;

#[cfg(all(
    feature = "linux-x64-flat-v8-test-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
#[doc(hidden)]
pub use v8_shadow::{FlatLinuxX64TestCandidate, prove_flat_test_workspace_linux_x64};

#[cfg(all(
    feature = "linux-arm64-flat-v8-test-witness",
    target_os = "linux",
    target_arch = "aarch64"
))]
#[doc(hidden)]
pub use v8_shadow::{
    FlatLinuxArm64TestCandidate, ProvedFlatWorkspace, prove_flat_test_workspace_linux_arm64,
};
