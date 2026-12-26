use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    scenario
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &color in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, Vec::new()));
    }
}

fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone) {
    assert_eq!(runner.state().objects[&id].zone, zone, "{id:?}");
}

fn assert_resolved(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected completed resolution, got {} stack entries and {:?}",
        state.stack.len(),
        state.waiting_for
    );
}

fn advance_to(runner: &mut GameRunner, turn: u32, phase: Phase) {
    for _ in 0..64 {
        let state = runner.state();
        if state.turn_number == turn && state.phase == phase {
            return;
        }
        assert!(state.turn_number <= turn, "passed {phase:?} on turn {turn}");
        match &state.waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority).unwrap(),
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]).unwrap(),
            other => panic!("unexpected prompt advancing to {phase:?}: {other:?}"),
        };
    }
    panic!("did not reach {phase:?} on turn {turn}");
}

fn next_turn_main(runner: &mut GameRunner, player: PlayerId) {
    let next = runner.state().turn_number + 1;
    advance_to(runner, next, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, player);
}

fn end_step(runner: &mut GameRunner) {
    let current = runner.state().turn_number;
    advance_to(runner, current, Phase::End);
}

fn murder(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, victim: ObjectId) {
    fund(
        runner,
        player,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    runner.cast(spell).target_object(victim).resolve();
    assert_zone(runner, victim, Zone::Graveyard);
}

fn scour(runner: &mut GameRunner, spell: ObjectId, target: PlayerId) {
    fund(runner, P0, &[ManaType::Blue]);
    runner.cast(spell).target_player(target).resolve();
    assert_resolved(runner);
}

fn assert_targets(legal: &[TargetRef], expected: &[ObjectId]) {
    assert_eq!(
        legal.len(),
        expected.len(),
        "unexpected legal targets: {legal:?}"
    );
    for id in expected {
        assert!(
            legal.contains(&TargetRef::Object(*id)),
            "missing {id:?} from {legal:?}"
        );
    }
}

fn choose_trigger_target(
    runner: &mut GameRunner,
    source: ObjectId,
    expected: &[ObjectId],
    chosen: ObjectId,
) {
    // CR 603.3d and CR 601.2c: the trigger's legal targets are determined at announcement.
    let WaitingFor::TriggerTargetSelection {
        player,
        source_id,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, Some(source));
    assert_targets(
        &target_slots[selection.current_slot].legal_targets,
        expected,
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_resolved(runner);
}

#[test]
fn night_nurse_returns_only_a_permanent_put_there_this_turn() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let nurse = scenario.add_real_card(P0, "Night Nurse, Healer of Heroes", Zone::Hand, db);
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let fresh = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let early_murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let late_murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    let mut runner = scenario.build();

    murder(&mut runner, P0, early_murder, old);
    next_turn_main(&mut runner, P1);
    murder(&mut runner, P1, late_murder, fresh);
    runner.act(GameAction::PassPriority).unwrap();
    fund(&mut runner, P0, &[ManaType::Colorless, ManaType::White]);

    runner.cast(nurse).commit();
    runner.pass_both_players();
    assert_zone(&runner, nurse, Zone::Battlefield);
    // CR 603.3d and CR 601.2c: the engine auto-selects the sole legal target.
    // The old export instead opens a prompt because the earlier Bear is also legal.
    let trigger = runner.state().stack.back().unwrap_or_else(|| {
        panic!(
            "expected a trigger with an auto-selected target, got {:?}",
            runner.state().waiting_for
        )
    });
    assert_eq!(trigger.source_id, nurse);
    assert_eq!(
        declared_targets_in_chain(trigger.ability().unwrap()),
        [TargetRef::Object(fresh)]
    );
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_zone(&runner, fresh, Zone::Hand);
    assert_zone(&runner, old, Zone::Graveyard);
}

#[test]
fn reenact_the_crime_offers_a_free_copy_of_the_freshly_exiled_card() {
    for accept in [true, false] {
        let db = shared_card_db().expect("integration fixture");
        let mut scenario = scenario();
        let reenact = scenario.add_real_card(P0, "Reenact the Crime", Zone::Hand, db);
        let mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
        let discard = scenario.add_real_card(P0, "Mind Rot", Zone::Hand, db);
        let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        let swamp = scenario.add_real_card(P0, "Swamp", Zone::Library, db);
        let discarded = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db);
        let discarded_land = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
        let mut runner = scenario.build();

        scour(&mut runner, mill, P0);
        fund(
            &mut runner,
            P0,
            &[ManaType::Colorless, ManaType::Colorless, ManaType::Black],
        );
        runner
            .cast(discard)
            .target_player(P0)
            .discard(&[discarded, discarded_land])
            .resolve();
        assert_resolved(&runner);
        for id in [old, bears, swamp, discarded, discarded_land] {
            assert_zone(&runner, id, Zone::Graveyard);
        }

        fund(
            &mut runner,
            P0,
            &[
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Blue,
            ],
        );
        let card_id = runner.state().objects[&reenact].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: reenact,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        let WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Reenact target prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        // CR 601.2c: both fresh creature cards and the two spent spells qualify.
        assert_targets(
            &target_slots[selection.current_slot].legal_targets,
            &[bears, discarded, mill, discard],
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            })
            .unwrap();
        runner.resolve_top();
        assert_zone(&runner, bears, Zone::Exile);

        // CR 707.12: the offered copy is cast while Reenact is resolving.
        let WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            up_to,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected an optional cast offer, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            (*player, cards.as_slice(), *count, *up_to),
            (P0, &[bears][..], 1, true)
        );
        let pool_len = |r: &GameRunner| {
            r.state()
                .players
                .iter()
                .find(|p| p.id == P0)
                .unwrap()
                .mana_pool
                .total()
        };
        assert_eq!(pool_len(&runner), 0);
        runner
            .act(GameAction::SelectCards {
                cards: if accept { vec![bears] } else { Vec::new() },
            })
            .unwrap();
        assert_eq!(pool_len(&runner), 0);
        if accept {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert_eq!(runner.state().stack.len(), 1);
            let copy = runner.state().stack.back().unwrap();
            assert!(matches!(copy.kind, StackEntryKind::Spell { .. }));
            assert_eq!(copy.controller, P0);
            let copy = copy.source_id;
            assert_ne!(copy, bears);
            assert_zone(&runner, copy, Zone::Stack);
            runner.advance_until_stack_empty();
            assert_zone(&runner, copy, Zone::Battlefield);
            let creature = &runner.state().objects[&copy];
            assert_eq!(creature.controller, P0);
            assert_eq!(
                (
                    creature.power(Reader::Outside),
                    creature.toughness(Reader::Outside)
                ),
                (Some(2), Some(2))
            );
        }
        assert_zone(&runner, bears, Zone::Exile);
        assert_resolved(&runner);
    }
}

