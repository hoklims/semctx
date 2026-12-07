#[cfg(any(test, not(all(target_os = "linux", target_arch = "x86_64"))))]
use super::retained_overlay::Ledger;
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
use super::retained_overlay::readable_dependency;
use super::retained_overlay::{HeldFile, hash};
use super::{
    CaptureVersion, Directory, LocalSourceFence, git, local_source_fence, observe_inputs_guarded,
    open_root, require,
};
use rustix::fs::{Mode, OFlags, open};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[cfg(any(test, not(all(target_os = "linux", target_arch = "x86_64"))))]
use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-witness",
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
use super::RetainedFlatDependencies;

type Failure = Box<dyn std::error::Error>;

#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), test))]
const HEAD: &str = "3ad702542b620506aef816470dda55973d222e3d";
#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), test))]
const TREE: &str = "1d429160f9c58b1244eb61dad794358ce83c7c51";
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(crate) const LEDGER_SHA256: &str =
    "25c5b5920b5f9075aca0009335f0b11b52fc86fa5624db7cda1e5be548c0ece2";
#[cfg(any(
    all(target_os = "linux", target_arch = "aarch64"),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "macos-closed-v8-worker"
    )
))]
pub(crate) const ZOD_INSTALLED_LEDGER_SHA256: &str =
    "2199e32d18905dace65ccf9ce3b951cd3bd708be187592b76f2de1c9e9c4ba91";
const SDK_SHA256: &str = "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc";
const REQUEST_LIMIT: usize = 17 * 1024 * 1024;

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(crate) const DEPENDENCY_FREE_HEAD: &str = "bc85638ef017bd7561b2b6332c54492cace2d69e";
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(crate) const EMPTY_LEDGER: &str = r#"{"directories":[],"files":{}}"#;

#[cfg(target_os = "linux")]
#[cfg(not(all(
    feature = "linux-x64-flat-v8-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
)))]
pub(crate) fn private_record_head_for_config(bytes: &[u8]) -> Option<&'static str> {
    let profile = if super::matches_default_v8_config(bytes) {
        OverlayAdmission::PinnedDependencies
    } else if super::matches_dependency_free_v8_config(bytes) {
        OverlayAdmission::DependencyFree
    } else {
        return None;
    };
    profile.git_coordinates().map(|(head, _)| head)
}

#[derive(Clone, Copy)]
pub(crate) enum OverlayAdmission {
    #[cfg(any(all(target_os = "linux", target_arch = "aarch64"), test))]
    PinnedDependencies,
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    DependencyFree,
    #[cfg(any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            target_arch = "aarch64",
            feature = "macos-closed-v8-worker"
        )
    ))]
    InstalledZod,
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    ClosedWorkspace,
    #[cfg(any(
        all(
            feature = "linux-x64-flat-v8-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    FlatWorkspace,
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
    FlatTestWorkspace,
}

impl OverlayAdmission {
    pub(super) fn dependency_free(self) -> bool {
        match self {
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            Self::DependencyFree | Self::ClosedWorkspace => true,
            _ => false,
        }
    }

