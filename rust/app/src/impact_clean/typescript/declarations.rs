//! Bound a Git edit to a file containing an exported, data-only type.
//! The index supplies symbol identity and coordinates. Recognition on the
//! two blobs only limits which edits this projection can claim to describe.
use crate::verify_clean::range::RangeInputs;
use semctx_git_observation::{git_object_output, read_local_git_blob};
use semctx_observed_diff::{DiffRange, DiffStatus, parse_unified_diff_changes};
use std::path::Path;

pub(super) struct Change {
    pub path: String,
    pub kind: String,
    pub name: String,
    pub first: u32,
    pub last: u32,
    pub lines: Vec<(u32, u32)>,
}

pub(super) fn changes(root: &Path, range: &RangeInputs) -> Option<Change> {
    let patch = parse_unified_diff_changes(&range.diff).ok()?;
    let [file] = patch.files.as_slice() else {
        return None;
    };
    if file.status != DiffStatus::Modified
        || !file.path.ends_with(".ts")
        || file.path.ends_with(".d.ts")
        || !patch.unscoped.is_empty()
        || file.hunks.is_empty()
    {
        return None;
    }
    let (old_mode, old) = source(root, &range.merge_base, &file.path)?;
    let (new_mode, new) = source(root, &range.head, &file.path)?;
    let old = tokens(&old)?;
    let new = tokens(&new)?;
    let (kind, name) = declaration(&new)?;
    if old_mode != new_mode
        || declaration(&old)? != (kind, name)
        || data_tokens(&old).eq(data_tokens(&new))
    {
        return None;
    }
    let first = new.first()?.1;
    let last = new.last()?.1;
    let mut lines = Vec::new();
    for hunk in &file.hunks {
        // A deletion has no new lines to attribute. A change to whitespace
        // alone cannot be presented as a change to the declaration.
        let end = hunk.new.start.checked_add(hunk.new.lines.checked_sub(1)?)?;
        if hunk.new.start < first
            || end > last
            || same_tokens(in_hunk(&old, hunk.old)?, in_hunk(&new, hunk.new)?)
        {
            return None;
        }
        lines.push((hunk.new.start, end));
    }
    Some(Change {
        path: file.path.clone(),
        kind: kind.into(),
        name: name.into(),
        first,
        last,
        lines,
    })
}

fn source(root: &Path, commit: &str, path: &str) -> Option<(String, String)> {
    let tree = git_object_output(
        root,
        &["--literal-pathspecs", "ls-tree", "-z", commit, "--", path],
        16 * 1024,
    )
    .ok()?;
    if !tree.status.success() || !tree.stderr.is_empty() {
        return None;
    }
    let entry = std::str::from_utf8(&tree.stdout).ok()?.strip_suffix('\0')?;
    let (fields, file) = entry.split_once('\t')?;
    let (mode, oid) = fields.split_once(" blob ")?;
    if file != path || !matches!(mode, "100644" | "100755") {
        return None;
    }
    let bytes = read_local_git_blob(root, oid, 1024 * 1024).ok()?;
    Some((mode.into(), String::from_utf8(bytes).ok()?))
}

type Token<'a> = (&'a str, u32);

fn in_hunk<'a>(tokens: &'a [Token<'a>], range: DiffRange) -> Option<&'a [Token<'a>]> {
    let end = range.start.checked_add(range.lines)?;
    let first = tokens.partition_point(|(_, line)| *line < range.start);
    let last = tokens.partition_point(|(_, line)| *line < end);
    tokens.get(first..last)
}

fn same_tokens(left: &[Token<'_>], right: &[Token<'_>]) -> bool {
    left.iter().map(|t| t.0).eq(right.iter().map(|t| t.0))
}

// Neither a member separator nor a final semicolon proves a structural
// change. Compare the whole declaration, so a separate hunk that changes
// a field type still counts. Without syntax trees we do not assert trivia.
fn data_tokens<'a>(tokens: &'a [Token<'a>]) -> impl Iterator<Item = &'a str> {
    tokens
        .iter()
        .map(|t| t.0)
        .filter(|s| !matches!(*s, "," | ";"))
}

fn ident(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | '$')
}

fn tokens(source: &str) -> Option<Vec<Token<'_>>> {
    let mut tokens = Vec::new();
    for (n, line) in source.lines().enumerate() {
        if line.contains('\r') {
            return None;
        }
        let number = u32::try_from(n + 1).ok()?;
        let mut rest = line.trim_ascii_start();
        while let Some(first) = rest.chars().next() {
            let n = if ident(first) {
                rest.find(|c: char| !ident(c) && !c.is_ascii_digit())
                    .unwrap_or(rest.len())
            } else if "{}[]?:;=,|".contains(first) {
                1
            } else {
                return None;
            };
            let (token, tail) = rest.split_at(n);
            tokens.push((token, number));
            rest = tail.trim_ascii_start();
        }
    }
    Some(tokens)
}

// Primitive type references, arrays, unions and plain record fields. The
// grammar excludes computed properties, initializer expressions, comments,
// imports, strings and additional declarations. Source outside this set
// needs outlines for both sides, not a guess based on a line overlap.
fn declaration<'a>(tokens: &[Token<'a>]) -> Option<(&'a str, &'a str)> {
    let [
        ("export", _),
        (kind @ ("interface" | "type"), _),
        (name, _),
        body @ ..,
    ] = tokens
    else {
        return None;
    };
    if !name.starts_with(ident) {
        return None;
    }
    let body = match (*kind, body) {
        ("type", [("=", _), tail @ ..]) => tail,
        ("interface", tail) => tail,
        _ => return None,
    };
    let body = match body {
        [tail @ .., (";", _)] => tail,
        other => other,
    };
    if let [("{", _), members @ .., ("}", _)] = body {
        let mut fields = members;
        while !fields.is_empty() {
            if let [("readonly", _), (word, _), ..] = fields
                && word.starts_with(ident)
            {
                fields = &fields[1..];
            }
            let [(field, _), rest @ ..] = fields else {
                return None;
            };
            if !field.starts_with(ident) {
                return None;
            }
            let ty = match rest {
                [("?", _), (":", _), tail @ ..] | [(":", _), tail @ ..] => tail,
                _ => return None,
            };
            let n = type_length(ty)?;
            fields = match &ty[n..] {
                [("," | ";", _), tail @ ..] => tail,
                [] => break,
                [(_, next), ..] if *next > ty[n - 1].1 => &ty[n..],
                _ => return None,
            };
        }
    } else if *kind != "type" || type_length(body)? != body.len() {
        return None;
    }
    Some((kind, name))
}

fn type_length(body: &[Token<'_>]) -> Option<usize> {
    let mut rest = body;
    loop {
        let ((word, _), more) = rest.split_first()?;
        if !matches!(
            *word,
            "boolean"
                | "number"
                | "string"
                | "bigint"
                | "symbol"
                | "void"
                | "unknown"
                | "never"
                | "null"
                | "undefined"
                | "any"
        ) {
            return None;
        }
        rest = more;
        while let [("[", _), ("]", _), tail @ ..] = rest {
            rest = tail;
        }
        let [("|", _), tail @ ..] = rest else {
            return Some(body.len() - rest.len());
        };
        rest = tail;
    }
}
