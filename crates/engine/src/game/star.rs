//! Star (Pentagram) — the mono-colour deck authority.
//!
//! Star is a casual constructed format for five or six players (not
//! DCI/CR-sanctioned): every seat plays for itself, wins by defeating its
//! enemies (the seats not directly beside it in the original ring), and
//! builds a mono-colour deck. This module is the runtime sibling of
//! [`crate::game::horde`]: it owns the deck-colour derivation the validator
//! reads. Seating, enemy derivation, and win/loss consume this authority and
//! live here too once they land — nothing outside this module may re-derive
//! a Star deck's colour.
//!
//! ## Deck-colour rule
//!
//! The main deck and the sideboard together may show at most one colour:
//!
//! - A nonland face contributes its own colours (CR 105.2 + CR 202.2: the
//!   colour indicator or defining override when present, otherwise the mana
//!   cost — a hybrid or gold card is all of its colours, a devoid or
//!   artifact card is none).
//! - A land face contributes every colour of mana it could produce: its
//!   printed basic subtypes (CR 305.6), its static mana production, and the
//!   basic subtypes it grants to itself (Urborg, Tomb of Yawgmoth). A land
//!   whose production is only known at runtime (board state, choices, exile
//!   links, commanders, trigger events) contributes all five colours —
//!   fail-closed, so a land that could make any colour is out. Lands that
//!   make no coloured mana (utility lands, fetch lands) contribute none.
//! - A fully colourless deck is allowed (`None`).

use std::collections::BTreeSet;

use crate::game::deck_validation::{basic_land_subtype_color, basic_land_type_colors};
use crate::game::filter::face_colors;
use crate::types::ability::{ContinuousModification, Effect, ManaProduction};
use crate::types::card::CardFace;
use crate::types::card_type::CoreType;
use crate::types::mana::ManaColor;
use crate::types::statics::StaticMode;

/// The colours a single face contributes to a Star deck: the land rule for
/// lands, characteristic colours (CR 105.2 + CR 202.2) for everything else.
/// A both-typed face (Dryad Arbor) takes the land rule — its mana is what
/// the deck-colour rule counts.
pub(crate) fn star_face_colors(face: &CardFace) -> BTreeSet<ManaColor> {
    if face.card_type.core_types.contains(&CoreType::Land) {
        return star_land_colors(face);
    }
    face_colors(face).into_iter().collect()
}

/// The colour of a Star deck: the WUBRG-first colour of the union of its
/// faces' contributions, or `None` for a fully colourless deck. Callers
/// compare against this — a union wider than one colour is illegal, with
/// every card outside the first colour reported as an offender.
pub(crate) fn star_deck_color(faces: &[&CardFace]) -> Option<ManaColor> {
    faces.iter().copied().flat_map(star_face_colors).min()
}

/// Every colour of mana a land face could produce: its printed basic
/// subtypes (CR 305.6), its static mana production, and the basic subtypes
/// it grants to itself through its own Continuous `AddSubtype` (Urborg, Tomb
/// of Yawgmoth / Yavimaya, Cradle of Growth). The self-grant arm is
/// fail-closed by shape — Continuous mode plus a basic-subtype grant, with
/// no affected/condition/zone filtering — because a grant read here that the
/// board would not apply only ever over-bans the land.
pub(crate) fn star_land_colors(face: &CardFace) -> BTreeSet<ManaColor> {
    let mut colors: BTreeSet<ManaColor> = basic_land_type_colors(face).into_iter().collect();
    for ability in &face.abilities {
        let mut current = Some(ability);
        while let Some(definition) = current {
            if let Effect::Mana { produced, .. } = definition.effect.as_ref() {
                collect_static_production_colors(produced, &mut colors);
            }
            current = definition.sub_ability.as_deref();
        }
    }
    for definition in &face.static_abilities {
        if definition.mode != StaticMode::Continuous {
            continue;
        }
        for modification in &definition.modifications {
            if let ContinuousModification::AddSubtype { subtype } = modification {
                if let Some(color) = basic_land_subtype_color(subtype) {
                    colors.insert(color);
                }
            }
        }
    }
    colors
}

/// Union the colours a static mana production can yield. The six static arms
/// read their fixed colour sets; every dynamic arm — colours chosen at
/// runtime from the board, a choice, exile links, commanders, or a trigger
/// event — yields all five colours, fail-closed.
fn collect_static_production_colors(produced: &ManaProduction, colors: &mut BTreeSet<ManaColor>) {
    match produced {
        ManaProduction::Fixed { colors: fixed, .. } => colors.extend(fixed.iter().copied()),
        ManaProduction::Mixed { colors: fixed, .. } => colors.extend(fixed.iter().copied()),
        ManaProduction::AnyOneColor { color_options, .. }
        | ManaProduction::AnyCombination { color_options, .. } => {
            colors.extend(color_options.iter().copied());
        }
        ManaProduction::ChoiceAmongCombinations { options } => {
            colors.extend(options.iter().flatten().copied());
        }
        ManaProduction::Colorless { .. } => {}
        ManaProduction::ChosenColor { .. }
        | ManaProduction::NotedType { .. }
        | ManaProduction::AnyCombinationOfObjectColors { .. }
        | ManaProduction::AnyProduceableBy { .. }
        | ManaProduction::ChoiceAmongExiledColors { .. }
        | ManaProduction::AnyInCommandersColorIdentity { .. }
        | ManaProduction::DistinctColorsAmongPermanents { .. }
        | ManaProduction::AnyOneColorAmongPermanents { .. }
        | ManaProduction::TriggerEventManaType => colors.extend(ManaColor::ALL),
    }
}