    pub(super) fn closed_workspace(self) -> bool {
        match self {
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            Self::ClosedWorkspace => true,
            #[cfg(any(
                all(
                    feature = "linux-x64-flat-v8-record-preview",
                    target_os = "linux",
                    target_arch = "x86_64"
                ),
                all(
                    feature = "macos-closed-v8-worker",
                    target_os = "macos",
                    target_arch = "aarch64"
                )
            ))]
            Self::FlatWorkspace => true,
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
            Self::FlatTestWorkspace => true,
            #[cfg(any(test, not(all(target_os = "linux", target_arch = "x86_64"))))]
            _ => false,
        }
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
    pub(super) fn allows_plain_test_config(self) -> bool {
        matches!(self, Self::FlatTestWorkspace)
    }

    pub(super) fn uses_dependency_free_source_profile(self) -> bool {
        self.dependency_free() || self.installed_zod()
    }

    fn installed_zod(self) -> bool {
        match self {
            #[cfg(any(
                all(target_os = "linux", target_arch = "aarch64"),
                all(
                    target_os = "macos",
                    target_arch = "aarch64",
                    feature = "macos-closed-v8-worker"
                )
            ))]
            Self::InstalledZod => true,
            _ => false,
        }
    }

    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    fn ledger_pin(self) -> &'static str {
        match self {
            #[cfg(any(
                all(target_os = "linux", target_arch = "aarch64"),
                all(
                    target_os = "macos",
                    target_arch = "aarch64",
                    feature = "macos-closed-v8-worker"
                )
            ))]
            Self::InstalledZod => ZOD_INSTALLED_LEDGER_SHA256,
            _ => LEDGER_SHA256,
        }
    }

    fn requires_closed_git_inputs(self) -> bool {
        self.closed_workspace() || self.installed_zod()
    }

    fn git_coordinates(self) -> Option<(&'static str, &'static str)> {
        match self {
            #[cfg(any(all(target_os = "linux", target_arch = "aarch64"), test))]
            Self::PinnedDependencies => Some((HEAD, TREE)),
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            Self::DependencyFree => Some((
                DEPENDENCY_FREE_HEAD,
                "cc36f7adb538b06b1eea12deccc77ed7eddeace6",
            )),
            #[cfg(any(
                all(target_os = "linux", target_arch = "aarch64"),
                all(
                    target_os = "macos",
                    target_arch = "aarch64",
                    feature = "macos-closed-v8-worker"
                )
            ))]
            Self::InstalledZod => Self::DependencyFree.git_coordinates(),
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            Self::ClosedWorkspace => None,
            #[cfg(any(
                all(
                    feature = "linux-x64-flat-v8-record-preview",
                    target_os = "linux",
                    target_arch = "x86_64"
                ),
                all(
                    feature = "macos-closed-v8-worker",
                    target_os = "macos",
                    target_arch = "aarch64"
                )
            ))]
            Self::FlatWorkspace => None,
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
            Self::FlatTestWorkspace => None,
        }
    }

    pub(super) fn check_git(self, root: &Path, head: &str) -> Result<(), Failure> {
        let Some((expected_head, expected_tree)) = self.git_coordinates() else {
            return Ok(());
        };
        let mut status_args = Vec::new();
        if self.installed_zod() {
            status_args.extend(["-c", "core.fsmonitor=false"]);
        }
        status_args.extend(["status", "--porcelain=v1", "--untracked-files=all", "-z"]);
        require(
            head == expected_head
                && std::str::from_utf8(&git(root, &["rev-parse", "HEAD^{tree}"])?)?.trim_end()
                    == expected_tree
                && git(root, &status_args)?.is_empty(),
            "expected the pinned clean TypeScript overlay checkout",
        )?;
        Ok(())
    }

    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    fn check_dependencies(self, ledger: &Ledger, directory: &Directory) -> io::Result<()> {
        if self.dependency_free() {
            return require(
                directory
                    .entry("node_modules")
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
                "expected absent TypeScript overlay dependencies",
            );
        }
        ledger.check_tree(directory)
    }
}

pub(crate) struct CapturedOverlay {
    root: PathBuf,
    root_handle: File,
    profile: OverlayAdmission,
    coordinates: Option<(String, String)>,
    held: Vec<HeldFile>,
    source_fence: LocalSourceFence,
    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker", test))]
    config: Value,
    dependencies: HeldDependencies,
    request: Vec<u8>,
}

enum HeldDependencies {
    #[cfg(any(test, not(all(target_os = "linux", target_arch = "x86_64"))))]
    Historical(Ledger),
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
    Flat(RetainedFlatDependencies),
}

