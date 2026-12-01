//! CR 704.3 + CR 614.4: co-dying replacement sources remain until all consultations settle.
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
const ETCHING: &str = "Haste\nIf a creature dealt damage this turn by a source you controlled would die, exile it instead.";
const SAMURAI: &str = "Bushido 1 (Whenever this creature blocks or becomes blocked, it gets +1/+1 until end of turn.)\nIf a permanent would be put into a graveyard, exile it instead.";
const KALITAS: &str = "Lifelink\nIf a nontoken creature an opponent controls would die, instead exile that card and create a 2/2 black Zombie creature token.\n{2}{B}, Sacrifice another Vampire or Zombie: Put two +1/+1 counters on Kalitas.";
const PYROCLASM: &str = "Pyroclasm deals 2 damage to each creature.";
const ELECTRICKERY: &str = "Electrickery deals 1 damage to target creature you don't control.\nOverload {1}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
const MAGMA_SPRAY: &str = "Magma Spray deals 2 damage to target creature. If that creature would die this turn, exile it instead.";
fn finish(runner: &mut GameRunner) {
    for _ in 0..32 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::ReplacementDecisionOrder { objects, .. } => GameAction::SelectCards {
                cards: vec![objects[0]],
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected {other:?}"),
        };
        runner.act(action).unwrap();
    }
    panic!("population did not settle");
}
#[test]
fn sba_simultaneous_deaths_consult_every_co_dying_replacement() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let etching = s
        .add_creature_from_oracle(P0, "Etching of Kumano", 2, 2, ETCHING)
        .id();
    let samurai = s
        .add_creature_from_oracle(P1, "Samurai of the Pale Curtain", 2, 2, SAMURAI)
        .id();
    let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let pyroclasm = s
        .add_spell_to_hand_from_oracle(P0, "Pyroclasm", false, PYROCLASM)
        .id();
    let mut runner = s.build();
    for id in [etching, samurai] {
        assert!(!runner.state().objects[&id]
            .replacement_definitions
            .is_empty());
    }
    let paused = runner.cast(pyroclasm).resolve();
    let WaitingFor::ReplacementChoice { player, .. } = paused.final_waiting_for() else {
        panic!("death must pause");
    };
    assert_eq!(*player, P0);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    for id in [etching, samurai, bears] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    finish(&mut runner);
    for id in [etching, samurai, bears] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert!(runner.state().resolution_stack.is_empty());
}
#[test]
fn consumed_one_shot_approval_does_not_deliver_etching_before_the_bears_choice() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let etching = s
        .add_creature_from_oracle(P1, "Etching of Kumano", 2, 2, ETCHING)
        .id();
    let giant = s.add_creature(P1, "Hill Giant", 3, 3).id();
    let kalitas = s
        .add_creature_from_oracle(P1, "Kalitas, Traitor of Ghet", 3, 4, KALITAS)
        .id();
    let bears = [
        s.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        s.add_creature(P0, "Grizzly Bears", 2, 2).id(),
    ];
    let electrickery = s
        .add_spell_to_hand(P1, "Electrickery", true)
        .from_oracle_text_with_keywords(&["Overload"], ELECTRICKERY)
        .id();
    let spray = s
        .add_spell_to_hand_from_oracle(P0, "Magma Spray", true, MAGMA_SPRAY)
        .id();
    let pyroclasm = s
        .add_spell_to_hand_from_oracle(P0, "Pyroclasm", false, PYROCLASM)
        .id();
    let mut runner = s.build();
    for id in [etching, kalitas] {
        assert!(!runner.state().objects[&id]
            .replacement_definitions
            .is_empty());
    }
    for _ in 0..2 {
        runner.state_mut().players[1].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .cast(electrickery)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    for id in bears {
        assert_eq!(runner.state().objects[&id].damage_marked, 1);
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.cast(spray).target_object(giant).resolve();
    assert!(runner.state().objects[&giant]
        .replacement_definitions
        .as_slice()
        .iter()
        .any(|r| r.consume_on_apply && !r.is_consumed));
    runner.cast(pyroclasm).resolve();
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().objects[&giant]
        .replacement_definitions
        .as_slice()
        .iter()
        .any(|r| r.consume_on_apply && r.is_consumed));
    let mut choices = 0;
    for _ in 0..32 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementDecisionOrder { objects, .. } => {
                assert_eq!(runner.state().objects[&etching].zone, Zone::Battlefield);
                GameAction::SelectCards {
                    cards: vec![objects[0]],
                }
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                assert_eq!(runner.state().objects[&etching].zone, Zone::Battlefield);
                let index = candidates
                    .iter()
                    .position(|c| c.source_id == etching)
                    .expect("co-dying Etching remains applicable");
                choices += 1;
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_eq!(choices, 2);
    for id in bears.into_iter().chain([giant]) {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert_eq!(runner.state().objects[&etching].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&kalitas].zone, Zone::Battlefield);
    assert!(!runner.state().battlefield.iter().any(|id| {
        let o = &runner.state().objects[id];
        o.is_token && o.card_types.subtypes.iter().any(|s| s == "Zombie")
    }));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
}
