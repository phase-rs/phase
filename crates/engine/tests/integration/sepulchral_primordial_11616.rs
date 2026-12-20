//! Sepulchral Primordial: "for each opponent, you may put up to one target
//! creature card from that player's graveyard onto the battlefield under your
//! control" offers one graveyard target slot per opponent in multiplayer.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);
const SEPULCHRAL: &str = "Intimidate (This creature can't be blocked except by artifact creatures and/or creatures that share a color with it.)\nWhen this creature enters, for each opponent, you may put up to one target creature card from that player's graveyard onto the battlefield under your control.";

/// CR 115.1d: the trigger's targets are chosen as it is put on the stack. There
/// is one for each opponent, so the controller can reanimate one creature from
/// every opponent's graveyard.
#[test]
fn sepulchral_primordial_offers_a_graveyard_target_per_opponent() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let primordial = scenario
        .add_creature_to_hand_from_oracle(P0, "Sepulchral Primordial", 5, 4, SEPULCHRAL)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let p1_creature = scenario.add_creature_to_graveyard(P1, "P1 Bear", 2, 2).id();
    let p2_creature = scenario.add_creature_to_graveyard(P2, "P2 Bear", 2, 2).id();

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&primordial].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: primordial,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast Sepulchral Primordial");

    // Resolve the creature spell; the ETB trigger's targets are then chosen as it
    // is put on the stack (CR 115.1d / CR 603.3d).
    let mut expected_creatures = vec![p1_creature, p2_creature].into_iter();
    let mut prompts = 0;
    let mut steps = 0;
    while prompts < 2 {
        steps += 1;
        assert!(steps <= 16, "target prompts never appeared");
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                assert_eq!(player, P0, "the controller announces every target");
                let slot = &target_slots[selection.current_slot];
                assert!(slot.optional, "\"up to one\" target must be skippable");
                let expected = expected_creatures.next().expect("at most two prompts");
                assert_eq!(
                    selection.current_legal_targets,
                    vec![TargetRef::Object(expected)],
                    "each prompt offers only that opponent's graveyard creature"
                );
                // Nothing has been returned while targets are still being chosen.
                for id in [p1_creature, p2_creature] {
                    assert_eq!(
                        runner.state().objects[&id].zone,
                        engine::types::zones::Zone::Graveyard
                    );
                }
                prompts += 1;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(expected)),
                    })
                    .expect("legal graveyard target");
            }
            WaitingFor::Priority { .. } if prompts == 0 => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before targets chosen: {other:?}"),
        }
    }

    // Resolve the trigger: accept each optional return, fail on anything else.
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept optional return");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving trigger: {other:?}"),
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "trigger fully resolved: {:?}",
        runner.state().waiting_for
    );
    for id in [p1_creature, p2_creature] {
        let obj = &runner.state().objects[&id];
        assert_eq!(obj.zone, engine::types::zones::Zone::Battlefield);
        assert_eq!(obj.controller, P0);
    }
}
