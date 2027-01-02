//! Garruk, Veiled Butcher (Reality Fracture, issue #9734) — the thresholded,
//! filtered, per-opponent past-tense decline tail on the [−3] loyalty ability
//! through the production activation pipeline with verbatim Oracle text.
//!
//! Oracle (verbatim MTGJSON 5.3.0+20261217; `\u{2212}` is the printed U+2212
//! MINUS SIGN):
//!   "If a creature an opponent controls would die, exile it instead.
//!    [+2]: Up to one target creature gets -4/-1 until your next turn.
//!    [−2]: Each player sacrifices a creature of their choice. If you
//!    sacrificed a creature this way, create a 4/4 green Beast creature
//!    token with trample.
//!    [−3]: Each opponent discards two cards. For each opponent who didn't
//!    discard two nonland cards this way, you draw a card."
//!
//! CR anchors (verified against docs/MagicCompRules.txt, edition September
//! 25, 2026):
//!   - CR 608.2c: read the whole clause; "this way" names the preceding
//!     discard instruction, and "you" is the printed controller.
//!   - CR 608.2e: opponents choose their discard cards in APNAP order before
//!     delivery starts, and the draw instruction, which draws once for each
//!     qualifying opponent, runs after delivery finishes.
//!   - CR 109.5: "you" is Garruk's controller, never the iterated opponent.
//!   - CR 701.9a: discard moves the card from hand to its owner's graveyard.
//!   - CR 701.9b: the affected player chooses which card to discard when the
//!     hand exceeds the printed count (interactive row).
//!   - CR 701.9c: a card discarded into a hidden zone unrevealed (Library of
//!     Leng) has undefined characteristics and cannot establish "nonland".
//!
//! Fixture note: the card is built from verbatim Oracle text through
//! `GameScenario::add_planeswalker_from_oracle`, so these rows exercise the
//! source parse directly; the committed integration fixture shard is refreshed
//! separately by `scripts/gen-test-fixture.py` after card-data regeneration.

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityCost, EffectKind};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Verbatim MTGJSON Oracle text of Garruk, Veiled Butcher.
const GARRUK_ORACLE: &str = "If a creature an opponent controls would die, exile it instead.\n[+2]: Up to one target creature gets -4/-1 until your next turn.\n[\u{2212}2]: Each player sacrifices a creature of their choice. If you sacrificed a creature this way, create a 4/4 green Beast creature token with trample.\n[\u{2212}3]: Each opponent discards two cards. For each opponent who didn't discard two nonland cards this way, you draw a card.";

/// Verbatim Oracle text of Library of Leng.
const LIBRARY_OF_LENG_ORACLE: &str = "You have no maximum hand size.\nIf an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.";

fn garruk_scenario(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 12]);
    scenario
}

fn garruk(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Garruk, Veiled Butcher", "Garruk", 5, GARRUK_ORACLE)
        .id()
}

/// Index of Garruk's printed [−3] loyalty ability on `source`.
fn minus_three_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost == Some(AbilityCost::Loyalty { amount: -3 }))
        .unwrap_or_else(|| {
            panic!(
                "expected Garruk's [−3] loyalty ability; got {:?}",
                runner.state().objects[&source].abilities
            )
        })
}

/// Index of Garruk's printed [−2] loyalty ability on `source`.
fn minus_two_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost == Some(AbilityCost::Loyalty { amount: -2 }))
        .unwrap_or_else(|| {
            panic!(
                "expected Garruk's [−2] loyalty ability; got {:?}",
                runner.state().objects[&source].abilities
            )
        })
}

/// Token ids of `controller`'s Beast tokens.
fn beast_tokens(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    state
        .objects
        .values()
        .filter(|object| {
            object.is_token
                && object.controller == controller
                && object.card_types.subtypes.contains(&"Beast".into())
        })
        .map(|object| object.id)
        .collect()
}

/// CR 111.1: assert no token is controlled by `controller`.
fn assert_no_beast_token(state: &GameState, controller: PlayerId) {
    let tokens: Vec<ObjectId> = state
        .objects
        .values()
        .filter(|object| object.is_token && object.controller == controller)
        .map(|object| object.id)
        .collect();
    assert!(
        tokens.is_empty(),
        "expected no Beast token controlled by {controller:?}, got {tokens:?}"
    );
}

