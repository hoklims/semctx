use crate::facts::{Refusal, discover};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};
use std::io::{self, Read};
use std::path::Path;

const LIMIT: u64 = 1024 * 1024;
const STATUS: &[&str] = &[
    "--no-optional-locks",
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--untracked-files=all",
    "--ignore-submodules=none",
    "--",
    ".",
];
const DIFF: &[&str] = &[
    "--no-optional-locks",
    "diff",
    "--binary",
    "--full-index",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "HEAD",
    "--",
    ".",
];

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, io::Error> {
    let args: Vec<_> = ["-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = semctx_git_observation::git_output(root, &args, LIMIT as usize + 1)?;
    if output.status.success() && output.stderr.is_empty() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other("Git observation refused"))
    }
}

fn read(root: &Path, path: &str) -> Result<String, io::Error> {
    let path = root.join(path);
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("expected regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT as usize {
        return Err(io::Error::other("file exceeded capture limit"));
    }
    String::from_utf8(bytes).map_err(io::Error::other)
}

fn language(path: &str) -> &str {
    let extension = path.rsplit_once('.').map(|(_, suffix)| suffix);
    match extension {
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("py") => "python",
        Some("rs") => "rust",
        _ => "unknown",
    }
}

pub fn capture(root: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    if !root.symlink_metadata()?.is_dir() {
        return Err("unsupported repository root".into());
    }
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let root = root.as_path();
    if !root.join(".git").symlink_metadata()?.is_dir()
        || !root.join(".semctx").symlink_metadata()?.is_dir()
    {
        return Err("expected ordinary initialized worktree".into());
    }
    match root.join(".semctx/context-packs").symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        _ => return Err("unsupported context packs workspace entry".into()),
    }
    let git_root = git(root, &["rev-parse", "--show-toplevel"])?;
    let common = git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if Path::new(std::str::from_utf8(&git_root)?.trim_end()).canonicalize()?
        != root.canonicalize()?
        || Path::new(std::str::from_utf8(&common)?.trim_end()).canonicalize()?
            != root.join(".git").canonicalize()?
    {
        return Err("expected Git worktree rooted at the requested directory".into());
    }
    let captured = read(root, ".semctx/config.json")?;
    let ConfigProjection::Parsed(config) = project_config(&captured) else {
        return Err("unsupported configuration".into());
    };
    if config.version() != ConfigVersion::V1 {
        return Err("unsupported configuration version".into());
    }
    let mut config = config.into_json();
    if config["exclude"] != json!(["node_modules", "dist", ".semctx", ".git", "coverage"]) {
        return Err("unsupported exclusion policy".into());
    }
    config["repositoryRoot"] = json!(root.to_str().ok_or("repository root is not UTF-8")?);
    let git_status = git(root, STATUS)?;
    let tracked_patch = git(root, DIFF)?;
    let status = std::str::from_utf8(&git_status)?
        .strip_suffix('\0')
        .ok_or("incomplete Git status")?;
    let records = status.split('\0').collect::<Vec<_>>();
    let [oid, branch] = records.as_slice() else {
        return Err("expected clean Git worktree without upstream".into());
    };
    let head = oid
        .strip_prefix("# branch.oid ")
        .ok_or("missing Git HEAD")?;
    if head.len() != 40
        || !head.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !branch.starts_with("# branch.head ")
        || !tracked_patch.is_empty()
    {
        return Err("unsupported Git observation".into());
    }
    let mut paths = Vec::new();
    discover(root, root, &mut paths).map_err(|refusal| match refusal {
        Refusal::Unsupported | Refusal::Conflict(_) => {
            io::Error::other("unsupported discovery input")
        }
        Refusal::File(error) => error,
    })?;
    paths.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let mut files = Vec::new();
    let mut candidates = Vec::new();
    for path in &paths {
        if path.ends_with(".sql") {
            files.push(json!({"relPath":path,"role":"migration","language":null,"content":read(root,path)?}));
            candidates.push(json!({"relPath":path,"language":"sql","selectionDecision":"selected","reason":"SELECTED"}));
        } else {
            candidates.push(json!({"relPath":path,"language":language(path),
                "selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"LEGACY_UNSUPPORTED_EXTENSION"}));
        }
    }
    if git(root, STATUS)? != git_status
        || git(root, DIFF)? != tracked_patch
        || read(root, ".semctx/config.json")? != captured
    {
        return Err("observation changed during capture".into());
    }
    let analyzer: Value =
        serde_json::from_str(include_str!("../../../packages/ts-analyzer/package.json"))?;
    let repository_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("unsupported root name")?;
    Ok(json!({
        "config":config,"files":files,"candidates":candidates,
        "producer":{"identity":analyzer["name"],"version":analyzer["version"]},
        "dialectVersion":analyzer["dependencies"]["typescript"],
        "gitStatus":git_status,"trackedPatch":tracked_patch,"repositoryIdentity":format!("repo:{repository_name}")
    }))
}

pub(crate) fn require_empty_workspace_projection(root: &Path, directory: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let relative = relative
            .to_str()
            .ok_or_else(|| io::Error::other("non-UTF-8 workspace path"))?;
        if ["node_modules", "dist", ".semctx", ".git", "coverage"]
            .iter()
            .any(|exclude| relative.contains(exclude))
            || relative
                .split(['/', '\\'])
                .any(|segment| matches!(segment, "build" | ".turbo" | ".next"))
        {
            continue;
        }
        let name = entry.file_name();
        let kind = entry.file_type()?;
        if matches!(name.to_str(), Some("package.json" | "pyproject.toml"))
            || kind.is_symlink()
            || kind.is_dir()
                && relative.split(['/', '\\']).count() == 2
                && (relative.starts_with("apps/")
                    || relative.starts_with("packages/")
                    || relative.starts_with("apps\\")
                    || relative.starts_with("packages\\"))
        {
            return Err(io::Error::other(
                "workspace projection requires the reference",
            ));
        }
        if kind.is_dir() {
            require_empty_workspace_projection(root, &path)?;
        }
    }
    Ok(())
}
