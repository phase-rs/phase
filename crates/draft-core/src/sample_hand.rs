//! Sample opening hands: a deck goldfished from the deck builder, by the
//! engine's mulligan rules and without a game.
//!
//! A sample is a pure function of its request. The seed fixes every shuffle, so
//! a display asks again with one more mulligan, choice or draw and renders the
//! answer; it holds no library of its own.

use std::collections::HashSet;

use engine::game::mulligan::kept_hand_size_after;
use rand::{seq::SliceRandom, SeedableRng};
use rand_chacha::ChaCha20Rng;
use serde::{Deserialize, Serialize};

use crate::types::{DraftKind, DraftLaunchCapability};

/// One card of the sampled deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleDeckCard {
    pub instance_id: String,
    pub name: String,
}

/// A deck, and what the player has done with its opening hand so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleHandRequest {
    pub kind: DraftKind,
    pub deck: Vec<SampleDeckCard>,
    /// The deck's designated commanders, by name.
    #[serde(default)]
    pub commanders: Vec<String>,
    pub seed: u32,
    /// Mulligans taken.
    #[serde(default)]
    pub mulligans: u8,
    /// Cards of the kept hand put on the bottom of the library.
    #[serde(default)]
    pub bottomed_ids: Vec<String>,
    /// Cards drawn since the opening hand was settled.
    #[serde(default)]
    pub draws: usize,
}

/// The hand a [`SampleHandRequest`] leaves, and what may follow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleHand {
    pub hand_ids: Vec<String>,
    /// Cards still to be put on the bottom of the library.
    pub cards_to_bottom: usize,
    pub can_mulligan: bool,
    pub can_draw: bool,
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

