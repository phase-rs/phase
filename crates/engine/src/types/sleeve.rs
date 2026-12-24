//! Sleeves are display-only seat metadata.

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::display_only::DisplayOnly;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SleevePattern {
    Panel,
    Slash,
    Waves,
    Dunes,
    Facets,
    Orbit,
    Lattice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleeveColor(u32);

impl SleeveColor {
    pub const fn from_rgb(rgb: u32) -> Self {
        assert!(rgb <= 0xff_ffff, "sleeve color must be 24-bit RGB");
        Self(rgb)
    }
}

impl Serialize for SleeveColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("#{:06x}", self.0))
    }
}

impl<'de> Deserialize<'de> for SleeveColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?)
            .ok_or_else(|| de::Error::custom("expected a #rrggbb sleeve color"))
    }
}

impl SleeveColor {
    fn parse(color: &str) -> Option<Self> {
        color
            .strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum SleeveRef {
    Pattern {
        pattern: SleevePattern,
        color: SleeveColor,
    },
}

/// Ignore unsupported or malformed cosmetic metadata.
pub fn deserialize_optional<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SleeveRef>, D::Error> {
    deserializer.deserialize_any(OptionalSleeve)
}

// Both visitors accept wrong-shaped primitives and skip array contents.
macro_rules! ignore_non_map_values {
    () => {
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    };
}

struct OptionalSleeve;

impl<'de> Visitor<'de> for OptionalSleeve {
    type Value = Option<SleeveRef>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("optional sleeve metadata")
    }

    ignore_non_map_values!();

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let (mut tag, mut pattern, mut color) = (None, None, None);
        let mut valid_shape = true;
        while let Some(key) = map.next_key::<ShortString>()? {
            let field = match key.0.as_deref() {
                Some("type") => &mut tag,
                Some("pattern") => &mut pattern,
                Some("color") => &mut color,
                _ => {
                    valid_shape = false;
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            if field.is_some() {
                valid_shape = false;
                map.next_value::<IgnoredAny>()?;
            } else {
                *field = Some(map.next_value::<ShortString>()?.0);
            }
        }

        if !valid_shape || tag.flatten().as_deref() != Some("Pattern") {
            return Ok(None);
        }
        Ok(pattern
            .flatten()
            .zip(color.flatten())
            .and_then(|(pattern, color)| {
                let pattern = SleevePattern::deserialize(de::value::StrDeserializer::<
                    de::value::Error,
                >::new(&pattern))
                .ok()?;
                Some(SleeveRef::Pattern {
                    pattern,
                    color: SleeveColor::parse(&color)?,
                })
            }))
    }
}

struct ShortString(Option<String>);

impl<'de> Deserialize<'de> for ShortString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ShortStringVisitor).map(Self)
    }
}

struct ShortStringVisitor;

impl<'de> Visitor<'de> for ShortStringVisitor {
    type Value = Option<String>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a short sleeve field")
    }

    ignore_non_map_values!();

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        const MAX_FIELD_BYTES: usize = 7; // Covers the longest field name, pattern, and RGB value.
        Ok((value.len() <= MAX_FIELD_BYTES).then(|| value.to_owned()))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(None)
    }
}

