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
//!
//! ## Live-but-fixed enemies
//!
//! Production `seat_order` writers are the constructor, the P2 reorder-at-start
//! below, and the starting-player `rotate_left`; elimination never prunes the
//! ring. The reorder ESTABLISHES the wheel before the starting-player contest,
//! and every later rotation preserves adjacency — so the enemy relation derived
//! live from the current ring always equals the original-ring relation. Binding:
//! load-time colours (`GameState::star_seat_colors`) plus the first `start_game*`
//! reorder; invalidation: none.
//!
//! ## Winner derivation
//!
//! Winners require a non-empty enemy set (D-P2-1): the positional formula (all
//! seats except self plus immediate neighbours) yields zero enemies for
//! degenerate rings, and an empty enemy set must never win vacuously. No
//! behaviour difference at 5–6 seats, where everyone has enemies.
//!
//! ## Effect wins (C-P2-5)
//!
//! `win_by_effect` eliminates ALL living opponents, and in Star every other seat
//! is an opponent (`IndividualSeats`, no teams) — so a "you win" effect
//! eliminates allies too, and the Star game-over arm merely confirms the winner.
//! "Allies stay living" holds only for the SBA/concede/`lose_by_effect` leaves.

use std::collections::BTreeSet;

use crate::game::deck_validation::{basic_land_subtype_color, basic_land_type_colors};
use crate::game::extremum;
use crate::game::filter::face_colors;
use crate::types::ability::{ContinuousModification, Effect, ManaProduction};
use crate::types::card::CardFace;
use crate::types::card_type::CoreType;
use crate::types::format::WinRule;
use crate::types::game_state::GameState;
use crate::types::mana::ManaColor;
use crate::types::player::PlayerId;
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
    extremum::least(faces.iter().copied().flat_map(star_face_colors))
}

/// One loaded entry's Star colour contribution: the named face's colours plus
/// the resolve-time-stamped shared-oracle-id other face's colours — the same
/// named-plus-shared-id union the validator reads per decklist name, so
/// recording and validation can never diverge on multi-face cards.
pub(crate) fn star_recorded_entry_colors(face: &CardFace) -> BTreeSet<ManaColor> {
    let mut colors = star_face_colors(face);
    colors.extend(
        face.metadata
            .shared_oracle_other_face_colors
            .iter()
            .copied(),
    );
    colors
}

/// The recording-side deck colour: WUBRG-first over per-entry contributions.
/// The WUBRG-min lives here, owned by this module — load-time recording folds
/// through this helper and never re-derives it.
pub(crate) fn star_recorded_deck_color(faces: &[&CardFace]) -> Option<ManaColor> {
    extremum::least(faces.iter().copied().flat_map(star_recorded_entry_colors))
}

/// A seat's enemies: every ring seat except itself and its immediate
/// neighbours, in `seat_order` iteration order (mirroring `opponents()`).
/// Pure ring-index adjacency — never `turn_order_index`, so the relation is
/// direction-independent. 5 seats → 2 across (offsets 2, 3); 6 seats → 3
/// across (offsets 2, 3, 4).
///
/// Positional, not live: departed seats stay listed (the ring never prunes),
/// and each caller filters by liveness. `[]` for non-Star (fail-closed) and
/// for degenerate rings (0–3 seats have no enemies by construction — every
/// other seat is a neighbour).
pub(crate) fn star_enemies(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    if state.format_config.format.win_rule() != WinRule::StarEnemies {
        return Vec::new();
    }
    let len = state.seat_order.len();
    let Some(pos) = state.seat_order.iter().position(|&seat| seat == player) else {
        return Vec::new();
    };
    let left = state.seat_order[(pos + 1) % len];
    let right = state.seat_order[(pos + len - 1) % len];
    state
        .seat_order
        .iter()
        .copied()
        .filter(|&seat| seat != player && seat != left && seat != right)
        .collect()
}

