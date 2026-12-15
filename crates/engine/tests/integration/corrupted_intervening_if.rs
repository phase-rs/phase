//! #11204 — CR 603.4 checks an intervening "if" when the event occurs
//! and again at resolution. One opponent must meet the threshold.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn board(scenario: GameScenario, p1: u32, p2: u32) -> GameRunner {
    let mut runner = scenario.build();
    let db = shared_card_db().expect("integration cards");
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // Neither P0's own three nor the opponents' combined four qualify.
    runner.state_mut().players[0].poison_counters = 3;
    runner.state_mut().players[1].poison_counters = p1;
    runner.state_mut().players[2].poison_counters = p2;
    runner
}

fn assert_priority(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        state.waiting_for
    );
    assert!(state.pending_trigger.is_none());
    assert!(state.pending_trigger_entry.is_none());
}

fn assert_window(runner: &GameRunner, expected: Option<ObjectId>) {
    assert_priority(runner);
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), usize::from(expected.is_some()));
    if let Some(source) = expected {
        assert_eq!(stack[0].controller, P0);
        assert!(
            matches!(stack[0].kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == source)
        );
    }
}

// Stop at the first response window, even if an ETB replaces the spell on the stack.
fn pass_top(runner: &mut GameRunner) {
    let id = runner.state().stack.back().unwrap().id;
    for _ in 0..3 {
        assert_priority(runner);
        runner.act(GameAction::PassPriority).unwrap();
        if runner.state().stack.back().map(|entry| entry.id) != Some(id)
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
    }
    panic!("stack entry {id:?} did not resolve");
}

#[test]
fn grafter_end_step() {
    let db = shared_card_db().expect("integration cards");
    for poison in [2, 3] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PostCombatMain);
        let source = scenario.add_real_card(P0, "Contaminant Grafter", Zone::Battlefield, db);
        let top = scenario.add_card_to_library_top(P0, "Grizzly Bears");
        let mut runner = board(scenario, 2, poison);
        // CR 603.2b: the beginning of P0's end step is the triggering event.
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().players[0].library[0], top);
        assert_window(&runner, (poison == 3).then_some(source));
        if poison == 3 {
            pass_top(&mut runner);
            if let WaitingFor::OptionalEffectChoice {
                player: P0,
                source_id,
                ..
            } = runner.state().waiting_for
            {
                assert_eq!(source_id, source);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .unwrap();
            }
            // CR 121.1: the top card moved into the controller's hand.
            assert_eq!(runner.state().objects[&top].zone, Zone::Hand);
        } else {
            assert_eq!(runner.state().objects[&top].zone, Zone::Library);
        }
        assert_window(&runner, None);
    }
}

#[test]
fn grafter_two_headed_giant() {
    use engine::types::format::FormatConfig;

    let db = shared_card_db().expect("integration cards");
    for (casts, team_poison) in [(1usize, 2u32), (2, 4)] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PostCombatMain);
        let source = scenario.add_real_card(P0, "Contaminant Grafter", Zone::Battlefield, db);
        let top = scenario.add_card_to_library_top(P0, "Grizzly Bears");
        let mut prologues = Vec::new();
        for _ in 0..casts {
            prologues.push(scenario.add_real_card(P0, "Prologue to Phyresis", Zone::Hand, db));
            scenario.add_basic_land(P0, ManaColor::Blue);
            scenario.add_basic_land(P0, ManaColor::Blue);
            scenario.add_card_to_library_top(P0, "Grizzly Bears");
        }
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        for spell in prologues {
            runner.cast(spell).commit();
            assert_eq!(runner.state().stack.len(), 1);
            runner.resolve_top();
            assert_window(&runner, None);
            assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        }

        // CR 810.10: each opposing seat gets a counter per Prologue.
        let players = &runner.state().players;
        assert_eq!(players[0].poison_counters, 0);
        assert_eq!(players[1].poison_counters, 0);
        assert_eq!(players[2].poison_counters, team_poison / 2);
        assert_eq!(players[3].poison_counters, team_poison / 2);
        assert_eq!(runner.state().phase, Phase::PostCombatMain);
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        assert_eq!(runner.state().active_player, P0);
        let controller = &runner.state().players[0];
        assert_eq!(controller.hand.len(), casts);
        assert_eq!(controller.library.len(), 1);
        assert_eq!(controller.library[0], top);
        assert_eq!(runner.state().objects[&top].zone, Zone::Library);

        // CR 810.10a + CR 603.4: two shared counters fail, four qualify
        // both when the ability triggers and when it resolves.
        if team_poison == 2 {
            assert_window(&runner, None);
            continue;
        }
        assert_window(&runner, Some(source));
        runner.resolve_top();
        if let WaitingFor::OptionalEffectChoice {
            player: P0,
            source_id,
            ..
        } = runner.state().waiting_for
        {
            assert_eq!(source_id, source);
            runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .unwrap();
        }
        assert_window(&runner, None);
        let controller = &runner.state().players[0];
        assert!(controller.library.is_empty());
        assert_eq!(controller.hand.len(), casts + 1);
        assert!(controller.hand.contains(&top));
        assert_eq!(runner.state().objects[&top].zone, Zone::Hand);
    }
}

