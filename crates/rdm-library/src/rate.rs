//! Speeds as people write them: `500K`, `2M`, `1.5G`.

use std::num::NonZeroU32;

pub fn parse_rate(s: &str) -> Result<NonZeroU32, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M') => (&s[..s.len() - 1], 1 << 20),
        Some('G') => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    let n: f64 = num.parse().map_err(|_| format!("invalid rate `{s}`"))?;
    let bytes = (n * mult as f64) as u64;
    u32::try_from(bytes)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| format!("rate `{s}` must be between 1 byte/s and 4 GiB/s"))
}

/// The shortest text [`parse_rate`] reads back as `bytes`.
pub fn rate_text(bytes: u32) -> String {
    for (unit, size) in [("G", 1u32 << 30), ("M", 1 << 20), ("K", 1 << 10)] {
        if bytes >= size && bytes.is_multiple_of(size) {
            return format!("{}{unit}", bytes / size);
        }
    }
    bytes.to_string()
}

/// For settings files: written as `"2M"`, read as that or as plain bytes.
pub(crate) mod text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Bytes(u32),
        Text(String),
    }

    pub fn serialize<S: Serializer>(v: &Option<u32>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(b) => s.serialize_str(&super::rate_text(*b)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
        match Option::<Either>::deserialize(d)? {
            None | Some(Either::Bytes(0)) => Ok(None),
            Some(Either::Bytes(b)) => Ok(Some(b)),
            Some(Either::Text(t)) => super::parse_rate(&t)
                .map(|r| Some(r.get()))
                .map_err(D::Error::custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_read_back() {
        for (s, b) in [("500K", 512_000), ("2M", 2 << 20), ("1G", 1 << 30), ("777", 777)] {
            assert_eq!(parse_rate(s).unwrap().get(), b);
            assert_eq!(rate_text(b), s);
        }
        assert_eq!(parse_rate(" 1.5m ").unwrap().get(), 3 << 19);
        for bad in ["", "M", "fast", "0", "-1M", "9G"] {
            assert!(parse_rate(bad).is_err(), "{bad}");
        }
    }
}
