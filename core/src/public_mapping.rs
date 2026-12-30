//! What a member says of itself to the others: one JSON mapping, bounded in its bytes and in its nesting.

use std::fmt;

use std::collections::BTreeSet;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

/// The most bytes of a `public` mapping, as compact JSON, that a member takes from another.
pub const PUBLIC_MAX_BYTES: usize = 3072;
/// The public fact that tells when a member's session joined, in milliseconds since 1970 by its own clock.
pub const JOINED_FACT: &str = "joined";
/// What each session of a member adds to its `public` mapping, with the last of the thirteen-digit times that a clock gives until the year 2286.
const JOINED_BESIDE_OTHER_FACTS: &str = r#","joined":9999999999999"#;
/// The most bytes a member's own `public` mapping takes as compact JSON, 23 less than others take from it, which is the room for the time its session joined.
pub const OWN_PUBLIC_MAX_BYTES: usize = PUBLIC_MAX_BYTES - JOINED_BESIDE_OTHER_FACTS.len();
/// The deepest nesting of mappings and sequences a member's JSON parser receives: `serde_json`'s recursion limit of 128 admits 127 levels.
pub const PUBLIC_DEEPEST_NESTING: usize = 127;
const JSON_QUOTE: u8 = b'"';
const JSON_ESCAPE: u8 = b'\\';
const JSON_MINUS: u8 = b'-';
const JSON_NUMBER_BYTES: &[u8] = b"0123456789+-.eE";
const JSON_FRACTION_OR_EXPONENT: [char; 3] = ['.', 'e', 'E'];
const JSON_OPEN_MAPPING: u8 = b'{';
const JSON_OPEN_SEQUENCE: u8 = b'[';
const JSON_CLOSE_MAPPING: u8 = b'}';
const JSON_CLOSE_SEQUENCE: u8 = b']';
pub const DESCRIPTION_FIELD: &str = "description";
/// What a card shows the others of its member: the JSON mapping under `public`, within the cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicMapping(Map<String, Value>);

impl PublicMapping {
    /// The mapping of what a member says of itself, or the byte size of its compact JSON when that passes `OWN_PUBLIC_MAX_BYTES`.
    pub(crate) fn of_a_member(facts: Map<String, Value>) -> Result<Self, usize> {
        refuse_over_cap(facts).map(Self)
    }

    /// The mapping as compact JSON bytes.
    #[cfg(test)]
    pub(crate) fn json(&self) -> Vec<u8> {
        compact_json(&self.0)
    }

    /// The mapping as compact JSON bytes as a session that joined then sends it: with that time, in place of whatever the card says under its name.
    pub(crate) fn json_of_a_session(&self, joined_ms: u64) -> Vec<u8> {
        let mut facts = self.0.clone();
        facts.insert(JOINED_FACT.to_owned(), Value::from(joined_ms));
        compact_json(&facts)
    }
}

/// The compact JSON bytes of the mapping, without whitespace.
#[must_use]
pub fn compact_json(mapping: &Map<String, Value>) -> Vec<u8> {
    Value::Object(mapping.clone()).to_string().into_bytes()
}

/// Whether `public` bytes a peer sent are what a card sends: a JSON mapping within the cap and the deepest nesting whose mappings name each key once and whose integers fit 64 bits, judged on the bytes as they arrived (spec 3.5).
#[must_use]
pub fn is_card_public(bytes: &[u8]) -> bool {
    bytes.len() <= PUBLIC_MAX_BYTES
        && serde_json::from_slice::<ReceivedPublicMapping>(bytes).is_ok()
        && every_integer_fits_64_bits(bytes)
}

/// A received `public` that is a JSON mapping in which no mapping, at any depth, names a key twice.
struct ReceivedPublicMapping;

impl<'de> Deserialize<'de> for ReceivedPublicMapping {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(UniqueKeys).map(|()| Self)
    }
}

/// A JSON value inside a received `public` in which no mapping names a key twice.
struct ReceivedPublicValue;

impl<'de> Deserialize<'de> for ReceivedPublicValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueKeys).map(|()| Self)
    }
}

/// The visitor that takes any JSON value a card holds and refuses a mapping that names a key twice.
struct UniqueKeys;

impl<'de> Visitor<'de> for UniqueKeys {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON whose mappings name each key once")
    }

    fn visit_bool<E: de::Error>(self, _flag: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _number: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _number: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _number: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _text: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        while items.next_element::<ReceivedPublicValue>()?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<(), A::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = entries.next_key::<String>()? {
            entries.next_value::<ReceivedPublicValue>()?;
            if !keys.insert(key.clone()) {
                return Err(de::Error::custom(format!(
                    "card `public` names the key `{key}` more than once"
                )));
            }
        }
        Ok(())
    }
}

/// Whether every integer a valid JSON text writes outside its strings fits 64 bits, signed or unsigned, as every integer a card holds does (spec 3.5).
fn every_integer_fits_64_bits(json: &[u8]) -> bool {
    json_number_tokens(json)
        .iter()
        .all(|token| token.contains(JSON_FRACTION_OR_EXPONENT) || fits_64_bits(token))
}

/// Whether the integer text parses as a signed or an unsigned 64-bit integer.
fn fits_64_bits(integer: &str) -> bool {
    integer.parse::<i64>().is_ok() || integer.parse::<u64>().is_ok()
}

