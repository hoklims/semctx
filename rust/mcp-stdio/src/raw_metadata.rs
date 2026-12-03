use super::{
    StringUnits, Unselected, argument_kind, equals, fields, read_raw, scan_object,
    write_string_units,
};
use crate::envelope::{CAPABILITIES, CLIENT, LEVEL, LEVELS, VERSION};
use serde_json::{Value, value::RawValue};
use std::cell::OnceCell;
use std::io::{self, Write};
use std::ops::ControlFlow::{self, Break, Continue};

const KIND_SHIFT: u32 = 26;
const OFFSET_MASK: u32 = (1 << KIND_SHIFT) - 1;
const KINDS: [&str; 6] = ["object", "array", "string", "boolean", "null", "number"];

#[derive(Copy, Clone)]
struct Entry {
    key_start: u32,
    key_end_and_kind: u32,
}

impl Entry {
    fn key(self, source: &str) -> &str {
        &source[self.key_start as usize..(self.key_end_and_kind & OFFSET_MASK) as usize]
    }

    fn units(self, source: &str) -> StringUnits<'_> {
        StringUnits::quoted(self.key(source)).expect("borrowed JSON key")
    }

    fn replace_kind(&mut self, other: Self) {
        self.key_end_and_kind =
            (self.key_end_and_kind & OFFSET_MASK) | (other.key_end_and_kind & !OFFSET_MASK);
    }

    fn kind(self) -> &'static str {
        KINDS[(self.key_end_and_kind >> KIND_SHIFT) as usize]
    }
}

fn array_index(mut key: StringUnits<'_>) -> Option<u32> {
    let first = key.next()?;
    let digit = |unit| {
        ((b'0' as u16)..=(b'9' as u16))
            .contains(&unit)
            .then(|| u32::from(unit - b'0' as u16))
    };
    let mut value = digit(first)?;
    if value == 0 {
        return key.next().is_none().then_some(0);
    }
    for unit in key {
        value = value.checked_mul(10)?.checked_add(digit(unit)?)?;
    }
    (value != u32::MAX).then_some(value)
}

fn invalid_entries(raw: &RawValue) -> Option<Vec<Entry>> {
    let source = raw.get();
    if source.len() > crate::MAX_MESSAGE_BYTES {
        return None;
    }
    let mut count = 0;
    scan_object(raw, |_, _| {
        count += 1;
        Some(())
    })?;
    let mut entries = Vec::new();
    entries.try_reserve_exact(count).ok()?;
    scan_object(raw, |key, value| {
        let start = key.get().as_ptr() as usize - source.as_ptr() as usize;
        let end = start + key.get().len();
        let kind = KINDS
            .iter()
            .position(|kind| *kind == argument_kind(value))?;
        entries.push(Entry {
            key_start: start as u32,
            key_end_and_kind: end as u32 | ((kind as u32) << KIND_SHIFT),
        });
        Some(())
    })?;
    entries.sort_unstable_by(|left, right| {
        left.units(source)
            .cmp(right.units(source))
            .then(left.key_start.cmp(&right.key_start))
    });
    entries.dedup_by(|later, first| {
        if later.units(source).eq(first.units(source)) {
            first.replace_kind(*later);
            true
        } else {
            false
        }
    });
    entries.retain(|entry| {
        entry.kind() != "object" && !entry.units(source).eq("__proto__".encode_utf16())
    });
    entries.sort_unstable_by_key(|entry| {
        (
            array_index(entry.units(source)).unwrap_or(u32::MAX),
            entry.key_start,
        )
    });
    Some(entries)
}

type Visit = ControlFlow<()>;

enum Problem {
    Type(&'static str, &'static str),
    Choice(&'static [&'static str]),
    Missing,
}

struct Issue<'a> {
    path: String,
    key: Option<&'a str>,
    problem: Problem,
}

impl Issue<'_> {
    fn path(&self, mut output: impl Write) -> io::Result<()> {
        output.write_all(self.path.as_bytes())?;
        if let Some(key) = self.key {
            output.write_all(b".")?;
            write_string_units(&mut output, StringUnits::quoted(key).expect("borrowed key"))?;
        }
        Ok(())
    }

    fn problem(&self, mut output: impl Write) -> io::Result<()> {
        match self.problem {
            Problem::Type(expected, actual) => write!(
                output,
                "Invalid input: expected {expected}, received {actual}"
            ),
            Problem::Missing => output.write_all(b"missing"),
            Problem::Choice(choices) => {
                output.write_all(b"Invalid option: expected one of ")?;
                for (index, choice) in choices.iter().enumerate() {
                    if index != 0 {
                        output.write_all(b"|")?;
                    }
                    write!(output, "\\\"{choice}\\\"")?;
                }
                Ok(())
            }
        }
    }
}