/// Order the ring by deck colour: WUBRG ranks first (`ManaColor::ALL` order,
/// W=0…G=4), colourless (`None`) last, ties broken by the explicit pre-sort
/// seat index (never stable-sort reliance). Fail-open no-op for non-Star, an
/// empty colour map, or any `seat_order` member missing from the map — every
/// non-Star and synthetic-state suite stays green by construction.
///
/// A fixpoint attractor: sorting wheel order is identity, so the double call
/// through `start_game_winner_plays_first` is idempotent. Sorting a rotated
/// ring establishes A wheel order (with duplicate colours the duplicates
/// permute by post-rotation index, not necessarily the pre-rotation wheel).
pub(crate) fn order_star_seats_by_deck_color(state: &mut GameState) {
    if state.format_config.format.win_rule() != WinRule::StarEnemies {
        return;
    }
    if state.star_seat_colors.is_empty()
        || state
            .seat_order
            .iter()
            .any(|seat| !state.star_seat_colors.contains_key(seat))
    {
        return;
    }
    let rank = |color: Option<ManaColor>| -> usize {
        color.map_or(ManaColor::ALL.len(), |c| {
            ManaColor::ALL.iter().position(|&m| m == c).unwrap_or(0)
        })
    };
    let mut indexed: Vec<(usize, PlayerId)> =
        state.seat_order.iter().copied().enumerate().collect();
    indexed.sort_by_key(|(index, seat)| (rank(state.star_seat_colors[seat]), *index));
    state.seat_order = indexed.into_iter().map(|(_, seat)| seat).collect();
}

