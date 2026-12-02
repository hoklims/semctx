use semctx_git_observation::git_output;
use semctx_verification_state_native::{capture_baseline, capture_commit_tree_hash};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{self, IsTerminal, Read};
use std::path::Path;

const CAPTURE_LIMIT: usize = 256 * 1024 * 1024;
const ZERO_OID: &str = "0000000000000000000000000000000000000000";
const REF_ERROR: &str =
    "pre-push stdin must carry `<local ref> <local oid> <remote ref> <remote oid>` lines";

struct PushedRef<'a> {
    local_ref: &'a str,
    local_oid: &'a str,
    remote_ref: &'a str,
    remote_oid: &'a str,
}

impl PushedRef<'_> {
    fn value(&self) -> Value {
        json!({
            "localRef": self.local_ref, "localObjectId": self.local_oid,
            "remoteRef": self.remote_ref, "remoteObjectId": self.remote_oid,
        })
    }
}

struct Refusal {
    message: String,
    details: Value,
}

impl Refusal {
    fn hook(reason: &str, message: impl Into<String>, details: Value) -> Self {
        Self {
            message: format!("pre-push: [{reason}] {}", message.into()),
            details,
        }
    }
}

struct Covered {
    verdict: String,
    recorded_at: String,
    refs: Vec<(String, String)>,
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = semctx_cli_args::parse_args(&tokens);
    if parsed.positionals() != ["verify", "hook", "pre-push"]
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = Path::new(
        parsed
            .flag_string("root")
            .filter(|root| !root.is_empty())
            .unwrap_or("."),
    );
    if git_text(
        root,
        &["for-each-ref", "--format=%(refname)", "refs/replace/"],
    )
    .is_ok_and(|output| !output.is_empty())
    {
        return None;
    }
    let stdin = io::stdin();
    let mut bytes = Vec::new();
    let read = stdin.is_terminal()
        || stdin
            .take(CAPTURE_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() <= CAPTURE_LIMIT;
    let input = read.then(|| String::from_utf8_lossy(&bytes));
    Some(render(evaluate(root, input.as_deref())))
}

fn decode_text(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    decoded
        .strip_prefix('\u{feff}')
        .unwrap_or(&decoded)
        .to_owned()
}

fn git_oid(value: &str) -> bool {
    (40..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn javascript_space(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn parse(input: &str) -> Result<Vec<PushedRef<'_>>, Refusal> {
    let mut refs = vec![];
    for line in input.lines() {
        let fields: Vec<_> = line
            .split(javascript_space)
            .filter(|field| !field.is_empty())
            .collect();
        match fields.as_slice() {
            [] => (),
            [local_ref, local_oid, remote_ref, remote_oid]
                if git_oid(local_oid) && git_oid(remote_oid) =>
            {
                refs.push(PushedRef {
                    local_ref,
                    local_oid,
                    remote_ref,
                    remote_oid,
                });
            }
            _ => {
                return Err(Refusal {
                    message: format!("[INVALID_TASK_INPUT] {REF_ERROR}"),
                    details: json!({"line": line}),
                });
            }
        }
    }
    Ok(refs)
}

fn evaluate(root: &Path, input: Option<&str>) -> Result<Covered, Refusal> {
    let input = input.ok_or_else(|| Refusal::hook(
        "STDIN_UNREADABLE",
        "the hook's stdin could not be read, so the pushed refs are unknown; only an empty ref stream may fall back to HEAD",
        Value::Null,
    ))?;
    let mut refs = parse(input)?;
    let baseline = capture_baseline(root).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Refusal::hook(
                "NO_PROOF",
                "no recorded verification covers the pushed commits; verify before committing (`semctx verify diff --record`, or `semctx verify hook pre-commit` as the last pre-commit job)",
                Value::Null,
            )
        } else {
            unreadable_proof()
        }
    })?;
    let proof: Value = serde_json::from_slice(baseline.bytes()).map_err(|_| unreadable_proof())?;
    let state_hash = proof["repositoryStateHash"]
        .as_str()
        .ok_or_else(unreadable_proof)?;
    let verdict = proof["verdict"].as_str().ok_or_else(unreadable_proof)?;
    let recorded_at = proof["recordedAt"].as_str().ok_or_else(unreadable_proof)?;
    let head;
    if refs.is_empty() {
        head = resolve_head(root)?;
        refs.push(PushedRef {
            local_ref: "HEAD",
            local_oid: &head,
            remote_ref: "(unspecified)",
            remote_oid: ZERO_OID,
        });
    }
    for reference in &refs {
        check_ref(root, reference, state_hash)?;
    }
    Ok(Covered {
        verdict: verdict.to_owned(),
        recorded_at: recorded_at.to_owned(),
        refs: refs
            .into_iter()
            .map(|reference| {
                (
                    reference.local_ref.to_owned(),
                    reference.local_oid.to_owned(),
                )
            })
            .collect(),
    })
}