impl CapturedOverlay {
    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker"))]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker", test))]
    pub(crate) fn config(&self) -> &Value {
        &self.config
    }

    pub(crate) fn request(&self) -> &[u8] {
        &self.request
    }

    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker"))]
    pub(crate) fn retained_source_digests(&self) -> &BTreeMap<String, [u8; 32]> {
        &self.source_fence.digests
    }

    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker"))]
    #[cfg(not(all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    pub(crate) fn has_empty_dependency_ledger(&self) -> bool {
        matches!(&self.dependencies, HeldDependencies::Historical(ledger) if ledger.files.is_empty() && ledger.dirs.is_empty())
    }

    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker"))]
    pub(crate) fn git_coordinates(&self) -> (&str, &str) {
        self.coordinates
            .as_ref()
            .map(|(head, tree)| (head.as_str(), tree.as_str()))
            .or_else(|| self.profile.git_coordinates())
            .expect("captured Git coordinates")
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    pub(crate) fn observe_flat(
        &self,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
        prove_claims: bool,
    ) -> Result<[Vec<u8>; 2], Failure> {
        let HeldDependencies::Flat(flat) = &self.dependencies else {
            return Err("missing retained flat workspace".into());
        };
        self.revalidate()?;
        let digest = flat.ledger_digest();
        let (stdout, stderr) = if prove_claims {
            worker.prove_flat_dependency_claims(&self.root, frozen, &self.request, digest)?
        } else {
            worker.observe_flat_dependencies(&self.root, frozen, &self.request, digest)?
        };
        flat.validate_trace(&self.request, &stdout, &stderr)?;
        self.revalidate()?;
        Ok([stdout, stderr])
    }

    #[cfg(all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    pub(crate) fn prove_flat_test_coverage(
        &self,
        worker: &crate::ClosedDarwinWorker<'_>,
        frozen: &Path,
    ) -> Result<[Vec<u8>; 2], Failure> {
        let HeldDependencies::Flat(flat) = &self.dependencies else {
            return Err("missing retained flat workspace".into());
        };
        self.revalidate()?;
        let (stdout, stderr) = worker.prove_flat_test_coverage(
            &self.root,
            frozen,
            &self.request,
            flat.ledger_digest(),
        )?;
        flat.validate_trace(&self.request, &stdout, &stderr)?;
        flat.validate_test_coverage_trace(&self.request, &stdout, &stderr)?;
        self.revalidate()?;
        Ok([stdout, stderr])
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
        )
    ))]
    pub(crate) fn prove_flat_linux(
        &self,
        worker: crate::v8_worker::VerifiedMember<'_>,
        frozen: &Path,
    ) -> Result<[Vec<u8>; 2], Failure> {
        use crate::v8_worker::{ObservationMode, observe_publication};
        use sha2::Digest;
        use std::os::unix::process::ExitStatusExt;
        let flat = match &self.dependencies {
            HeldDependencies::Flat(flat) => flat,
            #[cfg(any(test, target_arch = "aarch64"))]
            HeldDependencies::Historical(_) => return Err("missing retained flat workspace".into()),
        };
        require(
            worker.length <= 64 * 1024 * 1024,
            if cfg!(target_arch = "x86_64") {
                "flat worker exceeds x64 size bound"
            } else {
                "flat worker exceeds ARM64 size bound"
            },
        )?;
        self.revalidate()?;
        #[cfg(all(
            feature = "linux-x64-flat-v8-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        let mode = if self.profile.allows_plain_test_config() {
            ObservationMode::FlatTestCoverageProof
        } else {
            ObservationMode::FlatDependencyProof
        };
        #[cfg(all(
            target_arch = "x86_64",
            not(feature = "linux-x64-flat-v8-test-record-preview")
        ))]
        let mode = ObservationMode::FlatDependencyProof;
        #[cfg(target_arch = "aarch64")]
        let mode = ObservationMode::FlatTestCoverageProof;
        let output = observe_publication(
            worker,
            &self.root,
            frozen,
            sha2::Sha256::digest(flat.metadata().as_bytes()).into(),
            self.request.clone(),
            mode,
        )?;
        require(
            output.status.success(),
            format!("worker status {}", output.status.into_raw()),
        )?;
        flat.validate_trace(&self.request, &output.stdout, &output.stderr)?;
        #[cfg(any(
            target_arch = "aarch64",
            feature = "linux-x64-flat-v8-test-record-preview"
        ))]
        if self.profile.allows_plain_test_config() {
            flat.validate_test_coverage_trace(&self.request, &output.stdout, &output.stderr)?;
        }
        self.revalidate()?;
        Ok([output.stdout, output.stderr])
    }

    pub(crate) fn revalidate(&self) -> Result<(), Failure> {
        if let Some(expected) = &self.coordinates {
            require(
                current_coordinates(&self.root)? == *expected,
                "closed workspace Git coordinates changed",
            )?;
        } else {
            self.profile.check_git(
                &self.root,
                std::str::from_utf8(&git(&self.root, &["rev-parse", "HEAD"])?)?.trim_end(),
            )?;
        }
        self.revalidate_local()
    }

    pub(crate) fn revalidate_local(&self) -> Result<(), Failure> {
        let (_, directory) = open_root(&self.root)?;
        if self.profile.requires_closed_git_inputs() {
            require_closed_git_inputs(&directory)?;
        }
        match &self.dependencies {
            #[cfg(any(test, not(all(target_os = "linux", target_arch = "x86_64"))))]
            HeldDependencies::Historical(ledger) => {
                self.profile.check_dependencies(ledger, &directory)?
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
            HeldDependencies::Flat(flat) => flat.revalidate_in(&directory)?,
        }
        self.source_fence.revalidate(&self.root)?;
        for input in &self.held {
            input.check(&directory)?;
        }
        let current = root_handle(&self.root)?.metadata()?;
        let retained = self.root_handle.metadata()?;
        require(
            (current.dev(), current.ino()) == (retained.dev(), retained.ino()),
            "TypeScript overlay root replaced",
        )?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
#[cfg(not(all(
    feature = "linux-x64-flat-v8-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
)))]
pub(crate) fn capture(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
    canonical_ledger: &str,
) -> Result<CapturedOverlay, Failure> {
    capture_profile(
        root,
        captured_at,
        sdk,
        canonical_ledger,
        OverlayAdmission::PinnedDependencies,
    )
}