struct Meta<'a> {
    version: Option<&'a RawValue>,
    client: Option<&'a RawValue>,
    capabilities: Option<&'a RawValue>,
    level: Option<&'a RawValue>,
    records: [OnceCell<Option<Vec<Entry>>>; 2],
}

impl<'a> Meta<'a> {
    fn read(raw: Option<&'a RawValue>) -> Option<Self> {
        let [version, client, capabilities, level, progress] = match raw {
            Some(raw) => fields(
                raw,
                [VERSION, CLIENT, CAPABILITIES, LEVEL, "progressToken"],
                Unselected::Ignore,
            )?,
            None => [None; 5],
        };
        if let Some(progress) = progress {
            match argument_kind(progress) {
                "string" => {}
                "number" => {
                    let token: Value = serde_json::from_str(progress.get()).ok()?;
                    crate::normalize_request_id(&token)?;
                }
                _ => return None,
            }
        }
        Some(Self {
            version,
            client,
            capabilities,
            level,
            records: [OnceCell::new(), OnceCell::new()],
        })
    }

    fn is_lifted(&self) -> bool {
        self.version.is_some()
            || self.client.is_some()
            || self.capabilities.is_some()
            || self.level.is_some()
    }

    fn first(&self, opening: bool) -> Option<Issue<'a>> {
        if opening {
            for (name, value) in [(VERSION, self.version), (CAPABILITIES, self.capabilities)] {
                if value.is_none() {
                    return Some(Issue {
                        path: name.into(),
                        key: None,
                        problem: Problem::Missing,
                    });
                }
            }
        }
        let mut first = None;
        let _ = self.visit(&mut |issue| {
            first = Some(issue);
            Break(())
        });
        first
    }

    fn prepare_records(&self) -> Option<()> {
        if let Some(raw) = self.capabilities
            && argument_kind(raw) == "object"
        {
            let entries = fields(raw, ["experimental", "extensions"], Unselected::Ignore)?;
            for (record, raw) in self.records.iter().zip(entries) {
                if let Some(raw) = raw.filter(|raw| argument_kind(raw) == "object") {
                    record.get_or_init(|| invalid_entries(raw)).as_ref()?;
                }
            }
        }
        Some(())
    }

    fn keep_going(&self) -> Option<()> {
        self.records
            .iter()
            .all(|record| record.get().is_none_or(Option::is_some))
            .then_some(())
    }

    fn visit(&self, visit: &mut impl FnMut(Issue<'a>) -> Visit) -> Visit {
        expected(visit, VERSION, self.version, "string")?;
        if let Some(value) = self.client {
            client(visit, value)?;
        }
        if let Some(value) = self.capabilities {
            capabilities(visit, value, &self.records)?;
        }
        choice(visit, LEVEL, self.level, LEVELS)
    }
}

fn expected<'a>(
    visit: &mut impl FnMut(Issue<'a>) -> Visit,
    path: &str,
    value: Option<&RawValue>,
    kind: &'static str,
) -> ControlFlow<(), bool> {
    let actual = value.map_or("undefined", argument_kind);
    if actual == kind || (kind == "record" && actual == "object") {
        return Continue(true);
    }
    visit(Issue {
        path: path.into(),
        key: None,
        problem: Problem::Type(kind, actual),
    })?;
    Continue(false)
}

fn optional<'a>(
    visit: &mut impl FnMut(Issue<'a>) -> Visit,
    path: &str,
    value: Option<&RawValue>,
    kind: &'static str,
) -> Visit {
    if value.is_some() {
        expected(visit, path, value, kind)?;
    }
    Continue(())
}

fn choice<'a>(
    visit: &mut impl FnMut(Issue<'a>) -> Visit,
    path: &str,
    value: Option<&RawValue>,
    choices: &'static [&'static str],
) -> Visit {
    if value.is_some_and(|value| !choices.iter().any(|choice| equals(value, choice))) {
        visit(Issue {
            path: path.into(),
            key: None,
            problem: Problem::Choice(choices),
        })?;
    }
    Continue(())
}

fn items(raw: &RawValue) -> impl Iterator<Item = &RawValue> {
    let mut input = raw.get().strip_prefix('[').unwrap_or_default().trim_start();
    std::iter::from_fn(move || {
        if input.starts_with(']') {
            return None;
        }
        let value = read_raw(&mut input)?;
        input = input.strip_prefix(',').unwrap_or(input).trim_start();
        Some(value)
    })
}

