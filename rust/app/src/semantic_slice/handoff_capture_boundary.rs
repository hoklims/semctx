use std::path::Path;

use serde_json::Value;

pub(super) fn local_observation_holds(root: &Path, observed: &Value, source_matches: bool) -> bool {
    if !source_matches {
        return false;
    }
    match semctx_sql_index::revalidate_ordinary_local(root, observed) {
        Ok(()) => true,
        // revalidate_ordinary_local refuses a root package.json with this message
        // before it compares file bytes. A TypeScript workspace has that file; an
        // ordinary SQL workspace does not, so a late SQL edit still fails closed.
        Err(error) => error.to_string() == "workspace projection requires the reference",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::json;

    use super::local_observation_holds;

    fn workspace(root: &Path, config: &str) {
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(root.join(".semctx")).unwrap();
        fs::write(root.join(".semctx/config.json"), config).unwrap();
    }

    #[test]
    fn typescript_workspace_shape_is_not_capture_drift() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        workspace(
            root,
            include_str!("../../../../packages/core/src/config-defaults-v1.json"),
        );
        fs::write(root.join("package.json"), "{\"name\":\"fixture\"}\n").unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(
            root.join("src/capacity.ts"),
            "export function capacityRemaining(total: number, used: number): number {\n  return total - used;\n}\n",
        )
        .unwrap();

        let observed = json!({"config": {}, "files": []});
        assert!(
            local_observation_holds(root, &observed, true),
            "{}",
            semctx_sql_index::revalidate_ordinary_local(root, &observed).unwrap_err()
        );
        assert!(!local_observation_holds(root, &observed, false));
    }

    #[test]
    fn ordinary_sql_edit_is_capture_drift() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let config = include_str!("../../../../packages/core/src/config-defaults-v1.json");
        workspace(root, config);
        fs::create_dir(root.join("src")).unwrap();
        let source = "CREATE TABLE account (id integer);\n";
        fs::write(root.join("src/value.sql"), source).unwrap();
        let mut projected: serde_json::Value = serde_json::from_str(config).unwrap();
        projected["repositoryRoot"] = json!(root.to_str().unwrap());
        let observed = json!({
            "config": projected,
            "files": [{
                "relPath": "src/value.sql",
                "role": "migration",
                "language": null,
                "content": source
            }],
            "candidates": [{
                "relPath": "src/value.sql",
                "language": "sql",
                "selectionDecision": "selected",
                "reason": "SELECTED"
            }]
        });

        let unchanged = semctx_sql_index::revalidate_ordinary_local(root, &observed);
        assert!(unchanged.is_ok(), "{unchanged:?}");
        assert!(local_observation_holds(root, &observed, true));

        fs::write(
            root.join("src/value.sql"),
            "CREATE TABLE late (id integer);\n",
        )
        .unwrap();
        assert!(!local_observation_holds(root, &observed, true));
    }
}