#[cfg(not(all(
    feature = "linux-x64-flat-v8-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
)))]
pub(crate) fn capture_dependency_free(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
) -> Result<CapturedOverlay, Failure> {
    capture_profile(
        root,
        captured_at,
        sdk,
        EMPTY_LEDGER,
        OverlayAdmission::DependencyFree,
    )
}

#[cfg(any(
    all(target_os = "linux", target_arch = "aarch64"),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "macos-closed-v8-worker"
    )
))]
#[cfg(not(all(
    feature = "linux-x64-flat-v8-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
)))]
pub(crate) fn capture_installed_zod(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
    canonical_ledger: &str,
) -> Result<CapturedOverlay, Failure> {
    capture_profile(
        root,
        captured_at,
        sdk,
        canonical_ledger,
        OverlayAdmission::InstalledZod,
    )
}

#[cfg(not(all(
    feature = "linux-x64-flat-v8-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
)))]
pub(crate) fn capture_closed_workspace(
    root: &Path,
    at: &str,
    sdk: &[u8],
) -> Result<CapturedOverlay, Failure> {
    capture_profile(
        root,
        at,
        sdk,
        EMPTY_LEDGER,
        OverlayAdmission::ClosedWorkspace,
    )
}

fn require_closed_git_inputs(root: &Directory) -> Result<(), Failure> {
    super::require_local_git_objects(root)?;
    let git_info = root.child(".git")?.child("info")?;
    require(
        git_info
            .entry("attributes")
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
        "local Git conversion attributes refused",
    )?;
    Ok(())
}