pub(super) fn deserialize_display<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<DisplayOnly<Option<SleeveRef>>, D::Error> {
    deserialize_optional(deserializer).map(DisplayOnly::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::game_state::GameState;
    use crate::types::player::Player;
    use serde_json::json;

    fn decode(json: &str) -> serde_json::Result<Option<SleeveRef>> {
        let mut deserializer = serde_json::Deserializer::from_str(json);
        let sleeve = deserialize_optional(&mut deserializer)?;
        deserializer.end()?;
        Ok(sleeve)
    }

    #[test]
    fn sleeve_stream_accepts_valid_fields_in_any_order() {
        assert_eq!(
            decode(r##"{"color":"#AbC123","pattern":"Lattice","type":"Pattern"}"##).unwrap(),
            Some(SleeveRef::Pattern {
                pattern: SleevePattern::Lattice,
                color: SleeveColor::from_rgb(0xabc123),
            }),
        );
    }

    #[test]
    fn sleeve_stream_discards_oversized_strings() {
        for field in ["type", "pattern", "color"] {
            let mut wire = json!({"type": "Pattern", "pattern": "Panel", "color": "#abc123"});
            wire[field] = json!("x".repeat(128 * 1024));
            assert_eq!(decode(&wire.to_string()).unwrap(), None, "{field}");
        }
    }

    #[test]
    fn sleeve_stream_skips_deep_values_without_recursive_deserialization() {
        let depth = 512;
        let nested = format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
        for wire in [
            nested.clone(),
            format!(r##"{{"type":"Pattern","pattern":{nested},"color":"#abc123"}}"##),
            format!(
                r##"{{"type":"Pattern","pattern":"Panel","color":"#abc123","extra":{nested}}}"##
            ),
            format!(r##"{{"type":"Pattern","pattern":{{"inner":{nested}}},"color":"#abc123"}}"##),
        ] {
            assert_eq!(decode(&wire).unwrap(), None);
        }
    }

    #[test]
    fn sleeve_stream_rejects_extra_keys_and_non_maps() {
        for wire in [
            r##"{"type":"Pattern","pattern":"Panel","color":"#abc123","extra":null}"##,
            r##"{"type":"Pattern","pattern":"Panel","color":"#abc123","color":"#abc123"}"##,
            "null",
            "42",
            "3.14",
            "true",
            r#""Pattern""#,
            r#"["Pattern", "Panel"]"#,
        ] {
            assert_eq!(decode(wire).unwrap(), None, "{wire}");
        }
        assert!(decode(r#"{"extra":[0,"#).is_err());
    }

    #[test]
    fn game_sleeves_round_trip_and_legacy_state_defaults() {
        let mut state = GameState::new_two_player(42);
        let sleeve = Some(SleeveRef::Pattern {
            pattern: SleevePattern::Panel,
            color: SleeveColor::from_rgb(0x171e2a),
        });
        state.players[1].set_setup_sleeve(sleeve);
        let mut wire = serde_json::to_value(&state).unwrap();
        assert_eq!(
            wire["players"][1]["sleeve"],
            json!({ "type": "Pattern", "pattern": "Panel", "color": "#171e2a" })
        );
        let restored: GameState = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(*restored.players[1].sleeve.get(), sleeve);

        wire["players"][1].as_object_mut().unwrap().remove("sleeve");
        let legacy: GameState = serde_json::from_value(wire).unwrap();
        assert_eq!(*legacy.players[1].sleeve.get(), None);
    }

    #[test]
    fn player_sleeves_canonicalize_rgb_and_ignore_malformed_metadata() {
        let mut wire = serde_json::to_value(Player::default()).unwrap();
        wire["sleeve"] = json!({"type": "Pattern", "pattern": "Panel", "color": "#AbC123"});
        let player: Player = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(player).unwrap()["sleeve"]["color"],
            "#abc123"
        );

        for invalid in [
            json!(null),
            json!(42),
            json!({"type": "Future", "pattern": "Panel", "color": "#abc123"}),
            json!({"type": "Pattern", "pattern": "Future", "color": "#abc123"}),
            json!({"type": "Pattern", "pattern": 42, "color": "#abc123"}),
            json!({"type": "Pattern", "pattern": "Panel"}),
            json!({"type": "Pattern", "pattern": "Panel", "color": 42}),
            json!({"type": "Pattern", "pattern": "Panel", "color": null}),
            json!({"type": "Pattern", "pattern": "Panel", "color": "abc123"}),
            json!({"type": "Pattern", "pattern": "Panel", "color": "#abc"}),
            json!({"type": "Pattern", "pattern": "Panel", "color": "#abcd12ff"}),
            json!({"type": "Pattern", "pattern": "Panel", "color": "red"}),
        ] {
            wire["sleeve"] = invalid;
            let player: Player = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(*player.sleeve.get(), None);
        }
    }
}
