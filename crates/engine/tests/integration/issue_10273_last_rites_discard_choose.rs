//! Regression for GitHub issue #10273 — Last Rites' hand choice cardinality
//! must scale with the number of cards actually discarded.
//!
//! Oracle (verified real MTG card text):
//!   "Discard any number of cards. Target player reveals their hand, then you
//!   choose a nonland card from it for each card discarded this way. That
//!   player discards those cards."
//!
//! The complete stored native entries represent:
//! - Initial `Discard` with `UpTo(HandSize(Controller))`.
//! - Subsequent `RevealHand` with `count: null` and `card_filter: NonLand`.
//! - Terminal `DiscardCard` with `count: 1` and `target: ParentTarget`.
//!
//! The number of nonland cards to choose must follow the number actually
//! discarded by the initial instruction, with the later discard applying to
//! those chosen cards. With sufficient eligible cards in the target player's
//! hand, discarding zero or two cards distinguishes this requirement from a
//! fixed one-card continuation.

use engine::game::ability_utils::build_resolved_from_def;
use engine::game::effects::resolve_ability_chain;
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::zones::create_object;
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{AbilityKind, ResolvedAbility};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const LAST_RITES_EFFECT: &str = "discard any number of cards, then target player \
    reveals their hand, then you choose a nonland card from it for each card \
    discarded this way. that player discards those cards.";

fn last_rites_ability(controller: PlayerId, source_id: ObjectId) -> ResolvedAbility {
    let def = parse_effect_chain(LAST_RITES_EFFECT, AbilityKind::Spell);
    build_resolved_from_def(&def, source_id, controller)
}

fn add_hand_cards(state: &mut GameState, base_card_id: u64, player: PlayerId, n: usize) {
    for i in 0..n {
        create_object(
            state,
            CardId(base_card_id + i as u64),
            player,
            "Forest".to_string(),
            Zone::Hand,
        );
    }
}

fn add_battlefield_creatures(state: &mut GameState, base_card_id: u64, player: PlayerId, n: usize) {
    for i in 0..n {
        let id = create_object(
            state,
            CardId(base_card_id + i as u64),
            player,
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).expect("object just created");
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types.core_types.push(CoreType::Creature);
    }
}

fn add_hand_nonlands(state: &mut GameState, base_card_id: u64, player: PlayerId, n: usize) {
    for i in 0..n {
        create_object(
            state,
            CardId(base_card_id + i as u64),
            player,
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );
    }
}

fn add_hand_lands(state: &mut GameState, base_card_id: u64, player: PlayerId, n: usize) {
    for i in 0..n {
        create_object(
            state,
            CardId(base_card_id + i as u64),
            player,
            "Forest".to_string(),
            Zone::Hand,
        );
    }
}

fn hand_len(state: &GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .hand
        .len()
}