fn current_coordinates(root: &Path) -> Result<(String, String), Failure> {
    let capture = |coordinate| -> Result<String, Failure> {
        let value = String::from_utf8(git(root, &["rev-parse", "--verify", coordinate])?)?;
        let value = value
            .strip_suffix('\n')
            .ok_or("invalid Git object coordinates")?;
        require(
            value.len() == 40
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "closed workspace requires local SHA-1 Git objects",
        )?;
        Ok(value.to_owned())
    };
    Ok((capture("HEAD^{commit}")?, capture("HEAD^{tree}")?))
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn capture_profile(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
    canonical_ledger: &str,
    profile: OverlayAdmission,
) -> Result<CapturedOverlay, Failure> {
    capture_profile_with_dependencies(root, captured_at, sdk, profile, |_, directory, held| {
        let ledger = if profile.dependency_free() {
            Ledger {
                files: BTreeMap::new(),
                dirs: BTreeSet::new(),
            }
        } else {
            Ledger::parse(canonical_ledger, profile.ledger_pin())?
        };
        profile.check_dependencies(&ledger, directory)?;
        let mut contents = BTreeMap::new();
        for (name, (size, digest)) in &ledger.files {
            let (input, bytes) = HeldFile::open(directory, name)?;
            require(
                bytes.len() as u64 == *size && hash(&bytes) == *digest,
                format!("dependency differs from pinned overlay ledger: {name}"),
            )?;
            if readable_dependency(name) {
                contents.insert(name, String::from_utf8(bytes)?);
            }
            held.push(input);
        }
        let inventory =
            json!({"files": ledger.files.keys().collect::<Vec<_>>(), "dirs": ledger.dirs});
        let overlay = json!({"metadata": canonical_ledger, "contents": contents});
        Ok((HeldDependencies::Historical(ledger), inventory, overlay))
    })
}

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
pub(crate) fn capture_flat_workspace(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
) -> Result<CapturedOverlay, Failure> {
    capture_flat_profile(root, captured_at, sdk, OverlayAdmission::FlatWorkspace)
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
pub(crate) fn capture_flat_test_workspace(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
) -> Result<CapturedOverlay, Failure> {
    capture_flat_profile(root, captured_at, sdk, OverlayAdmission::FlatTestWorkspace)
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
fn capture_flat_profile(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
    profile: OverlayAdmission,
) -> Result<CapturedOverlay, Failure> {
    capture_profile_with_dependencies(root, captured_at, sdk, profile, |root, directory, _| {
        let flat = RetainedFlatDependencies::capture(root)?;
        flat.revalidate_in(directory)?;
        let inventory = flat.inventory();
        let overlay = flat.overlay()?;
        Ok((HeldDependencies::Flat(flat), inventory, overlay))
    })
}

fn capture_profile_with_dependencies(
    root: &Path,
    captured_at: &str,
    sdk: &[u8],
    profile: OverlayAdmission,
    capture_dependencies: impl FnOnce(
        &Path,
        &Directory,
        &mut Vec<HeldFile>,
    ) -> Result<(HeldDependencies, Value, Value), Failure>,
) -> Result<CapturedOverlay, Failure> {
    let (root, directory) = open_root(root)?;
    let root_handle = root_handle(&root)?;
    if profile.requires_closed_git_inputs() {
        require_closed_git_inputs(&directory)?;
    }
    let coordinates = if profile.closed_workspace() {
        Some(current_coordinates(&root)?)
    } else {
        None
    };
    require(hash(sdk) == SDK_SHA256, "unexpected overlay SDK")?;
    let mut held = Vec::new();
    let (dependencies, dependency_inventory, overlay) =
        capture_dependencies(&root, &directory, &mut held)?;
    for name in [".git/HEAD", ".git/index", ".semctx/config.json"] {
        held.push(HeldFile::open(&directory, name)?.0);
    }
    let mut fence = None;
    let mut projection = observe_inputs_guarded(
        &root,
        captured_at,
        sdk,
        CaptureVersion::ExactOverlay(profile),
        |_, _, sources| {
            for (name, source) in &sources.files {
                let (input, bytes) = HeldFile::open(&directory, name)?;
                if coordinates.is_some() {
                    require(
                        input.file.metadata()?.mode() & 0o111 == 0,
                        "unexpected executable checkout material",
                    )?;
                }
                require(
                    bytes == source.as_bytes(),
                    format!("retained tracked input differs: {name}"),
                )?;
                held.push(input);
            }
            Ok(())
        },
        |sources, config, _| fence = Some(local_source_fence(sources, config)),
    )?;
    projection["bareObservationWitness"] = json!(true);
    projection["retainedDependencyInventory"] = dependency_inventory;
    let request = serde_json::to_vec(&json!({"capture": projection, "overlay": overlay}))?;
    require(
        request.len() <= REQUEST_LIMIT,
        "overlay request exceeds byte limit",
    )?;
    let source_fence = fence.ok_or("missing source fence for exact overlay")?;
    #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker", test))]
    let config = serde_json::from_str(&source_fence.config)?;
    let capture = CapturedOverlay {
        root,
        root_handle,
        profile,
        coordinates,
        held,
        source_fence,
        #[cfg(any(target_os = "linux", feature = "macos-closed-v8-worker", test))]
        config,
        dependencies,
        request,
    };
    capture.revalidate()?;
    Ok(capture)
}

fn root_handle(path: &Path) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    let access = OFlags::PATH;
    #[cfg(target_os = "macos")]
    let access = OFlags::RDONLY;

    Ok(open(
        path,
        access | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_overlay_license_pair_does_not_change_ordinary_inventory() {
        let listing = format!(
            "100644 blob {}\tLICENSE\u{0}100644 blob {}\tlicense\0",
            "a".repeat(40),
            "b".repeat(40),
        );
        assert!(super::super::inventory(listing.as_bytes(), false, CaptureVersion::Clean).is_err());
        assert_eq!(
            super::super::inventory(
                listing.as_bytes(),
                false,
                CaptureVersion::ExactOverlay(OverlayAdmission::PinnedDependencies)
            )
            .unwrap()
            .len(),
            2,
        );
        let other_case = listing.replace("\tLICENSE", "\tPACKAGE.JSON");
        assert!(
            super::super::inventory(
                other_case.as_bytes(),
                false,
                CaptureVersion::ExactOverlay(OverlayAdmission::PinnedDependencies)
            )
            .is_err()
        );
    }

    #[test]
    fn retained_configuration_rejects_late_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let root = &temp.path().canonicalize().unwrap();
        fs::create_dir(root.join(".semctx")).unwrap();
        fs::create_dir_all(root.join(".git/objects/info")).unwrap();
        fs::create_dir(root.join("node_modules")).unwrap();
        let config_path = ".semctx/config.json";
        let initial = r#"{"version":1}"#;
        fs::write(root.join(config_path), initial).unwrap();
        let (_, directory) = open_root(root).unwrap();
        let overlay = CapturedOverlay {
            root: root.into(),
            root_handle: root_handle(root).unwrap(),
            profile: OverlayAdmission::PinnedDependencies,
            coordinates: None,
            held: vec![HeldFile::open(&directory, config_path).unwrap().0],
            source_fence: LocalSourceFence {
                tracked: BTreeMap::new(),
                expected_dirs: BTreeSet::new(),
                digests: BTreeMap::new(),
                config: initial.into(),
                exact_overlay: true,
            },
            config: serde_json::from_str(initial).unwrap(),
            dependencies: HeldDependencies::Historical(Ledger {
                files: BTreeMap::new(),
                dirs: BTreeSet::from(["node_modules".into()]),
            }),
            request: Vec::new(),
        };
        assert_eq!(overlay.config(), &json!({"version":1}));
        overlay.revalidate_local().unwrap();

        let replacement = root.join(".semctx/replacement");
        fs::write(&replacement, initial).unwrap();
        fs::rename(replacement, root.join(config_path)).unwrap();
        assert_eq!(overlay.config(), &json!({"version":1}));
        assert_eq!(
            overlay.revalidate_local().unwrap_err().to_string(),
            "retained overlay input changed: .semctx/config.json"
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    #[test]
    #[ignore = "requires disposable, physically installed, pinned Zod checkout and canonical ledger"]
    fn installed_zod_fences_hidden_members_and_materialized_absences() -> Result<(), Failure> {
        let root = PathBuf::from(std::env::var_os("SEMCTX_ZOD_CHECKOUT").ok_or("missing fixture")?)
            .canonicalize()?;
        let ledger =
            fs::read_to_string(std::env::var_os("SEMCTX_ZOD_LEDGER").ok_or("missing ledger")?)?;
        let ledger = ledger.strip_suffix('\n').unwrap_or(&ledger);
        let sdk = include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json"));
        let at = "2026-12-06T00:00:00.000Z";
        assert!(capture_dependency_free(&root, at, sdk).is_err());
        assert!(capture_installed_zod(&root, at, sdk, EMPTY_LEDGER).is_err());
        let captured = capture_installed_zod(&root, at, sdk, ledger)?;
        let request: Value = serde_json::from_slice(captured.request())?;
        let contents = request["overlay"]["contents"]
            .as_object()
            .ok_or("missing resolver contents")?;
        assert_eq!(contents.len(), 258);
        assert!(contents.contains_key("node_modules/zod/v3/ZodError.d.cts"));
        assert!(!contents.contains_key("node_modules/zod/v3/ZodError.cts"));
        assert!(!contents.contains_key("node_modules/zod/LICENSE"));
        captured.revalidate()?;

        let absent = root.join("node_modules/zod/v3/ZodError.cts");
        let probe = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&absent)?;
        drop(probe);
        let inserted = captured.revalidate_local();
        fs::remove_file(&absent)?;
        assert!(inserted.is_err());
        captured.revalidate_local()?;

        let hidden = root.join("node_modules/zod/LICENSE");
        let saved = hidden.with_extension("retained-test");
        assert!(!saved.exists());
        fs::rename(&hidden, &saved)?;
        fs::copy(&saved, &hidden)?;
        let changed = captured.revalidate_local();
        fs::remove_file(&hidden)?;
        fs::rename(&saved, &hidden)?;
        assert!(changed.is_err());
        capture_installed_zod(&root, at, sdk, ledger)?;
        Ok(())
    }

    #[test]
    fn pinned_inventory_and_held_file_reject_distinct_late_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = &temp.path().canonicalize().unwrap();
        fs::create_dir(root.join("node_modules")).unwrap();
        let name = "node_modules/opaque";
        fs::write(root.join(name), b"opaque").unwrap();
        let (_, directory) = open_root(root).unwrap();
        let ledger = Ledger {
            files: BTreeMap::from([(name.into(), (6, hash(b"opaque")))]),
            dirs: BTreeSet::from(["node_modules".into()]),
        };
        ledger.check_tree(&directory).unwrap();
        let (held, _) = HeldFile::open(&directory, name).unwrap();

        fs::create_dir(root.join("node_modules/unlisted")).unwrap();
        assert!(ledger.check_tree(&directory).is_err());
        fs::remove_dir(root.join("node_modules/unlisted")).unwrap();

        fs::write(root.join("node_modules/replacement"), b"opaque").unwrap();
        fs::rename(root.join("node_modules/replacement"), root.join(name)).unwrap();
        ledger.check_tree(&directory).unwrap();
        assert!(held.check(&directory).is_err());
    }
}
