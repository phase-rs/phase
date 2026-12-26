use engine::game::casting::can_cast_object_now;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::EngineError;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ORACLE: &str = "Flash\nEnchant creature\nWhen this Aura enters, each player mills two cards.\nEnchanted creature gets -X/-0, where X is the number of cards in its controller's graveyard.";

#[test]
fn conversion_updates_cut_down_targets_on_announcement_and_rollback() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for other_card in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let dralnu = scenario.add_real_card(P0, "Dralnu, Lich Lord", Zone::Battlefield, db);
        let cut_down = scenario.add_real_card(P0, "Cut Down", Zone::Library, db);
        if other_card {
            scenario.add_land_to_graveyard(P0, "Swamp");
        }
        let aura = scenario.add_real_card(P1, "Disturbing Conversion", Zone::Hand, db);
        scenario.add_basic_land(P1, ManaColor::Blue);
        scenario.add_basic_land(P1, ManaColor::Blue);
        scenario.add_basic_land(P0, ManaColor::Black);
        let mut runner = scenario.build();
        runner.act(GameAction::PassPriority).expect("pass to P1");
        let enchanted = runner.cast(aura).target_object(dralnu).resolve();
        let initial_power = if other_card { 1 } else { 2 };
        enchanted.assert_zone(&[aura], Zone::Battlefield);
        enchanted.assert_zone(&[cut_down], Zone::Graveyard);
        enchanted.assert_power_toughness(dralnu, initial_power, 3);
        assert!(enchanted.state().stack.is_empty());
        assert!(matches!(
            enchanted.final_waiting_for(),
            WaitingFor::Priority { player: P0 }
        ));

        runner.activate(dralnu, 0).target_object(cut_down).resolve();
        assert!(runner.state().objects[&dralnu].tapped);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            can_cast_object_now(runner.state(), P0, cut_down),
            other_card,
            "Cut Down is castable only if another card stays in the graveyard"
        );
        let announce = GameAction::CastSpell {
            object_id: cut_down,
            card_id: runner.state().objects[&cut_down].card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Manual,
        };
        let result = runner.act(announce);

        // CR 601.2a + CR 601.2c + CR 611.3a: Cut Down leaves the graveyard
        // before targets are chosen, increasing Dralnu's power by one.
        if other_card {
            result.expect("Dralnu still has total power and toughness five");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            assert_eq!(runner.state().stack.last().unwrap().source_id, cut_down);
            assert_eq!(
                runner.state().objects[&dralnu].power(Reader::Outside),
                Some(2)
            );
            runner
                .act(GameAction::CancelCast)
                .expect("cancel the legal proposal");
        } else {
            assert!(
                matches!(&result, Err(EngineError::ActionNotAllowed(reason))
                    if reason == "No legal targets available"),
                "Dralnu has total power and toughness six after announcement: {result:?}"
            );
        }

        // CR 733.1: Both failed and canceled proposals restore the original
        // graveyard and its effect on Dralnu.
        assert_eq!(runner.state().objects[&cut_down].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().objects[&dralnu].power(Reader::Outside),
            Some(initial_power)
        );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        if other_card {
            let resolved = runner.cast(cut_down).target_object(dralnu).resolve();
            resolved.assert_zone(&[cut_down], Zone::Exile);
            resolved.assert_zone(&[dralnu], Zone::Graveyard);
            assert!(resolved.state().stack.is_empty());
        }
    }
}

#[test]
fn attached_power_penalty_tracks_the_hosts_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_graveyard(P0, &["A", "B", "C", "D", "E"]);
    scenario.with_library_top(P0, &["F", "G", "H"]);
    scenario.with_library_top(P1, &["A", "B", "C", "D"]);
    let host = scenario.add_creature(P1, "Host", 6, 6).id();
    let decoy = scenario.add_creature(P1, "Other", 6, 6).id();
    let aura = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Disturbing Conversion", ORACLE)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    let db = crate::support::shared_card_db().expect("card fixture");
    let mill = scenario.add_real_card(P0, "Thought Scour", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&aura].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: aura,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the Aura");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Aura target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    let targets = &target_slots[0].legal_targets;
    assert_eq!(targets.len(), 2);
    assert!(targets.contains(&TargetRef::Object(host)));
    assert!(targets.contains(&TargetRef::Object(decoy)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host)),
        })
        .expect("choose host");
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("pay for the Aura");
    }
    assert_eq!(runner.state().stack.last().unwrap().source_id, aura);
    runner.advance_until_stack_empty();
    let enter = runner.state();
    assert_eq!(enter.objects[&aura].zone, Zone::Battlefield);
    assert_eq!(enter.objects[&aura].attached_to, Some(host.into()));
    assert_eq!(
        enter
            .players
            .iter()
            .find(|p| p.id == P1)
            .unwrap()
            .graveyard
            .len(),
        2
    );
    assert_eq!(enter.objects[&host].power(Reader::Outside), Some(4));
    assert_eq!(enter.objects[&host].toughness(Reader::Outside), Some(6));
    assert!(enter.stack.is_empty());
    assert!(matches!(enter.waiting_for, WaitingFor::Priority { .. }));

    let grow = runner.cast(mill).target_player(P1).resolve();
    grow.assert_zone_count(P1, Zone::Graveyard, 4);
    grow.assert_power_toughness(host, 2, 6);
    grow.assert_zone_count(P0, Zone::Hand, 1);
    assert!(grow.state().stack.is_empty());
    assert!(matches!(
        grow.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}
