//! Evidence for one change to Semctx's own generated launchers. No repository
//! code runs here. Independent pins bind the generator and both output shapes.
use super::source::{Provenance, ResolvedSource};
use crate::plugin_status::metadata::unique_json_object_keys;
use semctx_git_observation::{git_object_output, read_local_git_blob, require_no_replacement_refs};
use semctx_observed_diff::{DiffStatus, ParsedDiffChanges};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

const GENERATOR: &str = "scripts/build-plugin-runtime.ts";
const GENERATOR_SHA: &str = "99a9eb20936d82e26ebc2c63714eb88c7339ff99d5281313e107f617b0af67b8";
const CLI_SHA: &str = "a6a77fe61e934bc58fb5673702a66be88ce4e50bc859dd3f172b6788577b590f";
const MCP_SHA: &str = "ed3fd95cf5102663c0d5b5bd74be4b2ee70d211b88cd6624f909916e355be706";
const DIRS: [&str; 2] = ["plugins/claude-code/dist", "plugins/semctx-control/dist"];
pub(super) const PATHS: [&str; 4] = [
    "plugins/claude-code/dist/semctx.js",
    "plugins/claude-code/dist/semctx-mcp.js",
    "plugins/semctx-control/dist/semctx.js",
    "plugins/semctx-control/dist/semctx-mcp.js",
];
const MANIFESTS: [(&str, &str); 5] = [
    ("apps/cli/package.json", "semctx"),
    ("plugins/claude-code/.claude-plugin/plugin.json", "semctx"),
    ("plugins/claude-code/plugin.json", "semctx"),
    ("plugins/claude-code/package.json", "semctx"),
    (
        "plugins/semctx-control/.codex-plugin/plugin.json",
        "semctx-control",
    ),
];
const LIMIT: usize = 128 * 1024;

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn version_parts(value: &str) -> Option<[u32; 3]> {
    let mut fields = value.split('.');
    let mut parts = [0; 3];
    for part in &mut parts {
        let field = fields.next()?;
        *part = field.parse().ok()?;
        if part.to_string() != field {
            return None;
        }
    }
    fields.next().is_none().then_some(parts)
}

fn matches_template(raw: &[u8], version: &str, digest: &str) -> bool {
    let Ok(source) = std::str::from_utf8(raw) else {
        return false;
    };
    let literal = format!("const LOCKSTEP_VERSION = \"{version}\";");
    source.matches(&literal).count() == 1
        && sha(source
            .replacen(&literal, "const LOCKSTEP_VERSION = \"\";", 1)
            .as_bytes())
            == digest
}

fn read_revision(root: &Path, commit: &str) -> Option<String> {
    let mut args = vec![
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        commit,
        "--",
        GENERATOR,
    ];
    args.extend(DIRS);
    args.extend(MANIFESTS.map(|(path, _)| path));
    let listing = git_object_output(root, &args, LIMIT).ok()?;
    if !listing.status.success() || !listing.stderr.is_empty() {
        return None;
    }
    let mut objects = BTreeMap::new();
    for record in std::str::from_utf8(&listing.stdout)
        .ok()?
        .split_terminator('\0')
    {
        let (header, path) = record.split_once('\t')?;
        let oid = header.strip_prefix("100644 blob ")?;
        if objects.insert(path, oid).is_some() {
            return None;
        }
    }
    if objects.len() != 1 + MANIFESTS.len() + PATHS.len() {
        return None;
    }
    let read = |path: &str| read_local_git_blob(root, objects.get(path)?, LIMIT).ok();
    if sha(&read(GENERATOR)?) != GENERATOR_SHA {
        return None;
    }
    let mut version = None;
    for (path, name) in MANIFESTS {
        let bytes = read(path)?;
        if !unique_json_object_keys(&bytes)? {
            return None;
        }
        let manifest: Value = serde_json::from_slice(&bytes).ok()?;
        let current = manifest["version"].as_str()?;
        if manifest["name"] != name || version.as_deref().is_some_and(|v| v != current) {
            return None;
        }
        version = Some(current.to_owned());
    }
    let version = version?;
    version_parts(&version)?;
    for path in PATHS {
        let digest = if path.ends_with("/semctx.js") {
            CLI_SHA
        } else {
            MCP_SHA
        };
        if !matches_template(&read(path)?, &version, digest) {
            return None;
        }
    }
    Some(version)
}