/// CR 111.1 + CR 702.19a: assert `token_id` is a 4/4 green Beast creature token
/// with trample controlled and owned by P0.
fn assert_beast_token(state: &GameState, token_id: ObjectId) {
    let token = state
        .objects
        .get(&token_id)
        .expect("Beast token must exist in state");
    assert!(token.is_token, "Beast token must be a token");
    assert_eq!(token.controller, P0, "Beast token must be controlled by P0");
    assert_eq!(token.owner, P0, "Beast token must be owned by P0");
    assert_eq!(token.name, "Beast Token", "token name must be Beast");
    assert!(
        token.card_types.core_types.contains(&CoreType::Creature),
        "Beast token must be a creature, got {:?}",
        token.card_types
    );
    assert!(
        token.card_types.subtypes.contains(&"Beast".into()),
        "Beast token must have the Beast subtype, got {:?}",
        token.card_types
    );
    assert!(
        token.color.contains(&ManaColor::Green),
        "Beast token must be green, got {:?}",
        token.color
    );
    assert_eq!(
        token.power(Reader::Outside),
        Some(4),
        "Beast token must have 4 power"
    );
    assert_eq!(
        token.toughness(Reader::Outside),
        Some(4),
        "Beast token must have 4 toughness"
    );
    assert!(
        object_has_effective_keyword_kind(state, token_id, KeywordKind::Trample),
        "Beast token must have trample"
    );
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

fn library_len(state: &GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .library
        .len()
}

fn loyalty(runner: &GameRunner, source: ObjectId) -> Option<u32> {
    runner.state().objects[&source].loyalty(Reader::Outside)
}

fn assert_resolution_complete(state: &GameState) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution must settle at Priority, got {:?}",
        state.waiting_for
    );
    assert!(
        state.stack.is_empty(),
        "resolution must leave an empty stack, got {:?}",
        state.stack
    );
}

/// Answer every Library of Leng replacement prompt with `apply` (true = put
/// the discarded card on top of the library; false = decline and use the
/// graveyard), passing priority until resolution settles. Returns the number
/// of prompts answered.
fn answer_library_prompts(runner: &mut GameRunner, apply: bool) -> usize {
    let mut answered = 0;
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let has_decline = candidates.iter().any(|c| c.description == "Decline");
                let has_apply = candidates.iter().any(|c| c.description != "Decline");
                assert!(
                    has_decline && has_apply,
                    "reach guard: Library of Leng must offer both polarities, got {:?}",
                    candidates
                        .iter()
                        .map(|c| c.description.clone())
                        .collect::<Vec<_>>()
                );
                let index = candidates
                    .iter()
                    .position(|candidate| (candidate.description == "Decline") != apply)
                    .expect("selected Library of Leng polarity must exist");
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("answering Library of Leng must succeed");
                answered += 1;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return answered;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            other => panic!("unexpected waiting state while resolving Garruk: {other:?}"),
        }
    }
    panic!(
        "resolution did not settle after {answered} Library of Leng prompts; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// Set up the two-player Library of Leng fixture: P1 controls Library of Leng
/// and holds two nonland cards; P0 controls Garruk.
fn leng_fixture() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = garruk_scenario(2);
    let garruk = garruk(&mut scenario);
    scenario.add_artifact_from_oracle(P1, "Library of Leng", LIBRARY_OF_LENG_ORACLE);
    let first = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let second = scenario.add_card_to_hand(P1, "Hill Giant");
    let runner = scenario.build();
    (runner, garruk, first, second)
}

/// CR 608.2c + CR 608.2e + CR 608.2f + CR 109.5 + CR 701.9a + CR 701.9c:
/// issue scenario — 3 players. P1 discards two nonland cards (succeeds);
/// P2 discards a land and a nonland card (only one nonland, fails); P0 draws
/// exactly one card for the one failing opponent, not one per discarded card.
#[test]
fn garruk_minus_three_three_player_mixed_discards_draws_once_for_failing_opponent() {
    let mut scenario = garruk_scenario(3);
    let garruk = garruk(&mut scenario);
    let p1_first = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p1_second = scenario.add_card_to_hand(P1, "Hill Giant");
    let p2_land = scenario.add_land_to_hand(P2, "Forest").id();
    let p2_nonland = scenario.add_card_to_hand(P2, "Grizzly Bears");
    let mut runner = scenario.build();
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    outcome.assert_hand_drawn(P0, 1);
    assert_resolution_complete(outcome.state());
    assert_eq!(
        loyalty(&runner, garruk),
        Some(2),
        "reach guard: paying the −3 loyalty cost took Garruk from 5 to 2"
    );
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(hand_len(runner.state(), P2), 0);
    for (label, card) in [
        ("P1 first nonland", p1_first),
        ("P1 second nonland", p1_second),
        ("P2 land", p2_land),
        ("P2 nonland", p2_nonland),
    ] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Graveyard,
            "reach guard: {label} was discarded to the graveyard"
        );
    }
    assert_eq!(
        library_len(runner.state(), P0),
        p0_library_before - 1,
        "reach guard: P0 drew exactly one card from the library"
    );
}