fn client<'a>(visit: &mut impl FnMut(Issue<'a>) -> Visit, value: &'a RawValue) -> Visit {
    if !expected(visit, CLIENT, Some(value), "object")? {
        return Continue(());
    }
    let Some([name, title, icons, version, website, description]) = fields(
        value,
        [
            "name",
            "title",
            "icons",
            "version",
            "websiteUrl",
            "description",
        ],
        Unselected::Ignore,
    ) else {
        return Break(());
    };
    expected(
        visit,
        concat!("io.modelcontextprotocol/clientInfo", ".name"),
        name,
        "string",
    )?;
    optional(
        visit,
        "io.modelcontextprotocol/clientInfo.title",
        title,
        "string",
    )?;
    if let Some(icons) = icons
        && expected(
            visit,
            "io.modelcontextprotocol/clientInfo.icons",
            Some(icons),
            "array",
        )?
    {
        for (index, icon) in items(icons).enumerate() {
            let path = format!("{CLIENT}.icons.{index}");
            if !expected(visit, &path, Some(icon), "object")? {
                continue;
            }
            let Some([src, mime, sizes, theme]) = fields(
                icon,
                ["src", "mimeType", "sizes", "theme"],
                Unselected::Ignore,
            ) else {
                return Break(());
            };
            expected(visit, &format!("{path}.src"), src, "string")?;
            optional(visit, &format!("{path}.mimeType"), mime, "string")?;
            if let Some(sizes) = sizes
                && expected(visit, &format!("{path}.sizes"), Some(sizes), "array")?
            {
                for (index, item) in items(sizes).enumerate() {
                    if argument_kind(item) != "string" {
                        expected(
                            visit,
                            &format!("{path}.sizes.{index}"),
                            Some(item),
                            "string",
                        )?;
                    }
                }
            }
            choice(visit, &format!("{path}.theme"), theme, &["light", "dark"])?;
        }
    }
    expected(
        visit,
        "io.modelcontextprotocol/clientInfo.version",
        version,
        "string",
    )?;
    optional(
        visit,
        "io.modelcontextprotocol/clientInfo.websiteUrl",
        website,
        "string",
    )?;
    optional(
        visit,
        "io.modelcontextprotocol/clientInfo.description",
        description,
        "string",
    )
}

fn capabilities<'a>(
    visit: &mut impl FnMut(Issue<'a>) -> Visit,
    value: &'a RawValue,
    records: &[OnceCell<Option<Vec<Entry>>>; 2],
) -> Visit {
    if !expected(visit, CAPABILITIES, Some(value), "object")? {
        return Continue(());
    }
    let names = [
        "experimental",
        "sampling",
        "elicitation",
        "roots",
        "extensions",
    ];
    let Some(selected) = fields(value, names, Unselected::Ignore) else {
        return Break(());
    };
    for (name, raw) in names.into_iter().zip(selected) {
        let Some(raw) = raw else {
            continue;
        };
        let path = format!("{CAPABILITIES}.{name}");
        let record = matches!(name, "experimental" | "extensions");
        if !expected(
            visit,
            &path,
            Some(raw),
            if record { "record" } else { "object" },
        )? {
            continue;
        }
        match name {
            "experimental" | "extensions" => {
                let record = &records[usize::from(name == "extensions")];
                let Some(entries) = record.get_or_init(|| invalid_entries(raw)) else {
                    return Break(());
                };
                for entry in entries {
                    visit(Issue {
                        path: path.clone(),
                        key: Some(entry.key(raw.get())),
                        problem: Problem::Type("record", entry.kind()),
                    })?;
                }
            }
            "sampling" => {
                let Some([context, tools]) = fields(raw, ["context", "tools"], Unselected::Ignore)
                else {
                    return Break(());
                };
                optional(visit, &format!("{path}.context"), context, "record")?;
                optional(visit, &format!("{path}.tools"), tools, "record")?;
            }
            "elicitation" => {
                let Some([form, url]) = fields(raw, ["form", "url"], Unselected::Ignore) else {
                    return Break(());
                };
                if let Some(form) = form
                    && expected(visit, &format!("{path}.form"), Some(form), "object")?
                {
                    let Some([defaults]) = fields(form, ["applyDefaults"], Unselected::Ignore)
                    else {
                        return Break(());
                    };
                    optional(
                        visit,
                        &format!("{path}.form.applyDefaults"),
                        defaults,
                        "boolean",
                    )?;
                }
                optional(visit, &format!("{path}.url"), url, "record")?;
            }
            "roots" => {
                let Some([changed]) = fields(raw, ["listChanged"], Unselected::Ignore) else {
                    return Break(());
                };
                optional(visit, &format!("{path}.listChanged"), changed, "boolean")?;
            }
            _ => {}
        }
    }
    Continue(())
}