/// CR 701.9a (discard) + CR 701.20a (reveal) + CR 608.2c (choice): P0 (the caster)
/// discards 2 cards (choosing to discard 2 of their 4), then P1 (the target)
/// reveals their hand containing 3 nonland cards. P0 must choose exactly 2
/// nonland cards from P1's revealed hand (matching the 2 cards discarded),
/// and P1 discards those 2 chosen cards.
#[test]
fn last_rites_choose_count_scales_with_discarded_cards() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    let source = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Last Rites".to_string(),
        Zone::Battlefield,
    );

    // P0 has 4 cards in hand (will discard 2)
    add_hand_cards(&mut state, 100, PlayerId(0), 4);
    // P1 has 3 nonland cards in hand
    add_hand_nonlands(&mut state, 200, PlayerId(1), 3);

    assert_eq!(hand_len(&state, PlayerId(0)), 4, "P0 starts with 4 cards");
    assert_eq!(hand_len(&state, PlayerId(1)), 3, "P1 starts with 3 nonland cards");

    let ability = last_rites_ability(PlayerId(0), source);
    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

    // The initial discard is "up to" so P0 must choose how many to discard.
    // We simulate P0 choosing to discard 2 cards.
    let WaitingFor::DiscardChoice {
        player,
        count: max_count,
        cards,
        up_to,
        ..
    } = state.waiting_for.clone()
    else {
        panic!(
            "expected a DiscardChoice prompt for the caster, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(player, PlayerId(0));
    assert!(up_to, "discard is 'any number' (up to hand size)");
    assert_eq!(max_count, 4, "can discard up to hand size (4)");
    assert_eq!(cards.len(), 4, "all 4 cards are eligible");

    // P0 chooses to discard 2 cards
    let discard_picks: Vec<ObjectId> = cards.iter().take(2).copied().collect();
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectCards {
            cards: discard_picks.clone(),
        },
    )
    .expect("discard choice should succeed");

    // Now P1's hand is revealed, and P0 must choose nonland cards
    let WaitingFor::RevealChoice {
        player,
        count,
        cards: revealed_cards,
        filter,
        ..
    } = state.waiting_for.clone()
    else {
        panic!(
            "expected a RevealChoice prompt for the caster, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(player, PlayerId(0), "the caster chooses from the revealed hand");
    assert_eq!(count, 2, "must choose exactly 2 nonland cards (matching 2 discarded)");
    assert_eq!(revealed_cards.len(), 3, "all 3 nonland cards are eligible");

    // P0 chooses 2 of the 3 nonland cards
    let reveal_picks: Vec<ObjectId> = revealed_cards.iter().take(2).copied().collect();
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectCards {
            cards: reveal_picks.clone(),
        },
    )
    .expect("reveal choice should succeed");

    // Verify the chosen cards were discarded from P1's hand
    assert_eq!(
        hand_len(&state, PlayerId(1)),
        1,
        "P1 must have 1 card left (3 - 2 discarded)"
    );
    for picked in &reveal_picks {
        assert!(
            !state
                .players
                .iter()
                .find(|p| p.id == PlayerId(1))
                .expect("player exists")
                .hand
                .contains(picked),
            "chosen card {picked:?} must have been discarded from P1's hand"
        );
    }
}

/// Discarding zero cards should result in zero choices and zero discards.
#[test]
fn last_rites_zero_discard_results_in_zero_choices() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    let source = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Last Rites".to_string(),
        Zone::Battlefield,
    );

    // P0 has 3 cards in hand (but will choose to discard 0)
    add_hand_cards(&mut state, 100, PlayerId(0), 3);
    // P1 has 3 nonland cards in hand
    add_hand_nonlands(&mut state, 200, PlayerId(1), 3);

    assert_eq!(hand_len(&state, PlayerId(0)), 3, "P0 starts with 3 cards");
    assert_eq!(hand_len(&state, PlayerId(1)), 3, "P1 starts with 3 nonland cards");

    let ability = last_rites_ability(PlayerId(0), source);
    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

    // P0 chooses to discard 0 cards (allowed by "any number" / up-to)
    let WaitingFor::DiscardChoice {
        player,
        up_to,
        cards,
        ..
    } = state.waiting_for.clone()
    else {
        panic!("expected a DiscardChoice prompt");
    };
    assert_eq!(player, PlayerId(0));
    assert!(up_to);

    // P0 chooses to discard 0 cards
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectCards { cards: vec![] },
    )
    .expect("discard 0 should succeed");

    // With 0 cards discarded, the reveal choice should have count 0
    // (or the RevealChoice should not be prompted at all if choice_count=0)
    // CR 608.2d: choosing zero of an "up to N" selection is legal.
    // The RevealChoice prompt should still appear but with count=0, meaning
    // the only legal selection is the empty set.
    let WaitingFor::RevealChoice {
        player,
        count,
        ..
    } = state.waiting_for.clone()
    else {
        panic!(
            "expected a RevealChoice prompt (with count=0), got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(player, PlayerId(0));
    assert_eq!(count, 0, "must choose exactly 0 nonland cards (matching 0 discarded)");

    // P0 selects empty set
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectCards { cards: vec![] },
    )
    .expect("reveal choice 0 should succeed");

    // P1's hand should be unchanged
    assert_eq!(
        hand_len(&state, PlayerId(1)),
        3,
        "P1 must keep all 3 nonland cards when 0 were discarded"
    );
}

/// If the target player's hand has fewer nonland cards than the number
/// discarded, the caster chooses all available nonland cards.
#[test]
fn last_rites_insufficient_nonlands_chooses_all_available() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    let source = create_object(
        &mut state,
        CardId(1),
        PlayerId(0),
        "Last Rites".to_string(),
        Zone::Battlefield,
    );

    // P0 has 4 cards in hand (will discard 2)
    add_hand_cards(&mut state, 100, PlayerId(0), 4);
    // P1 has only 1 nonland card in hand
    add_hand_nonlands(&mut state, 200, PlayerId(1), 1);
    // P1 also has 2 lands
    add_hand_lands(&mut state, 300, PlayerId(1), 2);

    assert_eq!(hand_len(&state, PlayerId(0)), 4);
    assert_eq!(hand_len(&state, PlayerId(1)), 3, "P1 has 1 nonland + 2 lands");

    let ability = last_rites_ability(PlayerId(0), source);
    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

    // P0 discards 2 cards
    let WaitingFor::DiscardChoice { player, up_to, cards, .. } = state.waiting_for.clone() else {
        panic!("expected DiscardChoice");
    };
    assert!(up_to);
    let discard_picks: Vec<ObjectId> = cards.iter().take(2).copied().collect();
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectCards { cards: discard_picks },
    ).expect("discard choice should succeed");

    // P1's hand is revealed; P0 must choose nonland cards
    // Only 1 nonland available, so count should be 2 (based on discarded)
    // but only 1 card is eligible. CR 609.3: choose as many as possible.
    let WaitingFor::RevealChoice {
        player,
        count,
        cards: revealed_cards,
        ..
    } = state.waiting_for.clone()
    else {
        panic!("expected RevealChoice, got {:?}", state.waiting_for);
    };
    assert_eq!(player, PlayerId(0));
    assert_eq!(count, 2, "choice count is still 2 (based on 2 discarded)");
    assert_eq!(revealed_cards.len(), 1, "only 1 nonland is eligible");

    // P0 chooses the only available nonland
    let reveal_picks: Vec<ObjectId> = revealed_cards.iter().take(1).copied().collect();
    apply(
        &mut state,
        PlayerId(0),
        GameAction::SelectCards { cards: reveal_picks },
    ).expect("reveal choice should succeed");

    // P1 should have only the 2 lands left (1 nonland was discarded)
    assert_eq!(
        hand_len(&state, PlayerId(1)),
        2,
        "P1 must have 2 lands left (3 - 1 discarded)"
    );
}

