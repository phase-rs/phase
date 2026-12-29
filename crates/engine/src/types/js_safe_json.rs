//! JSON text that keeps every `u64` exact through JavaScript, whose numbers
//! are exact only up to 2^53 - 1. A larger integer is written as
//! `{"$u64":"<digits>"}`, which `JSON.parse` and `JSON.stringify` keep as it is.

use std::io;

use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter, Serializer};
use serde_json::{Map, Value};

use super::identifiers::{LEGACY_INCARNATION, TRIGGERING_SPELL_PLACEHOLDER};

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const U64_TAG: &str = "$u64";
/// What JavaScript turns every `u64` near `u64::MAX` into; larger than any `u64`.
const TWO_POW_64: f64 = 18_446_744_073_709_551_616.0;
/// Player-visible: the restore routes show it after their own "could not
/// restore" wording.
const DAMAGED_NUMBER: &str =
    "This saved game contains a number that was damaged when it was saved or copied.";

#[derive(Default)]
struct JsSafeFormatter {
    /// Inside an object key, which is a string and so already exact.
    in_key: bool,
}

impl Formatter for JsSafeFormatter {
    fn write_u64<W>(&mut self, writer: &mut W, value: u64) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        if self.in_key || value <= MAX_SAFE_INTEGER {
            CompactFormatter.write_u64(writer, value)
        } else {
            write!(writer, "{{\"{U64_TAG}\":\"{value}\"}}")
        }
    }

    fn begin_object_key<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.in_key = true;
        CompactFormatter.begin_object_key(writer, first)
    }

    fn end_object_key<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.in_key = false;
        CompactFormatter.end_object_key(writer)
    }
}

fn to_string_with<T, F>(value: &T, formatter: F) -> serde_json::Result<String>
where
    T: Serialize + ?Sized,
    F: Formatter,
{
    let mut bytes = Vec::new();
    value.serialize(&mut Serializer::with_formatter(&mut bytes, formatter))?;
    String::from_utf8(bytes).map_err(serde::ser::Error::custom)
}

/// `serde_json::to_string`, except that an integer JavaScript would round is
/// tagged. The persisted-state decoders read the tag back.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    to_string_with(value, JsSafeFormatter::default())
}

fn is_rounded_u64_max(value: &Value) -> bool {
    // An exact `u64::MAX` also reads as 2^64 through `as_f64`.
    value.is_f64() && value.as_f64() == Some(TWO_POW_64)
}

fn restore_rounded(object: &mut Map<String, Value>, field: &str, original: u64) {
    if let Some(value) = object
        .get_mut(field)
        .filter(|value| is_rounded_u64_max(value))
    {
        *value = original.into();
    }
}

/// Turns tagged integers back into numbers, and repairs or refuses the numbers
/// that an untagged save lost in JavaScript.
///
/// Two fields have a single possible original for a rounded 2^64:
/// - `SpecificObject.id`: real object ids are allocated upward from 1, and the
///   reserved protection sources are never stored here, so only
///   `TRIGGERING_SPELL_PLACEHOLDER` is that large.
/// - `incarnation`: incarnations count up from 0, so only `LEGACY_INCARNATION` is.
///
/// Anywhere else several reserved values round to 2^64, so the save is refused.
pub(crate) fn decode_integers(value: &mut Value) -> Result<(), String> {
    match value {
        Value::Object(object) => {
            if object.len() == 1 {
                if let Some(tagged) = object.get(U64_TAG) {
                    let integer: u64 = tagged
                        .as_str()
                        .and_then(|digits| digits.parse().ok())
                        .ok_or_else(|| format!("invalid {U64_TAG} integer: {tagged}"))?;
                    *value = integer.into();
                    return Ok(());
                }
            }
            if object.get("type").and_then(Value::as_str) == Some("SpecificObject") {
                restore_rounded(object, "id", TRIGGERING_SPELL_PLACEHOLDER.0);
            }
            restore_rounded(object, "incarnation", LEGACY_INCARNATION);
            object.values_mut().try_for_each(decode_integers)
        }
        Value::Array(items) => items.iter_mut().try_for_each(decode_integers),
        Value::Number(number)
            if number.is_f64() && number.as_f64().is_some_and(|float| float >= TWO_POW_64) =>
        {
            Err(DAMAGED_NUMBER.to_string())
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(()),
    }
}

/// Prints numbers as `JSON.stringify` prints them after `JSON.parse`: the
/// shortest digits of the nearest `f64`, zero-padded. Exact for integers, which
/// are below the 1e21 where JavaScript switches to an exponent.
#[cfg(any(test, feature = "test-support"))]
struct JavaScriptFormatter;

#[cfg(any(test, feature = "test-support"))]
impl Formatter for JavaScriptFormatter {
    fn write_u64<W>(&mut self, writer: &mut W, value: u64) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.write_f64(writer, value as f64)
    }

    fn write_i64<W>(&mut self, writer: &mut W, value: i64) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.write_f64(writer, value as f64)
    }

    fn write_f64<W>(&mut self, writer: &mut W, value: f64) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        write!(writer, "{value}")
    }
}

