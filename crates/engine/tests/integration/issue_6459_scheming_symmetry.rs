//! Scheming Symmetry — "Choose two target players." must require TWO DIFFERENT
//! players (CR 601.2c + CR 115.3: the same target — object or player — can't be
//! chosen multiple times for any one instance of the word "target").
//!
//! Regression for issue #6459: in a multiplayer game the same player could be
//! chosen for both slots. The per-instance distinctness filter in
//! `legal_targets_for_selected_slot` (`game/ability_utils.rs`) excluded
//! already-chosen OBJECTS but dropped `TargetRef::Player`, so player targets
//! within one instance of "target" were never kept distinct. The fix widens
//! that set from `HashSet<ObjectId>` to `HashSet<TargetRef>`.
//!
//! Proof is end-to-end at runtime: after the first player is chosen, choosing
//! that SAME player for the second slot is rejected (and the slot stays open),
//! while a DIFFERENT player is accepted (the discriminating behaviour).

use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, LibraryPosition, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::ScopedLibrarySearchCompletion;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{ResolvedLibraryShuffleCommand, ResolvedRulesCommand};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed card fixture"),
    )
}

fn add_spell(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let spell = add_card(scenario, P0, "Scheming Symmetry", Zone::Hand);
    let swamp = add_card(scenario, P0, "Swamp", Zone::Battlefield);
    (spell, swamp)
}

fn tap_land(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = engine::ai_support::legal_actions_full(runner.state());
    let tap = actions[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("the land has a legal mana action");
    runner.act(tap.clone()).expect("tap the printed land");
    assert!(runner.state().objects[&land].tapped);
}

#[test]
fn scheming_symmetry_rejects_choosing_the_same_player_twice() {
    let mut scenario = scenario();
    let (spell, swamp) = add_spell(&mut scenario);
    let mut runner = scenario.build();
    tap_land(&mut runner, swamp);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting the sorcery must be accepted");

    // First slot: all three players are legal. Choose P1.
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a per-slot TargetSelection, got {}",
            runner.waiting_for_kind()
        );
    };
    let slot0 = &target_slots[selection.current_slot];
    for pid in [P0, P1, P2] {
        assert!(
            slot0.legal_targets.contains(&TargetRef::Player(pid)),
            "{pid:?} must be a legal first-slot target, slot = {slot0:?}"
        );
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choosing P1 for the first slot must succeed");

    // Second slot: choosing the ALREADY-CHOSEN player P1 must be rejected
    // (CR 601.2c + CR 115.3), while the state stays on the same target slot.
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the second target slot, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(
        selection.current_slot, 1,
        "the duplicate-target check must run against the second target slot"
    );
    let slot1 = &target_slots[selection.current_slot];
    assert!(
        slot1.legal_targets.contains(&TargetRef::Player(P2)),
        "P2 must be a legal alternative in the second target slot, slot = {slot1:?}"
    );
    let reselect_same = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P1)),
    });
    assert!(
        reselect_same.is_err(),
        "CR 601.2c + CR 115.3 (issue #6459): choosing the already-chosen player \
         P1 for the second slot must be rejected"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "after the rejected reselection the second target slot must still be open"
    );

    // A DIFFERENT player (P2) is accepted, so the requirement is satisfiable —
    // proving the rejection is the distinctness rule, not a dead slot.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("choosing a different player (P2) for the second slot must succeed");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "with two distinct players chosen the spell must leave target selection, got {}",
        runner.waiting_for_kind()
    );
}

fn add_library(scenario: &mut GameScenario, seat: PlayerId) {
    for card in ["Plains", "Island", "Forest"] {
        add_card(scenario, seat, card, Zone::Library);
    }
}

fn library_identities(runner: &GameRunner, seat: PlayerId) -> Vec<(ObjectId, u64)> {
    runner
        .state()
        .library_of(seat)
        .iter()
        .map(|&id| (id, runner.state().objects[&id].incarnation))
        .collect()
}

fn assert_search(runner: &GameRunner, seat: PlayerId) {
    let WaitingFor::SearchChoice {
        player,
        library_owner: prompted_library,
        cards,
        count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected SearchChoice, got {}", runner.waiting_for_kind());
    };
    assert_eq!(*player, seat);
    assert_eq!(*prompted_library, Some(seat));
    assert_eq!(*count, 1);
    assert_eq!(cards.len(), runner.state().library_of(seat).len());
    assert!(runner
        .state()
        .library_of(seat)
        .iter()
        .all(|id| cards.contains(id)));
}

