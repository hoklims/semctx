use std::collections::BTreeSet;

use serde_json::Value;

fn references(value: &Value, allowed: &BTreeSet<&str>) -> Option<bool> {
    Some(
        value
            .as_array()?
            .iter()
            .all(|id| id.as_str().is_some_and(|id| allowed.contains(id))),
    )
}

fn ids<'a>(items: &'a Value, key: Option<&str>) -> Option<BTreeSet<&'a str>> {
    items
        .as_array()?
        .iter()
        .map(|item| match key {
            Some(key) => item[key].as_str(),
            None => item.as_str(),
        })
        .collect()
}

pub fn step_contract(change: &Value) -> Option<(bool, bool, bool, bool, bool)> {
    let expectations = ids(&change["semanticExpectations"], Some("expectationId"))?;
    let edits = ids(&change["repositoryEditExpectations"], Some("editId"))?;
    let obligations = ids(&change["proofObligationIds"], None)?;
    let mut order = true;
    let mut unique = true;
    let mut expected = true;
    let mut edit = true;
    let mut proof = true;
    let mut step_ids = BTreeSet::new();
    for (index, step) in change["refinementSteps"].as_array()?.iter().enumerate() {
        order &= step["order"].as_f64()? == index as f64;
        unique &= step_ids.insert(step["stepId"].as_str()?);
        expected &= references(&step["fromExpectationIds"], &expectations)?
            && references(&step["toExpectationIds"], &expectations)?;
        edit &= references(&step["repositoryEditIds"], &edits)?;
        if let Some(requirements) = step.get("completionEvidenceRequirementIds") {
            proof &= references(requirements, &obligations)?;
        }
    }
    for edit in change["repositoryEditExpectations"].as_array()? {
        expected &= references(&edit["expectedLiftedExpectationIds"], &expectations)?;
    }
    Some((order, unique, expected, edit, proof))
}
