//! The per-face header a lazily loaded face keeps typed beside its untyped export record.

use std::collections::BTreeSet;

#[cfg(feature = "test-support")]
use serde::Deserialize;

use crate::types::card::{CardFace, Rarity};
use crate::types::card_type::CardType;
use crate::types::mana::{ManaColor, ManaCost};

/// The fields whole-corpus selection reads without typing a face. Adding a field a scan needs
/// adds it here; the compiler then forces every projection and the fixture cache.
#[cfg_attr(feature = "test-support", derive(Deserialize))]
pub(crate) struct FaceHeader {
    pub(crate) name: String,
    pub(crate) mana_cost: ManaCost,
    pub(crate) card_type: CardType,
    pub(crate) oracle_text: Option<String>,
    pub(crate) color_override: Option<Vec<ManaColor>>,
    #[cfg_attr(feature = "test-support", serde(default))]
    pub(crate) color_identity: Vec<ManaColor>,
    #[cfg_attr(feature = "test-support", serde(default))]
    pub(crate) scryfall_oracle_id: Option<String>,
    #[cfg_attr(feature = "test-support", serde(default))]
    pub(crate) rarities: BTreeSet<Rarity>,
}

impl FaceHeader {
    /// The header of a typed face, moving its fields out.
    pub(crate) fn from_face(face: CardFace) -> Self {
        let CardFace {
            name,
            mana_cost,
            card_type,
            oracle_text,
            color_override,
            color_identity,
            scryfall_oracle_id,
            rarities,
            ..
        } = face;
        Self {
            name,
            mana_cost,
            card_type,
            oracle_text,
            color_override,
            color_identity,
            scryfall_oracle_id,
            rarities,
        }
    }

    pub(crate) fn view(&self) -> FaceHeaderView<'_> {
        FaceHeaderView {
            name: &self.name,
            mana_cost: &self.mana_cost,
            card_type: &self.card_type,
            oracle_text: self.oracle_text.as_deref(),
            color_override: self.color_override.as_deref(),
            color_identity: &self.color_identity,
            scryfall_oracle_id: self.scryfall_oracle_id.as_deref(),
            rarities: &self.rarities,
        }
    }
}

/// A borrowed [`FaceHeader`], read alike from a typed face and from a lazily loaded one.
// the header-first corpus scans (phase 2) read every field
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FaceHeaderView<'a> {
    pub(crate) name: &'a str,
    pub(crate) mana_cost: &'a ManaCost,
    pub(crate) card_type: &'a CardType,
    pub(crate) oracle_text: Option<&'a str>,
    pub(crate) color_override: Option<&'a [ManaColor]>,
    pub(crate) color_identity: &'a [ManaColor],
    pub(crate) scryfall_oracle_id: Option<&'a str>,
    pub(crate) rarities: &'a BTreeSet<Rarity>,
}

impl<'a> FaceHeaderView<'a> {
    pub(crate) fn of_face(face: &'a CardFace) -> Self {
        Self {
            name: &face.name,
            mana_cost: &face.mana_cost,
            card_type: &face.card_type,
            oracle_text: face.oracle_text.as_deref(),
            color_override: face.color_override.as_deref(),
            color_identity: &face.color_identity,
            scryfall_oracle_id: face.scryfall_oracle_id.as_deref(),
            rarities: &face.rarities,
        }
    }
}