pub(crate) struct MetadataReply<'a> {
    id: Value,
    diagnostics: Diagnostics<'a>,
}

enum Diagnostics<'a> {
    First(Issue<'a>),
    All(Meta<'a>),
    Unsupported(&'a RawValue),
}

pub(crate) fn write_metadata_error(
    mut output: impl Write,
    reply: &MetadataReply<'_>,
) -> io::Result<()> {
    output.write_all(br#"{"jsonrpc":"2.0","id":"#)?;
    serde_json::to_writer(&mut output, &reply.id)?;
    if let Diagnostics::Unsupported(raw) = reply.diagnostics {
        let version = || StringUnits::new(raw).expect("borrowed version string");
        output
            .write_all(br#","error":{"code":-32022,"message":"Unsupported protocol version: "#)?;
        write_string_units(&mut output, version())?;
        write!(
            output,
            r#"","data":{{"supported":["{}"],"requested":""#,
            crate::MODERN_VERSION
        )?;
        write_string_units(&mut output, version())?;
        return output.write_all(br#""}}}"#);
    }
    write!(
        output,
        r#","error":{{"code":-32602,"message":"{}: "#,
        crate::ENVELOPE_PREFIX
    )?;
    match &reply.diagnostics {
        Diagnostics::First(issue) => {
            issue.path(&mut output)?;
            output.write_all(b": ")?;
            issue.problem(&mut output)?;
            output.write_all(br#"","data":{"envelope":{"key":""#)?;
            issue.path(&mut output)?;
            output.write_all(br#"","problem":""#)?;
            issue.problem(&mut output)?;
            output.write_all(br#""}}"#)?;
        }
        Diagnostics::All(meta) => {
            let mut first = true;
            let mut result = Ok(());
            let _ = meta.visit(&mut |issue| {
                result = (|| {
                    if !first {
                        output.write_all(b"; ")?;
                    }
                    first = false;
                    issue.problem(&mut output)
                })();
                if result.is_err() {
                    Break(())
                } else {
                    Continue(())
                }
            });
            result?;
            output.write_all(b"\"")?;
        }
        Diagnostics::Unsupported(_) => unreachable!(),
    }
    output.write_all(b"}}")
}

pub(super) fn refuse<'a>(
    era: &mut crate::Era,
    id: Value,
    refusal: super::Refusal<'a>,
    raw: Option<&'a RawValue>,
) -> Option<crate::Reply<'a>> {
    use crate::{Era, Reply, error};
    let meta = Meta::read(raw)?;
    if matches!(era, Era::Opening | Era::Probe) {
        if let Some(version) = meta.version {
            let issue = meta.first(true);
            meta.keep_going()?;
            if let Some(issue) = issue {
                return Some(Reply::RawMetadata(MetadataReply {
                    id,
                    diagnostics: Diagnostics::First(issue),
                }));
            }
            if !equals(version, crate::MODERN_VERSION) {
                return Some(Reply::RawMetadata(MetadataReply {
                    id,
                    diagnostics: Diagnostics::Unsupported(version),
                }));
            }
            *era = Era::Modern;
        } else {
            *era = Era::Legacy;
        }
    }
    let super::Refusal::Tool {
        name,
        argument_kind,
    } = refusal
    else {
        return Some(error(&id, -32601, "Method not found", None));
    };
    if *era == Era::Modern {
        if !meta.is_lifted() {
            return Some(error(&id, -32602, crate::ENVELOPE_MISSING, None));
        }
        let issue = meta.first(false);
        meta.keep_going()?;
        if issue.is_some() {
            meta.prepare_records()?;
            return Some(Reply::RawMetadata(MetadataReply {
                id,
                diagnostics: Diagnostics::All(meta),
            }));
        }
    }
    if let Some(kind) = argument_kind.filter(|kind| *kind != "object") {
        let issues = crate::format_issues(vec![crate::type_issue_for_kind(
            &["params", "arguments"],
            "record",
            kind,
        )]);
        return Some(error(
            &id,
            -32602,
            format!("Invalid tools/call request: {issues}"),
            None,
        ));
    }
    Some(Reply::UnknownTool { id, name })
}