fn unreadable_proof() -> Refusal {
    Refusal::hook(
        "PROOF_UNREADABLE",
        "the recorded verification baseline is legacy, malformed or unreadable, so it cannot vouch for any commit; re-record it before committing",
        Value::Null,
    )
}

fn resolve_head(root: &Path) -> Result<String, Refusal> {
    let output = git_text(root, &["rev-parse", "--verify", "HEAD"]).map_err(|details| Refusal {
        message: "[GIT_ERROR] cannot capture verification source state".to_owned(),
        details,
    })?;
    let head = output.trim();
    if !git_oid(head) {
        return Err(Refusal {
            message: "[GIT_ERROR] cannot resolve revision to an object id".to_owned(),
            details: json!({"revision": "HEAD", "objectId": head}),
        });
    }
    Ok(head.to_owned())
}

fn git_text(root: &Path, args: &[&str]) -> Result<String, Value> {
    let bounded_args = ["--no-replace-objects", "--no-lazy-fetch"]
        .into_iter()
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    let stderr = match git_output(root, &bounded_args, CAPTURE_LIMIT) {
        Ok(output) if output.status.success() => return Ok(decode_text(&output.stdout)),
        Ok(output) => decode_text(&output.stderr),
        Err(_) => String::new(),
    };
    let command = std::iter::once("git")
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    Err(json!({"command": command, "stderr": stderr}))
}

fn check_ref(root: &Path, reference: &PushedRef<'_>, state_hash: &str) -> Result<(), Refusal> {
    let remote = reference.remote_ref;
    let local = reference.local_ref;
    let object = reference.local_oid;
    if object.bytes().all(|byte| byte == b'0') {
        return Err(Refusal::hook(
            "REF_DELETION",
            format!("deleting {remote} is not covered by a content proof"),
            json!({"ref": reference.value()}),
        ));
    }
    let not_commit = |cause: &str, details: Value| {
        Refusal::hook(
            "UNPROVEN_REF",
            format!("{local} ({object}) cannot be verified as a pushed commit: {cause}"),
            details,
        )
    };
    let object_type = git_text(root, &["cat-file", "-t", object]).map_err(|details| {
        not_commit("cannot capture verification source state", json!({
            "ref": reference.value(), "command": details["command"], "stderr": details["stderr"],
        }))
    })?;
    let object_type = object_type.trim();
    if object_type != "commit" {
        return Err(not_commit(
            "cannot capture a commit tree: object is not a commit",
            json!({
                "ref": reference.value(), "objectId": object, "objectType": object_type,
            }),
        ));
    }
    let tree_hash = capture_commit_tree_hash(root, object)
        .map_err(|error| not_commit(&error.to_string(), json!({"ref": reference.value()})))?;
    if tree_hash != state_hash {
        return Err(Refusal::hook(
            "UNPROVEN_REF",
            format!(
                "{local} ({object}) does not materialize the recorded verified state; it was committed without a current proof, or a hook rewrote the tree after the proof"
            ),
            json!({"ref": reference.value(), "treeHash": tree_hash, "recordedRepositoryStateHash": state_hash}),
        ));
    }
    Ok(())
}

fn render(result: Result<Covered, Refusal>) -> i32 {
    let color = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let paint = |text: &str, code: u8| {
        if color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    };
    let error = paint("ERROR", 31);
    match result {
        Ok(covered) => {
            let blocked = covered.verdict == "BLOCK";
            let code = match covered.verdict.as_str() {
                "BLOCK" => 31,
                "WARN" => 33,
                _ => 32,
            };
            let verdict = paint(&covered.verdict, code);
            let recorded = covered.recorded_at;
            if !blocked {
                println!(
                    "{} pre-push: recorded verification is current ({verdict}, recorded {recorded}); no analysis run",
                    paint("OK", 32)
                );
            }
            for (reference, oid) in covered.refs {
                println!(
                    "{}",
                    paint(
                        &format!("  {reference} {oid} materializes the verified state"),
                        2
                    )
                );
            }
            if blocked {
                eprintln!(
                    "{error} pre-push: the recorded verification of these commits is {verdict} (recorded {recorded}); resolve the findings, re-verify, and commit again"
                );
                return 3;
            }
            0
        }
        Err(refusal) => {
            eprintln!("{error} {}", refusal.message);
            if !refusal.details.is_null() {
                println!("{}", paint(&format!("{:#}", refusal.details), 2));
            }
            1
        }
    }
}