/// CR 608.2c + CR 701.9a: both opponents discard two nonland cards, so every
/// opponent satisfies the threshold and P0 draws zero cards.
#[test]
fn garruk_minus_three_all_opponents_succeed_draws_zero() {
    let mut scenario = garruk_scenario(2);
    let garruk = garruk(&mut scenario);
    let p1_first = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p1_second = scenario.add_card_to_hand(P1, "Hill Giant");
    let mut runner = scenario.build();
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    outcome.assert_hand_drawn(P0, 0);
    assert_resolution_complete(outcome.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(runner.state().objects[&p1_first].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_second].zone, Zone::Graveyard);
    assert_eq!(library_len(runner.state(), P0), p0_library_before);
}

/// CR 608.2c + CR 608.2e + CR 701.9a: both opponents fail the threshold
/// (one nonland of two cards; zero nonlands of two lands), so P0 draws two
/// cards — one per failing opponent, not one per discarded card.
#[test]
fn garruk_minus_three_both_opponents_fail_draws_two() {
    let mut scenario = garruk_scenario(3);
    let garruk = garruk(&mut scenario);
    let p1_land = scenario.add_land_to_hand(P1, "Forest").id();
    let p1_nonland = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p2_land_a = scenario.add_land_to_hand(P2, "Forest").id();
    let p2_land_b = scenario.add_land_to_hand(P2, "Swamp").id();
    let mut runner = scenario.build();
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    outcome.assert_hand_drawn(P0, 2);
    assert_resolution_complete(outcome.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(hand_len(runner.state(), P2), 0);
    for (label, card) in [
        ("P1 land", p1_land),
        ("P1 nonland", p1_nonland),
        ("P2 first land", p2_land_a),
        ("P2 second land", p2_land_b),
    ] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Graveyard,
            "reach guard: {label} was discarded to the graveyard"
        );
    }
    assert_eq!(
        library_len(runner.state(), P0),
        p0_library_before - 2,
        "reach guard: P0 drew two cards from the library"
    );
}

/// CR 701.9a + CR 701.9c: a land plus a nonland card is only one nonland
/// card discarded this way, so the opponent qualifies and P0 draws one.
#[test]
fn garruk_minus_three_land_plus_nonland_still_qualifies() {
    let mut scenario = garruk_scenario(2);
    let garruk = garruk(&mut scenario);
    let p1_forest = scenario.add_land_to_hand(P1, "Forest").id();
    let p1_nonland = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let mut runner = scenario.build();
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    outcome.assert_hand_drawn(P0, 1);
    assert_resolution_complete(outcome.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(runner.state().objects[&p1_forest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_nonland].zone, Zone::Graveyard);
    assert_eq!(library_len(runner.state(), P0), p0_library_before - 1);
}

/// CR 608.2e + CR 608.2f + CR 701.9a: 4-player per-seat independence. P1
/// discards two nonlands (succeeds), P2 discards one land from a one-card
/// hand (partial hand fails), P3 has an empty hand (fails), so P0 draws two.
#[test]
fn garruk_minus_three_four_player_empty_and_partial_hands_draw_two() {
    let mut scenario = garruk_scenario(4);
    let garruk = garruk(&mut scenario);
    let p1_first = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p1_second = scenario.add_card_to_hand(P1, "Hill Giant");
    let p2_land = scenario.add_land_to_hand(P2, "Forest").id();
    // P3 starts with an empty hand.
    let mut runner = scenario.build();
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    outcome.assert_hand_drawn(P0, 2);
    assert_resolution_complete(outcome.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(hand_len(runner.state(), P2), 0);
    assert_eq!(hand_len(runner.state(), P3), 0);
    assert_eq!(runner.state().objects[&p1_first].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_second].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_land].zone, Zone::Graveyard);
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.owner == P3 && object.zone == Zone::Graveyard)
            .count(),
        0,
        "P3 had an empty hand and discarded nothing"
    );
    assert_eq!(library_len(runner.state(), P0), p0_library_before - 2);
    for player in [P0, P1, P2, P3] {
        let life = runner
            .state()
            .players
            .iter()
            .find(|p| p.id == player)
            .expect("player exists")
            .life;
        assert_eq!(life, 20, "player {player:?} must still be alive");
    }
}

