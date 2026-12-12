//! Apply-time capability checks, separate from the user's declarative inventory.
//! Even list commands can maintain a profile. Use disposable profiles and cwd so
//! no command has to open a live project to prove that it supports these queries.
use super::{PLUGIN_LIST, host_command};
use crate::plugin_status::metadata::unique_json_object_keys;
use serde_json::{Value, json};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::process::Output;
use std::sync::LazyLock;
use std::time::Duration;

const MARKET_LIST: &[&str] = &["plugin", "marketplace", "list", "--json"];
pub(super) const UNSUPPORTED: &str = "HOST_INTERFACE_UNSUPPORTED";
const FAILED: &str = "HOST_QUERY_FAILED";

fn query(program: &Path, args: &[&str]) -> io::Result<Output> {
    let temporary = tempfile::tempdir()?;
    let home = temporary.path();
    let mut command = host_command(program);
    command.args(args).current_dir(home);
    for key in [
        "HOME",
        "USERPROFILE",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        command.env(key, home);
    }
    semctx_git_observation::command_output(&mut command, Duration::from_secs(5), 2 * 1024 * 1024)
}

// Match only complete parser rejection lines, as in plugin-delivery.ts. A quoted
// fragment inside a runtime failure is not evidence that the CLI is incompatible.
fn parser_rejection(output: &Output) -> bool {
    static PARSER: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?im)^error:[ \t]*(?:(?:unknown command|unrecognized subcommand) '(?:plugin|marketplace|list|--json)'|unexpected argument '(?:plugin|marketplace|list|--json)' found)[ \t]*\r?$").expect("inventory diagnostic expression")
    });
    PARSER.is_match(&output.stdout) || PARSER.is_match(&output.stderr)
}

fn valid_inventory(host: &str, market: bool, bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    if unique_json_object_keys(bytes) != Some(true) {
        return false;
    }
    let rows = match (host, market) {
        ("codex", true) => &value["marketplaces"],
        ("codex", false) => &value["installed"],
        _ => &value,
    };
    let Some(rows) = rows.as_array() else {
        return false;
    };
    rows.iter().all(|row| {
        let text = |key: &str| row[key].as_str().is_some_and(|s| !s.trim().is_empty());
        if market {
            text("name")
        } else if host == "codex" {
            text("pluginId") && row["installed"].is_boolean()
        } else {
            text("id") && text("scope")
        }
    })
}

pub(super) fn check(host: &str, program: &Path, probes: &mut Vec<Value>) -> Option<&'static str> {
    let mut first = None;
    for command in [MARKET_LIST, PLUGIN_LIST] {
        let output = query(program, command);
        let exit_code = output.as_ref().ok().and_then(|o| o.status.code());
        let reason = match output {
            Err(error) if error.kind() == ErrorKind::TimedOut => Some("HOST_QUERY_TIMEOUT"),
            Err(error) if error.kind() == ErrorKind::FileTooLarge => Some("HOST_OUTPUT_TOO_LARGE"),
            Err(_) => Some(FAILED),
            Ok(result) if !result.status.success() => {
                Some(if exit_code.is_some() && parser_rejection(&result) {
                    UNSUPPORTED
                } else {
                    FAILED
                })
            }
            Ok(result) if !valid_inventory(host, command == MARKET_LIST, &result.stdout) => {
                Some("HOST_OUTPUT_MALFORMED")
            }
            Ok(_) => None,
        };
        probes.push(json!({"command":command,"exitCode":exit_code,"reason":reason}));
        if first.is_none() || reason == Some(UNSUPPORTED) {
            first = reason;
        }
    }
    first
}
