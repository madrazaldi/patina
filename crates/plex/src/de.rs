//! Lenient deserializers. Plex is inconsistent about JSON types: ids come as
//! strings or numbers, booleans as `true`, `1` or `"1"`, and so on.

use serde::de::{self, Deserializer, Visitor};
use std::fmt;

struct AnyScalar;

enum Scalar {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Null,
}

impl<'de> Visitor<'de> for AnyScalar {
    type Value = Scalar;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a scalar value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Scalar, E> {
        Ok(Scalar::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Scalar, E> {
        Ok(Scalar::Int(v))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Scalar, E> {
        Ok(Scalar::Int(v as i64))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Scalar, E> {
        Ok(Scalar::Float(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<Scalar, E> {
        Ok(Scalar::Str(v.to_string()))
    }
    fn visit_string<E>(self, v: String) -> Result<Scalar, E> {
        Ok(Scalar::Str(v))
    }
    fn visit_none<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Null)
    }
    fn visit_unit<E>(self) -> Result<Scalar, E> {
        Ok(Scalar::Null)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Scalar, D::Error> {
        d.deserialize_any(AnyScalar)
    }
    // Objects/arrays where a scalar is expected are treated as absent.
    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Scalar, A::Error> {
        while map.next_entry::<de::IgnoredAny, de::IgnoredAny>()?.is_some() {}
        Ok(Scalar::Null)
    }
    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Scalar, A::Error> {
        while seq.next_element::<de::IgnoredAny>()?.is_some() {}
        Ok(Scalar::Null)
    }
}

pub fn opt_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match d.deserialize_any(AnyScalar)? {
        Scalar::Str(s) => Some(s),
        Scalar::Int(i) => Some(i.to_string()),
        Scalar::Float(f) => Some(f.to_string()),
        Scalar::Bool(b) => Some(b.to_string()),
        Scalar::Null => None,
    })
}

pub fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(match d.deserialize_any(AnyScalar)? {
        Scalar::Int(i) => Some(i),
        Scalar::Float(f) => f.is_finite().then_some(f as i64),
        // Integers first so values past 2^53 keep every digit.
        Scalar::Str(s) => {
            let s = s.trim();
            s.parse::<i64>().ok().or_else(|| s.parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| f as i64))
        }
        Scalar::Bool(b) => Some(b as i64),
        Scalar::Null => None,
    })
}

pub fn opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(match d.deserialize_any(AnyScalar)? {
        Scalar::Int(i) => Some(i as f64),
        Scalar::Float(f) => Some(f),
        Scalar::Str(s) => s.trim().parse().ok(),
        Scalar::Bool(b) => Some(b as i64 as f64),
        Scalar::Null => None,
    })
}

pub fn boolean<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(match d.deserialize_any(AnyScalar)? {
        Scalar::Bool(b) => b,
        Scalar::Int(i) => i != 0,
        Scalar::Float(f) => f != 0.0,
        Scalar::Str(s) => matches!(s.as_str(), "1" | "true" | "True" | "yes"),
        Scalar::Null => false,
    })
}

/// A list that Plex sometimes sends as a single object (e.g. `OnDeck.Metadata`).
/// Decoded straight from the input, without a detour through `serde_json::Value`.
pub fn one_or_many<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    struct OneOrMany<T>(std::marker::PhantomData<T>);

    impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for OneOrMany<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list or a single object")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }

        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Vec<T>, D::Error> {
            d.deserialize_any(self)
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
            while let Some(item) = seq.next_element()? {
                out.push(item);
            }
            Ok(out)
        }

        fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Vec<T>, A::Error> {
            Ok(vec![T::deserialize(de::value::MapAccessDeserializer::new(map))?])
        }
    }

    d.deserialize_any(OneOrMany(std::marker::PhantomData))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Row {
        #[serde(default, deserialize_with = "super::opt_i64")]
        n: Option<i64>,
    }

    fn n(json: &str) -> Option<i64> {
        serde_json::from_str::<Row>(json).unwrap().n
    }

    #[derive(Deserialize)]
    struct List {
        #[serde(default, deserialize_with = "super::one_or_many")]
        items: Vec<Row>,
    }

    fn count(json: &str) -> usize {
        serde_json::from_str::<List>(json).unwrap().items.len()
    }

    #[test]
    fn one_or_many_accepts_every_shape() {
        assert_eq!(count(r#"{"items":[{"n":1},{"n":2}]}"#), 2);
        assert_eq!(count(r#"{"items":{"n":1}}"#), 1);
        assert_eq!(count(r#"{"items":null}"#), 0);
        assert_eq!(count(r#"{}"#), 0);
        assert!(serde_json::from_str::<List>(r#"{"items":3}"#).is_err());
    }

    #[test]
    fn opt_i64_keeps_large_strings_exact() {
        assert_eq!(n(r#"{"n":"9007199254740993"}"#), Some(9_007_199_254_740_993));
        assert_eq!(n(r#"{"n":" 42 "}"#), Some(42));
        assert_eq!(n(r#"{"n":"12.7"}"#), Some(12));
        assert_eq!(n(r#"{"n":"NaN"}"#), None);
        assert_eq!(n(r#"{"n":"inf"}"#), None);
        assert_eq!(n(r#"{"n":null}"#), None);
    }
}