/// The seats that have won: living players in seat order with a non-empty
/// enemy set (D-P2-1 — degenerate rings never win vacuously) and zero living
/// enemies. The single derivation shared by both elimination arms, so they
/// cannot drift. Post-batch living sets make simultaneous leaves (CR 704.3)
/// and winner-also-loses (CR 104.3f) fall out with no special cases: departed
/// players cannot win, and 0-left yields `[]` (a draw).
pub(crate) fn star_winners_from_living(state: &GameState) -> Vec<PlayerId> {
    if state.format_config.format.win_rule() != WinRule::StarEnemies {
        return Vec::new();
    }
    let living: BTreeSet<PlayerId> = state
        .players
        .iter()
        .filter(|player| !player.is_eliminated)
        .map(|player| player.id)
        .collect();
    state
        .seat_order
        .iter()
        .copied()
        .filter(|seat| living.contains(seat))
        .filter(|seat| {
            let enemies = star_enemies(state, *seat);
            !enemies.is_empty() && enemies.iter().all(|enemy| !living.contains(enemy))
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::format::FormatConfig;
    use crate::types::phase::TurnDirection;

    fn pid(n: u8) -> PlayerId {
        PlayerId(n)
    }

    fn star_state(seats: u8) -> GameState {
        GameState::new(FormatConfig::star(), seats, 42)
    }

    /// Row 6: 5 seats → 2 across (offsets 2, 3), neighbours excluded, in
    /// `seat_order` iteration order. Shifting the neighbour index by 1 flips
    /// every row of this table.
    #[test]
    fn five_seat_enemies_are_the_two_across_seats() {
        let state = star_state(5);
        let expected: Vec<Vec<PlayerId>> = vec![
            vec![pid(2), pid(3)],
            vec![pid(3), pid(4)],
            vec![pid(0), pid(4)],
            vec![pid(0), pid(1)],
            vec![pid(1), pid(2)],
        ];
        for (seat, enemies) in expected.into_iter().enumerate() {
            assert_eq!(
                star_enemies(&state, pid(seat as u8)),
                enemies,
                "seat {seat} of a 5-ring"
            );
        }
    }

    /// Row 6: 6 seats → 3 across (offsets 2, 3, 4).
    #[test]
    fn six_seat_enemies_are_the_three_across_seats() {
        let state = star_state(6);
        let expected: Vec<Vec<PlayerId>> = vec![
            vec![pid(2), pid(3), pid(4)],
            vec![pid(3), pid(4), pid(5)],
            vec![pid(0), pid(4), pid(5)],
            vec![pid(0), pid(1), pid(5)],
            vec![pid(0), pid(1), pid(2)],
            vec![pid(1), pid(2), pid(3)],
        ];
        for (seat, enemies) in expected.into_iter().enumerate() {
            assert_eq!(
                star_enemies(&state, pid(seat as u8)),
                enemies,
                "seat {seat} of a 6-ring"
            );
        }
    }

    /// Row 6 hostile: the relation is positional — a departed enemy stays
    /// listed (the ring never prunes); liveness is each caller's filter.
    #[test]
    fn departed_enemies_stay_listed_positionally() {
        let mut state = star_state(5);
        state.players[2].is_eliminated = true;
        assert_eq!(star_enemies(&state, pid(0)), vec![pid(2), pid(3)]);
    }

    /// Row 6 hostile: turn direction and mid-game rotation never move the
    /// relation — it reads ring adjacency, not turn order.
    #[test]
    fn enemies_ignore_turn_direction_and_rotation() {
        let mut state = star_state(5);
        let mut before: Vec<Vec<PlayerId>> =
            (0..5).map(|seat| star_enemies(&state, pid(seat))).collect();
        state.turn_direction = TurnDirection::Reversed;
        state.seat_order.rotate_left(2);
        let mut after: Vec<Vec<PlayerId>> =
            (0..5).map(|seat| star_enemies(&state, pid(seat))).collect();
        // Sets, not order: rotation re-sequences `seat_order` iteration.
        for enemies in before.iter_mut().chain(after.iter_mut()) {
            enemies.sort();
        }
        assert_eq!(before, after);
        // Reach: the rotation really moved the ring.
        assert_eq!(
            state.seat_order,
            vec![pid(2), pid(3), pid(4), pid(0), pid(1)]
        );
    }

    /// Row 6 D-P2-1: degenerate rings (2-seat, 3-seat, 1-seat trivially) have
    /// no enemies — every other seat is a neighbour — with no panic.
    #[test]
    fn degenerate_rings_have_no_enemies() {
        for seats in [1u8, 2, 3] {
            let state = star_state(seats);
            for seat in 0..seats {
                assert!(
                    star_enemies(&state, pid(seat)).is_empty(),
                    "{seats}-seat ring, seat {seat}"
                );
            }
            assert!(
                star_winners_from_living(&state).is_empty(),
                "{seats}-seat ring never wins vacuously"
            );
        }
    }

    /// D-P2-1 winner half: a living==1 degenerate ring continues winnerless —
    /// the survivor has no enemies, so the set is empty rather than instant.
    #[test]
    fn degenerate_living_one_continues_winnerless() {
        let mut state = star_state(2);
        state.players[1].is_eliminated = true;
        assert!(star_winners_from_living(&state).is_empty());
    }

    /// Non-Star formats fail closed: no enemies, no winners, reorder no-op.
    #[test]
    fn non_star_formats_have_no_enemies_or_winners() {
        let mut state = GameState::new(FormatConfig::standard(), 5, 42);
        state.star_seat_colors = (0..5)
            .map(|seat| (pid(seat), Some(ManaColor::ALL[seat as usize % 5])))
            .collect();
        for seat in 0..5 {
            assert!(star_enemies(&state, pid(seat)).is_empty());
        }
        assert!(star_winners_from_living(&state).is_empty());
        let before = state.seat_order.clone();
        order_star_seats_by_deck_color(&mut state);
        assert_eq!(state.seat_order, before);
    }

    /// Row 5 unit half: `(color_rank, seat_index)` ordering with the colourless
    /// bucket last, an explicit index tiebreak, and a wheel-order fixpoint.
    #[test]
    fn reorder_sorts_by_color_rank_then_seat_index() {
        use ManaColor::{Black, Blue, Green, Red, White};
        let mut state = star_state(5);
        // Seats 0..4 submit G, R, B, U, W: the wheel is the exact reverse.
        for (seat, color) in [Green, Red, Black, Blue, White].into_iter().enumerate() {
            state.star_seat_colors.insert(pid(seat as u8), Some(color));
        }
        order_star_seats_by_deck_color(&mut state);
        assert_eq!(
            state.seat_order,
            vec![pid(4), pid(3), pid(2), pid(1), pid(0)]
        );
        // Fixpoint: re-sorting wheel order is identity (the double-call shape).
        order_star_seats_by_deck_color(&mut state);
        assert_eq!(
            state.seat_order,
            vec![pid(4), pid(3), pid(2), pid(1), pid(0)]
        );

        // Duplicate colours permute by pre-sort index; colourless sorts last.
        let mut state = star_state(5);
        for (seat, color) in [Some(Red), Some(White), Some(Red), None, Some(Blue)]
            .into_iter()
            .enumerate()
        {
            state.star_seat_colors.insert(pid(seat as u8), color);
        }
        order_star_seats_by_deck_color(&mut state);
        assert_eq!(
            state.seat_order,
            vec![pid(1), pid(4), pid(0), pid(2), pid(3)]
        );
    }

    /// Row 5 F6: empty and partial colour maps are a fail-open no-op.
    #[test]
    fn reorder_is_a_noop_without_a_complete_map() {
        let mut state = star_state(5);
        state.seat_order = vec![pid(4), pid(0), pid(3), pid(1), pid(2)];
        order_star_seats_by_deck_color(&mut state);
        assert_eq!(
            state.seat_order,
            vec![pid(4), pid(0), pid(3), pid(1), pid(2)],
            "empty map leaves the ring untouched"
        );
        for seat in [0u8, 1, 2, 3] {
            state
                .star_seat_colors
                .insert(pid(seat), Some(ManaColor::Red));
        }
        order_star_seats_by_deck_color(&mut state);
        assert_eq!(
            state.seat_order,
            vec![pid(4), pid(0), pid(3), pid(1), pid(2)],
            "one seat missing leaves the ring untouched"
        );
    }

    /// R2-F1 fold: the recording-side deck colour unions the named face with
    /// the stamped shared-id other face's colours (the F3a Abbey shape: a
    /// colourless front stamping Black reads mono-black).
    #[test]
    fn recorded_deck_color_unions_the_stamped_other_face() {
        let mut abbey = CardFace {
            name: "Westvale Abbey".to_string(),
            ..Default::default()
        };
        abbey
            .metadata
            .shared_oracle_other_face_colors
            .push(ManaColor::Black);
        assert_eq!(star_recorded_deck_color(&[&abbey]), Some(ManaColor::Black));
        let wastes = CardFace {
            name: "Wastes".to_string(),
            ..Default::default()
        };
        assert_eq!(star_recorded_deck_color(&[&wastes]), None);
        assert_eq!(
            star_recorded_deck_color(&[&abbey, &wastes]),
            Some(ManaColor::Black)
        );
    }

    #[test]
    fn star_commander_starts_at_40_with_enemy_win_rule_and_unlimited_roi() {
        use crate::game::elimination;
        use crate::types::events::LossReason;
        use crate::types::format::FormatConfig;
        use crate::types::GameState;

        let mut state = GameState::new(FormatConfig::star_commander(), 5, 29);
        assert_eq!(state.players.len(), 5);
        for p in &state.players {
            assert_eq!(p.life, 40);
        }
        assert!(
            state.range_snapshot.is_none(),
            "Star Commander ROI stays unlimited"
        );

        // Eliminating seat 0's two enemies (seats 2 and 3) wins immediately for seat 0.
        let mut events = Vec::new();
        elimination::eliminate_player(&mut state, PlayerId(2), LossReason::LifeTotal, &mut events);
        elimination::eliminate_player(&mut state, PlayerId(3), LossReason::LifeTotal, &mut events);
        assert_eq!(elimination::game_winners(&state), vec![PlayerId(0)]);
    }
}
