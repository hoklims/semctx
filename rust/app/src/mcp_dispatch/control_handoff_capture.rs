use std::path::Path;

use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::Value;

#[cfg(unix)]
use crate::anchored_local_read::open_nofollow_directory_chain;
use crate::mcp_dispatch::arguments::input_within_public_budget;
use crate::mcp_dispatch::response::{
    canonical_control_result, error_result, internal_error, invalid_arguments, root_error,
};
#[cfg(unix)]
use crate::semantic_slice::resume_v2::capture_if;
use crate::semantic_slice::resume_v2::valid_capture_request_shape;
#[cfg(windows)]
use crate::semantic_slice::resume_v2::windows_capture;

pub(crate) fn call(
    resolver: &mut RepositoryRootResolver,
    arguments: &Value,
    cancellation: &Cancellation,
) -> Value {
    let Some(requested_root) = arguments["repositoryRoot"]
        .as_str()
        .filter(|root| Path::new(root).is_absolute())
    else {
        return invalid_arguments();
    };
    let request = &arguments["request"];
    if !input_within_public_budget(arguments)
        || arguments.as_object().is_none_or(|object| object.len() != 2)
        || !valid_capture_request_shape(request)
    {
        return invalid_arguments();
    }
    if cancellation.is_cancelled() {
        return Value::Null;
    }
    let root = match resolver.resolve(requested_root) {
        Ok(root) => root,
        Err(error) => return root_error(error),
    };
    #[cfg(unix)]
    let report = open_nofollow_directory_chain(root)
        .ok()
        .and_then(|anchor| capture_if(root, &anchor, request, Some(cancellation)));
    #[cfg(windows)]
    let report = windows_capture::capture(root, request, cancellation);
    match report {
        Some(Ok(report)) => canonical_control_result(report),
        Some(Err(_)) => internal_error(),
        None if cancellation.is_cancelled() => Value::Null,
        None => error_result("UNSUPPORTED", "Operation is unsupported"),
    }
}