fn answer(runner: &mut GameRunner, card: ObjectId) -> Vec<GameEvent> {
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("choose from the scoped library")
        .events
}

fn receipts(runner: &GameRunner) -> Vec<&ResolvedLibraryShuffleCommand> {
    runner
        .state()
        .resolved_rules_journal
        .entries()
        .iter()
        .filter_map(|row| match &row.command {
            Some(ResolvedRulesCommand::LibraryShuffle(receipt)) => Some(receipt),
            _ => None,
        })
        .collect()
}

fn shuffled_seats(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn assert_completion(runner: &GameRunner, source: ObjectId, events: &[GameEvent]) {
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
        GameEvent::EffectResolved { kind: EffectKind::PutAtLibraryPosition, source_id, .. }
            if *source_id == source))
            .count(),
        1
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_scoped_library_search.is_none());
    assert!(runner.state().active_batch_delivery().is_none());
}

fn assert_spell_completion(runner: &GameRunner, spell: ObjectId, events: &[GameEvent]) {
    assert_completion(runner, spell, events);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Graveyard, .. }
            if *object_id == spell))
            .count(),
        1
    );
}

#[test]
fn scheming_symmetry_collects_in_apnap_order_before_shuffling_and_placing() {
    let mut scenario = scenario();
    let (spell, swamp) = add_spell(&mut scenario);
    for seat in [P0, P1, P2] {
        add_library(&mut scenario, seat);
    }
    add_card(&mut scenario, P1, "Courser of Kruphix", Zone::Battlefield);
    let mut runner = scenario.build();
    let p1_before = library_identities(&runner, P1);
    let p2_before = library_identities(&runner, P2);
    let p1_pick = p1_before[1].0;
    let p2_pick = p2_before[1].0;
    tap_land(&mut runner, swamp);
    let mut events = runner
        .cast(spell)
        .target_players(&[P2, P1])
        .resolve()
        .events()
        .to_vec();

    assert_search(&runner, P1);
    // CR 101.4: both searches are active before the first player answers.
    assert_eq!(runner.state().active_library_searches.iter().count(), 2);
    assert!(
        engine::game::derived::continuously_revealed_cards(runner.state())
            .contains(&p1_before[0].0)
    );

    events.extend(answer(&mut runner, p1_pick));
    assert_search(&runner, P2);
    let revealed = engine::game::derived::continuously_revealed_cards(runner.state());
    assert!(revealed.contains(&p1_before[0].0));
    assert!(!revealed.contains(&p1_pick));
    assert_eq!(library_identities(&runner, P1), p1_before);
    assert_eq!(library_identities(&runner, P2), p2_before);
    assert!(shuffled_seats(&events).is_empty());
    assert!(receipts(&runner).is_empty());

    events.extend(answer(&mut runner, p2_pick));
    assert_eq!(shuffled_seats(&events), [P1, P2]);
    let receipts = receipts(&runner);
    assert_eq!(receipts.len(), 2);
    // CR 701.24b: the found card stays outside the shuffle, then goes on top.
    for (receipt, (seat, pick)) in receipts.iter().zip([(P1, p1_pick), (P2, p2_pick)]) {
        assert_eq!(receipt.player, seat);
        assert_eq!(receipt.excluded, [pick]);
        assert_eq!(receipt.precondition_order[1], pick);
        assert_eq!(receipt.resulting_order[1], pick);
        assert_eq!(runner.state().library_of(seat).front(), Some(&pick));
    }
    assert!(engine::game::derived::continuously_revealed_cards(runner.state()).contains(&p1_pick));
    assert_spell_completion(&runner, spell, &events);
}

