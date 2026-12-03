use std::{io, path::Path};

pub(super) struct GitPath {
    pub(super) origin: Vec<u8>,
    pub(super) key: Vec<u8>,
    pub(super) value: Vec<u8>,
}

impl GitPath {
    pub(super) fn origin_relative(&self) -> bool {
        self.key == b"include.path" || self.key.starts_with(b"includeif.")
    }
}

pub(super) fn declared_paths(root: &Path) -> io::Result<Vec<GitPath>> {
    let raw = git_paths(root, false)?;
    let expanded = git_paths(root, true)?;
    if raw.len() != expanded.len()
        || raw
            .iter()
            .zip(&expanded)
            .any(|(raw, current)| raw.origin != current.origin || raw.key != current.key)
    {
        return Err(ambiguous_git_input());
    }
    Ok(expanded)
}

fn git_paths(root: &Path, expand: bool) -> io::Result<Vec<GitPath>> {
    let mut args = vec!["config", "--show-origin", "-z", "--includes"];
    if expand {
        args.push("--type=path");
    }
    args.extend([
        "--get-regexp",
        r"^(include(if\..*)?\.path|core\.(attributesfile|excludesfile))$",
    ]);
    let output = semctx_git_observation::git_object_output(root, &args, 128 * 1024)?;
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Ok(Vec::new());
    }
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(ambiguous_git_input());
    }
    let bytes = output
        .stdout
        .strip_suffix(b"\0")
        .ok_or_else(ambiguous_git_input)?;
    let mut fields = bytes.split(|byte| *byte == 0);
    let mut paths = Vec::new();
    while let Some(origin) = fields.next() {
        let origin = origin
            .strip_prefix(b"file:")
            .filter(|origin| !origin.is_empty())
            .ok_or_else(ambiguous_git_input)?;
        let mut parts = fields
            .next()
            .ok_or_else(ambiguous_git_input)?
            .splitn(2, |byte| *byte == b'\n');
        let key = parts
            .next()
            .filter(|key| !key.iter().any(u8::is_ascii_control))
            .ok_or_else(ambiguous_git_input)?;
        let value = parts
            .next()
            .filter(|value| !value.is_empty())
            .ok_or_else(ambiguous_git_input)?;
        paths.push(GitPath {
            origin: origin.to_vec(),
            key: key.to_vec(),
            value: value.to_vec(),
        });
    }
    Ok(paths)
}

pub(super) fn ambiguous_git_input() -> io::Error {
    io::Error::other("cannot establish verification report Git input boundary")
}
