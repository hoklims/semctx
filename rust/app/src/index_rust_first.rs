use std::ffi::OsString;
use std::path::Path;

use semctx_cli_args::{FlagValue, parse_args};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    if parsed.positionals().first() != Some(&"index")
        || !parsed
            .flags()
            .iter()
            .any(|(name, _)| *name == "rust-index-preview")
    {
        return None;
    }
    let valid_flags = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "rust-index-preview" => *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    let args_match = parsed.positionals() == ["index"]
        && parsed.duplicate_flags().is_empty()
        && parsed.flag_bool("json")
        && valid_flags;
    if !args_match {
        eprintln!("semctx: expected index --json --rust-index-preview [--root <path>]");
        return Some(2);
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let Some(version) = crate::index_read::tool_version() else {
        eprintln!("semctx: Rust index preview: missing app services version");
        return Some(1);
    };
    Some(
        match semctx_rust_markdown_observe::index_first(root, &version) {
            Ok(payload) => {
                println!("{payload:#}");
                0
            }
            Err(error) => {
                eprintln!("semctx: Rust index preview: {error}");
                1
            }
        },
    )
}
