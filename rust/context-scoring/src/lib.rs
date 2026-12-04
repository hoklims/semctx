#![forbid(unsafe_code)]

pub fn clamp01(value: f64) -> Result<f64, String> {
    Ok(value.clamp(0.0, 1.0))
}

pub fn compute_confidence(
    authority: f64,
    freshness: f64,
    distinct_source_kinds: f64,
) -> Result<f64, String> {
    let corroboration = clamp01(distinct_source_kinds / 3.0)?;
    clamp01(0.5 * authority + 0.3 * freshness + 0.2 * corroboration)
}

pub fn role_match_score(preferred_index: f64, preferred_count: f64) -> Result<f64, String> {
    if preferred_index < 0.0 {
        return Ok(0.3);
    }
    if preferred_count <= 1.0 {
        return Ok(1.0);
    }
    clamp01(1.0 - (preferred_index / preferred_count) * 0.3)
}

pub fn reachability_score(hop_distance: Option<f64>) -> Result<f64, String> {
    let Some(hop_distance) = hop_distance else {
        return Ok(0.0);
    };
    if hop_distance <= 0.0 {
        return Ok(1.0);
    }
    clamp01(1.0 / (1.0 + hop_distance))
}

#[cfg(test)]
mod tests {
    use super::{clamp01, compute_confidence, reachability_score, role_match_score};

    #[test]
    fn confidence_clamps_corroboration_and_the_final_score() -> Result<(), String> {
        assert_eq!(compute_confidence(0.0, 0.0, 6.0)?, 0.2);
        assert_eq!(compute_confidence(3.0, 0.0, -1.0)?, 1.0);
        Ok(())
    }

    #[test]
    fn role_match_distinguishes_non_preferred_and_single_preferred_kinds() -> Result<(), String> {
        assert_eq!(role_match_score(-1.0, 1.0)?, 0.3);
        assert_eq!(role_match_score(0.0, 1.0)?, 1.0);
        Ok(())
    }

    #[test]
    fn reachability_distinguishes_absence_and_zero_hops() -> Result<(), String> {
        assert_eq!(reachability_score(None)?, 0.0);
        assert_eq!(reachability_score(Some(0.0))?, 1.0);
        assert_eq!(reachability_score(Some(3.0))?, 0.25);
        Ok(())
    }

    #[test]
    fn clamp_preserves_nan_and_the_sign_of_zero() -> Result<(), String> {
        assert!(clamp01(f64::NAN)?.is_nan());
        assert!(clamp01(-0.0)?.is_sign_negative());
        Ok(())
    }
}
