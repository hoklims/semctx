use std::path::Path;

use serde_json::{Value, json};

use super::{declaration, scanned_blocks, source_tree, values, verify::AuthoredSqlBinding};

pub(crate) fn sealed_same_level(root: &Path, source: &str, target_level: u64) -> Option<Value> {
    let source = source.strip_prefix("semantic:")?;
    let observed = sealed_goal(root, |goal| {
        goal["id"] == source && goal["appliesAtLevel"] == target_level
    })?;
    Some(observed.seal)
}

pub(crate) struct SealedGoal {
    pub(crate) goal: Value,
    pub(crate) rows: Value,
    pub(crate) seal: Value,
}

pub(crate) fn sealed_goal(root: &Path, accepts: impl FnOnce(&Value) -> bool) -> Option<SealedGoal> {
    let inputs = source_tree::capture(root).ok()?;
    if inputs.active.is_some() {
        return None;
    }
    let mut goal = None;
    for (file, document) in &inputs.versioned {
        for mut block in scanned_blocks(file, document)? {
            if goal.is_some() || block["kind"] != "goal" {
                return None;
            }
            let fields = block["fields"].as_array_mut()?;
            let position = fields
                .iter()
                .position(|field| field["key"] == "appliesAtLevel")?;
            let field = fields.remove(position);
            let level = match field["value"].as_str()? {
                "1" => 1,
                "2" => 2,
                "3" => 3,
                "4" => 4,
                "5" => 5,
                "6" => 6,
                _ => return None,
            };
            let mut item = declaration(&block, file)?;
            if ["tags", "relations", "repositoryLinks"]
                .iter()
                .any(|key| values(&item, key).next().is_some())
            {
                return None;
            }
            item["appliesAtLevel"] = json!(level);
            goal = Some(item);
        }
    }
    let goal = goal?;
    if !accepts(&goal) {
        return None;
    }
    let versioned = json!({"nodes":[goal],"changes":[],"refinementRelations":[]});
    let binding = AuthoredSqlBinding::read(root, &inputs, &versioned)?;
    if !binding.still_matches(root) || source_tree::capture(root).ok().as_ref() != Some(&inputs) {
        return None;
    }
    let (rows, seal) = binding.into_facts();
    Some(SealedGoal { goal, rows, seal })
}