#[test]
fn scheming_symmetry_shuffles_one_shared_pile_excluding_both_finds() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let (spell, swamp) = add_spell(&mut scenario);
    add_library(&mut scenario, P0);
    add_card(&mut scenario, P0, "Grizzly Bears", Zone::Library);
    let mut runner = scenario.build();
    let before = library_identities(&runner, P0);
    assert_eq!(library_identities(&runner, P1), before);
    let p0_pick = before[1].0;
    let p1_pick = before[2].0;
    assert_eq!(runner.state().objects[&p1_pick].owner, P0);

    tap_land(&mut runner, swamp);
    let mut events = runner
        .cast(spell)
        .target_players(&[P1, P0])
        .resolve()
        .events()
        .to_vec();
    assert_search(&runner, P0);
    assert_eq!(runner.state().active_library_searches.iter().count(), 2);
    assert_eq!(library_identities(&runner, P0), before);

    events.extend(answer(&mut runner, p0_pick));
    assert_search(&runner, P1);
    assert_eq!(library_identities(&runner, P1), before);
    assert!(shuffled_seats(&events).is_empty());
    assert!(receipts(&runner).is_empty());

    events.extend(answer(&mut runner, p1_pick));
    assert_eq!(
        shuffled_seats(&events),
        [P0],
        "shuffle the shared pile once"
    );
    let receipts = receipts(&runner);
    assert_eq!(receipts.len(), 1);
    let receipt = receipts[0];
    let original_order: Vec<_> = before.iter().map(|&(id, _)| id).collect();
    assert_eq!(receipt.precondition_order, original_order);
    assert_eq!(receipt.excluded.len(), 2);
    for (index, pick) in [(1, p0_pick), (2, p1_pick)] {
        assert!(receipt.excluded.contains(&pick));
        assert_eq!(receipt.resulting_order[index], pick);
    }
    assert_eq!(runner.state().library_of(P0)[0], p1_pick);
    assert_eq!(runner.state().library_of(P1)[1], p0_pick);
    assert_spell_completion(&runner, spell, &events);
}

#[test]
fn scheming_symmetry_shared_find_is_exiled_once_by_opposition_agent() {
    assert_shared_find_with_opposition_agents(&[P0], P1, P0);
}

#[test]
fn scheming_symmetry_shared_find_uses_first_searchers_replacement() {
    // CR 608.2f + CR 614.6: P0 searches first, then exiles the Island due to
    // P1's Agent. P1 gets the permission, and P1's later move is impossible.
    assert_shared_find_with_opposition_agents(&[P0, P1], P0, P1);
}

fn assert_shared_find_with_opposition_agents(
    agent_controllers: &[PlayerId],
    exiler: PlayerId,
    grantee: PlayerId,
) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let (spell, swamp) = add_spell(&mut scenario);
    let winning_agent = agent_controllers
        .iter()
        .map(|&controller| {
            let agent = add_card(
                &mut scenario,
                controller,
                "Opposition Agent",
                Zone::Battlefield,
            );
            (controller, agent)
        })
        .collect::<std::collections::BTreeMap<_, _>>()[&grantee];
    let pick = add_card(&mut scenario, P0, "Island", Zone::Library);
    let mut runner = scenario.build();
    assert_eq!(runner.state().library_of(P0).len(), 1);
    assert_eq!(runner.state().library_of(P0).front(), Some(&pick));
    assert_eq!(runner.state().library_of(P0), runner.state().library_of(P1));

    tap_land(&mut runner, swamp);
    let mut events = runner
        .cast(spell)
        .target_players(&[P1, P0])
        .resolve()
        .events()
        .to_vec();
    // CR 701.23d + CR 701.23i: both searchers must find the sole shared card.
    assert_search(&runner, P0);
    assert_eq!(
        engine::game::turn_control::authorized_submitter_for_player(runner.state(), P0),
        grantee
    );
    events.extend(answer(&mut runner, pick));
    assert_search(&runner, P1);
    assert_eq!(
        engine::game::turn_control::authorized_submitter_for_player(runner.state(), P1),
        P0
    );
    events.extend(answer(&mut runner, pick));

    // CR 614.6: the modified find exiles the shared card before placement.
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Exile, .. }
                if *object_id == pick
            ))
            .count(),
        1
    );
    let exiled = &runner.state().objects[&pick];
    assert_eq!(exiled.zone, Zone::Exile);
    // CR 608.2c: the searcher performs the move and the Agent supplies the grant.
    assert_eq!(exiled.exiled_by, Some(exiler));
    let grants: Vec<_> = exiled
        .casting_permissions
        .iter()
        .filter_map(|permission| match permission {
            engine::types::ability::CastingPermission::PlayFromExile {
                granted_to,
                source_id,
                ..
            } => Some((*granted_to, *source_id)),
            _ => None,
        })
        .collect();
    assert_eq!(grants, [(grantee, Some(winning_agent))]);
    assert_eq!(shuffled_seats(&events), [P0]);
    let receipts = receipts(&runner);
    assert_eq!(receipts.len(), 1);
    assert!(receipts[0].precondition_order.is_empty());
    assert!(receipts[0].excluded.is_empty());
    assert!(receipts[0].resulting_order.is_empty());
    assert!(runner.state().library_of(P0).is_empty());
    assert_spell_completion(&runner, spell, &events);
}

