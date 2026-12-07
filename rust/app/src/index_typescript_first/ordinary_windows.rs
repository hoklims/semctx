use std::io;
use std::path::{Component, Path, PathBuf};

use semctx_cli_args::{FlagValue, ParsedArgs};
use semctx_index_write::FirstIndexWorkspace;
use semctx_legacy_ts_observe::{
    WindowsStatusRoot,
    observation::{Request, verified_config},
};

use super::{PublicationOutcome, observe_rows, publish, refuse};
use crate::anchored_local_read::windows::HeldRegular;
use crate::index_record::Outcome;
use serde_json::Value;

#[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
use super::flat_windows;

#[derive(Clone, Copy)]
enum Scope {
    Ordinary,
    #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
    FlatTest,
}

pub(super) fn run(args: &ParsedArgs<'_>) -> Option<i32> {
    run_scope(args, Scope::Ordinary)
}

#[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
pub(super) fn run_flat(args: &ParsedArgs<'_>) -> i32 {
    run_scope(args, Scope::FlatTest)
        .unwrap_or_else(|| refuse("requires an ordinary Windows TypeScript flat first record"))
}

fn run_scope(args: &ParsedArgs<'_>, scope: Scope) -> Option<i32> {
    let v8 = cfg!(feature = "typescript-v8-windows-direct-record-preview")
        && args.flag_bool("legacy-typescript-v8-record-preview");
    #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
    if matches!(scope, Scope::FlatTest) && !args.flag_bool("json") {
        return None;
    }
    if !args.flag_bool("record")
        || !args.duplicate_flags().is_empty()
        || !args.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == FlagValue::Present,
            "legacy-typescript-v8-record-preview" => {
                matches!(scope, Scope::Ordinary) && v8 && *value == FlagValue::Present
            }
            #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
            flat_windows::FLAG => matches!(scope, Scope::FlatTest) && *value == FlagValue::Present,
            "root" => value
                .as_str()
                .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
            _ => false,
        })
    {
        return None;
    }
    let requested = args.flag_string("root").map(Path::new);
    let raw = requested.unwrap_or_else(|| Path::new("."));
    let configuration = WindowsStatusRoot::open(raw).ok()?;
    let anchor = FirstIndexWorkspace::from_root(raw).ok()?;
    let root = configuration.path();
    let inputs = match scope {
        Scope::Ordinary => Inputs::Ordinary(OrdinaryInputs::open(root, v8).ok()?),
        #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
        Scope::FlatTest => Inputs::Flat(Box::default()),
    };

    Some(match publish(&anchor, root, true, Some(&inputs)) {
        Ok(PublicationOutcome::Recorded(payload)) => Outcome::Recorded {
            payload,
            destination: verification_destination(requested, root),
            json: args.flag_bool("json"),
        }
        .write(),
        Ok(PublicationOutcome::Rebuilt(message)) => Outcome::Rebuilt(message).write(),
        Ok(PublicationOutcome::Indexed(_)) => refuse("first recording did not produce evidence"),
        Err(error) => refuse(&error.to_string()),
    })
}

fn verification_destination(requested: Option<&Path>, root: &Path) -> PathBuf {
    let path: PathBuf = requested
        .unwrap_or(root)
        .components()
        .filter(|component| *component != Component::CurDir)
        .collect();
    path.join(".semctx").join("verification-state.json")
}

pub(super) enum Inputs {
    Ordinary(OrdinaryInputs),
    #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
    Flat(Box<flat_windows::Inputs>),
}

impl Inputs {
    pub(super) fn observe(
        &self,
        root: &Path,
        at: &str,
    ) -> Result<(Value, [u8; 32]), Box<dyn std::error::Error>> {
        match self {
            Self::Ordinary(inputs) => inputs.observe(root, at),
            #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
            Self::Flat(inputs) => inputs.observe(root, at),
        }
    }

    pub(super) fn matches_observation(
        &self,
        root: &Path,
        at: &str,
        observed: &(Value, [u8; 32]),
    ) -> Result<bool, Box<dyn std::error::Error>> {
        match self {
            Self::Ordinary(inputs) => inputs.matches_observation(root, at, observed),
            #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
            Self::Flat(inputs) => inputs.matches(observed.1),
        }
    }