#[test]
fn captain_nghathrod_offers_both_types_from_the_opponents_library_this_turn() {
    for choose_artifact in [false, true] {
        let db = shared_card_db().expect("integration fixture");
        let mut scenario = scenario();
        let captain = scenario.add_real_card(P0, "Captain N'ghathrod", Zone::Hand, db);
        let early_mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
        let opponents_mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
        let own_mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
        let kill = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
        let old = scenario.add_real_card(P1, "Ornithopter", Zone::Library, db);
        for _ in 0..5 {
            scenario.add_real_card(P1, "Island", Zone::Library, db);
        }
        let ring = scenario.add_real_card(P1, "Sol Ring", Zone::Library, db);
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
        let dead = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Island", Zone::Library, db);
        let own = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        let mut runner = scenario.build();

        scour(&mut runner, early_mill, P1);
        assert_zone(&runner, old, Zone::Graveyard);
        next_turn_main(&mut runner, P1);
        next_turn_main(&mut runner, P0);

        scour(&mut runner, opponents_mill, P1);
        scour(&mut runner, own_mill, P0);
        murder(&mut runner, P0, kill, dead);
        for id in [ring, bears, own] {
            assert_zone(&runner, id, Zone::Graveyard);
        }
        fund(
            &mut runner,
            P0,
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Black,
            ],
        );
        runner.cast(captain).resolve();
        end_step(&mut runner);

        let (chosen, other) = if choose_artifact {
            (ring, bears)
        } else {
            (bears, ring)
        };
        choose_trigger_target(&mut runner, captain, &[ring, bears], chosen);
        assert_zone(&runner, chosen, Zone::Battlefield);
        assert_eq!(runner.state().objects[&chosen].controller, P0);
        for id in [old, dead, own, other] {
            assert_zone(&runner, id, Zone::Graveyard);
        }
    }
}

