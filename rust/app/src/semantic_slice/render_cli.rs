use super::{ModelError, ObservedModel, change_inspect::invalid_active};
use crate::{
    control_explain_cli::refuse,
    index_v2_shared::{color_enabled, paint},
    readiness,
    semantic_inspect::cli::{Notation, render_owner},
};
use semctx_cli_args::parse_args;
use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["semantic", "render", rest @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "notation"))
    {
        return None;
    }
    let Some(id) = rest.first() else {
        return Some(refuse(
            "usage: semctx semantic render <semantic-id> --notation symbols|ascii",
            None,
        ));
    };
    let notation = if args.flag_string("notation") == Some("ascii") {
        Notation::Ascii
    } else {
        Notation::Symbols
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    let observed_root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    let observed = match ObservedModel::read(&observed_root) {
        Ok(model) => model,
        Err(ModelError::InvalidActive) => return invalid_active(&root, &observed_root),
        Err(ModelError::Unsupported) => return None,
    };
    let owner = observed
        .model
        .nodes
        .get(*id)
        .or_else(|| observed.model.changes.get(*id));
    if !observed.still_matches(&observed_root) {
        return None;
    }
    let Some(owner) = owner else {
        let label = paint("ERROR", 31, color_enabled());
        eprintln!("{label} no semantic node or change with id \"{id}\"");
        return Some(1);
    };
    println!("{}", render_owner(owner, notation));
    Some(0)
}