pub(super) fn prove(
    root: &Path,
    source: &ResolvedSource,
    parsed: &ParsedDiffChanges,
) -> Option<String> {
    let base = source.merge_base.as_deref()?;
    let head = source.resolved_head_sha.as_deref()?;
    if source.provenance != Provenance::Proven || source.range.is_none() || base == head {
        return None;
    }
    for path in PATHS {
        let mut files = parsed.files.iter().filter(|f| f.path == path);
        let file = files.next()?;
        if file.status != DiffStatus::Modified
            || files.next().is_some()
            || file.whole_file
            || file.hunks.len() != 1
            || file.hunks[0].old.lines != 1
            || file.hunks[0].new.lines != 1
        {
            return None;
        }
    }
    require_no_replacement_refs(root).ok()?;
    // The diff is relative to --root, but the templates are rooted at the
    // repository top. A nested project cannot use its parent's inventory.
    let prefix = git_object_output(root, &["rev-parse", "--show-prefix"], 4096).ok()?;
    if !prefix.status.success() || !prefix.stderr.is_empty() || prefix.stdout != b"\n" {
        return None;
    }
    let actual = git_object_output(root, &["rev-parse", "--verify", "HEAD"], 256).ok()?;
    if !actual.status.success()
        || !actual.stderr.is_empty()
        || std::str::from_utf8(&actual.stdout).ok()?.trim() != head
    {
        return None;
    }
    let before = read_revision(root, base)?;
    let after = read_revision(root, head)?;
    if version_parts(&before)? >= version_parts(&after)? {
        return None;
    }
    Some(format!("{before} -> {after}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_canonical_version_substitution_can_match() {
        let version: Value =
            serde_json::from_slice(include_bytes!("../../../../../apps/cli/package.json")).unwrap();
        let version = version["version"].as_str().unwrap();
        assert_eq!(
            sha(include_bytes!(
                "../../../../../scripts/build-plugin-runtime.ts"
            )),
            GENERATOR_SHA
        );
        for (raw, digest) in [
            (
                include_str!("../../../../../plugins/claude-code/dist/semctx.js"),
                CLI_SHA,
            ),
            (
                include_str!("../../../../../plugins/semctx-control/dist/semctx.js"),
                CLI_SHA,
            ),
            (
                include_str!("../../../../../plugins/claude-code/dist/semctx-mcp.js"),
                MCP_SHA,
            ),
            (
                include_str!("../../../../../plugins/semctx-control/dist/semctx-mcp.js"),
                MCP_SHA,
            ),
        ] {
            assert!(matches_template(raw.as_bytes(), version, digest));
            assert!(!matches_template(raw.as_bytes(), "999.1.1", digest));
            for drift in [
                raw.replace("const TOOL", "const  TOOL"),
                format!("{raw}\n"),
                raw.replace('\n', "\r\n"),
                format!("{raw}const LOCKSTEP_VERSION = \"{version}\";\n"),
            ] {
                assert!(!matches_template(drift.as_bytes(), version, digest));
            }
        }
    }

    #[test]
    fn reject_ambiguous_release_versions() {
        assert_eq!(version_parts("0.12.3"), Some([0, 12, 3]));
        for version in [
            "", "1.2", "1.2.3.4", "1.02.3", "+1.2.3", "1.2.3-rc", "1.2.3\n",
        ] {
            assert_eq!(version_parts(version), None);
        }
    }
}
