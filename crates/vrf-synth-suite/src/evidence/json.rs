#![forbid(unsafe_code)]

//! Parse a CLI document without letting later keys hide earlier values.
//! This is a single pass even for the large, densely sampled viewer output.
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::fmt;

/// Reject duplicate members at any nesting level, including escaped spellings.
pub fn document(bytes: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice::<Unique>(bytes).map(|doc| doc.0)
}

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Document)
    }
}

struct Document;

impl<'de> Visitor<'de> for Document {
    type Value = Unique;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique object members")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Unique, M::Error> {
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if fields.contains_key(&key) {
                return Err(M::Error::custom("duplicate JSON key"));
            }
            fields.insert(key, map.next_value::<Unique>()?.0);
        }
        Ok(Unique(Value::Object(fields)))
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Unique, S::Error> {
        let mut items = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Unique(Value::Array(items)))
    }

    fn visit_unit<E>(self) -> Result<Unique, E> {
        Ok(Unique(Value::Null))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Unique, E> {
        Ok(Unique(value.into()))
    }

    fn visit_str<E>(self, value: &str) -> Result<Unique, E> {
        Ok(Unique(value.into()))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Unique, E> {
        Ok(Unique(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Unique, E> {
        Ok(Unique(value.into()))
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Unique, E> {
        let number = Number::from_f64(value).ok_or_else(|| E::custom("non-finite JSON number"))?;
        Ok(Unique(Value::Number(number)))
    }
}

#[test]
fn unique_members_are_local_to_each_object_and_compare_decoded_keys() {
    let input = br#"[{"x":null,"y":true},{"x":"text","y":[-3,18446744073709551615,-0.0]}]"#;
    let actual = document(input).unwrap();
    assert_eq!(actual, serde_json::from_slice::<Value>(input).unwrap());
    assert!(actual[1]["y"][2].as_f64().unwrap().is_sign_negative());
    for bad in [
        br#"{"count":1,"count":1}"#.as_slice(),
        br#"{"rows":[{"score":1,"sc\u006fre":2}]}"#,
        br#"{"data":{"p":null,"p":42}}"#,
    ] {
        assert!(
            document(bad)
                .unwrap_err()
                .to_string()
                .contains("duplicate JSON key")
        );
    }
    for bad in [b"1e1000".as_slice(), b"NaN", b"{\"a\":1}{}", b"\"\xff\""] {
        assert!(document(bad).is_err());
    }
}
