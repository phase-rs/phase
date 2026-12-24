use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, Comparator, Effect, FilterProp, PlayerScope, QuantityExpr,
    QuantityRef, TargetFilter, TypedFilter,
};
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// Synthetic spell: no printed card filters recorded deaths by mana value
// using the chosen creature's controller's hand size as the threshold.
// Spymaster's Vault is the closest targeted death count, and Flunk is the
// closest target-controller hand read. This fixture isolates that binding.
#[test]
fn zone_journal_threshold_reads_chosen_target_controller() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for (target_controller, expected) in [(P0, 0), (P1, 1)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db);
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_land_to_hand(P1, "Forest");
        let one = scenario
            .add_creature(P0, "One-mana creature", 1, 1)
            .with_mana_cost(ManaCost::generic(1))
            .id();
        let two = scenario
            .add_creature(P1, "Two-mana creature", 2, 2)
            .with_mana_cost(ManaCost::generic(2))
            .id();
        let target = scenario
            .add_creature(target_controller, "Chosen target", 3, 3)
            .id();
        let spell = scenario
            .add_spell_to_hand(P0, "Death journal threshold", true)
            .with_ability_definition(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ZoneChangeCountThisTurn {
                            from: Some(Zone::Battlefield),
                            to: Some(Zone::Graveyard),
                            filter: TargetFilter::Typed(TypedFilter::card().properties(vec![
                                FilterProp::Cmc {
                                    comparator: Comparator::LE,
                                    value: QuantityExpr::Ref {
                                        qty: QuantityRef::HandSize {
                                            player: PlayerScope::RecipientController,
                                        },
                                    },
                                },
                            ])),
                        },
                    },
                    target: TargetFilter::Typed(TypedFilter::creature()),
                },
            ))
            .id();

        let mut runner = scenario.build();
        let deaths = runner.cast(pyroclasm).resolve();
        deaths.assert_zone(&[one, two], Zone::Graveyard);
        deaths.assert_zone(&[target], Zone::Battlefield);

        let result = runner.cast(spell).target_object(target).resolve();
        assert_eq!(
            result.state().objects[&target]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            expected
        );
        assert!(result.state().stack.is_empty());
        assert!(matches!(
            result.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
    }
}
