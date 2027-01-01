//! CR 701.20a + CR 608.2c: Erratic Explosion — "Choose any target. Reveal cards
//! from the top of your library until you reveal a nonland card. Erratic
//! Explosion deals damage equal to that card's mana value to that permanent or
//! player. Put the revealed cards on the bottom of your library in any order."
//!
//! The revealed nonland card is NOT put into a hand: damage is dealt first, then
//! every revealed card is arranged onto the library bottom in the order chosen.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ERRATIC_EXPLOSION: &str = "Choose any target. Reveal cards from the top of your library until you reveal a nonland card. Erratic Explosion deals damage equal to that card's mana value to that permanent or player. Put the revealed cards on the bottom of your library in any order.";

#[test]
fn damage_is_dealt_then_the_revealed_cards_are_arranged_and_none_goes_to_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Erratic Explosion", false, ERRATIC_EXPLOSION)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let deep = scenario.add_card_to_library_top(P0, "Deep Card");
    let hit = scenario
        .add_spell_to_library_top(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let land2 = scenario
        .add_spell_to_library_top(P0, "Island", false)
        .as_land()
        .id();
    let land1 = scenario
        .add_spell_to_library_top(P0, "Forest", false)
        .as_land()
        .id();
    let mut runner = scenario.build();
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    let life_before = runner.state().players[P1.0 as usize].life;

    let mut committed = runner.cast(spell).target_player(P1).commit();
    committed.act(GameAction::PassPriority).unwrap();
    committed.act(GameAction::PassPriority).unwrap();

    let WaitingFor::EffectZoneChoice { cards, .. } = committed.state().waiting_for.clone() else {
        panic!(
            "expected the any-order prompt for the three revealed cards, got {:?}",
            committed.state().waiting_for
        );
    };
    assert_eq!(
        cards
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        [land1, land2, hit].into_iter().collect(),
        "every revealed card is offered for arrangement"
    );
    // Damage happened before the arrangement was asked for.
    assert_eq!(
        committed.state().players[P1.0 as usize].life,
        life_before - 3,
        "damage equals the revealed card's mana value"
    );

    let submitted = vec![hit, land1, land2];
    committed
        .act(GameAction::SelectCards {
            cards: submitted.clone(),
        })
        .expect("the arrangement is accepted");

    let state = committed.state();
    assert_eq!(
        state.players[P0.0 as usize].hand.len(),
        hand_before - 1,
        "only the cast spell left the hand; no revealed card entered it"
    );
    let library: Vec<ObjectId> = state.players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    let mut expected = vec![deep];
    expected.extend(submitted);
    assert_eq!(library, expected, "the bottom follows the submitted order");
}

const EXPLOSIVE_REVELATION: &str = "Choose any target. Reveal cards from the top of your library until you reveal a nonland card. Explosive Revelation deals damage equal to that card's mana value to that permanent or player. Put the nonland card into your hand and the rest on the bottom of your library in any order.";
const RIDDLE_OF_LIGHTNING: &str = "Choose any target. Scry 3, then reveal the top card of your library. Riddle of Lightning deals damage equal to that card's mana value to that permanent or player.";

/// Casts `name` at a P1 1/10 creature and resolves it. `library` stacks P0's
/// library and returns the card the test reads afterwards. Returns the runner,
/// the creature, that card, the spell and every damage event's target.
fn cast_at_creature(
    name: &str,
    text: &str,
    library: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, Vec<TargetRef>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    // Mana value 2, so reading the target instead of the revealed card shows.
    let creature = scenario
        .add_creature(P1, "Target", 1, 10)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let card = library(&mut scenario);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is accepted");
    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "{name}: expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1, "{name}");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(creature)],
        })
        .expect("the creature is a legal target");

    let mut damaged = Vec::new();
    for _ in 0..16 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return (runner, creature, card, spell, damaged);
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::ScryChoice { cards, .. } | WaitingFor::EffectZoneChoice { cards, .. } => {
                GameAction::SelectCards { cards }
            }
            other => panic!("{name}: unexpected prompt {other:?}"),
        };
        for event in runner.act(action).expect("the action is accepted").events {
            if let GameEvent::DamageDealt { target, .. } = event {
                damaged.push(target);
            }
        }
    }
    panic!("{name}: the spell did not resolve");
}

/// A mana value 3 nonland card above two lands.
fn three_drop_on_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Forest", false)
        .as_land();
    scenario
        .add_spell_to_library_top(P0, "Island", false)
        .as_land();
    scenario
        .add_spell_to_library_top(P0, "Three Drop", false)
        .with_mana_cost(ManaCost::generic(3))
        .id()
}

/// CR 608.2c: the damage goes to the chosen target, not to the revealed card
/// that the same instruction reads for its mana value.
#[test]
fn the_revealed_card_sets_the_damage_to_the_chosen_creature() {
    for (name, text) in [
        ("Erratic Explosion", ERRATIC_EXPLOSION),
        ("Explosive Revelation", EXPLOSIVE_REVELATION),
        ("Riddle of Lightning", RIDDLE_OF_LIGHTNING),
    ] {
        let (runner, creature, hit, _, damaged) = cast_at_creature(name, text, three_drop_on_top);
        assert_eq!(damaged, vec![TargetRef::Object(creature)], "{name}");
        assert_eq!(
            runner.state().objects[&creature].damage_marked(Reader::Outside),
            3,
            "{name}"
        );
        if name == "Explosive Revelation" {
            assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
        }
    }
}

#[test]
fn a_library_of_lands_deals_no_damage() {
    let (runner, creature, _, spell, damaged) =
        cast_at_creature("Erratic Explosion", ERRATIC_EXPLOSION, |scenario| {
            scenario
                .add_spell_to_library_top(P0, "Forest", false)
                .as_land()
                .id()
        });
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(damaged, vec![]);
    assert_eq!(
        runner.state().objects[&creature].damage_marked(Reader::Outside),
        0
    );
}
