use std::collections::BTreeSet;

use serde_json::Value;

pub fn proven(scope: &Value, bindings: &[Value]) -> Option<bool> {
    let get = |id: &Value| bindings.iter().find(|binding| binding["bindingId"] == *id);
    match scope["kind"].as_str()? {
        "exact_coordinate" => Some(get(&scope["bindingId"]).is_some_and(|binding| {
            binding["scope"]["kind"] == "exact_coordinate"
                && binding["scope"]["coordinateId"] == scope["coordinateId"]
        })),
        "file" => Some(get(&scope["bindingId"]).is_some_and(|binding| {
            binding["scope"]["kind"] == "file" && binding["scope"]["path"] == scope["path"]
        })),
        "coordinate_set" => {
            let ids = scope["bindingIds"].as_array()?;
            let coordinates = scope["coordinateIds"].as_array()?;
            let files = scope.get("filePaths").map(Value::as_array);
            let area = match files {
                Some(files) => Some(files?),
                None => None,
            };
            let mut proven_coordinates = BTreeSet::new();
            let mut proven_files = BTreeSet::new();
            for id in ids {
                let Some(binding) = get(id) else {
                    return Some(false);
                };
                let binding_scope = &binding["scope"];
                match binding_scope["kind"].as_str()? {
                    "coordinate_set" => {
                        let scope_coordinates = binding_scope["coordinateIds"].as_array()?;
                        if scope_coordinates
                            .iter()
                            .any(|coordinate| !coordinates.contains(coordinate))
                        {
                            return Some(false);
                        }
                        proven_coordinates.extend(
                            scope_coordinates
                                .iter()
                                .map(Value::as_str)
                                .collect::<Option<Vec<_>>>()?,
                        );
                    }
                    "exact_coordinate" => {
                        let coordinate = &binding_scope["coordinateId"];
                        if !coordinates.contains(coordinate) {
                            return Some(false);
                        }
                        proven_coordinates.insert(coordinate.as_str()?);
                    }
                    "file" => {
                        let path = &binding_scope["path"];
                        let coordinate = &binding["coordinateId"];
                        if area.is_some_and(|files| {
                            !files.contains(path) || !coordinates.contains(coordinate)
                        }) {
                            return Some(false);
                        }
                        proven_coordinates.insert(coordinate.as_str()?);
                        proven_files.insert(path.as_str()?);
                    }
                    _ => return None,
                }
            }
            Some(
                coordinates.iter().all(|coordinate| {
                    coordinate
                        .as_str()
                        .is_some_and(|value| proven_coordinates.contains(value))
                }) && area.is_none_or(|files| {
                    files.iter().all(|file| {
                        file.as_str()
                            .is_some_and(|value| proven_files.contains(value))
                    })
                }),
            )
        }
        _ => None,
    }
}
