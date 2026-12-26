//! Sample opening hands: a deck goldfished from the deck builder, by the
//! engine's mulligan rules and without a game.
//!
//! The engine owns every state transition (`NewHand`, `Mulligan`,
//! `PutOnBottom`, `Draw`) and returns the resulting state, visible hand cards,
//! and typed `available_actions` so the display layer only renders and
//! dispatches actions.

use engine::game::mulligan::kept_hand_size_after;
use engine::types::card_printing::CardPrinting;
use rand::{seq::SliceRandom, SeedableRng};
use rand_chacha::ChaCha20Rng;
use serde::{Deserialize, Serialize};

use crate::types::{DraftKind, DraftLaunchCapability};

/// One card of the sampled deck, projected by the engine workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleDeckCard {
    pub instance_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collector_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printing: Option<CardPrinting>,
}

/// Engine-owned state of an in-progress sample opening hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleHandState {
    pub seed: u32,
    /// Mulligans taken.
    #[serde(default)]
    pub mulligans: u8,
    /// Cards of the kept hand placed on the bottom of the library, in the exact
    /// order chosen by the player (CR 103.5).
    #[serde(default)]
    pub bottomed_ids: Vec<String>,
    /// Cards drawn since the opening hand was settled.
    #[serde(default)]
    pub draws: usize,
}

/// Typed player actions for goldfishing a sample opening hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SampleHandAction {
    /// Deal a fresh opening hand fixed by `seed`.
    NewHand { seed: u32 },
    /// CR 103.5: shuffle and draw a new seven-card opening hand.
    Mulligan,
    /// CR 103.5: place one card from the kept opening hand on the bottom of the library.
    PutOnBottom { instance_id: String },
    /// Draw the top card of the library after the opening hand is settled.
    Draw,
}

/// A deck, optional prior engine state, and the typed action to apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleHandRequest {
    pub kind: DraftKind,
    pub deck: Vec<SampleDeckCard>,
    /// The deck's designated commanders, by name.
    #[serde(default)]
    pub commanders: Vec<String>,
    /// The engine-returned state from the previous step, or `None` for a fresh hand.
    #[serde(default)]
    pub state: Option<SampleHandState>,
    /// The action the player dispatched.
    pub action: SampleHandAction,
}

/// The hand a [`SampleHandRequest`] leaves, its updated state, and the typed
/// actions legal from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleHand {
    pub state: SampleHandState,
    pub hand: Vec<SampleDeckCard>,
    /// Cards still to be put on the bottom of the library.
    pub cards_to_bottom: usize,
    /// Typed legal follow-up actions for this hand (`NewHand` is always allowed).
    pub available_actions: Vec<SampleHandAction>,
    pub library_count: usize,
}

/// CR 103.5c: in a multiplayer game the first mulligan isn't counted. A
/// Commander draft is played as one (CR 903.13a); every other kind plays duels.
fn first_mulligan_is_free(kind: DraftKind) -> bool {
    match kind.procedure().launch_capability() {
        DraftLaunchCapability::CommanderMultiplayer => true,
        DraftLaunchCapability::None => false,
    }
}

