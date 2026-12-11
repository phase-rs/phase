//! House-rule "balanced" library ordering (`ShuffleMode::Balanced`).
//!
//! Not a Comprehensive Rules mechanic: CR 701.24a says shuffling randomizes a library, and
//! `ShuffleMode::Random` (the default) does exactly that. `Balanced` is an opt-in casual variant
//! that takes an already-random order and re-sequences it so that
//!
//! * an opening hand is `OPENING_HAND_SPELLS` non-lands + `OPENING_HAND_LANDS` lands, and
//! * the cards below it never run three of the same kind (land / non-land) in a row while the
//!   other kind still has cards to place.
//!
//! When a kind runs out, the remainder is the other kind, so a land-light or land-only library is
//! never padded with cards that do not exist.

use std::collections::VecDeque;

use rand::seq::SliceRandom;
use rand::Rng;

use crate::types::card_type::CoreType;
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::match_config::ShuffleMode;

/// Non-lands in a balanced opening hand.
const OPENING_HAND_SPELLS: usize = 5;
/// Lands in a balanced opening hand.
const OPENING_HAND_LANDS: usize = 2;
/// The longest run of one kind allowed while the other kind remains.
const MAX_RUN: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Land,
    Spell,
}

impl Kind {
    fn other(self) -> Kind {
        match self {
            Kind::Land => Kind::Spell,
            Kind::Spell => Kind::Land,
        }
    }
}

/// Whether this game's libraries are ordered by the balanced variant.
pub(crate) fn is_balanced(state: &GameState) -> bool {
    state.match_config.shuffle_mode == ShuffleMode::Balanced
}

/// Whether `id` counts as a land for balancing: its current front-face types include Land.
/// Unknown objects count as non-lands.
pub(crate) fn counts_as_land(state: &GameState, id: ObjectId) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Land))
}

/// Re-sequences an already-shuffled `order` into the balanced shape. `opening_hand` puts the
/// 5-spell + 2-land hand on top first. Pure over `order`: the only inputs are `is_land` and `rng`.
pub(crate) fn balanced_order<T: Copy, R: Rng + ?Sized>(
    order: &[T],
    is_land: impl Fn(T) -> bool,
    opening_hand: bool,
    rng: &mut R,
) -> Vec<T> {
    let (mut lands, mut spells): (VecDeque<T>, VecDeque<T>) = (VecDeque::new(), VecDeque::new());
    for &card in order {
        if is_land(card) {
            lands.push_back(card);
        } else {
            spells.push_back(card);
        }
    }
    let mut out = Vec::with_capacity(order.len());

    if opening_hand {
        let hand_size = (OPENING_HAND_SPELLS + OPENING_HAND_LANDS).min(order.len());
        let take_lands = OPENING_HAND_LANDS.min(lands.len());
        let take_spells = OPENING_HAND_SPELLS.min(spells.len());
        let mut hand: Vec<T> = Vec::with_capacity(hand_size);
        hand.extend(lands.drain(..take_lands));
        hand.extend(spells.drain(..take_spells));
        // A short side is made up from the other so the hand is still `hand_size` cards.
        while hand.len() < hand_size {
            match spells.pop_front().or_else(|| lands.pop_front()) {
                Some(card) => hand.push(card),
                None => break,
            }
        }
        // Hand cards are dealt in library order; interleave them rather than lands-first.
        hand.shuffle(rng);
        out.extend(hand);
    }

    let mut run: Option<(Kind, usize)> = None;
    while !lands.is_empty() || !spells.is_empty() {
        let kind = match (lands.is_empty(), spells.is_empty()) {
            (true, _) => Kind::Spell,
            (_, true) => Kind::Land,
            _ => match run {
                Some((kind, len)) if len >= MAX_RUN => kind.other(),
                // Weighted by what is left, so the deck's land ratio is preserved on average.
                _ if rng.random_range(0..lands.len() + spells.len()) < lands.len() => Kind::Land,
                _ => Kind::Spell,
            },
        };
        let card = match kind {
            Kind::Land => lands.pop_front(),
            Kind::Spell => spells.pop_front(),
        }
        .expect("the chosen kind is non-empty");
        run = match run {
            Some((prev, len)) if prev == kind => Some((kind, len + 1)),
            _ => Some((kind, 1)),
        };
        out.push(card);
    }
    out
}

