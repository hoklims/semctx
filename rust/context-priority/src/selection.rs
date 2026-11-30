use serde::Serialize;
use std::{cmp::Ordering, collections::HashMap};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackPrioritySelection {
    pub eligible_claims: Vec<usize>,
    pub hard_constraints: Vec<usize>,
    pub authoritative_claims: Vec<usize>,
    pub ordered_explanations: Vec<usize>,
}

pub fn select_pack_priority<'a>(
    claims: impl IntoIterator<Item = (&'a str, bool)>,
    explanations: impl IntoIterator<Item = (&'a str, bool, f64)>,
) -> PackPrioritySelection {
    let claims: HashMap<_, _> = claims
        .into_iter()
        .enumerate()
        .map(|(index, (id, invariant))| (id, (index, invariant)))
        .collect();
    let (mut eligible, mut ineligible): (Vec<_>, Vec<_>) = explanations
        .into_iter()
        .enumerate()
        .partition(|(_, (_, eligible, _))| *eligible);
    eligible.sort_by(|(_, (a_id, _, a_score)), (_, (b_id, _, b_score))| {
        b_score
            .partial_cmp(a_score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a_id.encode_utf16().cmp(b_id.encode_utf16()))
    });
    ineligible.sort_by(|(_, (a_id, _, _)), (_, (b_id, _, _))| {
        a_id.encode_utf16().cmp(b_id.encode_utf16())
    });
    let mut result = PackPrioritySelection {
        eligible_claims: Vec::new(),
        hard_constraints: Vec::new(),
        authoritative_claims: Vec::new(),
        ordered_explanations: Vec::new(),
    };
    for (_, (id, _, _)) in &eligible {
        if let Some(&(index, invariant)) = claims.get(id) {
            result.eligible_claims.push(index);
            if invariant {
                result.hard_constraints.push(index);
            } else if result.authoritative_claims.len() < 10 {
                result.authoritative_claims.push(index);
            }
        }
    }
    result.ordered_explanations = eligible
        .into_iter()
        .chain(ineligible)
        .map(|(index, _)| index)
        .collect();
    result
}
