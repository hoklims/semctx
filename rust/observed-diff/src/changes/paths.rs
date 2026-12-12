use unicode_normalization::UnicodeNormalization;

pub(super) fn normalize(raw: &str) -> Result<String, String> {
    let path: String = raw.replace('\\', "/").nfc().collect();
    let bytes = path.as_bytes();
    if (bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':'))
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(
            "observed diff path must be a non-empty repository-relative normalized path".into(),
        );
    }
    Ok(path)
}

fn quoted_end(bytes: &[u8]) -> Option<usize> {
    let mut index = 1;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => return Some(index + 1),
            b'\\' => index += 2,
            _ => index += 1,
        }
    }
    None
}

pub(super) fn decode(raw: &str) -> Result<String, String> {
    if !raw.starts_with('"') {
        return Ok(raw.into());
    }
    if quoted_end(raw.as_bytes()) != Some(raw.len()) {
        return Err("unterminated quoted Git path".into());
    }
    let mut decoded = Vec::new();
    let mut bytes = raw.as_bytes()[1..raw.len() - 1].iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            decoded.push(byte);
            continue;
        }
        let escaped = bytes.next().ok_or("invalid quoted Git path escape")?;
        let value = match escaped {
            b'0'..=b'7' => {
                let mut value = u16::from(escaped - b'0');
                for _ in 0..2 {
                    let Some(next) = bytes.next_if(|next| matches!(next, b'0'..=b'7')) else {
                        break;
                    };
                    value = value * 8 + u16::from(next - b'0');
                }
                value as u8
            }
            b'a' => 7,
            b'b' => 8,
            b't' => 9,
            b'n' => 10,
            b'v' => 11,
            b'f' => 12,
            b'r' => 13,
            b'"' => b'"',
            b'\\' => b'\\',
            _ => return Err("unsupported quoted Git path escape".into()),
        };
        decoded.push(value);
    }
    String::from_utf8(decoded).map_err(|_| "quoted Git path is not valid UTF-8".into())
}

pub(super) fn header(raw: &str, prefix: &str) -> Result<Option<String>, String> {
    let end = if raw.starts_with('"') {
        quoted_end(raw.as_bytes()).ok_or("unterminated quoted Git path")?
    } else {
        raw.find('\t').unwrap_or(raw.len())
    };
    if !raw[end..].is_empty()
        && !raw[end..]
            .strip_prefix('\t')
            .is_some_and(|metadata| metadata.is_empty() || timestamp(metadata))
    {
        return Err("invalid unified diff file header metadata".into());
    }
    let raw = &raw[..end];
    if raw == "/dev/null" {
        return Ok(None);
    }
    let decoded = decode(raw)?;
    normalize(
        decoded
            .strip_prefix(prefix)
            .ok_or("Git diff file header has the wrong side prefix")?,
    )
    .map(Some)
}

fn timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 19
        || !(0..19).all(|index| match index {
            4 | 7 => bytes[index] == b'-',
            10 => matches!(bytes[index], b' ' | b'T'),
            13 | 16 => bytes[index] == b':',
            _ => bytes[index].is_ascii_digit(),
        })
    {
        return false;
    }
    let mut tail = &value[19..];
    if let Some(fraction) = tail.strip_prefix('.') {
        let length = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if length == 0 {
            return false;
        }
        tail = &fraction[length..];
    }
    tail.is_empty()
        || tail == "Z"
        || (tail.len() == 6
            && tail.starts_with([' '])
            && matches!(tail.as_bytes()[1], b'+' | b'-')
            && tail.as_bytes()[2..].iter().all(u8::is_ascii_digit))
}

pub(super) fn explicit_header(raw: &str) -> Vec<String> {
    let pair = if raw.starts_with('"') {
        quoted_end(raw.as_bytes()).and_then(|end| {
            raw[end..]
                .strip_prefix(' ')
                .map(|right| (&raw[..end], right))
        })
    } else {
        raw.match_indices(" b/").find_map(|(index, _)| {
            (raw.strip_prefix("a/")?.get(..index - 2)? == &raw[index + 3..])
                .then_some((&raw[..index], &raw[index + 1..]))
        })
    };
    let Some((left, right)) = pair else {
        return Vec::new();
    };
    let parsed = || -> Result<Vec<String>, String> {
        let left = header(left, "a/")?.ok_or("missing old path")?;
        let right = header(right, "b/")?.ok_or("missing new path")?;
        Ok(if left == right {
            vec![left]
        } else {
            vec![left, right]
        })
    };
    parsed().unwrap_or_default()
}
