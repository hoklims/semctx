use super::{Recovery, request};
use semctx_mcp_stdio::RecoveredToolCall;
use serde::de::{Deserializer, Error, SeqAccess, Visitor};
use serde_json::{Value, json, value::RawValue};
use std::collections::{BTreeMap, btree_map::Entry};

const KEY_UNITS: usize = 1_024;
const ARRAY_ITEMS: usize = 50_000;
const ARGUMENT_NODES: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    InvalidValue,
    UnrepresentableKey,
    Budget,
}

fn claim(remaining: &mut usize) -> Result<(), Failure> {
    *remaining = remaining.checked_sub(1).ok_or(Failure::Budget)?;
    Ok(())
}

fn next_raw<'a>(input: &mut &'a str) -> Option<&'a RawValue> {
    let mut tokens = serde_json::Deserializer::from_str(input).into_iter::<&RawValue>();
    let token = tokens.next()?.ok()?;
    *input = input.get(tokens.byte_offset()..)?.trim_start();
    Some(token)
}

fn json_key(raw: &RawValue) -> Result<Vec<u16>, Failure> {
    let source = raw
        .get()
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or(Failure::InvalidValue)?;
    let mut source = source.chars();
    let mut units = Vec::new();
    while let Some(character) = source.next() {
        let mut buffer = [0; 2];
        let decoded = if character != '\\' {
            character.encode_utf16(&mut buffer)
        } else {
            buffer[0] = match source.next().ok_or(Failure::InvalidValue)? {
                'b' => 8,
                'f' => 12,
                'n' => 10,
                'r' => 13,
                't' => 9,
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        code = code * 16
                            + source
                                .next()
                                .and_then(|c| c.to_digit(16))
                                .ok_or(Failure::InvalidValue)? as u16;
                    }
                    code
                }
                ch @ ('"' | '\\' | '/') => ch as u16,
                _ => return Err(Failure::InvalidValue),
            };
            &mut buffer[..1]
        };
        if units.len() + decoded.len() > KEY_UNITS {
            return Err(Failure::Budget);
        }
        units.extend_from_slice(decoded);
    }
    Ok(units)
}

fn scan_object<'a>(
    raw: &'a RawValue,
    mut member: impl FnMut(Vec<u16>, &'a RawValue) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let mut input = raw
        .get()
        .strip_prefix('{')
        .ok_or(Failure::InvalidValue)?
        .trim_start();
    if input.starts_with('}') {
        return Ok(());
    }
    loop {
        let key = json_key(next_raw(&mut input).ok_or(Failure::InvalidValue)?)?;
        input = input
            .strip_prefix(':')
            .ok_or(Failure::InvalidValue)?
            .trim_start();
        let value = next_raw(&mut input).ok_or(Failure::InvalidValue)?;
        member(key, value)?;
        if input.starts_with('}') {
            return Ok(());
        }
        input = input
            .strip_prefix(',')
            .ok_or(Failure::InvalidValue)?
            .trim_start();
    }
}

fn selected<'a, const N: usize>(
    raw: &'a RawValue,
    names: [&str; N],
) -> Result<[Option<&'a RawValue>; N], Failure> {
    let mut fields = [None; N];
    let mut unknown = false;
    let mut unrepresentable = false;
    scan_object(raw, |key, value| {
        if let Some(index) = names
            .iter()
            .position(|name| name.encode_utf16().eq(key.iter().copied()))
        {
            fields[index] = Some(value);
        } else if String::from_utf16(&key).is_err() {
            unrepresentable = true;
        } else {
            unknown = true;
        }
        Ok(())
    })?;
    if unrepresentable {
        Err(Failure::UnrepresentableKey)
    } else if unknown {
        Err(Failure::InvalidValue)
    } else {
        Ok(fields)
    }
}

fn materialize(raw: &RawValue, depth: usize, remaining: &mut usize) -> Result<Value, Failure> {
    if depth > 64 {
        return Err(Failure::Budget);
    }
    match raw.get().as_bytes().first() {
        Some(b'{') => {
            let mut entries = BTreeMap::new();
            scan_object(raw, |key, value| {
                match entries.entry(key) {
                    Entry::Vacant(slot) => {
                        claim(remaining)?;
                        slot.insert(value);
                    }
                    Entry::Occupied(mut slot) => {
                        slot.insert(value);
                    }
                }
                Ok(())
            })?;
            let mut object = serde_json::Map::new();
            let mut invalid = false;
            for (key, item) in entries {
                let key = String::from_utf16(&key);
                let value = materialize(item, depth + 1, remaining);
                match (key, value) {
                    (Ok(key), Ok(value)) if !invalid => {
                        object.insert(key, value);
                    }
                    (Ok(_), Ok(_)) => (),
                    (_, Err(Failure::Budget)) => return Err(Failure::Budget),
                    _ => {
                        object.clear();
                        invalid = true;
                    }
                }
            }
            if invalid {
                Err(Failure::InvalidValue)
            } else {
                Ok(Value::Object(object))
            }
        }
        Some(b'[') => {
            let mut failure = Failure::InvalidValue;
            serde_json::Deserializer::from_str(raw.get())
                .deserialize_seq(ArrayVisitor {
                    depth,
                    remaining,
                    failure: &mut failure,
                })
                .map_err(|_| failure)
        }
        _ => serde_json::from_str(raw.get()).map_err(|_| Failure::InvalidValue),
    }
}

