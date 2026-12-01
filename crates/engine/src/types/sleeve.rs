//! Sleeves are display-only seat metadata.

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
        let color = String::deserialize(deserializer)?;
        color
            .strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("expected a #rrggbb sleeve color"))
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
    let wire = serde_json::Value::deserialize(deserializer)?;
    if !wire.is_object() {
        return Ok(None);
    }
    Ok(serde_json::from_value(wire).ok())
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
