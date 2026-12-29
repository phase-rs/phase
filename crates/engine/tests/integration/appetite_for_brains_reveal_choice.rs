//! Appetite for Brains, Transgress the Mind and Pelakka Predation: "You choose a card from it with
//! mana value N or greater".
//!
//! CR 202.3 + CR 608.2d: the restriction qualifies the card being chosen, so the caster is offered
//! exactly the cards in the revealed hand that meet the bound, and may not choose another. The
//! chosen card is the "that card" the rest of the spell exiles or discards.
//!
//! Sly Spy shares the wording but its restriction ("with the longest name") is not implemented, so
//! its choice and the discard that depends on it must not run.

use std::collections::HashSet;

use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_coverage;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// Verbatim Oracle text (MTGJSON 5.3.0+20261224).
const APPETITE_FOR_BRAINS: &str = "Target opponent reveals their hand. You choose a card from it with mana value 4 or greater and exile that card.";
const TRANSGRESS_THE_MIND: &str = "Devoid (This card has no color.)\nTarget player reveals their hand. You choose a card from it with mana value 3 or greater and exile that card.";
/// Front face of Pelakka Predation // Pelakka Caverns.
const PELAKKA_PREDATION: &str = "Target opponent reveals their hand. You choose a card from it with mana value 3 or greater. That player discards that card.";
const SLY_SPY: &str = "Whenever this creature deals combat damage to a player, that player reveals their hand. You choose a card from it with the longest name. That player discards that card.";
const TIDINGS: &str = "Draw four cards.";
const MIND_SPRING: &str = "Draw X cards.";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// Tidings {3}{U}{U}: mana value 5.
fn tidings(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P1, "Tidings", false, TIDINGS)
        .with_mana_cost(cost(3, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id()
}

/// Hill Giant {3}{R}: mana value 4.
fn hill_giant(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P1, "Hill Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .with_mana_cost(cost(3, &[ManaCostShard::Red]))
        .id()
}

/// Gray Ogre {2}{R}: mana value 3.
fn gray_ogre(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P1, "Gray Ogre", 2, 2)
        .with_subtypes(vec!["Ogre"])
        .with_mana_cost(cost(2, &[ManaCostShard::Red]))
        .id()
}

/// Mind Spring {X}{U}{U}: mana value 2 in a hand, where X is 0 (CR 202.3e).
fn mind_spring(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P1, "Mind Spring", false, MIND_SPRING)
        .with_mana_cost(cost(
            0,
            &[ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Blue],
        ))
        .id()
}

/// Swamp: no mana cost, mana value 0.
fn swamp(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_land_to_hand(P1, "Swamp")
        .as_basic()
        .with_subtypes(vec!["Swamp"])
        .id()
}

/// P1's hand with one card at each mana value the bounds have to separate.
struct OpposingHand {
    tidings: ObjectId,
    hill_giant: ObjectId,
    gray_ogre: ObjectId,
    mind_spring: ObjectId,
    swamp: ObjectId,
}

impl OpposingHand {
    fn deal(scenario: &mut GameScenario) -> Self {
        Self {
            tidings: tidings(scenario),
            hill_giant: hill_giant(scenario),
            gray_ogre: gray_ogre(scenario),
            mind_spring: mind_spring(scenario),
            swamp: swamp(scenario),
        }
    }
}

/// P0's sorcery with its printed cost, and exactly the black mana that pays for it.
fn add_sorcery(scenario: &mut GameScenario, name: &str, oracle: &str, generic: u32) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        (0..=generic)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(cost(generic, &[ManaCostShard::Black]))
        .id()
}

fn main_phase_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn cast_at_opponent(runner: &mut GameRunner, spell: ObjectId) -> CastOutcome {
    runner.cast(spell).target_player(P1).resolve()
}

/// The caster holds a mandatory choice among exactly `expected`.
fn assert_offered(runner: &GameRunner, expected: &[ObjectId]) {
    let WaitingFor::RevealChoice {
        player,
        cards,
        optional,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a RevealChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "the caster chooses");
    assert!(!*optional, "the choice is mandatory");
    assert_eq!(cards.len(), expected.len(), "offered cards: {cards:?}");
    assert_eq!(
        cards.iter().copied().collect::<HashSet<_>>(),
        expected.iter().copied().collect::<HashSet<_>>()
    );
}

fn choose(runner: &mut GameRunner, card: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("an offered card is a legal choice");
    runner.advance_until_stack_empty();
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must finish, got {:?}",
        runner.state().waiting_for
    );
}

