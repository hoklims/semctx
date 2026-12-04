use std::io;
use std::path::{Component, Path, PathBuf};

use semctx_cli_args::{FlagValue, ParsedArgs};
use semctx_index_write::FirstIndexWorkspace;
use semctx_legacy_ts_observe::{WindowsStatusRoot, observation::verified_config};

use super::{PublicationOutcome, publish, refuse};
use crate::anchored_local_read::windows::HeldRegular;
use crate::index_record::Outcome;

pub(super) fn run(args: &ParsedArgs<'_>) -> Option<i32> {
    if !args.flag_bool("record")
        || !args.duplicate_flags().is_empty()
        || !args.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == FlagValue::Present,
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
    let inputs = Inputs::open(root).ok()?;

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

pub(super) struct Inputs {
    config: HeldRegular,
    source: HeldRegular,
    name: String,
}

impl Inputs {
    fn open(root: &Path) -> io::Result<Self> {
        let config = HeldRegular::open(root, &[".semctx"], "config.json").map_err(refusal)?;
        verified_config(root).map_err(|error| io::Error::other(error.to_string()))?;
        let name = root_source(root)?;
        let source = HeldRegular::open(root, &[], &name).map_err(refusal)?;
        let retained = Self {
            config,
            source,
            name,
        };
        retained.revalidate(root)?;
        Ok(retained)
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
