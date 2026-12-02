use crate::{index_read, index_record};
use semctx_cli_args::parse_args;
use semctx_verification_state_native::capture_clean_git_state;
use std::ffi::OsString;
use std::path::Path;

pub(crate) fn run(args: &[OsString]) -> Option<String> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "json" | "format" | "root" | "fail-on" | "strict"))
    {
        return None;
    }
    let has = |name| args.flags().iter().any(|(key, _)| *key == name);
    if (has("format") && args.flag_string("format") != Some("json"))
        || (!has("format") && !args.flag_bool("json"))
        || (has("fail-on")
            && !matches!(args.flag_string("fail-on"), Some("block" | "warn" | "none")))
    {
        return None;
    }
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let before = capture_clean_git_state(root).ok()?;
    let indexed_head = index_read::fresh_index_head(root)?;
    if before["headCommit"] != indexed_head || capture_clean_git_state(root).ok()? != before {
        return None;
    }
    serde_json::to_string_pretty(&index_record::empty_diff_report()).ok()
}
