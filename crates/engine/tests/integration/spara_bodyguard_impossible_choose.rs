//! CR 608.2d: "you may choose a creature card in your hand" is offered only when
//! the hand holds a creature card, and with none it is declined, so Spara's
//! Bodyguard's "Otherwise" instruction runs.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;

const SPARAS_BODYGUARD: &str = "When Spara's Bodyguard enters the battlefield, you may choose a creature card in your hand. If you do, it perpetually gains \"This creature enters the battlefield with an additional shield counter on it.\" Otherwise, put a shield counter on Spara's Bodyguard. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)\nAt the beginning of each combat, Spara's Bodyguard gets +1/+1 until end of turn for each shield counter among other creatures you control.";

/// Casts Spara's Bodyguard and answers every prompt, accepting any offer.
/// Returns whether the "you may" was offered and the shield counters it ends with.
fn cast_bodyguard(creature_in_hand: bool) -> (bool, u32) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for color in [ManaColor::Green, ManaColor::White, ManaColor::Blue] {
        scenario.add_basic_land(P0, color);
    }
    let bodyguard = scenario
        .add_creature_to_hand_from_oracle(P0, "Spara's Bodyguard", 3, 3, SPARAS_BODYGUARD)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![
                ManaCostShard::Green,
                ManaCostShard::White,
                ManaCostShard::Blue,
            ],
        })
        .id();
    scenario.add_land_to_hand(P0, "Plains");
    let bear = creature_in_hand.then(|| scenario.add_creature_to_hand(P0, "Bear", 2, 2).id());
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&bodyguard].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bodyguard,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Spara's Bodyguard");

    let mut offered = false;
    let mut picked = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                offered = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the offer");
            }
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                assert_eq!(player, P0);
                assert_eq!(cards, Vec::from_iter(bear), "only the creature card");
                picked = true;
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("choose the creature card");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert_eq!(picked, creature_in_hand);
    let shields = runner.state().objects[&bodyguard]
        .counters(Reader::Outside)
        .get(&CounterType::Shield)
        .copied()
        .unwrap_or(0);
    (offered, shields)
}

#[test]
fn no_creature_card_means_no_offer_and_a_shield_counter() {
    assert_eq!(cast_bodyguard(false), (false, 1));
}

#[test]
fn a_creature_card_in_hand_is_offered_and_chosen() {
    assert_eq!(cast_bodyguard(true), (true, 0));
}