/// Native stand-in for `JSON.stringify(JSON.parse(text))`. It reproduces what
/// happens to numbers, not JavaScript's object key order.
#[cfg(any(test, feature = "test-support"))]
pub fn javascript_round_trip(text: &str) -> String {
    let value: Value = serde_json::from_str(text).expect("the text is JSON");
    to_string_with(&value, JavaScriptFormatter).expect("a JSON value serializes")
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use serde::de::DeserializeOwned;
    use serde_json::json;

    use super::*;
    use crate::types::ability::TargetFilter;
    use crate::types::game_state::{GameState, PersistedGameState};
    use crate::types::identifiers::{
        ObjectId, ObjectIncarnationRef, PROTECTION_REPLACEMENT_SOURCE_BASE,
    };
    use crate::types::keywords::MatchedProtectionQuality;
    use crate::types::proposed_event::{AppliedReplacementKey, ReplacementId};

    fn decoded(mut value: Value) -> Result<Value, String> {
        decode_integers(&mut value)?;
        Ok(value)
    }

    fn through_javascript<T: Serialize + DeserializeOwned>(value: &T) -> T {
        let text = javascript_round_trip(&to_string(value).unwrap());
        let decoded = decoded(serde_json::from_str(&text).unwrap()).unwrap();
        serde_json::from_value(decoded).unwrap()
    }

    /// The expected column is Node's own `JSON.stringify(JSON.parse(input))`.
    #[test]
    fn javascript_round_trip_matches_node() {
        for (input, node) in [
            ("9007199254740991", "9007199254740991"),
            ("9007199254740993", "9007199254740992"),
            ("12345678901234567890", "12345678901234567000"),
            ("18446744073709551609", "18446744073709552000"),
            ("[-3,0,0.5]", "[-3,0,0.5]"),
        ] {
            assert_eq!(javascript_round_trip(input), node);
        }
    }

    #[test]
    fn every_integer_survives_javascript() {
        let small = [
            0,
            MAX_SAFE_INTEGER,
            MAX_SAFE_INTEGER + 1,
            MAX_SAFE_INTEGER + 2,
        ];
        for integer in small.into_iter().chain(u64::MAX - 11..=u64::MAX) {
            let value = json!({ "nested": { "list": [integer, { "index": integer }] } });
            assert_eq!(through_javascript(&value), value, "{integer}");
        }
    }

    #[test]
    fn typed_sentinels_and_fingerprints_survive_javascript() {
        let placeholder = TargetFilter::SpecificObject {
            id: TRIGGERING_SPELL_PLACEHOLDER,
        };
        assert_eq!(through_javascript(&placeholder), placeholder);
        let legacy = ObjectIncarnationRef::of(ObjectId(7), LEGACY_INCARNATION);
        assert_eq!(through_javascript(&legacy), legacy);
        let protection = ReplacementId {
            source: ObjectId(PROTECTION_REPLACEMENT_SOURCE_BASE + 2),
            index: 0xCBF2_9CE4_8422_2325,
        };
        assert_eq!(through_javascript(&protection), protection);
        for quality in [
            MatchedProtectionQuality::CardSubtype(0xCBF2_9CE4_8422_2325),
            MatchedProtectionQuality::Filter(0xAF63_DC4C_8601_EC8C),
            MatchedProtectionQuality::ChosenName(0x0123_4567_89AB_CDEF),
        ] {
            let key = AppliedReplacementKey::Protection { quality };
            assert_eq!(through_javascript(&key), key);
        }
    }

    #[test]
    fn integer_map_keys_stay_plain_strings() {
        let map = BTreeMap::from([(u64::MAX - 1, 1), (u64::MAX, u64::MAX)]);
        assert_eq!(
            to_string(&map).unwrap(),
            r#"{"18446744073709551614":1,"18446744073709551615":{"$u64":"18446744073709551615"}}"#
        );
    }

    #[test]
    fn text_without_large_integers_is_unchanged() {
        let value =
            json!({ "a": [0, -1, true, null, "x\n"], "b": { "1": MAX_SAFE_INTEGER }, "c": {} });
        assert_eq!(
            to_string(&value).unwrap(),
            serde_json::to_string(&value).unwrap()
        );
    }

    #[test]
    fn only_a_well_formed_tag_is_an_integer() {
        for malformed in [
            json!({ "$u64": 5 }),
            json!({ "$u64": "five" }),
            json!({ "$u64": "18446744073709551616" }),
        ] {
            let error = decoded(json!([malformed])).unwrap_err();
            assert!(error.starts_with("invalid $u64 integer"), "{error}");
        }
        let two_keys = json!({ "$u64": "5", "other": 1 });
        assert_eq!(decoded(two_keys.clone()), Ok(two_keys));
    }

    #[test]
    fn a_rounded_incarnation_loads_as_the_legacy_incarnation() {
        let history =
            HashSet::from([(ObjectIncarnationRef::of(ObjectId(7), LEGACY_INCARNATION), 1)]);
        let mut state = GameState::new_two_player(1);
        state.modal_modes_chosen_this_game = history.clone();
        for persisted in [
            PersistedGameState::capture(state.clone()),
            PersistedGameState::Raw(Box::new(state)),
        ] {
            let untagged = serde_json::to_string(&persisted).unwrap();
            let rounded = javascript_round_trip(&untagged);
            assert!(rounded.contains(r#""incarnation":18446744073709552000"#));
            let restored = serde_json::from_str::<PersistedGameState>(&rounded)
                .expect("the rounded incarnation has one possible original")
                .into_game_state()
                .expect("the state restores");
            assert_eq!(restored.modal_modes_chosen_this_game, history);
        }
    }

    #[test]
    fn a_rounded_number_is_repaired_only_where_its_original_is_certain() {
        assert_eq!(
            decoded(json!({ "type": "SpecificObject", "id": TWO_POW_64 })),
            Ok(json!({ "type": "SpecificObject", "id": u64::MAX }))
        );
        for ambiguous in [
            json!({ "index": TWO_POW_64 }),
            json!({ "source": TWO_POW_64 }),
            json!({ "type": "TrackedSet", "id": TWO_POW_64 }),
            json!({ "id": TWO_POW_64 }),
        ] {
            assert_eq!(decoded(ambiguous), Err(DAMAGED_NUMBER.to_string()));
        }
        for exact in [
            json!({ "index": u64::MAX, "source": u64::MAX, "id": u64::MAX }),
            json!({ "type": "SpecificObject", "id": u64::MAX, "incarnation": u64::MAX }),
            json!({ "type": "SpecificObject", "id": 12, "incarnation": 3 }),
        ] {
            assert_eq!(decoded(exact.clone()), Ok(exact));
        }
    }
}