fn assert_in_zone(runner: &GameRunner, cards: &[ObjectId], zone: Zone) {
    for card in cards {
        let object = &runner.state().objects[card];
        assert_eq!(object.zone, zone, "{}", object.name);
    }
}

/// The cards of P1's hand that were revealed.
fn revealed_from_opponent(events: &[GameEvent]) -> HashSet<ObjectId> {
    events
        .iter()
        .find_map(|event| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } if *player == P1 => Some(card_ids.iter().copied().collect()),
            _ => None,
        })
        .expect("the opponent's hand is revealed")
}

#[test]
fn appetite_for_brains_offers_only_mana_value_four_or_greater_and_exiles_the_choice() {
    let mut scenario = main_phase_scenario();
    let appetite = add_sorcery(&mut scenario, "Appetite for Brains", APPETITE_FOR_BRAINS, 0);
    let hand = OpposingHand::deal(&mut scenario);
    let mut runner = scenario.build();

    cast_at_opponent(&mut runner, appetite);
    assert_offered(&runner, &[hand.tidings, hand.hill_giant]);

    // CR 608.2d: a card that doesn't meet the bound can't be chosen.
    let prompt = runner.state().waiting_for.clone();
    assert!(runner
        .act(GameAction::SelectCards {
            cards: vec![hand.gray_ogre],
        })
        .is_err());
    assert_eq!(runner.state().waiting_for, prompt);

    choose(&mut runner, hand.hill_giant);
    assert_finished(&runner);
    assert_in_zone(&runner, &[hand.hill_giant], Zone::Exile);
    assert_in_zone(
        &runner,
        &[hand.tidings, hand.gray_ogre, hand.mind_spring, hand.swamp],
        Zone::Hand,
    );
    assert_in_zone(&runner, &[appetite], Zone::Graveyard);
}

/// CR 609.3: with no card that meets the bound, the hand is still revealed and nothing is exiled.
#[test]
fn appetite_for_brains_with_no_eligible_card_exiles_nothing_and_asks_nothing() {
    let mut scenario = main_phase_scenario();
    let appetite = add_sorcery(&mut scenario, "Appetite for Brains", APPETITE_FOR_BRAINS, 0);
    let hand = [
        gray_ogre(&mut scenario),
        mind_spring(&mut scenario),
        swamp(&mut scenario),
    ];
    let mut runner = scenario.build();

    let outcome = cast_at_opponent(&mut runner, appetite);
    assert_eq!(
        revealed_from_opponent(outcome.events()),
        HashSet::from(hand)
    );

    assert_finished(&runner);
    assert_in_zone(&runner, &hand, Zone::Hand);
    assert!(runner.state().exile.is_empty());
    assert_in_zone(&runner, &[appetite], Zone::Graveyard);
}

#[test]
fn transgress_the_mind_offers_mana_value_three_or_greater() {
    let mut scenario = main_phase_scenario();
    let transgress = add_sorcery(&mut scenario, "Transgress the Mind", TRANSGRESS_THE_MIND, 1);
    let hand = OpposingHand::deal(&mut scenario);
    let mut runner = scenario.build();

    cast_at_opponent(&mut runner, transgress);
    assert_offered(&runner, &[hand.tidings, hand.hill_giant, hand.gray_ogre]);

    choose(&mut runner, hand.gray_ogre);
    assert_finished(&runner);
    assert_in_zone(&runner, &[hand.gray_ogre], Zone::Exile);
    assert_in_zone(
        &runner,
        &[hand.tidings, hand.hill_giant, hand.mind_spring, hand.swamp],
        Zone::Hand,
    );
}

/// CR 701.9a + CR 701.9b: the caster chooses, and the chosen card moves from its owner's hand to their graveyard.
#[test]
fn pelakka_predation_discards_the_chosen_card() {
    let mut scenario = main_phase_scenario();
    let predation = add_sorcery(&mut scenario, "Pelakka Predation", PELAKKA_PREDATION, 2);
    let hand = OpposingHand::deal(&mut scenario);
    let mut runner = scenario.build();

    cast_at_opponent(&mut runner, predation);
    assert_offered(&runner, &[hand.tidings, hand.hill_giant, hand.gray_ogre]);

    choose(&mut runner, hand.gray_ogre);
    assert_finished(&runner);
    assert_in_zone(&runner, &[hand.gray_ogre], Zone::Graveyard);
    assert!(runner.state().players[1]
        .graveyard
        .contains(&hand.gray_ogre));
    assert!(runner.state().exile.is_empty());
    assert_in_zone(
        &runner,
        &[hand.tidings, hand.hill_giant, hand.mind_spring, hand.swamp],
        Zone::Hand,
    );
}

