use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn fixture() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture")
}

fn mana_units(mana: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    mana.iter()
        .flat_map(|&(color, count)| {
            (0..count).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        })
        .collect()
}

fn scenario(mana: &[(ManaType, usize)]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana_units(mana));
    scenario
}

fn hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_real_card(P0, name, Zone::Hand, fixture())
}

fn grave(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_real_card(P0, name, Zone::Graveyard, fixture())
}

fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
}

fn offered_targets(runner: &GameRunner) -> &[TargetRef] {
    let WaitingFor::TargetSelection {
        player: P0,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the caster's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    &selection.current_legal_targets
}

fn choose(target: ObjectId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Object(target)),
    }
}

fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone) {
    assert_eq!(runner.state().objects[&id].zone, zone);
}

fn assert_complete(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn reunion_signed_total_accepts_both_orders_and_rejects_over_budget_completion() {
    for large_first in [true, false] {
        let mut setup = scenario(&[(ManaType::White, 7)]);
        let reunion = hand(&mut setup, "Reunion of the House");
        let large = grave(&mut setup, "Ghalta, Primal Hunger");
        let first_negative = grave(&mut setup, "Char-Rumbler");
        let second_negative = grave(&mut setup, "Char-Rumbler");
        let mut runner = setup.build();
        begin_cast(&mut runner, reunion);

        // CR 107.1b + CR 601.2c: 12 - 1 - 1 is legal in either order.
        let order = if large_first {
            [large, first_negative, second_negative]
        } else {
            [first_negative, second_negative, large]
        };
        for (index, target) in order.into_iter().enumerate() {
            assert!(offered_targets(&runner).contains(&TargetRef::Object(target)));
            runner.act(choose(target)).unwrap();
            if index == 0 && large_first {
                assert!(runner
                    .act(GameAction::ChooseTarget { target: None })
                    .is_err());
            }
        }
        assert_eq!(runner.state().stack.len(), 1);
        runner.resolve_top();
        for target in order {
            assert_zone(&runner, target, Zone::Battlefield);
        }
        assert_zone(&runner, reunion, Zone::Exile);
        assert_complete(&runner);
    }
}

#[test]
fn reunion_rechecks_live_graveyard_cda_before_return_or_self_exile() {
    let mut setup = scenario(&[(ManaType::White, 7)]);
    setup.with_mana_pool(P1, mana_units(&[(ManaType::Black, 1)]));
    let reunion = hand(&mut setup, "Reunion of the House");
    let first_ritual = setup.add_real_card(P1, "Dark Ritual", Zone::Hand, fixture());
    let response = setup.add_real_card(P1, "Dark Ritual", Zone::Hand, fixture());
    let lord = grave(&mut setup, "Lord of Extinction");
    let giant = grave(&mut setup, "Hill Giant");
    for _ in 0..4 {
        grave(&mut setup, "Forest");
    }
    let mut runner = setup.build();
    // CR 208.2a + CR 604.3: update Lord's graveyard CDA through a real
    // zone transition before announcing Reunion.
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(first_ritual).commit();
    runner.resolve_top();
    assert_zone(&runner, first_ritual, Zone::Graveyard);
    assert_eq!(runner.state().objects[&lord].power, Some(7));
    runner.cast(reunion).target_objects(&[lord, giant]).commit();
    assert_eq!(runner.state().stack.len(), 1);
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(response).commit();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_zone(&runner, response, Zone::Graveyard);
    assert_eq!(runner.state().objects[&lord].power, Some(8));
    assert_eq!(runner.state().stack.len(), 1);

    // CR 608.2b: the new total is 11. Both targets are illegal together.
    runner.resolve_top();
    for id in [lord, giant, reunion] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
    assert_complete(&runner);
}

#[test]
fn agadeem_uses_announced_x_for_distinct_creature_mana_values() {
    let mut setup = scenario(&[(ManaType::Black, 6)]);
    let agadeem = hand(&mut setup, "Agadeem's Awakening");
    let zero = grave(&mut setup, "Memnite");
    // CR 107.3g: the X in Hangarback Walker’s own mana cost is zero here.
    let duplicate_zero = grave(&mut setup, "Hangarback Walker");
    let one = grave(&mut setup, "Llanowar Elves");
    let two = grave(&mut setup, "Grizzly Bears");
    let three = grave(&mut setup, "Centaur Courser");
    let high = grave(&mut setup, "Hill Giant");
    let noncreature = grave(&mut setup, "Lightning Greaves");
    let opposing = setup.add_real_card(P1, "Soul Warden", Zone::Graveyard, fixture());
    let mut runner = setup.build();

    begin_cast(&mut runner, agadeem);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    runner.act(GameAction::ChooseX { value: 3 }).unwrap();
    // CR 601.2c + CR 202.3: X bounds each object, and only your creature cards qualify.
    assert!(offered_targets(&runner).contains(&TargetRef::Object(duplicate_zero)));
    for id in [high, noncreature, opposing] {
        assert!(!offered_targets(&runner).contains(&TargetRef::Object(id)));
        assert!(runner.act(choose(id)).is_err());
    }
    runner.act(choose(zero)).unwrap();
    assert!(!offered_targets(&runner).contains(&TargetRef::Object(duplicate_zero)));
    assert!(runner.act(choose(duplicate_zero)).is_err());
    for id in [one, two, three] {
        assert!(offered_targets(&runner).contains(&TargetRef::Object(id)));
        runner.act(choose(id)).unwrap();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .unwrap();
    }
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    for id in [zero, one, two, three] {
        assert_zone(&runner, id, Zone::Battlefield);
    }
    for id in [duplicate_zero, high, noncreature, opposing] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
    assert_complete(&runner);
}

#[test]
fn eerie_chooses_on_resolution_and_returns_the_set_together() {
    for choose_empty in [true, false] {
        let mut setup = scenario(&[
            (ManaType::White, 2),
            (ManaType::Black, 3),
            (ManaType::Green, 2),
        ]);
        let eerie = hand(&mut setup, "Eerie Ultimatum");
        let forests = (0..24)
            .map(|_| grave(&mut setup, "Forest"))
            .collect::<Vec<_>>();
        let bear = grave(&mut setup, "Grizzly Bears");
        let warden = grave(&mut setup, "Soul Warden");
        let bolt = grave(&mut setup, "Lightning Bolt");
        let mut runner = setup.build();

        // CR 115.10a + CR 608.2d: the cast commits without a target prompt.
        begin_cast(&mut runner, eerie);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let entry = runner.state().stack.back().expect("Eerie is on the stack");
        assert_eq!(entry.source_id, eerie);
        assert!(entry.ability().unwrap().targets.is_empty());
        runner.resolve_top();
        let WaitingFor::ChooseFromZoneChoice {
            player: P0,
            cards,
            up_to: true,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected a resolution selection, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(cards.contains(&warden));
        assert!(cards.contains(&bear));
        assert!(forests.iter().all(|forest| cards.contains(forest)));
        assert!(!cards.contains(&bolt));

        // CR 201.2b: a same-name pair is illegal even though each card is offered.
        assert!(runner
            .act(GameAction::SelectCards {
                cards: forests[..2].to_vec()
            })
            .is_err());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));
        let offered = legal_actions(runner.state());
        assert!(offered.iter().any(|action| matches!(
            action, GameAction::SelectCards { cards }
                if cards.len() == 3 && cards.contains(&warden) && cards.contains(&bear)
                    && cards.iter().any(|id| forests.contains(id))
        )));
        for &forest in &forests[..2] {
            assert!(offered.iter().any(|action| matches!(
                action, GameAction::SelectCards { cards } if cards.as_slice() == [forest]
            )));
        }
        runner
            .act(GameAction::SelectCards {
                cards: if choose_empty {
                    vec![]
                } else {
                    vec![bear, warden, forests[0]]
                },
            })
            .unwrap();
        if choose_empty {
            assert_zone(&runner, bear, Zone::Graveyard);
            assert_zone(&runner, forests[0], Zone::Graveyard);
            assert_zone(&runner, warden, Zone::Graveyard);
            assert_eq!(runner.life(P0), 20);
        } else {
            assert_zone(&runner, bear, Zone::Battlefield);
            assert_zone(&runner, forests[0], Zone::Battlefield);
            assert_zone(&runner, warden, Zone::Battlefield);
            // CR 603.6a: the co-entering Warden sees Bears enter even when Bears
            // was selected first.
            runner.advance_until_stack_empty();
            assert_eq!(runner.life(P0), 21);
        }
        assert_zone(&runner, forests[1], Zone::Graveyard);
        assert_zone(&runner, bolt, Zone::Graveyard);
        assert_zone(&runner, eerie, Zone::Graveyard);
        assert_complete(&runner);
    }
}

