use engine::game::casting::activated_ability_definitions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AbilityTag};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ManaChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn activate(runner: &mut GameRunner, source_id: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate printed or granted ability");
}

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
}

fn pass_cleanup(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    let turn = runner.state().turn_number;
    let events = runner.advance_to_phase_collecting_events(Phase::Upkeep);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::PhaseChanged {
            phase: Phase::Cleanup
        }
    )));
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, P1);
}

#[test]
fn watercourse_equips_and_produces_mana_then_reverts_and_detaches() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let watercourse = scenario.add_real_card(P0, "Domesticated Watercourse", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    assert!(runner.state().objects[&watercourse].tapped);
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("declare no attackers");
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert!(!runner.state().objects[&watercourse].tapped);
    let printed_types = runner.state().objects[&watercourse].card_types.clone();
    assert_eq!(printed_types.core_types, [CoreType::Land]);

    activate(&mut runner, island, 0);
    activate(&mut runner, swamp, 0);
    let mana: Vec<_> = runner.state().players[0]
        .mana_pool
        .units()
        .map(|unit| (unit.color, unit.source_id))
        .collect();
    assert_eq!(mana, [(ManaType::Blue, island), (ManaType::Black, swamp)]);
    runner.activate(watercourse, 1).resolve();
    assert_resolved(&runner);
    assert!(runner.state().players[0].mana_pool.is_empty());

    let object = &runner.state().objects[&watercourse];
    assert_eq!(
        object.card_types.core_types,
        [CoreType::Artifact],
        "animated Watercourse's card types"
    );
    assert_eq!(object.card_types.subtypes, ["Equipment"]);
    let (equip_index, equip) = activated_ability_definitions(runner.state(), watercourse)
        .into_iter()
        .find(|(_, ability)| ability.ability_tag == Some(AbilityTag::Equip))
        .expect("Watercourse gains equip");
    assert_eq!(
        equip.cost,
        Some(AbilityCost::Mana {
            cost: ManaCost::generic(2)
        })
    );

    activate(&mut runner, ring, 0);
    runner
        .activate(watercourse, equip_index)
        .target_object(bear)
        .resolve();
    assert_resolved(&runner);
    assert!(runner.state().players[0].mana_pool.is_empty());
    assert_eq!(
        runner.state().objects[&watercourse].attached_to,
        Some(bear.into())
    );

    activate(&mut runner, watercourse, 0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("use Watercourse's printed mana ability while equipped");
    assert_resolved(&runner);
    let mana: Vec<_> = runner.state().players[0].mana_pool.units().collect();
    assert_eq!(mana.len(), 1);
    assert_eq!(
        (mana[0].color, mana[0].source_id),
        (ManaType::Blue, watercourse)
    );
    assert!(runner.state().objects[&watercourse].tapped);

    pass_cleanup(&mut runner);
    let object = &runner.state().objects[&watercourse];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.card_types, printed_types);
    assert_eq!(object.attached_to, None);
    assert!(activated_ability_definitions(runner.state(), watercourse)
        .iter()
        .all(|(_, ability)| ability.ability_tag != Some(AbilityTag::Equip)));
}