/// Evaluate `state` against `deck` and return the projected hand, normalized
/// state, and legal follow-up actions.
fn evaluate_state(
    kind: DraftKind,
    deck: &[SampleDeckCard],
    commanders: &[String],
    state: &SampleHandState,
) -> SampleHand {
    // CR 903.6: a commander starts in the command zone, and the remaining cards
    // of the deck become the library.
    let mut remaining_commanders: Vec<&str> = commanders.iter().map(String::as_str).collect();
    let mut library: Vec<&SampleDeckCard> = deck
        .iter()
        .filter(|card| {
            let commander = remaining_commanders
                .iter()
                .position(|&name| name == card.name);
            commander
                .map(|index| remaining_commanders.remove(index))
                .is_none()
        })
        .collect();

    let free_first = first_mulligan_is_free(kind);
    let kept = kept_hand_size_after(state.mulligans, free_first);
    let mut rng = ChaCha20Rng::seed_from_u64(
        (u64::from(state.seed) << u8::BITS) | u64::from(state.mulligans),
    );
    library.shuffle(&mut rng);
    let mut undrawn = library.split_off(kept_hand_size_after(0, free_first).min(library.len()));
    let mut hand = library;

    // CR 103.5: put validated choices on the bottom of the library in the
    // player's chosen order (not original hand order).
    let owed = hand.len().saturating_sub(kept);
    let mut bottomed = Vec::new();
    for id in &state.bottomed_ids {
        if bottomed.len() >= owed {
            break;
        }
        if let Some(pos) = hand.iter().position(|card| card.instance_id == *id) {
            bottomed.push(hand.remove(pos));
        }
    }
    let normalized_bottomed_ids: Vec<String> = bottomed
        .iter()
        .map(|card| card.instance_id.clone())
        .collect();
    let cards_to_bottom = owed - bottomed.len();

    // CR 103.5: bottomed cards are placed on the bottom of the library before
    // any cards are drawn, so drawing can reach them once every card above them
    // has been drawn (CR 121.1).
    let bottomed_is_empty = bottomed.is_empty();
    undrawn.extend(bottomed);
    let applied_draws = if cards_to_bottom == 0 {
        state.draws.min(undrawn.len())
    } else {
        0
    };
    // CR 103.5: "Once a player chooses not to take a mulligan, ... that player
    // may not take any further mulligans", and none may be taken past an
    // opening hand of zero cards.
    let can_mulligan = kept > 0 && bottomed_is_empty && applied_draws == 0;

    if applied_draws > 0 {
        hand.extend(undrawn.drain(..applied_draws));
    }

    let mut available_actions = Vec::new();
    if can_mulligan {
        available_actions.push(SampleHandAction::Mulligan);
    }
    if cards_to_bottom > 0 {
        for card in &hand {
            available_actions.push(SampleHandAction::PutOnBottom {
                instance_id: card.instance_id.clone(),
            });
        }
    } else if !undrawn.is_empty() {
        available_actions.push(SampleHandAction::Draw);
    }

    SampleHand {
        state: SampleHandState {
            seed: state.seed,
            mulligans: state.mulligans,
            bottomed_ids: normalized_bottomed_ids,
            draws: applied_draws,
        },
        hand: hand.into_iter().cloned().collect(),
        cards_to_bottom,
        available_actions,
        library_count: undrawn.len(),
    }
}

