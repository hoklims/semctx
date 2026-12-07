use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

pub struct Request<'a> {
    pub capsule: &'a RawValue,
    pub authority_digest: Option<String>,
    pub verified_at: String,
}

struct Entries<'a>(Vec<(String, &'a RawValue)>);

impl<'a> Entries<'a> {
    fn insert(&mut self, key: String, raw: &'a RawValue) {
        if let Some((_, existing)) = self.0.iter_mut().find(|(existing, _)| existing == &key) {
            *existing = raw;
        } else {
            self.0.push((key, raw));
        }
    }
}

impl<'de> serde::Deserialize<'de> for Entries<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Entries<'de>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut entries = Entries(Vec::new());
                while let Some((key, raw)) = map.next_entry::<String, &RawValue>()? {
                    entries.insert(key, raw);
                }
                Ok(entries)
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn index(key: &str) -> Option<u32> {
    let value = key.parse::<u32>().ok()?;
    (value != u32::MAX && value.to_string() == key).then_some(value)
}

pub fn parse(input: &[u8]) -> Result<Request<'_>, String> {
    let raw: &RawValue = serde_json::from_slice(input).map_err(|_| "JSON input refused")?;
    if !raw.get().starts_with('{') {
        return Err("request must be a JSON object".into());
    }
    let entries: Entries = serde_json::from_str(raw.get()).map_err(|_| "JSON input refused")?;
    let is_unknown = |name: &str| {
        !matches!(
            name,
            "schemaVersion" | "capsule" | "expectedAuthorityDescriptorDigest" | "verifiedAt"
        )
    };
    let unknown = entries
        .0
        .iter()
        .filter(|(name, _)| is_unknown(name))
        .filter_map(|(name, _)| index(name).map(|index| (index, name)))
        .min()
        .map(|(_, name)| name)
        .or_else(|| {
            entries
                .0
                .iter()
                .find(|(name, _)| is_unknown(name))
                .map(|(name, _)| name)
        });
    if let Some(name) = unknown {
        return Err(format!("unexpected field: {name}"));
    }
    let field = |name| {
        entries
            .0
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value.get()))
    };
    if field("schemaVersion").and_then(|raw| serde_json::from_str::<f64>(raw).ok()) != Some(1.0) {
        return Err("schemaVersion must be 1".into());
    }
    let capsule = entries
        .0
        .iter()
        .find_map(|(key, raw)| (key == "capsule").then_some(*raw))
        .ok_or("capsule is required")?;
    let authority_digest = field("expectedAuthorityDescriptorDigest")
        .and_then(|raw| serde_json::from_str::<Option<String>>(raw).ok())
        .filter(|digest| digest.as_deref().is_none_or(valid_digest))
        .ok_or("expectedAuthorityDescriptorDigest must be a sha256 hash or null")?;
    let verified_at = field("verifiedAt")
        .and_then(|raw| serde_json::from_str::<String>(raw).ok())
        .filter(|text| accepts_verified_at(text))
        .ok_or("verifiedAt must be an ISO-8601 timestamp ending in Z")?;
    Ok(Request {
        capsule,
        authority_digest,
        verified_at,
    })
}

pub(super) fn valid_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub(super) fn accepts_verified_at(value: &str) -> bool {
    value.as_bytes().get(16) == Some(&b':')
        && value.ends_with('Z')
        && super::instant::parse(value).is_some()
}
