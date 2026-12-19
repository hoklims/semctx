#[path = "mcp_agent_lifecycle.rs"]
mod agent_lifecycle;
#[path = "mcp_altitude_authority.rs"]
pub(crate) mod altitude_authority;
mod arguments;
#[cfg(feature = "mcp-verify-authorization-proof")]
mod authorization_verifier;
mod binding_input;
mod catalogue;
#[path = "mcp_cli_compatibility.rs"]
pub(crate) mod cli_compatibility;
pub(crate) mod control;
mod handlers;
pub(crate) mod planning_input;
pub(crate) mod reconciliation_input;
pub(crate) mod response;
pub(crate) mod schema_shape;
#[cfg(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        feature = "unix-mcp-target-propose-proof"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-target-propose-proof"
    )
))]
pub(crate) mod target_propose;

#[cfg(all(any(unix, windows), feature = "mcp-verify-authorization-proof"))]
pub(crate) use authorization_verifier::verify_offline;
#[allow(unused_imports)]
pub(crate) use control::*;
pub(crate) use response::status_timeout;

use std::io::{self, Write};

use semctx_mcp_root::{RepositoryRootResolver, optional_process_root};
#[cfg(feature = "mcp-verify-authorization-proof")]
use semctx_mcp_stdio::Cancellation;
#[cfg(feature = "mcp-verify-authorization-proof")]
use serde_json::Value;

pub(crate) fn serve() -> i32 {
    let result = serve_stdio();
    if let Err(error) = result {
        eprintln!("semctx MCP preview: {error}");
        return 1;
    }
    0
}

fn serve_stdio() -> io::Result<()> {
    let process_root = std::env::var("SEMCTX_ROOT").ok();
    let mut resolver = RepositoryRootResolver::new(process_root.as_deref())
        .map_err(|error| io::Error::other(error.code()))?;
    let catalogue = catalogue::build_catalogue()?;
    let mut diagnostics = io::stderr();
    match optional_process_root(process_root.as_deref()) {
        Some(root) => writeln!(diagnostics, "semctx MCP server ready (root: {root})")?,
        None => writeln!(
            diagnostics,
            "semctx MCP server ready (root: pin-on-first-request)"
        )?,
    }

    serve_mcp_dispatch(
        io::stdin().lock(),
        io::stdout(),
        diagnostics,
        env!("SEMCTX_CLI_VERSION"),
        &catalogue,
        |name, arguments, cancellation| {
            handlers::dispatch_tool(&mut resolver, name, arguments, cancellation)
        },
    )
}

#[cfg(not(feature = "mcp-verify-authorization-proof"))]
use semctx_mcp_stdio::serve_cancellable as serve_mcp_dispatch;

#[cfg(feature = "mcp-verify-authorization-proof")]
fn serve_mcp_dispatch(
    input: impl io::BufRead,
    output: impl Write + Send,
    diagnostics: impl Write,
    version: &str,
    catalogue: &[Value],
    mut dispatch: impl FnMut(&str, Value, &Cancellation) -> Option<Value> + Send,
) -> io::Result<()> {
    semctx_mcp_stdio::serve_cancellable_recovering(
        input,
        output,
        diagnostics,
        version,
        catalogue,
        authorization_verifier::raw_ingress::recover,
        move |name, arguments, recovery, cancellation| {
            if let Some(recovered) = recovery {
                return Some(authorization_verifier::call_recovered(recovered));
            }
            dispatch(name, arguments, cancellation)
        },
    )
}
