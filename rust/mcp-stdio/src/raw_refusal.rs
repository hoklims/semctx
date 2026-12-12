use serde_json::{Value, value::RawValue};

#[path = "raw_metadata.rs"]
mod raw_metadata;
pub(super) use raw_metadata::{MetadataReply, write_metadata_error};
use std::io::{self, Write};

enum Unselected {
    Reject,
    Ignore,
}

pub(super) enum Refusal<'a> {
    Method,
    Tool {
        name: &'a RawValue,
        argument_kind: Option<&'static str>,
    },
}

fn read_raw<'a>(input: &mut &'a str) -> Option<&'a RawValue> {
    let mut tokens = serde_json::Deserializer::from_str(input).into_iter::<&RawValue>();
    let token = tokens.next()?.ok()?;
    *input = input.get(tokens.byte_offset()..)?.trim_start();
    Some(token)
}

fn scan_object<'a>(
    raw: &'a RawValue,
    mut member: impl FnMut(&'a RawValue, &'a RawValue) -> Option<()>,
) -> Option<()> {
    let mut input = raw.get().strip_prefix('{')?.trim_start();
    if input.starts_with('}') {
        return Some(());
    }
    loop {
        let key = read_raw(&mut input)?;
        input = input.strip_prefix(':')?.trim_start();
        member(key, read_raw(&mut input)?)?;
        if input.starts_with('}') {
            return Some(());
        }
        input = input.strip_prefix(',')?.trim_start();
    }
}

fn fields<'a, const N: usize>(
    raw: &'a RawValue,
    names: [&str; N],
    unselected: Unselected,
) -> Option<[Option<&'a RawValue>; N]> {
    let mut fields = [None; N];
    let longest_selection = 2 + names
        .iter()
        .map(|name| name.len() * 6)
        .max()
        .unwrap_or_default();
    scan_object(raw, |key, value| {
        let index = if key.get().len() <= longest_selection {
            serde_json::from_str::<String>(key.get())
                .ok()
                .and_then(|key| names.iter().position(|name| *name == key))
        } else {
            None
        };
        if let Some(index) = index {
            fields[index] = Some(value);
        } else if matches!(unselected, Unselected::Reject) {
            return None;
        }
        Some(())
    })?;
    Some(fields)
}

fn equals(raw: &RawValue, expected: &str) -> bool {
    raw.get().len() <= 2 + 6 * expected.len()
        && serde_json::from_str::<String>(raw.get()).is_ok_and(|value| value == expected)
}

struct StringUnits<'a> {
    chars: std::str::Chars<'a>,
    second: Option<u16>,
}

impl<'a> StringUnits<'a> {
    fn new(raw: &'a RawValue) -> Option<Self> {
        Self::quoted(raw.get())
    }

    fn quoted(text: &'a str) -> Option<Self> {
        Some(Self {
            chars: text.strip_prefix('"')?.strip_suffix('"')?.chars(),
            second: None,
        })
    }
}

impl Iterator for StringUnits<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        if let Some(second) = self.second.take() {
            return Some(second);
        }
        let character = self.chars.next()?;
        if character != '\\' {
            let mut buffer = [0; 2];
            let encoded = character.encode_utf16(&mut buffer);
            self.second = encoded.get(1).copied();
            return Some(encoded[0]);
        }
        Some(match self.chars.next()? {
            'b' => 8,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'u' => {
                let mut code = 0;
                for _ in 0..4 {
                    code = code * 16 + self.chars.next()?.to_digit(16)? as u16;
                }
                code
            }
            ch @ ('"' | '\\' | '/') => ch as u16,
            _ => return None,
        })
    }
}

fn has_lone(raw: &RawValue) -> bool {
    StringUnits::new(raw).is_some_and(|units| char::decode_utf16(units).any(|unit| unit.is_err()))
}

fn argument_kind(raw: &RawValue) -> &'static str {
    match raw.get().as_bytes().first() {
        Some(b'{') => "object",
        Some(b'[') => "array",
        Some(b'"') => "string",
        Some(b't' | b'f') => "boolean",
        Some(b'n') => "null",
        _ => "number",
    }
}

pub(super) fn recover<'a>(
    frame: &'a [u8],
    catalogue: &[Value],
    era: &mut super::Era,
) -> Option<Option<super::Reply<'a>>> {
    let source = std::str::from_utf8(frame).ok()?;
    let root = serde_json::from_str::<&RawValue>(source).ok()?;
    let [version, id, method, params] = fields(
        root,
        ["jsonrpc", "id", "method", "params"],
        Unselected::Reject,
    )?;
    if !equals(version?, "2.0") {
        return None;
    }
    let id = id?;
    if !matches!(argument_kind(id), "number" | "string") {
        return None;
    }
    let id = super::normalize_request_id(&serde_json::from_str(id.get()).ok()?)?;
    let method = method?;
    let [name, args, meta] = match params {
        Some(params) => fields(params, ["name", "arguments", "_meta"], Unselected::Ignore)?,
        None => [None; 3],
    };
    let refusal = if has_lone(method) {
        Refusal::Method
    } else if equals(method, "tools/call") {
        let name = name?;
        let argument_kind = args.map(argument_kind);
        if !name.get().starts_with('"')
            || catalogue
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .any(|registered| equals(name, registered))
        {
            return None;
        }
        Refusal::Tool {
            name,
            argument_kind,
        }
    } else {
        return None;
    };
    Some(raw_metadata::refuse(era, id, refusal, meta))
}

pub(super) fn write_unknown_tool(
    mut output: impl Write,
    id: &Value,
    name: &RawValue,
) -> io::Result<()> {
    output.write_all(br#"{"jsonrpc":"2.0","id":"#)?;
    serde_json::to_writer(&mut output, id)?;
    output.write_all(br#","error":{"code":-32602,"message":"Tool "#)?;
    let units =
        StringUnits::new(name).ok_or_else(|| io::Error::other("invalid tool name token"))?;
    write_string_units(&mut output, units)?;
    output.write_all(br#" not found"}}"#)
}

fn write_string_units(mut output: impl Write, units: impl Iterator<Item = u16>) -> io::Result<()> {
    for unit in char::decode_utf16(units) {
        match unit {
            Ok('"') => output.write_all(br#"\""#)?,
            Ok('\\') => output.write_all(br"\\")?,
            Ok('\u{8}') => output.write_all(br"\b")?,
            Ok('\u{c}') => output.write_all(br"\f")?,
            Ok('\n') => output.write_all(br"\n")?,
            Ok('\r') => output.write_all(br"\r")?,
            Ok('\t') => output.write_all(br"\t")?,
            Ok(ch) if ch < ' ' => write!(output, "\\u{:04x}", ch as u32)?,
            Ok(ch) => output.write_all(ch.encode_utf8(&mut [0; 4]).as_bytes())?,
            Err(lone) => write!(output, "\\u{:04x}", lone.unpaired_surrogate())?,
        }
    }
    Ok(())
}