    pub(super) fn revalidate(&self, root: &Path) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Self::Ordinary(inputs) => Ok(inputs.revalidate(root)?),
            #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
            Self::Flat(inputs) => inputs.revalidate(),
        }
    }

    #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
    pub(super) fn require_flat_head(
        &self,
        expected: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Self::Ordinary(_) => Ok(()),
            Self::Flat(inputs) => inputs.require_head(expected),
        }
    }

    #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
    pub(super) fn flat_configuration(&self) -> Result<Option<&Value>, Box<dyn std::error::Error>> {
        match self {
            Self::Ordinary(_) => Ok(None),
            Self::Flat(inputs) => inputs.configuration().map(Some),
        }
    }

    #[cfg(feature = "typescript-v8-windows-flat-test-record-preview")]
    pub(super) fn matches_flat_digest(
        &self,
        expected: [u8; 32],
    ) -> Result<Option<bool>, Box<dyn std::error::Error>> {
        match self {
            Self::Ordinary(_) => Ok(None),
            Self::Flat(inputs) => inputs.matches(expected).map(Some),
        }
    }
}

pub(super) struct OrdinaryInputs {
    config: HeldRegular,
    source: HeldRegular,
    name: String,
    v8: bool,
}

impl OrdinaryInputs {
    fn open(root: &Path, v8: bool) -> io::Result<Self> {
        let config = HeldRegular::open(root, &[".semctx"], "config.json").map_err(refusal)?;
        verified_config(root).map_err(|error| io::Error::other(error.to_string()))?;
        let name = root_source(root)?;
        let source = HeldRegular::open(root, &[], &name).map_err(refusal)?;
        let retained = Self {
            config,
            source,
            name,
            v8,
        };
        retained.revalidate(root)?;
        Ok(retained)
    }

    pub(super) fn observe(
        &self,
        root: &Path,
        at: &str,
    ) -> Result<(Value, [u8; 32]), Box<dyn std::error::Error>> {
        #[cfg(feature = "typescript-v8-windows-direct-record-preview")]
        if self.v8 {
            let directory = std::env::current_exe()?;
            let parent = directory
                .parent()
                .ok_or("missing installed Windows V8 package directory")?;
            let member = parent.join("libexec/semctx-v8-diagnostic.exe");
            let length = option_env!("SEMCTX_PRIVATE_V8_WORKER_LENGTH")
                .ok_or("missing package Windows V8 worker length")?
                .parse()?;
            return semctx_legacy_ts_observe::windows_v8_publication::observe_direct_types(
                root,
                at,
                &member,
                length,
                package_digest(option_env!("SEMCTX_PRIVATE_V8_WORKER_SHA256"))?,
                package_digest(option_env!("SEMCTX_PRIVATE_WINDOWS_V8_ASSETS_SHA256"))?,
            );
        }
        observe_rows(root, Request::WindowsOrdinaryFirstRecordAt(at))
    }

    pub(super) fn matches_observation(
        &self,
        root: &Path,
        at: &str,
        observed: &(Value, [u8; 32]),
    ) -> Result<bool, Box<dyn std::error::Error>> {
        if self.v8 {
            return Ok(
                semctx_legacy_ts_observe::observation::source_digest(root, at)? == observed.1,
            );
        }
        Ok(self.observe(root, at)? == *observed)
    }

    pub(super) fn revalidate(&self, root: &Path) -> io::Result<()> {
        self.config
            .revalidate(root, &[".semctx"], "config.json")
            .map_err(refusal)?;
        self.source
            .revalidate(root, &[], &self.name)
            .map_err(refusal)?;
        if root_source(root)? != self.name {
            return Err(io::Error::other("TypeScript root inventory changed"));
        }
        Ok(())
    }
}

fn root_source(root: &Path) -> io::Result<String> {
    let mut names = std::fs::read_dir(root)?
        .take(4)
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    let [git, workspace, source] = names.as_slice() else {
        return Err(io::Error::other(
            "expected exactly one root TypeScript source",
        ));
    };
    source
        .to_str()
        .filter(|name| {
            git == ".git"
                && workspace == ".semctx"
                && name.ends_with(".ts")
                && !name.ends_with(".d.ts")
                && name.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'_' | b'-')
                })
        })
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("expected one ordinary root TypeScript source"))
}

fn refusal(error: crate::anchored_local_read::windows::Refusal) -> io::Error {
    io::Error::other(format!("unsupported retained TypeScript input: {error:?}"))
}

#[cfg(feature = "typescript-v8-windows-direct-record-preview")]
pub(super) fn package_digest(source: Option<&str>) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let source = source
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or("invalid Windows V8 package digest")?;
    let mut digest = [0; 32];
    for (offset, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&source[offset * 2..offset * 2 + 2], 16)?;
    }
    Ok(digest)
}