#[test]
fn garna_returns_itself_after_murder_resolves_above_its_etb() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let garna = scenario.add_real_card(P0, "Garna, the Bloodflame", Zone::Hand, db);
    let fresh = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let milled = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let opposing = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let noncreature = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let own_mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    let opposing_mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    let response = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();

    murder(&mut runner, P0, noncreature, fresh);
    scour(&mut runner, own_mill, P0);
    assert_zone(&runner, milled, Zone::Graveyard);
    scour(&mut runner, opposing_mill, P1);
    assert_zone(&runner, opposing, Zone::Graveyard);
    fund(
        &mut runner,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Black,
            ManaType::Red,
        ],
    );
    runner.cast(garna).commit();
    runner.pass_both_players();
    assert_zone(&runner, garna, Zone::Battlefield);
    let trigger = runner.state().stack.back().expect("Garna ETB on the stack");
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(trigger.source_id, garna);
    runner.act(GameAction::PassPriority).unwrap();
    fund(
        &mut runner,
        P1,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    runner.cast(response).target_object(garna).commit();
    runner.resolve_top();
    assert_zone(&runner, garna, Zone::Graveyard);
    assert_eq!(runner.state().stack.back().unwrap().source_id, garna);

    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    for id in [garna, fresh, milled] {
        assert_zone(&runner, id, Zone::Hand);
    }
    for id in [old, noncreature, opposing] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
}

#[test]
fn gleancrawler_returns_creatures_from_the_battlefield_this_turn() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let fresh = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let early_murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let late_murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    let crawler = scenario.add_real_card(P0, "Gleancrawler", Zone::Hand, db);
    scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    let milled = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();

    murder(&mut runner, P0, early_murder, old);
    next_turn_main(&mut runner, P1);
    next_turn_main(&mut runner, P0);
    murder(&mut runner, P0, late_murder, fresh);
    scour(&mut runner, mill, P0);
    assert_zone(&runner, milled, Zone::Graveyard);
    fund(&mut runner, P0, &[ManaType::Black; 6]);
    runner.cast(crawler).resolve();
    end_step(&mut runner);
    assert_eq!(
        runner
            .state()
            .stack
            .back()
            .expect("Gleancrawler end-step trigger")
            .source_id,
        crawler
    );
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_zone(&runner, fresh, Zone::Hand);
    assert_zone(&runner, old, Zone::Graveyard);
    assert_zone(&runner, milled, Zone::Graveyard);
}

#[test]
fn no_rest_for_the_wicked_sacrifices_itself_and_returns_this_turns_dead_creature() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let enchantment = scenario.add_real_card(P0, "No Rest for the Wicked", Zone::Battlefield, db);
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let fresh = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let early_murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let late_murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    let mut runner = scenario.build();

    murder(&mut runner, P0, early_murder, old);
    next_turn_main(&mut runner, P1);
    next_turn_main(&mut runner, P0);
    murder(&mut runner, P0, late_murder, fresh);
    assert_resolved(&runner);

    runner.activate(enchantment, 0).resolve();
    assert_resolved(&runner);
    // CR 602.2b + CR 701.21a: the controller pays the activation cost by sacrificing the enchantment.
    assert_zone(&runner, enchantment, Zone::Graveyard);
    // CR 608.2c + CR 700.4: only the creature that died this turn meets the return instruction.
    assert_zone(&runner, fresh, Zone::Hand);
    assert_zone(&runner, old, Zone::Graveyard);
}

#[test]
fn twilight_shepherd_returns_a_land_destroyed_this_turn() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let shepherd = scenario.add_real_card(P0, "Twilight Shepherd", Zone::Hand, db);
    let early_rain = scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let late_rain = scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let mill = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    let old = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    let milled = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    let destroyed = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();

    for (rain, land) in [(early_rain, old), (late_rain, destroyed)] {
        fund(
            &mut runner,
            P0,
            &[ManaType::Colorless, ManaType::Colorless, ManaType::Red],
        );
        runner.cast(rain).target_object(land).resolve();
        assert_resolved(&runner);
        // CR 701.8a: Stone Rain puts the land into its owner's graveyard from the battlefield.
        assert_zone(&runner, land, Zone::Graveyard);
        if rain == early_rain {
            next_turn_main(&mut runner, P1);
            next_turn_main(&mut runner, P0);
        }
    }
    scour(&mut runner, mill, P0);
    // CR 701.17a: Tome Scour puts the other land into the same graveyard from the library.
    assert_zone(&runner, milled, Zone::Graveyard);

    fund(
        &mut runner,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::White,
            ManaType::White,
        ],
    );
    runner.cast(shepherd).commit();
    runner.pass_both_players();
    assert_zone(&runner, shepherd, Zone::Battlefield);
    // CR 603.6a: the return ability triggers when Twilight Shepherd enters.
    let trigger = runner.state().stack.back().expect("Twilight Shepherd ETB");
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(trigger.source_id, shepherd);
    runner.advance_until_stack_empty();
    assert_resolved(&runner);

    // CR 608.2c: the return instruction requires both this turn and a battlefield origin.
    assert_zone(&runner, destroyed, Zone::Hand);
    assert_zone(&runner, milled, Zone::Graveyard);
    assert_zone(&runner, old, Zone::Graveyard);
}