#[test]
fn scheming_symmetry_skips_a_target_who_gains_shroud() {
    let mut scenario = scenario();
    let (spell, swamp) = add_spell(&mut scenario);
    let light = add_card(&mut scenario, P2, "Gilded Light", Zone::Hand);
    let plains = add_card(&mut scenario, P2, "Plains", Zone::Battlefield);
    let forest = add_card(&mut scenario, P2, "Forest", Zone::Battlefield);
    for seat in [P1, P2] {
        add_library(&mut scenario, seat);
    }
    let mut runner = scenario.build();
    let pick = runner.state().library_of(P1)[1];
    tap_land(&mut runner, swamp);

    runner.cast(spell).target_players(&[P2, P1]).commit();
    for _ in 0..3 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P2, .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2, .. }
    ));
    tap_land(&mut runner, plains);
    tap_land(&mut runner, forest);
    let mut events = runner.cast(light).resolve().events().to_vec();
    for _ in 0..3 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }

    // CR 608.2b: only the target that remains legal searches and shuffles.
    assert_search(&runner, P1);
    events.extend(answer(&mut runner, pick));
    assert_eq!(shuffled_seats(&events), [P1]);
    assert_eq!(runner.state().library_of(P1).front(), Some(&pick));
    assert_spell_completion(&runner, spell, &events);
}

#[test]
fn scheming_symmetry_preserves_the_other_target_when_a_player_concedes() {
    // CR 800.4a: a departing seat leaves the search while the live seat finishes.
    for concede_at_prompt in [false, true] {
        let mut scenario = scenario();
        let (spell, swamp) = add_spell(&mut scenario);
        for seat in [P1, P2] {
            add_library(&mut scenario, seat);
        }
        let mut runner = scenario.build();
        let pick = runner.state().library_of(P1)[1];
        tap_land(&mut runner, swamp);

        let mut cast = runner.cast(spell).target_players(&[P2, P1]).commit();
        let mut events = if concede_at_prompt {
            Vec::new()
        } else {
            cast.act(GameAction::Concede { player_id: P2 })
                .unwrap()
                .events
        };
        events.extend(cast.resolve().events().iter().cloned());
        assert_search(&runner, P1);
        events.extend(answer(&mut runner, pick));
        if concede_at_prompt {
            assert_search(&runner, P2);
            events.extend(
                runner
                    .act(GameAction::Concede { player_id: P2 })
                    .unwrap()
                    .events,
            );
        }

        assert_eq!(shuffled_seats(&events), [P1]);
        assert_eq!(runner.state().library_of(P1).front(), Some(&pick));
        assert_spell_completion(&runner, spell, &events);
    }
}

#[test]
fn scheming_symmetry_opposition_agent_exiles_every_opponents_find() {
    for other_seat in [P0, P2] {
        let mut scenario = scenario();
        let (spell, swamp) = add_spell(&mut scenario);
        add_card(&mut scenario, P0, "Opposition Agent", Zone::Battlefield);
        for seat in [P1, other_seat] {
            add_library(&mut scenario, seat);
        }
        let mut runner = scenario.build();
        let p1_pick = runner.state().library_of(P1)[1];
        let other_pick = runner.state().library_of(other_seat)[1];
        tap_land(&mut runner, swamp);
        let mut events = runner
            .cast(spell)
            .target_players(&[P1, other_seat])
            .resolve()
            .events()
            .to_vec();
        for (seat, pick) in if other_seat == P0 {
            [(P0, other_pick), (P1, p1_pick)]
        } else {
            [(P1, p1_pick), (P2, other_pick)]
        } {
            assert_search(&runner, seat);
            // CR 723.5: the Agent's controller submits each opponent's find.
            assert_eq!(
                engine::game::turn_control::authorized_submitter_for_player(runner.state(), seat),
                P0
            );
            events.extend(answer(&mut runner, pick));
        }

        let expected_shuffles = if other_seat == P0 { [P0, P1] } else { [P1, P2] };
        assert_eq!(shuffled_seats(&events), expected_shuffles);
        let receipts = receipts(&runner);
        assert_eq!(receipts.len(), 2);
        for (seat, pick) in [(P1, p1_pick), (other_seat, other_pick)] {
            let receipt = receipts
                .iter()
                .find(|receipt| receipt.player == seat)
                .unwrap();
            if seat == P0 {
                assert_eq!(runner.state().library_of(P0).front(), Some(&pick));
                assert_eq!(receipt.excluded, [pick]);
            } else {
                // CR 614.6: the modified find exiles the card before the shuffle.
                let exiled = &runner.state().objects[&pick];
                assert_eq!(exiled.zone, Zone::Exile);
                assert!(exiled.casting_permissions.iter().any(|permission| matches!(
                    permission,
                    engine::types::ability::CastingPermission::PlayFromExile { granted_to: P0, .. }
                )));
                assert!(receipt.excluded.is_empty());
            }
        }
        assert_spell_completion(&runner, spell, &events);
    }
}