/// CR 701.9b + CR 608.2e + CR 608.2f + CR 109.5: interactive DiscardChoice
/// across both opponents. Each opponent holds three cards (so the two-card
/// discard pauses for a choice). P1 chooses two nonlands (succeeds); P2
/// chooses a land plus one nonland (fails); P0 draws exactly one.
#[test]
fn garruk_minus_three_interactive_discard_choice_resumes_per_seat() {
    let mut scenario = garruk_scenario(3);
    let garruk = garruk(&mut scenario);
    let p1_nonland_a = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p1_nonland_b = scenario.add_card_to_hand(P1, "Hill Giant");
    let p1_land = scenario.add_land_to_hand(P1, "Forest").id();
    let p2_nonland_a = scenario.add_card_to_hand(P2, "Grizzly Bears");
    let p2_nonland_b = scenario.add_card_to_hand(P2, "Hill Giant");
    let p2_land = scenario.add_land_to_hand(P2, "Forest").id();
    let mut runner = scenario.build();
    let p0_hand_before = hand_len(runner.state(), P0);
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let first_prompt = runner.activate(garruk, minus_three).resolve();
    assert!(
        matches!(
            first_prompt.final_waiting_for(),
            WaitingFor::DiscardChoice { count, .. } if *count == 2
        ),
        "first pause must be the two-card DiscardChoice, got {:?}",
        first_prompt.final_waiting_for()
    );

    let mut seen_prompts = 0usize;
    let mut prompted_players = Vec::new();
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DiscardChoice {
                player,
                count,
                cards,
                ..
            } => {
                assert_eq!(count, 2, "each opponent must discard two cards");
                assert!(
                    player == P1 || player == P2,
                    "prompt actor must be an opponent, got {player:?}"
                );
                assert_eq!(
                    cards.len(),
                    3,
                    "reach guard: opponent's three-card hand is offered"
                );
                let chosen = if player == P1 {
                    assert!(
                        cards.contains(&p1_nonland_a)
                            && cards.contains(&p1_nonland_b)
                            && cards.contains(&p1_land),
                        "reach guard: P1's offered cards hold the whole hand: {cards:?}"
                    );
                    vec![p1_nonland_a, p1_nonland_b]
                } else {
                    assert!(
                        cards.contains(&p2_nonland_a)
                            && cards.contains(&p2_nonland_b)
                            && cards.contains(&p2_land),
                        "reach guard: P2's offered cards hold the whole hand: {cards:?}"
                    );
                    vec![p2_land, p2_nonland_a]
                };
                assert!(
                    chosen.iter().all(|card| cards.contains(card)),
                    "chosen cards must be legal offered cards"
                );
                runner
                    .act(GameAction::SelectCards { cards: chosen })
                    .expect("answering DiscardChoice must succeed");
                prompted_players.push(player);
                seen_prompts += 1;
                assert!(
                    seen_prompts <= 2,
                    "expected one prompt per opponent, saw {seen_prompts}"
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            other => panic!("unexpected waiting state while resolving Garruk: {other:?}"),
        }
    }
    assert_eq!(
        seen_prompts, 2,
        "reach guard: both opponents paused for DiscardChoice"
    );
    assert!(prompted_players.contains(&P1), "P1 discard prompt observed");
    assert!(prompted_players.contains(&P2), "P2 discard prompt observed");
    assert_resolution_complete(runner.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(
        hand_len(runner.state(), P0),
        p0_hand_before + 1,
        "P0 draws exactly one card for P2's failed threshold"
    );
    assert_eq!(library_len(runner.state(), P0), p0_library_before - 1);
    assert_eq!(hand_len(runner.state(), P1), 1);
    assert_eq!(hand_len(runner.state(), P2), 1);
    assert_eq!(runner.state().objects[&p1_nonland_a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_nonland_b].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_land].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&p2_land].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_nonland_a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_nonland_b].zone, Zone::Hand);
}

