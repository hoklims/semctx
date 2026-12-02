use serde_json::Value;

pub fn scope_and_binding(bundle: &Value) -> Option<(bool, bool)> {
    let change_set = &bundle["semanticChangeSet"];
    let scope = &change_set["declaredReconciliationScope"];
    let bindings = bundle["taskEnvelope"]["resolvedBindings"].as_array()?;
    let edits = change_set["repositoryEditExpectations"].as_array()?;
    let mut scope_valid = true;
    let mut bindings_valid = true;
    for edit in edits {
        let path = match edit["kind"].as_str()? {
            "add" => continue,
            "modify" => edit["path"].as_str()?,
            "delete" | "rename" => edit["oldPath"].as_str()?,
            _ => return None,
        };
        let coordinates = edit["coordinateIds"].as_array()?;
        scope_valid &= match scope["kind"].as_str()? {
            "exact_coordinate" => coordinates
                .iter()
                .all(|coordinate| *coordinate == scope["coordinateId"]),
            "file" => scope["path"] == path,
            "coordinate_set" => {
                let paths = scope.get("filePaths").and_then(Value::as_array);
                let scope_coordinates = scope["coordinateIds"].as_array()?;
                paths.is_some_and(|paths| paths.iter().any(|entry| entry == path))
                    || coordinates
                        .iter()
                        .all(|coordinate| scope_coordinates.contains(coordinate))
            }
            _ => return None,
        };
        bindings_valid &= coordinates.iter().all(|coordinate| {
            bindings.iter().any(|binding| {
                binding["repositoryPath"] == path
                    && (binding["coordinateId"] == *coordinate
                        || (binding["scope"]["kind"] == "coordinate_set"
                            && binding["scope"]["coordinateIds"]
                                .as_array()
                                .is_some_and(|bound| bound.contains(coordinate))))
            })
        });
    }
    Some((scope_valid, bindings_valid))
}
