use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{
    filter_contains_filter_prop, Comparator, FilterProp, ObjectScope, QuantityExpr, QuantityRef,
    TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TRAWLER: &str = "Whenever this creature dies or another artifact you control is put into a graveyard from the battlefield, return to your hand target artifact card in your graveyard with lesser mana value.";
const STEEL: &str =
    "You may have this artifact enter as a copy of any artifact on the battlefield.";

/// CR 603.3d + CR 603.10a + CR 608.2h: target eligibility uses the departing artifact's last battlefield mana value.
///
/// This is a parity check of the shared departure resolver. The parser test
/// `cz309_death_returns_compare_against_the_event_object` is the revert-sensitive witness.
#[test]
fn cz309_scrap_trawler_death_limbs_check_the_departure_mana_value() {
    for copied_departure in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let trawler = scenario
            .add_creature_from_oracle(P0, "Scrap Trawler", 3, 2, TRAWLER)
            .as_artifact_creature()
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let model = scenario
            .add_artifact_from_oracle(P0, "Six mana artifact", "")
            .with_mana_cost(ManaCost::generic(6))
            .id();
        let steel = scenario
            .add_artifact_to_hand_from_oracle(P0, "Sculpting Steel", STEEL)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let shatter = scenario
            .add_spell_to_hand_from_oracle(P0, "Shatter", true, "Destroy target artifact.")
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let departure_mv = if copied_departure { 6 } else { 3 };
        let lower = scenario
            .add_artifact_to_graveyard(P0, "Lower")
            .with_mana_cost(ManaCost::generic(departure_mv - 1))
            .id();
        let cheaper = scenario
            .add_artifact_to_graveyard(P0, "Cheaper")
            .with_mana_cost(ManaCost::generic(departure_mv - 2))
            .id();
        let equal = scenario
            .add_artifact_to_graveyard(P0, "Equal")
            .with_mana_cost(ManaCost::generic(departure_mv))
            .id();
        let higher = scenario
            .add_artifact_to_graveyard(P0, "Higher")
            .with_mana_cost(ManaCost::generic(departure_mv + 1))
            .id();
        scenario.with_mana_pool(
            P0,
            (0..3)
                .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        let [trigger] = runner.state().objects[&trawler]
            .base_trigger_definitions
            .as_slice()
        else {
            panic!("expected one parsed Scrap Trawler trigger");
        };
        let target = trigger
            .execute
            .as_deref()
            .and_then(|ability| ability.effect.target_filter())
            .expect("Scrap Trawler return target filter");
        assert!(
            filter_contains_filter_prop(target, &|prop| matches!(
                prop,
                FilterProp::Cmc {
                    comparator: Comparator::LT,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::EventSource,
                        },
                    },
                }
            )),
            "{target:?}"
        );

        let departing = if copied_departure {
            runner
                .cast(steel)
                .replacement_choice(0)
                .copy_target(model)
                .resolve();
            assert_eq!(runner.state().objects[&steel].name, "Six mana artifact");
            assert_eq!(runner.state().objects[&steel].zone, Zone::Battlefield);
            assert_eq!(
                runner.state().objects[&steel].mana_cost,
                ManaCost::generic(6)
            );
            steel
        } else {
            trawler
        };

        runner.cast(shatter).target_object(departing).commit();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&departing].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().objects[&departing].mana_cost,
            ManaCost::generic(3)
        );
        let WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Scrap Trawler target selection (copied departure: {copied_departure}), got {:?}, stack {:?}",
                runner.state().waiting_for, runner.stack_names()
            );
        };
        assert_eq!(*player, P0);
        let legal = &target_slots[selection.current_slot].legal_targets;
        assert!(legal.contains(&TargetRef::Object(cheaper)), "{legal:?}");
        assert!(legal.contains(&TargetRef::Object(lower)), "{legal:?}");
        assert!(!legal.contains(&TargetRef::Object(equal)), "{legal:?}");
        assert!(!legal.contains(&TargetRef::Object(higher)), "{legal:?}");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(lower)),
            })
            .unwrap();
        assert_eq!(runner.state().stack.len(), 1);
        runner.resolve_top();
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&lower].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&cheaper].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&equal].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&higher].zone, Zone::Graveyard);
    }
}