/// CR 701.9c + CR 608.2c + CR 608.2e: accepting Library of Leng on both of
/// P1's discarded nonland cards puts them on top of P1's library unrevealed,
/// leaving their characteristics undefined; P1 therefore did not discard two
/// nonland cards this way, so P0 draws one.
#[test]
fn garruk_minus_three_hidden_library_of_leng_discards_draw_once() {
    let (mut runner, garruk, first, second) = leng_fixture();
    let p0_hand_before = hand_len(runner.state(), P0);
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach guard: Library of Leng must open a replacement prompt, got {:?}",
        outcome.final_waiting_for()
    );
    let prompts = answer_library_prompts(&mut runner, true);
    assert_eq!(
        prompts, 2,
        "one Library of Leng prompt is owed per discarded card"
    );
    assert_resolution_complete(runner.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(
        hand_len(runner.state(), P0),
        p0_hand_before + 1,
        "hidden unrevealed nonland discards cannot satisfy the nonland threshold, so P0 draws one"
    );
    assert_eq!(library_len(runner.state(), P0), p0_library_before - 1);
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(
        runner.state().objects[&first].zone,
        Zone::Library,
        "reach guard: first discarded card went to the hidden library"
    );
    assert_eq!(
        runner.state().objects[&second].zone,
        Zone::Library,
        "reach guard: second discarded card went to the hidden library"
    );
    let top_two: Vec<ObjectId> = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P1)
        .expect("P1 exists")
        .library
        .iter()
        .copied()
        .take(2)
        .collect();
    assert!(
        top_two.contains(&first) && top_two.contains(&second),
        "reach guard: both hidden discards sit on top of P1's library: {top_two:?}"
    );
}

/// Paired positive control for the hidden row: declining Library of Leng on
/// both discards puts both nonland cards publicly into P1's graveyard, so P1
/// discarded two nonland cards this way and P0 draws zero.
#[test]
fn garruk_minus_three_declined_library_of_leng_public_discards_draw_zero() {
    let (mut runner, garruk, first, second) = leng_fixture();
    let p0_hand_before = hand_len(runner.state(), P0);
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_three).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach guard: Library of Leng must open a replacement prompt, got {:?}",
        outcome.final_waiting_for()
    );
    let prompts = answer_library_prompts(&mut runner, false);
    assert_eq!(
        prompts, 2,
        "one Library of Leng prompt is owed per discarded card"
    );
    assert_resolution_complete(runner.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(
        hand_len(runner.state(), P0),
        p0_hand_before,
        "two public nonland discards satisfy the threshold, so P0 draws zero"
    );
    assert_eq!(library_len(runner.state(), P0), p0_library_before);
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(
        runner.state().objects[&first].zone,
        Zone::Graveyard,
        "reach guard: first declined discard went to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&second].zone,
        Zone::Graveyard,
        "reach guard: second declined discard went to the graveyard"
    );
}

/// CR 101.4 + CR 608.2c + CR 608.2e + CR 109.5: 3-player interactive −3.
/// Every opponent's discard choice is collected in APNAP order before any card
/// moves or P0 draws. While P2's DiscardChoice is pending after P1 has answered,
/// both hands are still intact and P0 has not drawn; only the one failing
/// opponent (P1: Forest + Grizzly Bears) causes a draw.
#[test]
fn garruk_minus_three_three_player_interactive_collects_both_choices_before_any_discard_or_draw() {
    let mut scenario = garruk_scenario(3);
    let garruk = garruk(&mut scenario);
    let p1_forest = scenario.add_land_to_hand(P1, "Forest").id();
    let p1_grizzly = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p1_hill = scenario.add_card_to_hand(P1, "Hill Giant");
    let p2_forest = scenario.add_land_to_hand(P2, "Forest").id();
    let p2_grizzly = scenario.add_card_to_hand(P2, "Grizzly Bears");
    let p2_hill = scenario.add_card_to_hand(P2, "Hill Giant");
    let mut runner = scenario.build();
    let p0_hand_before = hand_len(runner.state(), P0);
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let first = runner.activate(garruk, minus_three).resolve();
    let WaitingFor::DiscardChoice {
        player,
        cards,
        count,
        ..
    } = first.final_waiting_for().clone()
    else {
        panic!(
            "first pause must be the collector's APNAP discard prompt, got {:?}",
            first.final_waiting_for()
        );
    };
    assert_eq!(player, P1, "APNAP order asks P1 first");
    assert_eq!(count, 2, "each opponent discards two cards");
    assert_eq!(cards.len(), 3, "P1's three-card hand is offered: {cards:?}");
    assert!(
        cards.contains(&p1_forest) && cards.contains(&p1_grizzly) && cards.contains(&p1_hill),
        "P1's offered cards hold the whole hand: {cards:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![p1_forest, p1_grizzly],
        })
        .expect("answering P1's DiscardChoice must succeed");

    let WaitingFor::DiscardChoice {
        player,
        cards,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "after P1 chooses, the collector must prompt P2 before any delivery or draw, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P2, "APNAP order asks P2 second");
    assert_eq!(count, 2, "each opponent discards two cards");
    assert_eq!(cards.len(), 3, "P2's three-card hand is offered: {cards:?}");
    assert!(
        cards.contains(&p2_forest) && cards.contains(&p2_grizzly) && cards.contains(&p2_hill),
        "P2's offered cards hold the whole hand: {cards:?}"
    );

    // Ordering assertions while P2 chooses: no card has moved yet and P0 has
    // not drawn.
    assert_eq!(hand_len(runner.state(), P1), 3, "P1's hand is intact");
    for card in [p1_forest, p1_grizzly, p1_hill] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Hand,
            "P1's chosen cards have not left hand while P2 chooses"
        );
    }
    assert_eq!(hand_len(runner.state(), P2), 3, "P2's hand is intact");
    for card in [p2_forest, p2_grizzly, p2_hill] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Hand,
            "P2's cards stay in hand while P2 chooses"
        );
    }
    for player in [P1, P2] {
        let graveyard_count = runner
            .state()
            .objects
            .values()
            .filter(|object| object.owner == player && object.zone == Zone::Graveyard)
            .count();
        assert_eq!(
            graveyard_count, 0,
            "no opponent card may be delivered to the graveyard before both choices"
        );
    }
    assert_eq!(
        hand_len(runner.state(), P0),
        p0_hand_before,
        "P0 must not have drawn while P2 is still choosing"
    );
    assert_eq!(
        library_len(runner.state(), P0),
        p0_library_before,
        "P0's library must be unchanged while P2 is still choosing"
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![p2_grizzly, p2_hill],
        })
        .expect("answering P2's DiscardChoice must succeed");
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            other => panic!("unexpected waiting state after both choices: {other:?}"),
        }
    }

    assert_resolution_complete(runner.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(
        hand_len(runner.state(), P0),
        p0_hand_before + 1,
        "only P1 failed the threshold, so P0 draws exactly one card"
    );
    assert_eq!(
        library_len(runner.state(), P0),
        p0_library_before - 1,
        "reach guard: P0 drew exactly one card from the library"
    );
    assert_eq!(hand_len(runner.state(), P1), 1);
    assert_eq!(runner.state().objects[&p1_forest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_grizzly].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p1_hill].zone, Zone::Hand);
    assert_eq!(hand_len(runner.state(), P2), 1);
    assert_eq!(runner.state().objects[&p2_forest].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&p2_grizzly].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&p2_hill].zone, Zone::Graveyard);
}

