use std::path::Path;

use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::Value;

use super::{
    canonical_control_result, error_result, input_within_public_budget, internal_error,
    invalid_arguments, root_error,
};
use crate::anchored_local_read::open_nofollow_directory_chain;
use crate::semantic_slice::resume_v2::{capture_if, valid_capture_request_shape};

pub(super) fn call(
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
    if let Ok(anchor) = open_nofollow_directory_chain(root) {
        match capture_if(root, &anchor, request, Some(cancellation)) {
            Some(Ok(report)) => return canonical_control_result(report),
            Some(Err(_)) => return internal_error(),
            None if cancellation.is_cancelled() => return Value::Null,
            None => {}
        }
    }
    error_result("UNSUPPORTED", "Operation is unsupported")
}