fn open_redirect(runner: &mut GameRunner, redirect: ObjectId, originals: [ObjectId; 2]) {
    let entry_id = runner.state().stack.back().expect("committed original").id;
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(redirect).target_object(entry_id).commit();
    runner.pass_both_players();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let WaitingFor::RetargetChoice {
        player: P1,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Redirect's target-change prompt");
    };
    assert_eq!(current_targets, &originals.map(TargetRef::Object));
}

fn change_second_target(replacement: ObjectId) -> GameAction {
    GameAction::RetargetSpell {
        new_targets: vec![None, Some(TargetRef::Object(replacement))],
    }
}

#[test]
fn reunion_redirect_rechecks_the_total_of_the_final_set() {
    let mut setup = scenario(&[(ManaType::White, 7)]);
    setup.with_mana_pool(P1, mana_units(&[(ManaType::Blue, 2)]));
    let reunion = hand(&mut setup, "Reunion of the House");
    let redirect = setup.add_real_card(P1, "Redirect", Zone::Hand, fixture());
    let retained = grave(&mut setup, "Colossal Dreadmaw");
    let original = grave(&mut setup, "Hill Giant");
    let over_budget = grave(&mut setup, "Colossal Dreadmaw");
    let replacement = grave(&mut setup, "Centaur Courser");
    let mut runner = setup.build();
    runner
        .cast(reunion)
        .target_objects(&[retained, original])
        .commit();
    open_redirect(&mut runner, redirect, [retained, original]);

    // CR 115.7d + CR 115.7e: the individually selectable 6-power card
    // cannot join the retained 6-power card.
    assert!(runner.act(change_second_target(over_budget)).is_err());
    runner.act(change_second_target(replacement)).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_zone(&runner, retained, Zone::Battlefield);
    assert_zone(&runner, replacement, Zone::Battlefield);
    assert_zone(&runner, over_budget, Zone::Graveyard);
    assert_zone(&runner, original, Zone::Graveyard);
    assert_zone(&runner, reunion, Zone::Exile);
    assert_complete(&runner);
}