/// CR 101.4 + CR 608.2c + CR 608.2e + CR 109.5 + CR 701.9c: 3-player Library of
/// Leng replacement sequence. P1 holds exactly Grizzly Bears + Hill Giant and
/// controls Library of Leng; P2 holds Forest + two nonlands. P2's DiscardChoice
/// is collected before any delivery or replacement prompt; both Leng prompts
/// declined leave four public nonland cards in graveyards, so P0 draws nothing.
#[test]
fn garruk_minus_three_library_of_leng_three_player_collects_choice_before_replacement_prompts() {
    let mut scenario = garruk_scenario(3);
    let garruk = garruk(&mut scenario);
    let leng = scenario
        .add_artifact_from_oracle(P1, "Library of Leng", LIBRARY_OF_LENG_ORACLE)
        .id();
    let p1_first = scenario.add_card_to_hand(P1, "Grizzly Bears");
    let p1_second = scenario.add_card_to_hand(P1, "Hill Giant");
    let p2_forest = scenario.add_land_to_hand(P2, "Forest").id();
    let p2_nonland_a = scenario.add_card_to_hand(P2, "Grizzly Bears");
    let p2_nonland_b = scenario.add_card_to_hand(P2, "Hill Giant");
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&leng].zone,
        Zone::Battlefield,
        "reach guard: P1 controls Library of Leng"
    );
    let p0_hand_before = hand_len(runner.state(), P0);
    let p0_library_before = library_len(runner.state(), P0);
    let minus_three = minus_three_index(&runner, garruk);

    let first = runner.activate(garruk, minus_three).resolve();
    let WaitingFor::DiscardChoice {
        player,
        cards,
        count,
        ..
    } = first.final_waiting_for().clone()
    else {
        panic!(
            "P2's discard choice must be collected before any replacement prompt, got {:?}",
            first.final_waiting_for()
        );
    };
    assert_eq!(
        player, P2,
        "P1's two-card hand is a forced discard; P2 chooses"
    );
    assert_eq!(count, 2, "each opponent discards two cards");
    assert_eq!(cards.len(), 3, "P2's three-card hand is offered: {cards:?}");
    assert!(
        cards.contains(&p2_forest)
            && cards.contains(&p2_nonland_a)
            && cards.contains(&p2_nonland_b),
        "P2's offered cards hold the whole hand: {cards:?}"
    );

    // While P2 chooses, nothing has been delivered and no replacement prompt has
    // opened for P1's cards.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "P2's DiscardChoice is the active prompt before delivery, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(hand_len(runner.state(), P1), 2, "P1's hand is intact");
    for card in [p1_first, p1_second] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Hand,
            "P1's cards have not been delivered while P2 chooses"
        );
    }
    assert_eq!(hand_len(runner.state(), P2), 3, "P2's hand is intact");
    for card in [p2_forest, p2_nonland_a, p2_nonland_b] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Hand,
            "P2's cards stay in hand while P2 chooses"
        );
    }
    for player in [P1, P2] {
        let graveyard_count = runner
            .state()
            .objects
            .values()
            .filter(|object| object.owner == player && object.zone == Zone::Graveyard)
            .count();
        assert_eq!(
            graveyard_count, 0,
            "no opponent card may reach a graveyard before P2's choice and delivery"
        );
    }
    assert_eq!(hand_len(runner.state(), P0), p0_hand_before);
    assert_eq!(library_len(runner.state(), P0), p0_library_before);

    runner
        .act(GameAction::SelectCards {
            cards: vec![p2_nonland_a, p2_nonland_b],
        })
        .expect("answering P2's DiscardChoice must succeed");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "after P2's choice the delivery pauses at P1's Library of Leng replacement, got {:?}",
        runner.state().waiting_for
    );
    let prompts = answer_library_prompts(&mut runner, false);
    assert_eq!(
        prompts, 2,
        "one Library of Leng prompt is owed per discarded P1 card"
    );

    assert_resolution_complete(runner.state());
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(
        hand_len(runner.state(), P0),
        p0_hand_before,
        "four public nonland discards satisfy the threshold, so P0 draws zero"
    );
    assert_eq!(
        library_len(runner.state(), P0),
        p0_library_before,
        "reach guard: P0's library is unchanged"
    );
    assert_eq!(hand_len(runner.state(), P1), 0);
    assert_eq!(hand_len(runner.state(), P2), 1);
    assert_eq!(
        runner.state().objects[&p2_forest].zone,
        Zone::Hand,
        "P2 kept the land"
    );
    for (label, card) in [
        ("P1 first nonland", p1_first),
        ("P1 second nonland", p1_second),
        ("P2 first nonland", p2_nonland_a),
        ("P2 second nonland", p2_nonland_b),
    ] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Graveyard,
            "reach guard: {label} was discarded publicly to the graveyard"
        );
    }
}

