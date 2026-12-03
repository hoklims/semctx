use serde_json::Value;
fn strings(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

fn utf16_sort(values: &mut [&str]) {
    values.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
}

struct Step<'a> {
    id: &'a str,
    order: u64,
    edits: Vec<&'a str>,
    required_outputs: Vec<&'a str>,
    completion: Option<Vec<&'a str>>,
}

impl Step<'_> {
    fn proof_bearing(&self) -> bool {
        !self.edits.is_empty()
            || !self.required_outputs.is_empty()
            || self.completion.as_ref().is_some_and(|ids| !ids.is_empty())
    }

    fn evidence<'a>(
        &'a self,
        expectations: &'a [Value],
        edit_expectations: &'a [Value],
    ) -> Option<Vec<&'a str>> {
        let mut ids = Vec::new();
        for required in &self.required_outputs {
            let item = expectations
                .iter()
                .find(|item| item["expectationId"] == *required)?;
            ids.extend(strings(&item["acceptanceEvidenceIds"])?);
        }
        for edit in &self.edits {
            let item = edit_expectations
                .iter()
                .find(|item| item["editId"] == *edit)?;
            ids.extend(strings(&item["acceptanceEvidenceIds"])?);
        }
        ids.extend(self.completion.iter().flatten().copied());
        utf16_sort(&mut ids);
        ids.dedup();
        Some(ids)
    }
}

fn safe_uint(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&number))
        .then_some(number as u64)
}

fn steps(change_set: &Value) -> Option<Vec<Step<'_>>> {
    let expectations = change_set["semanticExpectations"].as_array()?;
    let mut ordered = change_set["refinementSteps"]
        .as_array()?
        .iter()
        .map(|step| {
            let mut required_outputs = strings(&step["toExpectationIds"])?;
            required_outputs.retain(|id| {
                expectations
                    .iter()
                    .any(|item| item["expectationId"] == *id && item["required"] == true)
            });
            let completion = match step.get("completionEvidenceRequirementIds") {
                Some(ids) => Some(strings(ids)?),
                None => None,
            };
            Some(Step {
                id: step["stepId"].as_str()?,
                order: safe_uint(&step["order"])?,
                edits: strings(&step["repositoryEditIds"])?,
                required_outputs,
                completion,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    ordered.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.id.encode_utf16().cmp(right.id.encode_utf16()))
    });
    Some(ordered)
}

pub fn matches_completed_step(bundle: &Value, receipt: &Value) -> Option<bool> {
    let completed = &receipt["completedRefinementStep"];
    if completed.is_null() {
        return Some(true);
    }
    let id = completed["stepId"].as_str()?;
    let change_set = &bundle["semanticChangeSet"];
    let ordered = steps(change_set)?;
    let Some(step) = ordered.iter().find(|step| step.id == id) else {
        return Some(false);
    };
    Some(
        step.proof_bearing()
            && safe_uint(&completed["order"]) == Some(step.order)
            && strings(&receipt["matchedRepositoryEditIds"])? == step.edits
            && strings(&receipt["certifiedExpectationIds"])? == step.required_outputs
            && strings(&receipt["satisfiedEvidenceRequirementIds"])?
                == step.evidence(
                    change_set["semanticExpectations"].as_array()?,
                    change_set["repositoryEditExpectations"].as_array()?,
                )?,
    )
}

pub fn matches_transition(bundle: &Value, capsule: &Value) -> Option<bool> {
    let ordered = steps(&bundle["semanticChangeSet"])?;
    let descriptive = |step: &Step<'_>| step.completion.is_some() && !step.proof_bearing();
    let descriptive_ids: Vec<_> = ordered
        .iter()
        .filter(|step| descriptive(step))
        .map(|step| step.id)
        .collect();
    if strings(&capsule["descriptiveRefinementStepIds"])? != descriptive_ids {
        return Some(false);
    }
    let completed = &capsule["progress"]["completedRefinementStep"];
    let mut remaining = ordered.as_slice();
    if let Some(id) = completed["stepId"].as_str() {
        let position = ordered.iter().position(|step| step.id == id)?;
        remaining = &ordered[position + 1..];
    }
    let next = remaining.iter().find(|step| !descriptive(step));
    let transition = &capsule["nextValidTransition"];
    Some(match transition["kind"].as_str()? {
        "refinement_step" => next.is_some_and(|step| {
            transition["stepId"] == step.id
                && transition["order"].as_f64() == Some(step.order as f64)
        }),
        "verify_change" => next.is_none(),
        "repair_then_reconcile" | "obtain_proof_then_reconcile" => true,
        _ => false,
    })
}
