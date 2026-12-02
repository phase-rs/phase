use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ORACLE: &str = "Flash\nEnchant creature\nWhen this Aura enters, each player mills two cards.\nEnchanted creature gets -X/-0, where X is the number of cards in its controller's graveyard.";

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
    assert_eq!(enter.objects[&host].power, Some(4));
    assert_eq!(enter.objects[&host].toughness, Some(6));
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