/// CR 109.5 + CR 608.2c + CR 608.2e + CR 701.21a + CR 700.4 + CR 614.1a:
/// Garruk's −2 with one creature each (auto sacrifice, no prompt). P0's own
/// sacrificed creature goes to the graveyard; P1's sacrificed creature is
/// exiled by Garruk's "if a creature an opponent controls would die, exile it
/// instead" replacement. P0 sacrificed, so P0 creates one 4/4 green Beast
/// creature token with trample.
#[test]
fn garruk_minus_two_both_sacrifice_creates_beast_token() {
    let mut scenario = garruk_scenario(2);
    let garruk = garruk(&mut scenario);
    let p0_bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p1_giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    let minus_two = minus_two_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_two).resolve();
    assert_resolution_complete(outcome.state());
    assert_eq!(
        loyalty(&runner, garruk),
        Some(3),
        "reach guard: paying the −2 loyalty cost took Garruk from 5 to 3"
    );
    assert_eq!(
        runner.state().objects[&p0_bears].zone,
        Zone::Graveyard,
        "P0's own sacrificed creature is not an opponent's, so it goes to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&p1_giant].zone,
        Zone::Exile,
        "Garruk's replacement exiles a creature an opponent controls that would die"
    );
    let tokens = beast_tokens(runner.state(), P0);
    assert_eq!(
        tokens.len(),
        1,
        "P0 sacrificed a creature this way, so exactly one Beast token is created: {tokens:?}"
    );
    assert_beast_token(runner.state(), tokens[0]);
    assert_no_beast_token(runner.state(), P1);
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.is_token)
            .count(),
        1,
        "no extra tokens are created"
    );
}