/// CR 103.5: shuffle, draw a starting hand, and for each mulligan taken do so
/// again; then put a card on the bottom of the library for each counted
/// mulligan before drawing any further card.
pub fn sample_hand(request: &SampleHandRequest) -> SampleHand {
    // CR 903.6: a commander starts in the command zone, and the remaining cards
    // of the deck become the library.
    let mut commanders: Vec<&str> = request.commanders.iter().map(String::as_str).collect();
    let mut library: Vec<&str> = request
        .deck
        .iter()
        .filter(|card| {
            let commander = commanders.iter().position(|&name| name == card.name);
            commander.map(|index| commanders.remove(index)).is_none()
        })
        .map(|card| card.instance_id.as_str())
        .collect();

    let free_first = first_mulligan_is_free(request.kind);
    let kept = kept_hand_size_after(request.mulligans, free_first);
    let mut rng = ChaCha20Rng::seed_from_u64(
        (u64::from(request.seed) << u8::BITS) | u64::from(request.mulligans),
    );
    library.shuffle(&mut rng);
    let mut undrawn = library.split_off(kept_hand_size_after(0, free_first).min(library.len()));
    let mut hand = library;

    let owed = hand.len().saturating_sub(kept);
    let chosen: HashSet<&str> = request.bottomed_ids.iter().map(String::as_str).collect();
    let mut bottomed = Vec::new();
    hand.retain(|&id| {
        let bottom = bottomed.len() < owed && chosen.contains(id);
        if bottom {
            bottomed.push(id);
        }
        !bottom
    });
    let cards_to_bottom = owed - bottomed.len();
    // CR 103.5: "Once a player chooses not to take a mulligan, ... that player
    // may not take any further mulligans", and none may be taken past an
    // opening hand of zero cards.
    let can_mulligan = kept > 0 && bottomed.is_empty() && request.draws == 0;
    undrawn.extend(bottomed);

    if cards_to_bottom == 0 {
        hand.extend(undrawn.drain(..request.draws.min(undrawn.len())));
    }
    SampleHand {
        hand_ids: hand.into_iter().map(str::to_string).collect(),
        cards_to_bottom,
        can_mulligan,
        can_draw: cards_to_bottom == 0 && !undrawn.is_empty(),
        library_count: undrawn.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(size: usize) -> SampleHandRequest {
        SampleHandRequest {
            kind: DraftKind::Quick,
            deck: (0..size)
                .map(|index| SampleDeckCard {
                    instance_id: format!("card-{index}"),
                    name: format!("Card {index}"),
                })
                .collect(),
            commanders: Vec::new(),
            seed: 7,
            mulligans: 0,
            bottomed_ids: Vec::new(),
            draws: 0,
        }
    }

    /// CR 103.5: seven cards, in an order the seed alone decides.
    #[test]
    fn an_opening_hand_is_seven_cards_fixed_by_the_seed() {
        let opening = sample_hand(&request(40));
        assert_eq!(opening.hand_ids.len(), 7);
        assert_eq!(opening.library_count, 33);
        assert_eq!(opening.cards_to_bottom, 0);
        assert!(opening.can_mulligan && opening.can_draw);
        assert_eq!(sample_hand(&request(40)), opening);
        assert_ne!(
            sample_hand(&SampleHandRequest {
                seed: 8,
                ..request(40)
            })
            .hand_ids,
            opening.hand_ids
        );
    }

    /// CR 103.5: a mulligan draws seven new cards and owes one card to the
    /// bottom; nothing is drawn until it is chosen, and choosing keeps the hand.
    #[test]
    fn a_mulligan_draws_seven_and_owes_a_card_to_the_bottom() {
        let taken = SampleHandRequest {
            mulligans: 1,
            draws: 1,
            ..request(40)
        };
        let drawn = sample_hand(&taken);
        assert_eq!(drawn.hand_ids.len(), 7);
        assert_eq!(drawn.cards_to_bottom, 1);
        assert!(!drawn.can_draw, "the hand is not settled yet");
        assert_ne!(drawn.hand_ids, sample_hand(&request(40)).hand_ids);

        let bottomed = drawn.hand_ids[2].clone();
        let kept = sample_hand(&SampleHandRequest {
            bottomed_ids: vec![bottomed.clone(), "not-in-hand".to_string()],
            draws: 0,
            ..taken.clone()
        });
        assert_eq!(kept.hand_ids.len(), 6);
        assert!(!kept.hand_ids.contains(&bottomed));
        assert_eq!((kept.cards_to_bottom, kept.library_count), (0, 34));
        assert!(!kept.can_mulligan && kept.can_draw);

        // The bottomed card is the last one the library gives back.
        let decked = sample_hand(&SampleHandRequest {
            bottomed_ids: vec![bottomed.clone()],
            draws: 99,
            ..taken
        });
        assert_eq!(decked.hand_ids.len(), 40);
        assert_eq!(decked.hand_ids.last(), Some(&bottomed));
        assert!(!decked.can_draw);
    }

    /// CR 103.5: "A player can take mulligans until their opening hand would be
    /// zero cards."
    #[test]
    fn mulligans_stop_at_a_hand_of_zero_cards() {
        for (mulligans, can_mulligan, owed) in [(6, true, 6), (7, false, 7)] {
            let hand = sample_hand(&SampleHandRequest {
                mulligans,
                ..request(40)
            });
            assert_eq!(
                (hand.can_mulligan, hand.cards_to_bottom),
                (can_mulligan, owed)
            );
        }
    }

    /// CR 103.5c + CR 903.6: a Commander draft's first mulligan is free, and
    /// one copy per designated commander stays out of the library.
    #[test]
    fn a_commander_deck_leaves_its_commander_out_and_mulligans_once_for_free() {
        let mut commander = request(60);
        commander.kind = DraftKind::CommanderDraft;
        commander.deck[1].name = "Card 0".to_string();
        commander.commanders = vec!["Card 0".to_string()];
        commander.draws = 99;
        let all = sample_hand(&commander);
        assert_eq!(all.hand_ids.len(), 59);
        assert!(!all.hand_ids.iter().any(|id| id == "card-0"));
        assert!(all.hand_ids.iter().any(|id| id == "card-1"));

        let owed = |mulligans| {
            sample_hand(&SampleHandRequest {
                mulligans,
                ..commander.clone()
            })
            .cards_to_bottom
        };
        assert_eq!((owed(1), owed(2)), (0, 1));
    }

    #[test]
    fn a_deck_smaller_than_a_hand_draws_what_it_has() {
        let short = sample_hand(&request(3));
        assert_eq!((short.hand_ids.len(), short.library_count), (3, 0));
        assert!(!short.can_draw);
        assert!(sample_hand(&request(0)).hand_ids.is_empty());
    }
}
