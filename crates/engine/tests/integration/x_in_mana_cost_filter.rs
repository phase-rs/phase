use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn mana(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn frontline_medic_unless_payment(pay: bool) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P1,
        mana(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let medic = scenario.add_real_card(P0, "Frontline Medic", Zone::Battlefield, db);
    let blaze = scenario.add_real_card(P1, "Blaze", Zone::Hand, db);
    let shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };

    runner.cast(blaze).x(0).target_player(P0).commit();
    runner.cast(shock).target_player(P0).commit();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    for spell in [blaze, shock] {
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    }

    runner
        .act(GameAction::ActivateAbility {
            source_id: medic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Frontline Medic");
    // CR 107.3 + CR 202.1: choosing zero for X leaves the symbol in Blaze's mana
    // cost, so Blaze is Medic's only legal target and is chosen without a
    // prompt; Shock would make it a choice.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "Blaze should be the only legal target"
    );
    let medic_ability = runner.state().stack.last().unwrap().ability().unwrap();
    assert_eq!(medic_ability.targets, [TargetRef::Object(blaze)]);
    runner.pass_both_players();
    let WaitingFor::UnlessPayment {
        player: P1, cost, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected payment by Blaze's controller, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        cost,
        &AbilityCost::Mana {
            cost: ManaCost::generic(3)
        }
    );

    // CR 118.12a + CR 701.6a: only declining counters Blaze.
    let result = runner.act(GameAction::PayUnlessCost { pay }).unwrap();
    assert_eq!(
        result.events.iter().any(|event| {
            matches!(event, GameEvent::SpellCountered { object_id, .. } if *object_id == blaze)
        }),
        !pay
    );
    assert_eq!(runner.state().objects[&shock].zone, Zone::Stack);
    if pay {
        assert_eq!(runner.state().objects[&blaze].zone, Zone::Stack);
    } else {
        assert!(runner.state().players[P1.0 as usize]
            .graveyard
            .iter()
            .any(|id| { runner.state().objects[id].name == "Blaze" }));
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn frontline_medic_payment_leaves_blaze_on_stack() {
    frontline_medic_unless_payment(true);
}

#[test]
fn frontline_medic_decline_counters_only_blaze() {
    frontline_medic_unless_payment(false);
}

fn assert_finished(runner: &GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

fn paradox_surveyor_keeps(choose_land: bool) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        mana(&[ManaType::Green, ManaType::Green, ManaType::Blue]),
    );
    let surveyor = scenario.add_real_card(P0, "Paradox Surveyor", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let blaze = scenario.add_real_card(P0, "Blaze", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let fireball = scenario.add_real_card(P0, "Fireball", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(surveyor).resolve();
    let WaitingFor::DigChoice {
        player: P0,
        cards,
        selectable_cards,
        keep_count: 1,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Surveyor's keep prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    // CR 608.2c + CR 701.20e: eligibility applies within the five looked-at cards.
    assert_eq!(cards, &[forest, blaze, shock, bears, island]);
    assert_eq!(selectable_cards, &[forest, blaze, island]);
    let kept = if choose_land { forest } else { blaze };
    runner
        .act(GameAction::SelectCards { cards: vec![kept] })
        .unwrap();
    assert!(runner.state().players[P0.0 as usize].hand.contains(&kept));
    let library = runner.state().library_of(P0);
    assert_eq!(library.front(), Some(&fireball));
    assert_eq!(library.len(), 5);
    for card in [forest, blaze, shock, bears, island] {
        assert_eq!(library.contains(&card), card != kept);
    }
    assert_finished(&runner);
}

#[test]
fn paradox_surveyor_can_keep_a_land() {
    paradox_surveyor_keeps(true);
}

#[test]
fn paradox_surveyor_can_keep_an_x_spell() {
    paradox_surveyor_keeps(false);
}

#[test]
fn rosheen_offers_only_a_newly_milled_x_card() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        mana(&[
            ManaType::Red,
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let rosheen = scenario.add_real_card(P0, "Rosheen, Roaring Prophet", Zone::Hand, db);
    let fireball = scenario.add_real_card(P0, "Fireball", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Blaze", Zone::Library, db);
    scenario.add_real_card(P0, "Shock", Zone::Library, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.cast(rosheen).resolve();
    let WaitingFor::EffectZoneChoice {
        player: P0,
        cards,
        count: 1,
        min_count: 0,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Rosheen's optional return prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    // CR 701.17c: the eligible card comes from this mill.
    assert_eq!(cards.len(), 1);
    let blaze = cards[0];
    assert_eq!(runner.state().objects[&blaze].name, "Blaze");
    runner
        .act(GameAction::SelectCards { cards: vec![blaze] })
        .unwrap();
    let state = runner.state();
    let p0 = &state.players[P0.0 as usize];
    assert_eq!(p0.hand.len(), 1);
    assert_eq!(state.objects[&p0.hand[0]].name, "Blaze");
    assert!(p0.graveyard.contains(&fireball));
    assert!(p0
        .graveyard
        .iter()
        .any(|id| state.objects[id].name == "Shock"));
    assert_eq!(p0.graveyard.len(), 6);
    assert_finished(&runner);
}