/// CR 101.4 + CR 608.2e + CR 701.21a + CR 700.4 + CR 614.1a: Garruk's −2 with
/// two creatures each drives interactive `EffectZoneChoice` prompts in APNAP
/// order (P0 then P1), offering only the chooser's own creatures; the chosen
/// creatures are sacrificed (P0's to the graveyard, P1's exiled by Garruk's
/// replacement) and the unchosen creatures remain on the battlefield.
#[test]
fn garruk_minus_two_multiple_creatures_prompts_apnap_and_sacrifices_chosen() {
    let mut scenario = garruk_scenario(2);
    let garruk = garruk(&mut scenario);
    let p0_bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p0_giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let p1_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p1_giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    let minus_two = minus_two_index(&runner, garruk);

    let first = runner.activate(garruk, minus_two).resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        effect_kind,
        ..
    } = first.final_waiting_for().clone()
    else {
        panic!(
            "−2 with two creatures must prompt P0 for a sacrifice, got {:?}",
            first.final_waiting_for()
        );
    };
    assert_eq!(player, P0, "APNAP order: active player P0 chooses first");
    assert_eq!(count, 1, "each player sacrifices one creature");
    assert_eq!(effect_kind, EffectKind::Sacrifice);
    assert_eq!(
        cards.len(),
        2,
        "only P0's two creatures are offered: {cards:?}"
    );
    assert!(
        cards.contains(&p0_bears) && cards.contains(&p0_giant),
        "P0's offered cards are P0's creatures: {cards:?}"
    );
    assert_eq!(runner.state().objects[&p0_bears].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p0_giant].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p1_bears].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p1_giant].zone, Zone::Battlefield);
    assert_no_beast_token(runner.state(), P0);
    runner
        .act(GameAction::SelectCards {
            cards: vec![p0_bears],
        })
        .expect("answering P0's EffectZoneChoice must succeed");

    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        effect_kind,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "after P0 chooses, −2 must prompt P1 for a sacrifice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "APNAP order: P1 chooses second");
    assert_eq!(count, 1, "each player sacrifices one creature");
    assert_eq!(effect_kind, EffectKind::Sacrifice);
    assert_eq!(
        cards.len(),
        2,
        "only P1's two creatures are offered: {cards:?}"
    );
    assert!(
        cards.contains(&p1_bears) && cards.contains(&p1_giant),
        "P1's offered cards are P1's creatures: {cards:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![p1_giant],
        })
        .expect("answering P1's EffectZoneChoice must succeed");

    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            other => panic!("unexpected waiting state after both sacrifices: {other:?}"),
        }
    }

    assert_resolution_complete(runner.state());
    assert_eq!(loyalty(&runner, garruk), Some(3));
    assert_eq!(
        runner.state().objects[&p0_bears].zone,
        Zone::Graveyard,
        "chosen P0 creature is sacrificed to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&p1_giant].zone,
        Zone::Exile,
        "chosen P1 creature is exiled by Garruk's replacement"
    );
    assert_eq!(
        runner.state().objects[&p0_giant].zone,
        Zone::Battlefield,
        "unchosen P0 creature remains on the battlefield"
    );
    assert_eq!(
        runner.state().objects[&p1_bears].zone,
        Zone::Battlefield,
        "unchosen P1 creature remains on the battlefield"
    );
    let tokens = beast_tokens(runner.state(), P0);
    assert_eq!(
        tokens.len(),
        1,
        "P0 sacrificed a creature this way, so exactly one Beast token is created"
    );
    assert_beast_token(runner.state(), tokens[0]);
    assert_no_beast_token(runner.state(), P1);
}

/// CR 109.5 + CR 608.2c + CR 700.4 + CR 614.1a: hostile cross-player sacrifice.
/// P0 controls no creature and P1 controls one. P1's creature is exiled (reach
/// guard: the −2 sacrifice instruction ran for P1 and Garruk's replacement
/// exiled it), but P0 did not sacrifice a creature this way, so no Beast token
/// is created.
#[test]
fn garruk_minus_two_no_creature_sacrificed_creates_no_token() {
    let mut scenario = garruk_scenario(2);
    let garruk = garruk(&mut scenario);
    let p1_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let minus_two = minus_two_index(&runner, garruk);

    let outcome = runner.activate(garruk, minus_two).resolve();
    assert_resolution_complete(outcome.state());
    assert_eq!(
        loyalty(&runner, garruk),
        Some(3),
        "reach guard: paying the −2 loyalty cost took Garruk from 5 to 3"
    );
    assert_eq!(
        runner.state().objects[&p1_bears].zone,
        Zone::Exile,
        "reach guard: P1's sacrificed creature was exiled by Garruk's replacement"
    );
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.owner == P0 && object.zone == Zone::Graveyard)
            .count(),
        0,
        "P0 controlled no creature and sacrificed nothing"
    );
    assert_no_beast_token(runner.state(), P0);
    assert_no_beast_token(runner.state(), P1);
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.is_token)
            .count(),
        0,
        "no token is created when P0 did not sacrifice a creature"
    );
}
