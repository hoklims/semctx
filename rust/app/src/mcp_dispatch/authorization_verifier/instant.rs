use std::cmp::Ordering;
use time::{Date, Month, Time, UtcOffset};

pub fn parse(raw: &str) -> Option<(i64, &str)> {
    let digits = |part: &str| {
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    let bytes = raw.as_bytes();
    if [4, 7, 10, 13].map(|index| bytes.get(index).copied())
        != [Some(b'-'), Some(b'-'), Some(b'T'), Some(b':')]
    {
        return None;
    }
    let date = Date::from_calendar_date(
        digits(raw.get(..4)?)? as i32,
        Month::try_from(digits(raw.get(5..7)?)? as u8).ok()?,
        digits(raw.get(8..10)?)? as u8,
    )
    .ok()?;
    let has_seconds = bytes.get(16) == Some(&b':');
    let (seconds, suffix) = if has_seconds {
        (digits(raw.get(17..19)?)? as u8, raw.get(19..)?)
    } else {
        (0, raw.get(16..)?)
    };
    let time = Time::from_hms(
        digits(raw.get(11..13)?)? as u8,
        digits(raw.get(14..16)?)? as u8,
        seconds,
    )
    .ok()?;
    let (fraction, zone) = if let Some(after_dot) = suffix.strip_prefix('.') {
        let width = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if !has_seconds || width == 0 {
            return None;
        }
        after_dot.split_at(width)
    } else {
        ("", suffix)
    };
    let offset = match zone.as_bytes() {
        b"Z" => UtcOffset::UTC,
        [sign @ (b'+' | b'-'), _, _, _, _] | [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let hours = digits(zone.get(1..3)?)? as i8;
            let minutes = digits(zone.get(zone.len() - 2..)?)? as i8;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let scale = if *sign == b'+' { 1 } else { -1 };
            UtcOffset::from_hms(hours * scale, minutes * scale, 0).ok()?
        }
        _ => return None,
    };
    Some((
        date.with_time(time).assume_offset(offset).unix_timestamp(),
        fraction,
    ))
}

pub fn compare(verified: &str, evaluated: &str, max_age: i64) -> Option<i32> {
    let milliseconds = |fraction: &str| {
        fraction
            .bytes()
            .chain(std::iter::repeat(b'0'))
            .take(3)
            .fold(0_i64, |sum, digit| sum * 10 + i64::from(digit - b'0'))
    };
    let (verified_seconds, verified_fraction) = parse(verified)?;
    let (evaluated_seconds, evaluated_fraction) = parse(evaluated)?;
    let integer_age = (verified_seconds - evaluated_seconds) * 1000
        + milliseconds(verified_fraction)
        - milliseconds(evaluated_fraction);
    let order = integer_age.cmp(&max_age).then_with(|| {
        let remainder = |text: &str| {
            text.get(3..)
                .unwrap_or_default()
                .trim_end_matches('0')
                .to_owned()
        };
        remainder(verified_fraction).cmp(&remainder(evaluated_fraction))
    });
    Some(match order {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}