/// CR 103.5: apply a typed [`SampleHandAction`] to the current sample state
/// and return the resulting hand, updated state, and typed legal actions.
pub fn sample_hand(request: &SampleHandRequest) -> SampleHand {
    match &request.action {
        SampleHandAction::NewHand { seed } => {
            let fresh = SampleHandState {
                seed: *seed,
                mulligans: 0,
                bottomed_ids: Vec::new(),
                draws: 0,
            };
            evaluate_state(request.kind, &request.deck, &request.commanders, &fresh)
        }
        SampleHandAction::Mulligan => {
            let current = match &request.state {
                Some(state) => {
                    evaluate_state(request.kind, &request.deck, &request.commanders, state)
                }
                None => {
                    return evaluate_state(
                        request.kind,
                        &request.deck,
                        &request.commanders,
                        &SampleHandState {
                            seed: 0,
                            mulligans: 0,
                            bottomed_ids: Vec::new(),
                            draws: 0,
                        },
                    );
                }
            };
            if !current
                .available_actions
                .contains(&SampleHandAction::Mulligan)
            {
                return current;
            }
            let next = SampleHandState {
                seed: current.state.seed,
                mulligans: current.state.mulligans.saturating_add(1),
                bottomed_ids: Vec::new(),
                draws: 0,
            };
            evaluate_state(request.kind, &request.deck, &request.commanders, &next)
        }
        SampleHandAction::PutOnBottom { instance_id } => {
            let current = match &request.state {
                Some(state) => {
                    evaluate_state(request.kind, &request.deck, &request.commanders, state)
                }
                None => {
                    return evaluate_state(
                        request.kind,
                        &request.deck,
                        &request.commanders,
                        &SampleHandState {
                            seed: 0,
                            mulligans: 0,
                            bottomed_ids: Vec::new(),
                            draws: 0,
                        },
                    );
                }
            };
            let action = SampleHandAction::PutOnBottom {
                instance_id: instance_id.clone(),
            };
            if !current.available_actions.contains(&action) {
                return current;
            }
            let mut next = current.state;
            next.bottomed_ids.push(instance_id.clone());
            evaluate_state(request.kind, &request.deck, &request.commanders, &next)
        }
        SampleHandAction::Draw => {
            let current = match &request.state {
                Some(state) => {
                    evaluate_state(request.kind, &request.deck, &request.commanders, state)
                }
                None => {
                    return evaluate_state(
                        request.kind,
                        &request.deck,
                        &request.commanders,
                        &SampleHandState {
                            seed: 0,
                            mulligans: 0,
                            bottomed_ids: Vec::new(),
                            draws: 0,
                        },
                    );
                }
            };
            if !current.available_actions.contains(&SampleHandAction::Draw) {
                return current;
            }
            let mut next = current.state;
            next.draws = next.draws.saturating_add(1);
            evaluate_state(request.kind, &request.deck, &request.commanders, &next)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deck(size: usize) -> Vec<SampleDeckCard> {
        (0..size)
            .map(|index| SampleDeckCard {
                instance_id: format!("card-{index}"),
                name: format!("Card {index}"),
                set_code: None,
                collector_number: None,
                printing: None,
            })
            .collect()
    }

    fn step(
        kind: DraftKind,
        cards: &[SampleDeckCard],
        commanders: &[String],
        state: Option<SampleHandState>,
        action: SampleHandAction,
    ) -> SampleHand {
        sample_hand(&SampleHandRequest {
            kind,
            deck: cards.to_vec(),
            commanders: commanders.to_vec(),
            state,
            action,
        })
    }

    fn ids(hand: &SampleHand) -> Vec<String> {
        hand.hand
            .iter()
            .map(|card| card.instance_id.clone())
            .collect()
    }

    /// CR 103.5: seven cards, in an order the seed alone decides.
    #[test]
    fn an_opening_hand_is_seven_cards_fixed_by_the_seed() {
        let cards = deck(40);
        let opening = step(
            DraftKind::Quick,
            &cards,
            &[],
            None,
            SampleHandAction::NewHand { seed: 7 },
        );
        assert_eq!(opening.hand.len(), 7);
        assert_eq!(opening.library_count, 33);
        assert_eq!(opening.cards_to_bottom, 0);
        assert_eq!(
            opening.available_actions,
            vec![SampleHandAction::Mulligan, SampleHandAction::Draw]
        );
        assert_eq!(
            step(
                DraftKind::Quick,
                &cards,
                &[],
                None,
                SampleHandAction::NewHand { seed: 7 }
            ),
            opening
        );
        assert_ne!(
            ids(&step(
                DraftKind::Quick,
                &cards,
                &[],
                None,
                SampleHandAction::NewHand { seed: 8 }
            )),
            ids(&opening)
        );
    }

    /// CR 103.5: a mulligan draws seven new cards and owes one card to the
    /// bottom; nothing is drawn until it is chosen, and choosing keeps the hand.
    #[test]
    fn a_mulligan_draws_seven_and_owes_a_card_to_the_bottom() {
        let cards = deck(40);
        let opening = step(
            DraftKind::Quick,
            &cards,
            &[],
            None,
            SampleHandAction::NewHand { seed: 7 },
        );
        let mull = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(opening.state.clone()),
            SampleHandAction::Mulligan,
        );
        assert_eq!(mull.hand.len(), 7);
        assert_eq!(mull.cards_to_bottom, 1);
        assert!(!mull.available_actions.contains(&SampleHandAction::Draw));
        assert!(mull.available_actions.contains(&SampleHandAction::Mulligan));
        assert_ne!(ids(&mull), ids(&opening));

        // Illegal draw while cards_to_bottom > 0 is ignored by the engine.
        let ignored_draw = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(mull.state.clone()),
            SampleHandAction::Draw,
        );
        assert_eq!(ignored_draw, mull);

        // Illegal bottom of a card not in hand is ignored by the engine.
        let ignored_bottom = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(mull.state.clone()),
            SampleHandAction::PutOnBottom {
                instance_id: "not-in-hand".to_string(),
            },
        );
        assert_eq!(ignored_bottom, mull);

        let bottomed = mull.hand[2].instance_id.clone();
        let kept = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(mull.state),
            SampleHandAction::PutOnBottom {
                instance_id: bottomed.clone(),
            },
        );
        assert_eq!(kept.hand.len(), 6);
        assert!(!ids(&kept).contains(&bottomed));
        assert_eq!((kept.cards_to_bottom, kept.library_count), (0, 34));
        assert_eq!(kept.available_actions, vec![SampleHandAction::Draw]);

        // Mulligan is rejected once a card has been bottomed (kept).
        assert_eq!(
            step(
                DraftKind::Quick,
                &cards,
                &[],
                Some(kept.state.clone()),
                SampleHandAction::Mulligan,
            ),
            kept
        );

        // The bottomed card is the last one the library gives back. Bound the
        // loop so a draw-cap regression fails promptly instead of hanging.
        let mut cursor = kept;
        let mut draws = 0;
        while cursor.available_actions.contains(&SampleHandAction::Draw) {
            assert!(
                draws < cards.len(),
                "sample hand draw loop did not empty the library"
            );
            cursor = step(
                DraftKind::Quick,
                &cards,
                &[],
                Some(cursor.state),
                SampleHandAction::Draw,
            );
            draws += 1;
        }
        assert_eq!(cursor.library_count, 0);
        assert_eq!(cursor.hand.len(), 40);
        assert_eq!(
            cursor.hand.last().map(|card| card.instance_id.as_str()),
            Some(bottomed.as_str())
        );
        assert!(cursor.available_actions.is_empty());
    }

    /// CR 103.5: when bottoming multiple cards after two mulligans, the player
    /// chooses the order they go on the bottom of the library. Reversing two
    /// distinct choices reverses their relative draw order for the same seed.
    #[test]
    fn bottom_card_order_matches_player_choice_order() {
        let cards = vec![
            SampleDeckCard {
                instance_id: "forest".to_string(),
                name: "Forest".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "island".to_string(),
                name: "Island".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "plains".to_string(),
                name: "Plains".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "swamp".to_string(),
                name: "Swamp".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "mountain".to_string(),
                name: "Mountain".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "wastes".to_string(),
                name: "Wastes".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "bear".to_string(),
                name: "Grizzly Bears".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
            SampleDeckCard {
                instance_id: "bolt".to_string(),
                name: "Lightning Bolt".to_string(),
                set_code: None,
                collector_number: None,
                printing: None,
            },
        ];

        let opening = step(
            DraftKind::Quick,
            &cards,
            &[],
            None,
            SampleHandAction::NewHand { seed: 42 },
        );
        let mull1 = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(opening.state),
            SampleHandAction::Mulligan,
        );
        let mull2 = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(mull1.state),
            SampleHandAction::Mulligan,
        );
        assert_eq!(mull2.cards_to_bottom, 2);

        let first = mull2.hand[0].instance_id.clone();
        let second = mull2.hand[1].instance_id.clone();
        assert_ne!(first, second);

        let draw_out = |order: [&str; 2]| {
            let after_first = step(
                DraftKind::Quick,
                &cards,
                &[],
                Some(mull2.state.clone()),
                SampleHandAction::PutOnBottom {
                    instance_id: order[0].to_string(),
                },
            );
            let mut cursor = step(
                DraftKind::Quick,
                &cards,
                &[],
                Some(after_first.state),
                SampleHandAction::PutOnBottom {
                    instance_id: order[1].to_string(),
                },
            );
            assert_eq!(cursor.cards_to_bottom, 0);
            let mut draws = 0;
            while cursor.available_actions.contains(&SampleHandAction::Draw) {
                assert!(
                    draws < cards.len(),
                    "sample hand draw loop did not empty the library"
                );
                cursor = step(
                    DraftKind::Quick,
                    &cards,
                    &[],
                    Some(cursor.state),
                    SampleHandAction::Draw,
                );
                draws += 1;
            }
            assert_eq!(cursor.library_count, 0);
            let drawn = ids(&cursor);
            drawn[drawn.len() - 2..].to_vec()
        };

        assert_eq!(
            draw_out([&first, &second]),
            vec![first.clone(), second.clone()]
        );
        assert_eq!(draw_out([&second, &first]), vec![second, first]);
    }

    /// CR 103.5: "A player can take mulligans until their opening hand would be
    /// zero cards."
    #[test]
    fn mulligans_stop_at_a_hand_of_zero_cards() {
        let cards = deck(40);
        let mut cursor = step(
            DraftKind::Quick,
            &cards,
            &[],
            None,
            SampleHandAction::NewHand { seed: 7 },
        );
        for expected_owed in 1..=6 {
            cursor = step(
                DraftKind::Quick,
                &cards,
                &[],
                Some(cursor.state),
                SampleHandAction::Mulligan,
            );
            assert_eq!(cursor.cards_to_bottom, expected_owed);
            assert!(cursor
                .available_actions
                .contains(&SampleHandAction::Mulligan));
        }
        let seventh = step(
            DraftKind::Quick,
            &cards,
            &[],
            Some(cursor.state),
            SampleHandAction::Mulligan,
        );
        assert_eq!(seventh.cards_to_bottom, 7);
        assert!(!seventh
            .available_actions
            .contains(&SampleHandAction::Mulligan));
    }

    /// CR 103.5c + CR 903.6: a Commander draft's first mulligan is free, and
    /// one copy per designated commander stays out of the library.
    #[test]
    fn a_commander_deck_leaves_its_commander_out_and_mulligans_once_for_free() {
        let mut cards = deck(60);
        cards[1].name = "Card 0".to_string();
        let commanders = vec!["Card 0".to_string()];

        let mut cursor = step(
            DraftKind::CommanderDraft,
            &cards,
            &commanders,
            None,
            SampleHandAction::NewHand { seed: 7 },
        );
        let mut draws = 0;
        while cursor.available_actions.contains(&SampleHandAction::Draw) {
            assert!(
                draws < cards.len(),
                "sample hand draw loop did not empty the library"
            );
            cursor = step(
                DraftKind::CommanderDraft,
                &cards,
                &commanders,
                Some(cursor.state),
                SampleHandAction::Draw,
            );
            draws += 1;
        }
        assert_eq!(cursor.library_count, 0);
        assert_eq!(cursor.hand.len(), 59);
        assert!(!ids(&cursor).iter().any(|id| id == "card-0"));
        assert!(ids(&cursor).iter().any(|id| id == "card-1"));

        let opening = step(
            DraftKind::CommanderDraft,
            &cards,
            &commanders,
            None,
            SampleHandAction::NewHand { seed: 7 },
        );
        let first_mull = step(
            DraftKind::CommanderDraft,
            &cards,
            &commanders,
            Some(opening.state),
            SampleHandAction::Mulligan,
        );
        let second_mull = step(
            DraftKind::CommanderDraft,
            &cards,
            &commanders,
            Some(first_mull.state),
            SampleHandAction::Mulligan,
        );
        assert_eq!(
            (first_mull.cards_to_bottom, second_mull.cards_to_bottom),
            (0, 1)
        );
    }

    #[test]
    fn a_deck_smaller_than_a_hand_draws_what_it_has() {
        let short = step(
            DraftKind::Quick,
            &deck(3),
            &[],
            None,
            SampleHandAction::NewHand { seed: 7 },
        );
        assert_eq!((short.hand.len(), short.library_count), (3, 0));
        assert!(!short.available_actions.contains(&SampleHandAction::Draw));
        assert!(step(
            DraftKind::Quick,
            &deck(0),
            &[],
            None,
            SampleHandAction::NewHand { seed: 7 }
        )
        .hand
        .is_empty());
    }
}