/// Re-sequences `player`'s whole library in place when the match is `Balanced`; no-op otherwise.
/// `opening_hand` is true for the pregame shuffles (CR 103.3 / CR 103.5), whose top 7 become the
/// hand. Draws from the placement stream, so same-seed games stay reproducible.
pub(crate) fn rebalance_library(state: &mut GameState, holder: crate::types::player::PlayerId) {
    if !is_balanced(state) {
        return;
    }
    let GameState {
        players,
        objects,
        rng,
        ..
    } = state;
    let Some(player) = players.iter_mut().find(|p| p.id == holder) else {
        return;
    };
    let order: Vec<ObjectId> = player.library.iter().copied().collect();
    let balanced = balanced_order(
        &order,
        |id| {
            objects
                .get(&id)
                .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Land))
        },
        true,
        rng.draw(crate::types::game_state::RandomDraw::Placement),
    );
    player.library = balanced.into_iter().collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;

    fn is_land(card: u32) -> bool {
        card % 2 == 0
    }

    /// `lands` even ids, `spells` odd ids.
    fn deck(lands: u32, spells: u32) -> Vec<u32> {
        (0..lands)
            .map(|i| i * 2)
            .chain((0..spells).map(|i| i * 2 + 1))
            .collect()
    }

    fn max_run(order: &[u32]) -> usize {
        let mut best = 0;
        let mut cur = 0;
        let mut prev = None;
        for &card in order {
            let land = is_land(card);
            cur = if prev == Some(land) { cur + 1 } else { 1 };
            prev = Some(land);
            best = best.max(cur);
        }
        best
    }

    #[test]
    fn opening_hand_is_five_spells_and_two_lands() {
        for seed in 0..50 {
            let mut rng = ChaCha20Rng::seed_from_u64(seed);
            let out = balanced_order(&deck(17, 23), is_land, true, &mut rng);
            let lands = out[..7].iter().filter(|&&c| is_land(c)).count();
            assert_eq!(lands, 2, "seed {seed}");
        }
    }

    #[test]
    fn never_three_in_a_row_while_both_kinds_remain() {
        for seed in 0..200 {
            let mut rng = ChaCha20Rng::seed_from_u64(seed);
            let out = balanced_order(&deck(17, 23), is_land, false, &mut rng);
            assert_eq!(out.len(), 40);
            // The cap only binds while both kinds remain: stop at whichever kind runs out first,
            // after which the tail is necessarily all of the other kind.
            let last_land = out.iter().rposition(|&c| is_land(c)).unwrap();
            let last_spell = out.iter().rposition(|&c| !is_land(c)).unwrap();
            assert!(
                max_run(&out[..=last_land.min(last_spell)]) <= MAX_RUN,
                "seed {seed}: {out:?}"
            );
        }
    }

    #[test]
    fn keeps_every_card_exactly_once() {
        let mut rng = ChaCha20Rng::seed_from_u64(7);
        let input = deck(10, 30);
        let mut out = balanced_order(&input, is_land, true, &mut rng);
        out.sort_unstable();
        let mut expected = input;
        expected.sort_unstable();
        assert_eq!(out, expected);
    }

    #[test]
    fn exhausted_kind_leaves_the_rest_as_the_other_kind() {
        // Only 3 lands: once they are placed the tail is all spells.
        let mut rng = ChaCha20Rng::seed_from_u64(3);
        let out = balanced_order(&deck(3, 20), is_land, false, &mut rng);
        assert_eq!(out.len(), 23);
        let last_land = out.iter().rposition(|&c| is_land(c)).unwrap();
        assert!(out[last_land + 1..].iter().all(|&c| !is_land(c)));
    }

    #[test]
    fn short_libraries_and_single_kind_libraries_do_not_panic() {
        let mut rng = ChaCha20Rng::seed_from_u64(1);
        assert!(balanced_order::<u32, _>(&[], is_land, true, &mut rng).is_empty());
        // Land-only library: the hand is made up of lands, nothing is invented.
        let all_lands = deck(10, 0);
        let out = balanced_order(&all_lands, is_land, true, &mut rng);
        assert_eq!(out.len(), 10);
        // Fewer than seven cards: the hand is whatever exists.
        let tiny = deck(1, 2);
        assert_eq!(balanced_order(&tiny, is_land, true, &mut rng).len(), 3);
    }

    #[test]
    fn opening_hand_is_made_up_when_lands_are_short() {
        // One land only: hand is 1 land + 6 spells (made up), never padded with missing lands.
        let mut rng = ChaCha20Rng::seed_from_u64(9);
        let out = balanced_order(&deck(1, 20), is_land, true, &mut rng);
        assert_eq!(out[..7].iter().filter(|&&c| is_land(c)).count(), 1);
    }
}