#[test]
fn hatchery_upkeep() {
    let db = shared_card_db().expect("integration cards");
    for poison in [2, 3] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::Untap);
        let source = scenario.add_real_card(P0, "Goliath Hatchery", Zone::Battlefield, db);
        let first = scenario.add_creature(P0, "First creature", 1, 1).id();
        let second = scenario.add_creature(P0, "Second creature", 2, 2).id();
        scenario.add_creature(P1, "Opposing creature", 3, 3);
        let mut runner = board(scenario, 2, poison);
        // CR 503.1a: upkeep triggers precede the active player's priority.
        runner.advance_to_upkeep();
        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert_eq!(runner.state().active_player, P0);
        assert_window(&runner, (poison == 3).then_some(source));
        if poison == 3 {
            // CR 608.2d: choose a creature on resolution. The subsequent
            // total toxic value calculation remains unsupported.
            pass_top(&mut runner);
            let WaitingFor::ChooseFromZoneChoice {
                player: P0,
                source_id,
                cards,
                count: 1,
                up_to: false,
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected Hatchery choice, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(*source_id, source);
            assert_eq!(cards.len(), 2);
            assert!(cards.contains(&first) && cards.contains(&second));
            runner
                .act(GameAction::SelectCards {
                    cards: vec![second],
                })
                .unwrap();
            assert_window(&runner, None);
        }
    }
}

#[test]
fn glider_attack() {
    let db = shared_card_db().expect("integration cards");
    for poison in [2, 3] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let glider = scenario.add_real_card(P0, "Incisor Glider", Zone::Battlefield, db);
        let ally = scenario.add_creature(P0, "Nonattacker", 2, 2).id();
        let enemy = scenario.add_creature(P1, "Opposing creature", 3, 3).id();
        let mut runner = board(scenario, 2, poison);
        runner.advance_to_combat();
        // CR 508.1m: the Glider attacks P1. Only P2 can qualify.
        runner
            .declare_attackers(&[(glider, AttackTarget::Player(P1))])
            .unwrap();
        assert_eq!(runner.state().phase, Phase::DeclareAttackers);
        let attackers = &runner.state().combat.as_ref().unwrap().attackers;
        assert_eq!(attackers.len(), 1);
        assert_eq!(attackers[0].object_id, glider);
        assert_eq!(attackers[0].defending_player, P1);
        assert_window(&runner, (poison == 3).then_some(glider));
        if poison == 3 {
            pass_top(&mut runner);
            assert_window(&runner, None);
        }
        let bonus = i32::from(poison == 3);
        for (id, power, toughness) in [
            (glider, 1 + bonus, 3 + bonus),
            (ally, 2 + bonus, 2 + bonus),
            (enemy, 3, 3),
        ] {
            let object = &runner.state().objects[&id];
            assert_eq!(
                (object.power, object.toughness),
                (Some(power), Some(toughness))
            );
        }
    }
}

fn cast_creature(runner: &mut GameRunner, source: ObjectId) {
    runner.cast(source).commit();
    assert_eq!(runner.state().stack.len(), 1);
    pass_top(runner);
    // CR 603.6a: observe the ETB before passing on any resulting trigger.
    assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
}