struct ArrayVisitor<'a> {
    depth: usize,
    remaining: &'a mut usize,
    failure: &'a mut Failure,
}

impl<'de> Visitor<'de> for ArrayVisitor<'_> {
    type Value = Value;
    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("authorization capsule array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
        let mut invalid = false;
        let mut array = Vec::new();
        let mut count = 0;
        while let Some(item) = entries.next_element::<&RawValue>()? {
            count += 1;
            if count > ARRAY_ITEMS || claim(self.remaining).is_err() {
                *self.failure = Failure::Budget;
                return Err(A::Error::custom("authorization array budget exceeded"));
            }
            match materialize(item, self.depth + 1, self.remaining) {
                Ok(value) if !invalid => array.push(value),
                Ok(_) => (),
                Err(Failure::Budget) => {
                    *self.failure = Failure::Budget;
                    return Err(A::Error::custom("authorization input budget exceeded"));
                }
                Err(_) => {
                    array.clear();
                    invalid = true;
                }
            }
        }
        if invalid {
            Err(A::Error::custom("invalid authorization array"))
        } else {
            Ok(Value::Array(array))
        }
    }
}

fn raw_string(raw: &RawValue) -> Option<String> {
    serde_json::from_str(raw.get()).ok()
}

pub(in crate::mcp_dispatch) fn recover(frame: &[u8]) -> Option<RecoveredToolCall<Recovery>> {
    let source = std::str::from_utf8(frame).ok()?;
    let root = serde_json::from_str::<&RawValue>(source).ok()?;
    let [jsonrpc, id, method, params] =
        selected(root, ["jsonrpc", "id", "method", "params"]).ok()?;
    if raw_string(jsonrpc?)?.as_str() != "2.0" || raw_string(method?)?.as_str() != "tools/call" {
        return None;
    }
    let id: Value = serde_json::from_str(id?.get()).ok()?;
    let [name, raw_arguments, meta] = selected(params?, ["name", "arguments", "_meta"]).ok()?;
    if raw_string(name?)?.as_str() != "semctx_control_verify_authorization" {
        return None;
    }
    let mut envelope_params = json!({"name":"semctx_control_verify_authorization"});
    if let Some(meta) = meta {
        envelope_params["_meta"] = serde_json::from_str(meta.get()).ok()?;
    }
    let envelope = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":envelope_params});
    let result = |arguments| {
        Some(RecoveredToolCall {
            envelope: envelope.clone(),
            arguments,
        })
    };
    let invalid = || result(Recovery::InvalidArguments);
    let raw_arguments = raw_arguments?;
    if !raw_arguments.get().starts_with('{') {
        return None;
    }
    let [raw_request] = match selected(raw_arguments, ["request"]) {
        Ok(fields) => fields,
        Err(Failure::UnrepresentableKey) => return None,
        Err(_) => return invalid(),
    };
    let Some(raw_request) = raw_request else {
        return invalid();
    };
    result(decode_request(raw_request)?)
}

/// Read the request itself, independently of any JSON-RPC envelope. Both
/// transports must apply the same limits and the same JSON member semantics.
pub(super) fn decode_request(raw_request: &RawValue) -> Option<Recovery> {
    let invalid = || Some(Recovery::InvalidArguments);
    let [schema, pin, verified_at, capsule] = match selected(
        raw_request,
        [
            "schemaVersion",
            "expectedAuthorityDescriptorDigest",
            "verifiedAt",
            "capsule",
        ],
    ) {
        Ok(fields) => fields,
        Err(Failure::UnrepresentableKey) => return None,
        Err(_) => return invalid(),
    };
    let [Some(schema), Some(pin), Some(verified_at), Some(capsule)] =
        [schema, pin, verified_at, capsule]
    else {
        return invalid();
    };
    let Ok(schema) = serde_json::from_str::<f64>(schema.get()) else {
        return invalid();
    };
    let Ok(pin) = serde_json::from_str::<Option<String>>(pin.get()) else {
        return invalid();
    };
    let Some(verified_at) =
        raw_string(verified_at).filter(|time| request::accepts_verified_at(time))
    else {
        return invalid();
    };
    if schema != 1.0
        || pin
            .as_deref()
            .is_some_and(|pin| !request::valid_digest(pin))
    {
        return invalid();
    }
    let mut remaining = ARGUMENT_NODES - 6;
    match materialize(capsule, 2, &mut remaining) {
        Ok(capsule) => Some(Recovery::Decoded(json!({"request":{
            "schemaVersion": schema, "expectedAuthorityDescriptorDigest":pin,
            "verifiedAt":verified_at, "capsule":capsule
        }}))),
        Err(Failure::Budget) => invalid(),
        Err(_) => Some(Recovery::InvalidCapsule { pin, verified_at }),
    }
}