#[test]
fn scheming_symmetry_shuffles_an_empty_library_without_prompting() {
    let mut scenario = scenario();
    let (spell, swamp) = add_spell(&mut scenario);
    add_library(&mut scenario, P2);
    let mut runner = scenario.build();
    let pick = runner.state().library_of(P2)[1];
    tap_land(&mut runner, swamp);

    let mut events = runner
        .cast(spell)
        .target_players(&[P2, P1])
        .resolve()
        .events()
        .to_vec();
    assert_search(&runner, P2);
    assert!(runner
        .state()
        .players_who_searched_library_this_turn
        .contains(&P1));
    events.extend(answer(&mut runner, pick));
    // CR 701.24e: shuffling the empty library still produces the shuffle.
    assert_eq!(shuffled_seats(&events), [P1, P2]);
    let receipts = receipts(&runner);
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].player, P1);
    assert!(receipts[0].precondition_order.is_empty());
    assert_eq!(runner.state().library_of(P2).front(), Some(&pick));
    assert_spell_completion(&runner, spell, &events);
}

#[test]
fn scheming_symmetry_shape_resolves_from_deceptive_divinations_chaos_trigger() {
    use engine::game::planechase::{active_plane, PlanarDieFace};
    use engine::types::format::FormatConfig;
    use engine::types::game_state::GameRng;

    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let plane = add_card(&mut scenario, P0, "Deceptive Divination", Zone::Command);
    for seat in [P0, P1] {
        add_library(&mut scenario, seat);
    }
    let mut runner = scenario.build();
    runner.state_mut().planar_controller = Some(P0);
    assert_eq!(active_plane(runner.state()), Some(plane));
    let rolled_chaos = |event: &GameEvent| {
        matches!(
            event,
            GameEvent::PlanarDieRolled {
                face: PlanarDieFace::Chaos,
                ..
            }
        )
    };
    let seed = (0..512)
        .find(|&seed| {
            let mut probe = GameRunner::from_state(runner.state().clone());
            probe.state_mut().rng = GameRng::seed_from_u64(seed);
            probe
                .act(GameAction::RollPlanarDie)
                .is_ok_and(|result| result.events.iter().any(rolled_chaos))
        })
        .expect("the plane can roll chaos");
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    let mut events = runner.act(GameAction::RollPlanarDie).unwrap().events;
    // CR 901.9b: the die result triggers the plane's chaos ability.
    assert!(events.iter().any(rolled_chaos));

    for seat in [P1, P0] {
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection {
                player: P0, source_id: Some(source), selection, ..
            } if *source == plane && selection.current_legal_targets.contains(&TargetRef::Player(seat))
        ));
        events.extend(
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(seat)),
                })
                .unwrap()
                .events,
        );
    }
    let trigger = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == plane)
        .expect("the targeted chaos trigger is on the stack")
        .id;
    for _ in 0..3 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }

    let picks = [P0, P1].map(|seat| (seat, runner.state().library_of(seat)[1]));
    for (seat, pick) in picks {
        assert_search(&runner, seat);
        events.extend(answer(&mut runner, pick));
    }
    for (seat, pick) in picks {
        assert_eq!(runner.state().library_of(seat).front(), Some(&pick));
    }
    assert_eq!(shuffled_seats(&events), [P0, P1]);
    assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == trigger)).count(), 1);
    assert_completion(&runner, plane, &events);
}