fn cast_evangelist(p1: u32, p2: u32, with_targets: bool) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("integration cards");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Vivisection Evangelist", Zone::Hand, db);
    scenario.add_creature(P0, "Friendly creature", 1, 1);
    let mut victims = Vec::new();
    if with_targets {
        victims.push(scenario.add_creature(P1, "First creature", 2, 2).id());
        victims.push(scenario.add_creature(P1, "Second creature", 3, 3).id());
    }
    scenario.add_basic_land(P0, ManaColor::White);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let mut runner = board(scenario, p1, p2);
    cast_creature(&mut runner, source);
    (runner, source, victims)
}

fn choose_second(runner: &mut GameRunner, source: ObjectId, victims: &[ObjectId]) {
    // CR 603.3d: announce the target while putting this trigger on the stack.
    let state = runner.state();
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        source_id: Some(id),
        target_slots,
        ..
    } = &state.waiting_for
    else {
        panic!("expected Evangelist targets, got {:?}", state.waiting_for);
    };
    assert_eq!(*id, source);
    let pending = state.pending_trigger.as_ref().unwrap();
    assert_eq!((pending.source_id, pending.controller), (source, P0));
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.pending_trigger_entry, Some(state.stack[0].id));
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(victims
        .iter()
        .all(|&id| legal.contains(&TargetRef::Object(id))));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victims[1])),
        })
        .unwrap();
    assert_window(runner, Some(source));
}

#[test]
fn evangelist_targets() {
    let (runner, _, victims) = cast_evangelist(2, 2, true);
    assert_window(&runner, None);
    for victim in victims {
        assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    }

    let (mut runner, source, victims) = cast_evangelist(2, 3, true);
    choose_second(&mut runner, source, &victims);
    pass_top(&mut runner);
    assert_window(&runner, None);
    // CR 701.8a: only the chosen creature goes to its owner's graveyard.
    assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&victims[1]].zone, Zone::Graveyard);

    // CR 603.3d: the condition holds but there is no legal target.
    let (runner, _, _) = cast_evangelist(2, 3, false);
    assert_window(&runner, None);
}

fn concede_p2(runner: &mut GameRunner, source: ObjectId) {
    // CR 104.3a: P2 leaves immediately, while P0's trigger remains.
    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    assert!(runner.state().players[2].is_eliminated);
    assert_window(runner, Some(source));
}

// CR 608.2a: check again on resolution. This control also passes with the
// old effect-level check. evangelist_targets distinguishes trigger creation.
#[test]
fn evangelist_recheck() {
    for (p1, expected) in [(2, Zone::Battlefield), (3, Zone::Graveyard)] {
        let (mut runner, source, victims) = cast_evangelist(p1, 3, true);
        choose_second(&mut runner, source, &victims);
        concede_p2(&mut runner, source);
        assert_eq!(runner.state().objects[&victims[1]].zone, Zone::Battlefield);
        let StackEntryKind::TriggeredAbility { ability, .. } = &runner.state().stack[0].kind else {
            unreachable!()
        };
        assert_eq!(ability.targets, [TargetRef::Object(victims[1])]);
        pass_top(&mut runner);
        assert_window(&runner, None);
        assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&victims[1]].zone, expected);
    }
}

// CR 603.5: this preservation control must already pass before the fix.
// The "unless" instruction is checked on resolution, even after P2 leaves.
#[test]
fn necrotitan_unless() {
    let db = shared_card_db().expect("integration cards");
    for (poison, leaves, expected) in [
        (3, false, Zone::Battlefield),
        (3, true, Zone::Graveyard),
        (2, false, Zone::Graveyard),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let titan = scenario.add_real_card(P0, "Ravenous Necrotitan", Zone::Hand, db);
        for _ in 0..4 {
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        let mut runner = board(scenario, 2, poison);
        cast_creature(&mut runner, titan);
        assert_window(&runner, Some(titan));
        if leaves {
            concede_p2(&mut runner, titan);
        }
        pass_top(&mut runner);
        assert_window(&runner, None);
        // CR 701.21a: when required, P0 sacrifices their only creature.
        assert_eq!(runner.state().objects[&titan].zone, expected);
    }
}