/// The number tokens of a valid JSON text, in order, leaving out whatever its strings hold.
fn json_number_tokens(json: &[u8]) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut bytes = json.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte == JSON_QUOTE {
            skip_rest_of_json_string(&mut bytes);
        } else if byte == JSON_MINUS || byte.is_ascii_digit() {
            let mut token = String::from(char::from(byte));
            while let Some(next) = bytes.next_if(|next| JSON_NUMBER_BYTES.contains(next)) {
                token.push(char::from(next));
            }
            tokens.push(token);
        }
    }
    tokens
}

/// How deep the mappings and sequences of the mapping nest, the mapping itself counting one.
#[must_use]
pub fn nesting_depth(mapping: &Map<String, Value>) -> usize {
    json_nesting_depth(&compact_json(mapping))
}

/// The deepest nesting of mappings and sequences in a valid JSON text, the outermost counting one.
fn json_nesting_depth(json: &[u8]) -> usize {
    let mut depth: usize = 0;
    let mut deepest = 0;
    let mut bytes = json.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            JSON_QUOTE => skip_rest_of_json_string(&mut bytes),
            JSON_OPEN_MAPPING | JSON_OPEN_SEQUENCE => {
                depth = depth.saturating_add(1);
                deepest = deepest.max(depth);
            }
            JSON_CLOSE_MAPPING | JSON_CLOSE_SEQUENCE => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// Consumes a JSON string's bytes up to and including its closing quote.
fn skip_rest_of_json_string(bytes: &mut impl Iterator<Item = u8>) {
    let mut escaped = false;
    for byte in bytes {
        if escaped {
            escaped = false;
        } else if byte == JSON_ESCAPE {
            escaped = true;
        } else if byte == JSON_QUOTE {
            return;
        }
    }
}

/// The mapping itself, or the byte size of its compact JSON when that passes the cap of a member's own.
///
/// # Errors
/// The byte size over the cap.
pub fn refuse_over_cap(mapping: Map<String, Value>) -> Result<Map<String, Value>, usize> {
    let bytes = compact_json(&mapping).len();
    if bytes > OWN_PUBLIC_MAX_BYTES {
        return Err(bytes);
    }
    Ok(mapping)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const SPEC_PUBLIC_CAP_BYTES: usize = 3072;
    /// The 3072 bytes less the 23 that the time a session joined takes until the year 2286.
    pub const SPEC_OWN_PUBLIC_CAP_BYTES: usize = 3049;
    const MAPPING_OF_ONE_EMPTY_TEXT: &str = r#"{"k":""}"#;

    pub fn public_mapping_of_bytes(bytes: usize) -> Vec<u8> {
        let filler = "x".repeat(bytes.checked_sub(MAPPING_OF_ONE_EMPTY_TEXT.len()).unwrap());
        let public = format!(r#"{{"k":"{filler}"}}"#).into_bytes();
        assert_eq!(public.len(), bytes);
        public
    }

    #[test]
    fn a_received_public_the_card_check_refuses_is_not_a_card_public_spec_3_5() {
        let over_cap = public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES + 1);
        let refused: [&[u8]; 13] = [
            br#"{"a":1,"a":2}"#,
            br#"{"a":{"b":1,"b":2}}"#,
            br#"{"a":[{"b":1,"b":2}]}"#,
            br#"{"a":1,"\u0061":2}"#,
            br#"{"a":18446744073709551616}"#,
            br#"{"a":-9223372036854775809}"#,
            br#"{"a":[1,18446744073709551616]}"#,
            br#"{"a":1e400}"#,
            br#"["a"]"#,
            br#""a""#,
            b"not json",
            b"",
            &over_cap,
        ];
        for public in refused {
            assert!(
                !is_card_public(public),
                "{}",
                String::from_utf8_lossy(public)
            );
        }
    }

    #[test]
    fn a_received_public_at_the_edges_the_card_check_admits_is_a_card_public_spec_3_5() {
        let at_cap = public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES);
        let admitted: [&[u8]; 9] = [
            b"{}",
            br#"{"a":18446744073709551615}"#,
            br#"{"a":-9223372036854775808}"#,
            br#"{"a":1e19,"b":-2.5e-3,"c":1.5}"#,
            br#"{"a":{"a":{"a":1}},"b":[{"a":1},{"a":2}]}"#,
            br#"{"a":"18446744073709551616","b":"1,\"a\":2"}"#,
            br#"{"<<":"a merge key text","a":null,"b":true}"#,
            br#"{ "a" : [ 1 , 2 ] }"#,
            &at_cap,
        ];
        for public in admitted {
            assert!(
                is_card_public(public),
                "{}",
                String::from_utf8_lossy(public)
            );
        }
    }

    #[test]
    fn the_deepest_nesting_bound_is_the_deepest_the_json_parser_receives_spec_3_5() {
        let nested = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));

        let at_bound = serde_json::from_str::<Value>(&nested(PUBLIC_DEEPEST_NESTING));
        let one_deeper = serde_json::from_str::<Value>(&nested(PUBLIC_DEEPEST_NESTING + 1));

        at_bound.unwrap();
        one_deeper.unwrap_err();
    }

    #[test]
    fn a_received_public_one_level_deeper_than_the_bound_is_not_a_card_public_spec_3_5() {
        let opening = r#"{"a":"#.repeat(PUBLIC_DEEPEST_NESTING + 1);
        let closing = "}".repeat(PUBLIC_DEEPEST_NESTING + 1);

        assert!(!is_card_public(format!("{opening}1{closing}").as_bytes()));
    }

    impl PublicMapping {
        /// The mapping those JSON bytes hold.
        pub(crate) fn of(json: &[u8]) -> Self {
            Self(serde_json::from_slice(json).unwrap())
        }
    }
}
