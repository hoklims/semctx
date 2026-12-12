use serde_json::{Value, json};

const OBLIGATIONS: [&str; 5] = [
    "preflight_fresh_inputs",
    "bound_repository_scope",
    "reviewed_refinement_plan",
    "declared_rollback",
    "explicit_human_authority",
];

pub(crate) struct Altitude(u8);

impl Altitude {
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let value = value.as_f64()?;
        (value.fract() == 0.0 && (0.0..=6.0).contains(&value)).then_some(Self(value as u8))
    }

    pub(crate) fn report(self, status: &Value) -> Option<Value> {
        if status["schemaVersion"] != 1 || status["kind"] != "control_freshness_status" {
            return None;
        }
        let verdict = status["verdict"].as_str()?;
        let trusted = status["canRunHighRiskControl"].as_bool()?;
        match verdict {
            "FRESH" | "DIRTY_KNOWN" => (),
            "STALE" | "UNSEALED" if !trusted => (),
            _ => return None,
        };

        let (regime, obligations, rationale) = match self.0 {
            0 | 1 => (
                "autonomous",
                &OBLIGATIONS[..1],
                "Syntax and symbol-level edits stay inside an already-authorized contract.",
            ),
            2 => (
                "constrained",
                &OBLIGATIONS[..2],
                "Component and boundary edits may move responsibility, so scope must be bound first.",
            ),
            3 => (
                "reviewed_plan",
                &OBLIGATIONS[..4],
                "Capability changes alter what the system offers, which needs a reviewed plan and a way back.",
            ),
            4..=6 => (
                "human_authority",
                &OBLIGATIONS[..],
                "Invariants, product intent and strategy are authored truths; only a human may retarget them.",
            ),
            _ => return None,
        };
        let mut reasons = vec![
            format!("required_altitude:L{}", self.0),
            format!("policy_regime:{regime}"),
            format!("freshness_verdict:{verdict}"),
        ];
        let autonomous = regime == "autonomous";
        if !autonomous {
            reasons.push(format!("autonomous_write_withheld:regime:{regime}"));
        }
        if !trusted {
            reasons.push(format!("autonomous_write_withheld:freshness:{verdict}"));
        }
        Some(json!({
            "schemaVersion": 1,
            "kind": "altitude_authority",
            "executionAuthority": "none",
            "requiredAltitude": self.0,
            "regime": regime,
            "obligations": obligations,
            "rationale": rationale,
            "allowsAutonomousWrite": autonomous && trusted,
            "freshness": {
                "verdict": verdict,
                "canRunHighRiskControl": trusted,
            },
            "reasons": reasons,
        }))
    }
}
