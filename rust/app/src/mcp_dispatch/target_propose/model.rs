use semctx_canonical::canonical_json;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Command {
    schema_version: f64,
    target_id: String,
    revision: f64,
    statement: String,
    elements: Vec<Element>,
    relations: Vec<Relation>,
    preserved_invariant_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Element {
    id: String,
    level: f64,
    category: Category,
    fingerprint: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Relation {
    from: String,
    to: String,
    relation: String,
    fingerprint: String,
}

pub struct ValidatedCommand(Command);

impl ValidatedCommand {
    pub fn parse(value: Value) -> Result<Self, Refusal> {
        serde_json::from_value::<Command>(value)
            .map_err(|_| Refusal::InvalidInput)?
            .validate()
    }
}

impl Command {
    fn validate(mut self) -> Result<ValidatedCommand, Refusal> {
        let statement = self.statement.trim_matches(ecmascript_whitespace);
        if self.schema_version != 1.0
            || !safe_id(&self.target_id)
            || statement.is_empty()
            || self.revision.fract() != 0.0
            || !(1.0..=9_007_199_254_740_991.0).contains(&self.revision)
            || !self.elements.iter().all(Element::valid)
            || !self.relations.iter().all(Relation::valid)
            || self.preserved_invariant_ids.iter().any(String::is_empty)
        {
            return Err(Refusal::InvalidInput);
        }
        self.statement = statement.to_owned();
        Ok(ValidatedCommand(self))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    Syntax,
    CodeEntity,
    Module,
    BoundedContext,
    Capability,
    Invariant,
    Policy,
    Goal,
    Decision,
    System,
    Strategy,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    InvalidInput,
    OutsideProfile,
    ControlInputsUnsafe,
    ControlStateUnavailable,
    Serialization,
}

#[derive(Serialize)]
pub struct Projection {
    pub(super) text: String,
    pub(super) bytes: String,
}

pub fn project_from_status(
    command: ValidatedCommand,
    canonical_root: &str,
    status: Option<&Value>,
) -> Result<Projection, Refusal> {
    let (commit, graph_seal) = fresh_coordinates(canonical_root, status)?;
    project_validated(command, commit, graph_seal)
}

fn fresh_coordinates<'a>(
    canonical_root: &str,
    status: Option<&'a Value>,
) -> Result<(&'a str, &'a str), Refusal> {
    let status = status.ok_or(Refusal::ControlStateUnavailable)?;
    match status["verdict"].as_str() {
        Some("DIRTY_KNOWN" | "STALE" | "UNSEALED") => return Err(Refusal::ControlInputsUnsafe),
        Some("FRESH") => (),
        _ => return Err(Refusal::ControlStateUnavailable),
    }
    let seal = &status["freshnessSeal"];
    let commit = seal["headAtCapture"]
        .as_str()
        .ok_or(Refusal::ControlInputsUnsafe)?;
    let graph_seal = seal["repositoryGraphHash"]
        .as_str()
        .ok_or(Refusal::ControlInputsUnsafe)?;
    #[cfg(windows)]
    let portable_root = canonical_root.replace('\\', "/");
    #[cfg(windows)]
    let canonical_root = portable_root.as_str();
    if seal["repositoryRoot"].as_str() != Some(canonical_root)
        || seal["indexedRepositoryRoot"].as_str() != Some(canonical_root)
        || seal["indexedHeadCommit"].as_str() != Some(commit)
        || seal["indexedRepositoryGraphHash"].as_str() != Some(graph_seal)
        || commit.is_empty()
        || !valid_digest(graph_seal)
    {
        return Err(Refusal::ControlInputsUnsafe);
    }
    Ok((commit, graph_seal))
}

fn project_validated(
    command: ValidatedCommand,
    base_commit: &str,
    source_graph_seal: &str,
) -> Result<Projection, Refusal> {
    let command = command.0;
    if base_commit.is_empty() || !valid_digest(source_graph_seal) {
        return Err(Refusal::ControlStateUnavailable);
    }
    if command.elements.len() > 1
        || !command.relations.is_empty()
        || !command.preserved_invariant_ids.is_empty()
    {
        return Err(Refusal::OutsideProfile);
    }
    let elements: Vec<_> = command
        .elements
        .into_iter()
        .map(Element::into_fact)
        .collect();
    let revision = command.revision as u64;
    let target_id = command.target_id;
    let statement = command.statement;
    let mut artifact = json!({
        "schemaVersion":1,"kind":"target_architecture","targetId":target_id,
        "revision":revision,"statement":statement,"baseCommit":base_commit,
        "sourceGraphSeal":source_graph_seal,"elements":elements,"relations":[],
        "preservedInvariantIds":[],"authorshipOrigin":"agent","normativeStatus":"proposed",
    });
    let encoded = canonical_json(&artifact).map_err(|_| Refusal::Serialization)?;
    let mut digest = Sha256::new();
    digest.update(b"SEMCTX_TARGET_ARCHITECTURE_ARTIFACT_V1\0");
    digest.update(encoded.as_bytes());
    artifact["artifactHash"] = json!(format!("sha256:{:x}", digest.finalize()));
    let bytes = format!(
        "{}\n",
        serde_json::to_string_pretty(&artifact).map_err(|_| Refusal::Serialization)?
    );
    let text = canonical_json(&json!({
        "schemaVersion":1,"kind":"target_architecture_proposal","certifying":false,"executionAuthority":"none",
        "relativePath":format!(".semctx/semantic/targets/{target_id}/r{revision}.target.json"),"artifact":artifact,
    })).map_err(|_| Refusal::Serialization)?;
    Ok(Projection { text, bytes })
}

impl Element {
    fn valid(&self) -> bool {
        qualified_coordinate(&self.id)
            && self.level.fract() == 0.0
            && (0.0..=6.0).contains(&self.level)
            && !self.fingerprint.is_empty()
    }

    fn into_fact(self) -> Value {
        json!({"id":self.id,"level":self.level as u64,"category":self.category,"fingerprint":self.fingerprint})
    }
}

impl Relation {
    fn valid(&self) -> bool {
        qualified_coordinate(&self.from)
            && qualified_coordinate(&self.to)
            && !self.relation.is_empty()
            && !self.fingerprint.is_empty()
    }
}

fn qualified_coordinate(value: &str) -> bool {
    value
        .strip_prefix("repo:")
        .or_else(|| value.strip_prefix("semantic:"))
        .is_some_and(|suffix| {
            !suffix.is_empty() && !suffix.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

fn safe_id(value: &str) -> bool {
    let alphanumeric = |character: u8| character.is_ascii_lowercase() || character.is_ascii_digit();
    value.bytes().next().is_some_and(alphanumeric)
        && value.bytes().last().is_some_and(alphanumeric)
        && value
            .bytes()
            .all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'-'))
}

fn valid_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn ecmascript_whitespace(character: char) -> bool {
    matches!(character, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}')
}

#[cfg(all(test, windows))]
#[test]
fn windows_first_target_tree_project_checks_portable_seal_root() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let status = json!({
        "verdict": "FRESH",
        "freshnessSeal": {
            "repositoryRoot": "D:/ordinary/workspace",
            "indexedRepositoryRoot": "D:/ordinary/workspace",
            "headAtCapture": "head",
            "indexedHeadCommit": "head",
            "repositoryGraphHash": digest,
            "indexedRepositoryGraphHash": digest
        }
    });
    let actual = fresh_coordinates(r"D:\ordinary\workspace", Some(&status));
    assert_eq!(actual.ok(), Some(("head", digest.as_str())));
    assert!(matches!(
        fresh_coordinates(r"D:\ordinary\different", Some(&status)),
        Err(Refusal::ControlInputsUnsafe)
    ));
}