#[test]
fn scheming_symmetry_admission_rejects_riders_and_other_search_shapes() {
    use engine::types::ability::{
        AbilityCondition, ControllerRef, Effect, FilterProp, PlayerFilter, QuantityExpr,
        ResolvedAbility, SearchDestinationSplit, SubAbilityLink, TargetFilter, TypedFilter,
    };

    // These are synthetic one-field mutations of the resolved spell. The
    // nearest printed card for each is the Scheming Symmetry cast below.
    type Mutation = (&'static str, usize, fn(&mut ResolvedAbility));
    let mutations: [Mutation; 7] = [
        ("split destination", 1, |search| {
            let Effect::SearchLibrary { split, .. } = &mut search.effect else {
                unreachable!()
            };
            *split = Some(SearchDestinationSplit {
                primary_destination: Zone::Battlefield,
                primary_count: 1,
                primary_enter_tapped: Default::default(),
                primary_enters_under: None,
                rest_destination: Zone::Hand,
                rest_enters_under: None,
                rest_enter_tapped: Default::default(),
            });
        }),
        ("shuffle condition", 1, |search| {
            search.sub_ability.as_mut().unwrap().condition = Some(AbilityCondition::IsYourTurn);
        }),
        ("placement scope", 1, |search| {
            search
                .sub_ability
                .as_mut()
                .unwrap()
                .sub_ability
                .as_mut()
                .unwrap()
                .player_scope = Some(PlayerFilter::All);
        }),
        ("placement sibling link", 1, |search| {
            search
                .sub_ability
                .as_mut()
                .unwrap()
                .sub_ability
                .as_mut()
                .unwrap()
                .sub_link = SubAbilityLink::SequentialSibling;
        }),
        ("count two", 2, |search| {
            let Effect::SearchLibrary { count, .. } = &mut search.effect else {
                unreachable!()
            };
            *count = QuantityExpr::Fixed { value: 2 };
        }),
        ("filter controller", 1, |search| {
            let Effect::SearchLibrary { filter, .. } = &mut search.effect else {
                unreachable!()
            };
            *filter = TargetFilter::Typed(TypedFilter::card().controller(ControllerRef::You));
        }),
        ("filter property", 1, |search| {
            let Effect::SearchLibrary { filter, .. } = &mut search.effect else {
                unreachable!()
            };
            *filter = TargetFilter::Typed(
                TypedFilter::card().properties(vec![FilterProp::RepresentedByCard]),
            );
        }),
    ];
    let mut scenario = scenario();
    let (spell, swamp) = add_spell(&mut scenario);
    for seat in [P1, P2] {
        add_library(&mut scenario, seat);
    }
    let mut runner = scenario.build();
    tap_land(&mut runner, swamp);
    let cast = runner.cast(spell).target_players(&[P1, P2]).commit();

    let mut admitted = GameRunner::from_state(cast.state().clone());
    for _ in 0..3 {
        admitted.act(GameAction::PassPriority).unwrap();
    }
    assert_search(&admitted, P1);
    let pending = admitted
        .state()
        .pending_scoped_library_search
        .as_ref()
        .expect("printed resolved chain is admissible at the resolution seam");
    assert!(matches!(
        &pending.ability.effect,
        Effect::SearchLibrary { filter, .. }
            if *filter == TargetFilter::Typed(TypedFilter::card())
    ));
    assert_eq!(
        pending.completion,
        ScopedLibrarySearchCompletion::ShuffleThenPlace {
            position: LibraryPosition::Top
        }
    );

    assert!(pending.after_scope.is_none());

    for (label, expected_count, mutate) in mutations {
        let mut game = GameRunner::from_state(cast.state().clone());
        let root = game
            .state_mut()
            .stack
            .back_mut()
            .unwrap()
            .ability_mut()
            .unwrap();
        let search = root
            .sub_ability
            .as_deref_mut()
            .expect("resolved search child");
        mutate(search);
        for _ in 0..3 {
            if !matches!(game.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            game.act(GameAction::PassPriority).unwrap();
        }
        assert!(
            matches!(
                &game.state().waiting_for,
                WaitingFor::SearchChoice {
                    player: P1,
                    library_owner: Some(P1),
                    cards,
                    count,
                    ..
                } if !cards.is_empty() && *count == expected_count
            ),
            "{label} must reach P1's search for {expected_count}, found {:?}",
            game.state().waiting_for
        );
        assert!(
            game.state().pending_scoped_library_search.is_none(),
            "{label} must keep the ordinary search route"
        );
    }

    // A search condition true for one target (P0, on P0's turn) and false for
    // the other (P1) keeps the ordinary route: only P0 searches.
    let mut conditioned = self::scenario();
    let (spell, swamp) = add_spell(&mut conditioned);
    for seat in [P0, P1] {
        add_library(&mut conditioned, seat);
    }
    let mut runner = conditioned.build();
    let p1_before = library_identities(&runner, P1);
    let p0_pick = runner.state().library_of(P0)[1];
    tap_land(&mut runner, swamp);
    let cast = runner.cast(spell).target_players(&[P0, P1]).commit();
    let mut game = GameRunner::from_state(cast.state().clone());
    let root = game
        .state_mut()
        .stack
        .back_mut()
        .unwrap()
        .ability_mut()
        .unwrap();
    root.sub_ability
        .as_deref_mut()
        .expect("resolved search child")
        .condition = Some(AbilityCondition::IsYourTurn);
    for _ in 0..3 {
        if !matches!(game.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        game.act(GameAction::PassPriority).unwrap();
    }
    assert_search(&game, P0);
    assert!(
        game.state().pending_scoped_library_search.is_none(),
        "search condition must keep the ordinary search route"
    );
    let events = answer(&mut game, p0_pick);
    assert!(
        !matches!(game.state().waiting_for, WaitingFor::SearchChoice { .. }),
        "P1's false condition skips its search, found {:?}",
        game.state().waiting_for
    );
    assert_eq!(game.state().library_of(P0).front(), Some(&p0_pick));
    assert_eq!(library_identities(&game, P1), p1_before);
    assert!(matches!(
        game.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(game.state().stack.is_empty() && game.state().resolution_stack.is_empty());
    assert!(game.state().pending_scoped_library_search.is_none());
    assert!(events.iter().any(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Graveyard, .. }
            if *object_id == spell)));
}

fn assert_search_prohibition(
    permanent: &str,
    permanent_controller: PlayerId,
    expected_searchers: &[PlayerId],
) {
    let mut scenario = scenario();
    let (spell, swamp) = add_spell(&mut scenario);
    add_card(
        &mut scenario,
        permanent_controller,
        permanent,
        Zone::Battlefield,
    );
    for seat in [P0, P1] {
        add_library(&mut scenario, seat);
    }
    let mut runner = scenario.build();
    let picks = [P0, P1].map(|seat| runner.state().library_of(seat)[1]);
    tap_land(&mut runner, swamp);

    let mut events = runner
        .cast(spell)
        .target_players(&[P1, P0])
        .resolve()
        .events()
        .to_vec();
    for &seat in expected_searchers {
        assert_search(&runner, seat);
        events.extend(answer(&mut runner, picks[seat.0 as usize]));
    }

    // CR 609.3: The spell still shuffles a library whose search was prohibited.
    assert_eq!(shuffled_seats(&events), [P0, P1]);
    let receipts = receipts(&runner);
    assert_eq!(receipts.len(), 2);
    for (receipt, (seat, pick)) in receipts.iter().zip([P0, P1].into_iter().zip(picks)) {
        assert_eq!(receipt.player, seat);
        if expected_searchers.contains(&seat) {
            assert_eq!(receipt.excluded, [pick]);
            assert_eq!(runner.state().library_of(seat).front(), Some(&pick));
        } else {
            assert!(receipt.excluded.is_empty());
            let library = runner.state().library_of(seat);
            assert!(library
                .iter()
                .copied()
                .eq(receipt.resulting_order.iter().copied()));
        }
    }
    assert_spell_completion(&runner, spell, &events);
}

#[test]
fn scheming_symmetry_prohibition_casters_ashiok_allows_both_searches() {
    assert_search_prohibition("Ashiok, Dream Render", P0, &[P0, P1]);
}

#[test]
fn scheming_symmetry_prohibition_opponents_ashiok_stops_only_caster() {
    assert_search_prohibition("Ashiok, Dream Render", P1, &[P1]);
}

#[test]
fn scheming_symmetry_prohibition_casters_stranglehold_stops_only_opponent() {
    assert_search_prohibition("Stranglehold", P0, &[P0]);
}