#[test]
fn agadeem_redirect_keeps_x_and_distinctness() {
    let mut setup = scenario(&[(ManaType::Black, 6)]);
    setup.with_mana_pool(P1, mana_units(&[(ManaType::Blue, 2)]));
    let agadeem = hand(&mut setup, "Agadeem's Awakening");
    let redirect = setup.add_real_card(P1, "Redirect", Zone::Hand, fixture());
    let retained = grave(&mut setup, "Llanowar Elves");
    let original = grave(&mut setup, "Grizzly Bears");
    let duplicate = grave(&mut setup, "Elvish Mystic");
    let over_x = grave(&mut setup, "Hill Giant");
    let replacement = grave(&mut setup, "Centaur Courser");
    let mut runner = setup.build();
    runner
        .cast(agadeem)
        .x(3)
        .target_objects(&[retained, original])
        .commit();
    open_redirect(&mut runner, redirect, [retained, original]);

    // CR 115.7d + CR 115.7e: changing a target retains both original restrictions.
    assert!(runner.act(change_second_target(duplicate)).is_err());
    assert!(runner.act(change_second_target(over_x)).is_err());
    runner.act(change_second_target(replacement)).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_zone(&runner, retained, Zone::Battlefield);
    assert_zone(&runner, replacement, Zone::Battlefield);
    for id in [original, duplicate, over_x, agadeem] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
    assert_complete(&runner);
}