/// CR 608.2d: with Hill Giant and Swamp in hand, Swamp doesn't have the longest name and can't be
/// chosen. The restriction isn't implemented, so nothing may be chosen, and "that card"
/// (CR 608.2c) names nothing to discard, from either hand. P0 holds exactly one card because a
/// discard with no chosen card would fall back to Sly Spy's controller and take a one-card hand
/// without a prompt.
#[test]
fn sly_spy_reveals_the_hand_but_offers_and_discards_nothing() {
    for holds_hill_giant in [true, false] {
        let mut scenario = main_phase_scenario();
        let spy = scenario
            .add_creature_from_oracle(P0, "Sly Spy", 2, 2, SLY_SPY)
            .with_subtypes(vec!["Human", "Spy"])
            .with_mana_cost(cost(2, &[ManaCostShard::Black]))
            .id();
        let swamp = swamp(&mut scenario);
        let mut hand = vec![swamp];
        if holds_hill_giant {
            hand.push(hill_giant(&mut scenario));
        }
        let controllers_card = scenario
            .add_creature_to_hand(P0, "Gray Ogre", 2, 2)
            .with_subtypes(vec!["Ogre"])
            .with_mana_cost(cost(2, &[ManaCostShard::Red]))
            .id();
        let mut runner = scenario.build();

        runner.advance_to_combat();
        runner
            .declare_attackers(&[(spy, AttackTarget::Player(P1))])
            .expect("Sly Spy can attack");
        // Drives until combat ends or a player must choose something.
        let outcome = runner.combat_damage();

        // CR 510.2 + CR 510.3a: the damage was dealt, and its trigger revealed the hand.
        assert_eq!(outcome.life_delta(P1), -2);
        assert_eq!(
            revealed_from_opponent(outcome.events()),
            hand.iter().copied().collect::<HashSet<_>>()
        );

        // No prompt opened: neither a RevealChoice nor a DiscardChoice.
        assert_finished(&runner);
        assert!(runner
            .act(GameAction::SelectCards { cards: vec![swamp] })
            .is_err());
        assert_in_zone(&runner, &hand, Zone::Hand);
        assert_in_zone(&runner, &[controllers_card], Zone::Hand);
        assert!(runner
            .state()
            .players
            .iter()
            .all(|player| player.graveyard.is_empty()));
        assert!(runner.state().exile.is_empty());
    }
}

/// None of these cards is misparsed: the first three are repaired, and Sly Spy's unread
/// restriction is an explicit gap.
#[test]
fn reveal_choice_cards_have_no_stale_misparse_row() {
    let misparses = ConfirmedMisparses::committed();
    let marked: Vec<_> = [
        "appetite for brains",
        "transgress the mind",
        "pelakka predation",
        "sly spy",
    ]
    .into_iter()
    .filter(|key| misparses.get(key).is_some())
    .collect();
    assert!(
        marked.is_empty(),
        "stale confirmed-misparse marks: {marked:?}"
    );
}

/// Sly Spy stays reported as unsupported, naming the restriction that is not implemented.
#[test]
fn sly_spy_unread_restriction_is_a_visible_coverage_gap() {
    let card: AtomicCard = serde_json::from_value(serde_json::json!({
        "name": "Sly Spy",
        "manaCost": "{2}{B}",
        "colors": ["B"],
        "colorIdentity": ["B"],
        "power": "2",
        "toughness": "2",
        "text": SLY_SPY,
        "layout": "normal",
        "type": "Creature — Human Spy",
        "types": ["Creature"],
        "subtypes": ["Human", "Spy"],
        "supertypes": [],
        "keywords": [],
        "manaValue": 3.0,
        "identifiers": { "scryfallOracleId": "aea37cab-79c7-44c9-b2fa-f505df267425" },
    }))
    .unwrap();
    let mut face = build_oracle_face(&card, None);
    ConfirmedMisparses::committed().stamp_all([("sly spy", &mut face)]);
    let gaps: Vec<_> = card_face_coverage(&face)
        .gaps
        .into_iter()
        .map(|gap| (gap.handler, gap.source_text.unwrap_or_default()))
        .collect();
    assert_eq!(
        gaps,
        [
            (
                "Effect:reveal_choice_card_filter".to_string(),
                "You choose a card from it with the longest name".to_string()
            ),
            (
                "Effect:unbound_reveal_choice".to_string(),
                "That player discards that card".to_string()
            ),
        ]
    );
}
