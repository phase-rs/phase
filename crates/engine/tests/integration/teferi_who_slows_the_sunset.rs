//! Teferi, Who Slows the Sunset — the [+1] has three independent optional
//! target slots and applies the two tap-state instructions to their union.
//!
//! CR 115.1c + CR 115.6: each printed "up to one target" is an independent
//! target occurrence that may be declined. CR 608.2c: "the chosen permanents"
//! names the complete set announced by that instruction. CR 701.26a-b: tap and
//! untap are status changes; CR 119.3: the ability still gains 2 life.

use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, Effect, StaticCondition, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn teferi_plus_one_index(runner: &engine::game::scenario::GameRunner, teferi: ObjectId) -> usize {
    runner.state().objects[&teferi]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: 1 })))
        .expect("Teferi's [+1] loyalty ability must be present")
}

fn activate_teferi_plus_one_with_bulk_targets(
    runner: &mut engine::game::scenario::GameRunner,
    teferi: ObjectId,
    targets: Vec<TargetRef>,
) {
    let ability_index = teferi_plus_one_index(runner, teferi);
    runner
        .act(GameAction::ActivateAbility {
            source_id: teferi,
            ability_index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("Teferi's [+1] activation must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "Teferi's [+1] must expose its target-selection window"
    );
    runner
        .act(GameAction::SelectTargets { targets })
        .expect("bulk target submission must be accepted");
    runner.advance_until_stack_empty();
}

#[test]
fn plus_one_targets_artifact_creature_and_land_and_applies_to_all_three() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let own_artifact = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let own_creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let opponent_land = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();

    runner
        .state_mut()
        .objects
        .get_mut(&own_artifact)
        .unwrap()
        .tapped = true;
    runner
        .state_mut()
        .objects
        .get_mut(&own_creature)
        .unwrap()
        .tapped = true;

    let ability_index = teferi_plus_one_index(&runner, teferi);

    let outcome = runner
        .activate(teferi, ability_index)
        .target_objects(&[own_artifact, own_creature, opponent_land])
        .resolve();

    assert!(!outcome.state().objects[&own_artifact].tapped);
    assert!(!outcome.state().objects[&own_creature].tapped);
    assert!(outcome.state().objects[&opponent_land].tapped);
    assert_eq!(outcome.life_delta(P0), 2);
    assert!(!matches!(
        outcome.final_waiting_for(),
        WaitingFor::TargetSelection { .. }
    ));
}

#[test]
fn plus_one_bulk_select_targets_accepts_all_three_slots() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let artifact = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let land = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&artifact)
        .unwrap()
        .tapped = true;
    runner
        .state_mut()
        .objects
        .get_mut(&creature)
        .unwrap()
        .tapped = true;

    activate_teferi_plus_one_with_bulk_targets(
        &mut runner,
        teferi,
        vec![
            TargetRef::Object(artifact),
            TargetRef::Object(creature),
            TargetRef::Object(land),
        ],
    );

    assert!(!runner.state().objects[&artifact].tapped);
    assert!(!runner.state().objects[&creature].tapped);
    assert!(runner.state().objects[&land].tapped);
    assert_eq!(runner.life(P0), 22);
}

#[test]
fn plus_one_bulk_select_targets_accepts_zero_targets() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();

    activate_teferi_plus_one_with_bulk_targets(&mut runner, teferi, vec![]);

    assert_eq!(runner.life(P0), 22);
    assert!(runner.state().stack.is_empty());
}

#[test]
fn plus_one_bulk_duplicate_target_untaps_once_after_removing_one_stun_counter() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let artifact_creature = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    scenario.with_counter(artifact_creature, CounterType::Stun, 1);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&artifact_creature)
        .unwrap()
        .tapped = true;

    activate_teferi_plus_one_with_bulk_targets(
        &mut runner,
        teferi,
        vec![
            TargetRef::Object(artifact_creature),
            TargetRef::Object(artifact_creature),
        ],
    );

    let object = &runner.state().objects[&artifact_creature];
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied()
            .unwrap_or(0),
        0
    );
    assert!(
        object.tapped,
        "one untap attempt removes the stun counter only"
    );
    assert_eq!(runner.life(P0), 22);
}

#[test]
fn duel_for_dominance_plural_reader_retains_both_targets() {
    const DUEL_FOR_DOMINANCE: &str = "Choose target creature you control and target creature you don't control. If you control three or more creatures with different powers, put a +1/+1 counter on the chosen creature you control. Then the chosen creatures fight each other.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario.add_creature(P0, "Mine", 2, 10).id();
    let opponent = scenario.add_creature(P1, "Opponent", 4, 10).id();
    scenario.add_creature(P0, "Coven A", 5, 5);
    scenario.add_creature(P0, "Coven B", 6, 6);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Duel for Dominance", true, DUEL_FOR_DOMINANCE)
        .id();
    let mut runner = scenario.build();

    let outcome = runner
        .cast(spell)
        .target_objects(&[mine, opponent])
        .resolve();

    assert_eq!(outcome.damage_marked(opponent), 3);
    assert_eq!(outcome.damage_marked(mine), 4);
}

fn teferi_minus_seven_index(
    runner: &engine::game::scenario::GameRunner,
    teferi: ObjectId,
) -> usize {
    runner.state().objects[&teferi]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -7 })))
        .expect("Teferi's [−7] loyalty ability must be present")
}

fn hand_count(runner: &engine::game::scenario::GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn set_teferi_loyalty(
    runner: &mut engine::game::scenario::GameRunner,
    teferi: ObjectId,
    loyalty: u32,
) {
    let obj = runner.state_mut().objects.get_mut(&teferi).unwrap();
    obj.set_loyalty(Some(loyalty));
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, loyalty);
}

/// CR 114.1 + CR 114.4 + CR 502.3 + CR 504.1: Resolving Teferi's [−7] loyalty
/// ability creates an emblem in the command zone with two sibling static
/// abilities: untapping all permanents during each opponent's untap step, and
/// drawing a card during each opponent's draw step.
#[test]
fn minus_seven_creates_emblem_in_command_zone_with_two_static_abilities() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    let ability_index = teferi_minus_seven_index(&runner, teferi);
    let outcome = runner.activate(teferi, ability_index).resolve();
    let state = outcome.state();

    let emblem_id = state
        .command_zone
        .iter()
        .find(|&&id| state.objects[&id].is_emblem)
        .copied()
        .expect("command zone must contain the created emblem");

    let emblem = &state.objects[&emblem_id];
    assert!(emblem.is_emblem, "object must be marked as emblem");
    assert_eq!(emblem.zone, Zone::Command);
    assert_eq!(emblem.controller, P0);
    assert!(
        emblem.trigger_definitions.is_empty(),
        "emblem must not have triggered abilities"
    );
    assert_eq!(
        emblem.static_definitions.len(),
        2,
        "emblem must carry exactly two static abilities"
    );

    let untap_static = emblem
        .static_definitions
        .iter_unchecked()
        .find(|d| d.mode == StaticMode::UntapsDuringEachOtherPlayersUntapStep)
        .expect("emblem must have UntapsDuringEachOtherPlayersUntapStep");
    assert_eq!(
        untap_static.condition,
        Some(StaticCondition::DuringOpponentsTurn)
    );
    assert_eq!(untap_static.active_zones, vec![Zone::Command]);

    let draw_static = emblem
        .static_definitions
        .iter_unchecked()
        .find(|d| d.mode == StaticMode::DrawsDuringEachOtherPlayersDrawStep)
        .expect("emblem must have DrawsDuringEachOtherPlayersDrawStep");
    assert_eq!(
        draw_static.condition,
        Some(StaticCondition::DuringOpponentsTurn)
    );
    assert_eq!(draw_static.active_zones, vec![Zone::Command]);
}

/// CR 502.3 + CR 114.4: In each opponent's untap step, permanents controlled by
/// the emblem's controller untap at the same time as the active player's permanents.
#[test]
fn emblem_untaps_controller_permanents_during_opponent_untap_step() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let artifact = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let land = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);

    let opponent_creature = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    // Tap P0's permanents and P1's permanent
    runner
        .state_mut()
        .objects
        .get_mut(&artifact)
        .unwrap()
        .tapped = true;
    runner
        .state_mut()
        .objects
        .get_mut(&creature)
        .unwrap()
        .tapped = true;
    runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    runner
        .state_mut()
        .objects
        .get_mut(&opponent_creature)
        .unwrap()
        .tapped = true;

    // Resolve Teferi's −7 to get the emblem
    let ability_index = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, ability_index).resolve();

    // Advance to P1's turn (opponent's turn)
    runner.advance_to_phase(Phase::Upkeep);

    assert_eq!(
        runner.state().active_player,
        P1,
        "active player must now be P1"
    );
    // In P1's untap step, P0's permanents untap alongside P1's
    assert!(
        !runner.state().objects[&artifact].tapped,
        "P0 artifact should be untapped"
    );
    assert!(
        !runner.state().objects[&creature].tapped,
        "P0 creature should be untapped"
    );
    assert!(
        !runner.state().objects[&land].tapped,
        "P0 land should be untapped"
    );
    assert!(
        !runner.state().objects[&opponent_creature].tapped,
        "P1 creature should be untapped"
    );
}

/// CR 504.1 + CR 121.2c + CR 113.6: During each opponent's draw step, the active
/// player draws for their turn, and then the emblem's controller draws a card as
/// part of the draw step turn-based action without using the stack.
#[test]
fn emblem_draws_card_during_opponent_draw_step() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);

    // Setup libraries for both players
    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    // Create the emblem
    let ability_index = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, ability_index).resolve();

    let p0_initial_hand = hand_count(&runner, P0);
    let p1_initial_hand = hand_count(&runner, P1);

    // Advance to P1's draw step
    runner.advance_to_phase(Phase::Draw);

    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        hand_count(&runner, P1),
        p1_initial_hand + 1,
        "active player P1 should have drawn 1 card"
    );
    assert_eq!(
        hand_count(&runner, P0),
        p0_initial_hand + 1,
        "emblem controller P0 should have drawn 1 card during opponent's draw step"
    );
    assert!(
        runner.state().stack.is_empty(),
        "draw step draws must occur without using the stack"
    );
}

fn draw_event_players(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn { player_id, .. } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn advance_to_phase_and_turn_collecting_events(
    runner: &mut engine::game::scenario::GameRunner,
    target_phase: Phase,
    target_player: PlayerId,
) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..200 {
        if runner.state().phase == target_phase && runner.state().active_player == target_player {
            return events;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                events.extend(
                    runner
                        .pass_holding_team()
                        .expect("priority pass while advancing turn"),
                );
            }
            WaitingFor::DeclareAttackers { .. } => {
                events.extend(
                    runner
                        .act(GameAction::DeclareAttackers {
                            attacks: vec![],
                            bands: vec![],
                        })
                        .expect("empty attacker declaration")
                        .events,
                );
            }
            WaitingFor::DeclareBlockers { .. } => {
                events.extend(
                    runner
                        .act(GameAction::DeclareBlockers {
                            assignments: vec![],
                        })
                        .expect("empty blocker declaration")
                        .events,
                );
            }
            _ => break,
        }
    }
    events
}

fn pass_until_priority_of(
    runner: &mut engine::game::scenario::GameRunner,
    expected_player: PlayerId,
) {
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == expected_player
        ) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority pass while handing priority to seat");
    }
    panic!(
        "did not reach priority for {expected_player:?}; waiting_for={:?}",
        runner.state().waiting_for
    );
}

/// CR 504.1 + CR 121.2c + CR 800.1: In a 3-player game where both P0 and P2
/// hold Teferi emblems, P1's draw step emits `CardDrawn` in strict turn order
/// `P1, P2, P0` (active player first, then nonactive seats in turn order), and
/// each emblem skips its own controller's draw step.
#[test]
fn emblem_multiplayer_apnap_order_and_no_self_draw() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let p0_teferi =
        scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let p2_teferi =
        scenario.add_real_card(P2, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);

    // Give every seat ample library cards so an unexpected extra draw cannot be
    // masked by an empty library.
    for _ in 0..6 {
        scenario.add_real_card(P0, "Plains", Zone::Library, db);
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
        scenario.add_real_card(P2, "Island", Zone::Library, db);
    }

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, p0_teferi, 7);
    set_teferi_loyalty(&mut runner, p2_teferi, 7);

    // P0 resolves Teferi's −7 during P0's main phase.
    let p0_minus_seven = teferi_minus_seven_index(&runner, p0_teferi);
    let outcome = runner.activate(p0_teferi, p0_minus_seven).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));

    // Advance to P2's PreCombatMain and resolve P2's Teferi −7.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P2);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    let p2_minus_seven = teferi_minus_seven_index(&runner, p2_teferi);
    let outcome = runner.activate(p2_teferi, p2_minus_seven).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));

    // P0's draw step: P0 draws for turn, P2 draws from P2's emblem, and P0's
    // own emblem skips P0.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
    let p0_draw_events = advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority after P0's draw-step draws; got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        draw_event_players(&p0_draw_events),
        vec![P0, P2],
        "on P0's draw step, P0 draws first, then P2; P0's own emblem must not self-draw"
    );

    // P1's draw step: active player P1 draws first, then nonactive seats with
    // emblems in turn order — P2 before P0 (CR 121.2c).
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P1);
    let p1_draw_events = advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority after P1's draw-step draws; got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        draw_event_players(&p1_draw_events),
        vec![P1, P2, P0],
        "CR 121.2c: P1's draw step must emit CardDrawn in strict turn order P1, P2, P0"
    );

    // P2's draw step: P2 draws for turn, P0 draws from P0's emblem, and P2's
    // own emblem skips P2.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P2);
    let p2_draw_events = advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "P2 must hold priority after P2's draw-step draws; got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        draw_event_players(&p2_draw_events),
        vec![P2, P0],
        "on P2's draw step, P2 draws first, then P0; P2's own emblem must not self-draw"
    );
}

/// CR 502.3 + CR 122.1d: Overlapping untap grants (Teferi's emblem + Seedborn
/// Muse) contribute to the single simultaneous CR 502.3 untap action. A tapped
/// Seedborn Muse with one stun counter (from Floodpits Drowner) removes that
/// counter instead of untapping and remains tapped at P1's upkeep.
#[test]
fn overlapping_emblem_and_seedborn_muse_remove_one_stun_counter_only() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let muse = scenario.add_real_card(P0, "Seedborn Muse", Zone::Battlefield, db);
    let plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);

    let drowner = scenario.add_real_card(P1, "Floodpits Drowner", Zone::Hand, db);
    scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario.add_real_card(P1, "Island", Zone::Library, db);

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    // P0 resolves Teferi's −7 emblem.
    let minus_seven = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, minus_seven).resolve();

    // Tap P0's Plains as a positive control (no stun counter -> must untap).
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("tapping Plains for mana");
    assert!(runner.state().objects[&plains].tapped);

    // Advance to P0's end step and hand priority to P1.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::End, P0);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    pass_until_priority_of(&mut runner, P1);

    // P1 flashes in Floodpits Drowner and resolves its enters trigger targeting
    // Seedborn Muse.
    let cast_outcome = runner.cast(drowner).target_object(muse).resolve();
    assert!(
        matches!(
            cast_outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ),
        "Drowner and its enters trigger must settle cleanly; got {:?}",
        cast_outcome.final_waiting_for()
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Drowner and its enters trigger must settle cleanly; got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after Drowner enters trigger resolves"
    );
    assert!(
        runner.state().objects[&muse].tapped,
        "reach: Drowner tapped Seedborn Muse"
    );
    assert_eq!(
        runner.state().objects[&muse]
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied()
            .unwrap_or(0),
        1,
        "reach: Drowner put one stun counter on Seedborn Muse"
    );

    // Advance into P1's upkeep (after P1's untap step).
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);

    let muse_obj = &runner.state().objects[&muse];
    assert!(
        muse_obj.tapped,
        "CR 502.3 + CR 122.1d: overlapping Seedborn Muse and Teferi emblem must apply one untap replacement and leave Muse tapped"
    );
    assert_eq!(
        muse_obj
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied()
            .unwrap_or(0),
        0,
        "CR 122.1d: the single untap attempt must remove the stun counter"
    );
    assert!(
        !runner.state().objects[&plains].tapped,
        "positive control: P0's unstunned Plains must still untap during P1's untap step"
    );
}

/// CR 102.3 + CR 805.4 + CR 502.3 + CR 121.2d: In a 4-player Two-Headed Giant
/// game (P0+P1 vs P2+P3), P1 controls Teferi's emblem, Seedborn Muse, Grim
/// Monolith, and a Plains.
/// - During the opposing team's (P2+P3) untap step, P1's emblem/Muse untap both
///   P1's Grim Monolith and P1's Plains.
/// - During P1's own team's (P0+P1, represented by P0) untap step, normal
///   shared-turn untap (`players::turn_players`) untaps P1's Plains while P1's
///   Grim Monolith stays tapped (neither Teferi's emblem nor Seedborn Muse
///   grants an untap on P1's own team's turn).
/// - On both teams' draw steps, the active team chooses its draw order before
///   P1's emblem draw (opposing turn only).
#[test]
fn two_headed_giant_emblem_skips_team_untap_and_untaps_on_opposing_team_turn() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P1, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let _muse = scenario.add_real_card(P1, "Seedborn Muse", Zone::Battlefield, db);
    let monolith = scenario.add_real_card(P1, "Grim Monolith", Zone::Battlefield, db);
    let plains = scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);

    for seat in [P0, P1, P2, P3] {
        for _ in 0..6 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);
    assert_eq!(
        runner.state().active_player,
        P0,
        "Team 0 starts with P0 representing the shared turn"
    );

    // P1 resolves Teferi's −7 during Team 0's shared main phase (CR 805.5a).
    let minus_seven = teferi_minus_seven_index(&runner, teferi);
    apply(
        runner.state_mut(),
        P1,
        GameAction::ActivateAbility {
            source_id: teferi,
            ability_index: minus_seven,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P1 activates Teferi −7 on shared team main phase");
    runner.advance_until_stack_empty();
    assert!(
        runner
            .state()
            .command_zone
            .iter()
            .any(|id| runner.state().objects[id].is_emblem
                && runner.state().objects[id].controller == P1),
        "reach: P1's Teferi emblem is in the command zone"
    );

    // P1 taps both Grim Monolith and Plains for mana.
    let monolith_mana_ability = runner.state().objects[&monolith]
        .abilities
        .iter()
        .position(|a| matches!(*a.effect, Effect::Mana { .. }))
        .expect("Grim Monolith must have its mana ability");
    for (source_id, ability_index) in [(monolith, monolith_mana_ability), (plains, 0)] {
        apply(
            runner.state_mut(),
            P1,
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P1 taps permanent for mana");
    }
    assert!(
        runner.state().objects[&monolith].tapped && runner.state().objects[&plains].tapped,
        "reach: both Grim Monolith and Plains are tapped before opposing team's turn"
    );

    // Advance to the opposing team's (Team 1, representative P2) upkeep.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P2);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(
        !runner.state().objects[&monolith].tapped && !runner.state().objects[&plains].tapped,
        "CR 102.3 + CR 502.3: P1's emblem/Seedborn Muse must untap P1's Grim Monolith and Plains during the opposing team's untap step"
    );

    // Advance into Team 1's draw step: Team 1 chooses its draw order (CR 121.2d
    // + CR 805.6a), then P1 gets the emblem draw.
    let mut team1_draw_events =
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder { player, candidates, .. }
                if *player == P2 && candidates == &[P2, P3]
        ),
        "CR 121.2d: Team 1 must choose its draw order; got {:?}",
        runner.state().waiting_for
    );
    let order_result = runner
        .act(GameAction::ChooseDrawStepPlayer { player: P3 })
        .expect("Team 1 chooses P3 to draw first");
    team1_draw_events.extend(order_result.events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "Team 1 must hold priority after draw step finishes; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        draw_event_players(&team1_draw_events),
        vec![P3, P2, P1],
        "CR 805.6a + CR 121.2d: Team 1 draws in its chosen order (P3, P2), then P1 draws from Teferi's emblem"
    );

    // Pass Team 1's priority so Team 0 holds priority, then P1 re-taps both
    // Grim Monolith and Plains before Team 0's next untap step.
    runner
        .pass_holding_team()
        .expect("Team 1 passes priority in draw step");
    for (source_id, ability_index) in [(monolith, monolith_mana_ability), (plains, 0)] {
        apply(
            runner.state_mut(),
            P1,
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P1 re-taps permanent for mana");
    }
    assert!(
        runner.state().objects[&monolith].tapped && runner.state().objects[&plains].tapped,
        "reach: both Grim Monolith and Plains are tapped before Team 0's next untap step"
    );

    // Advance to Team 0's next upkeep (P0 representing Team 0 again).
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(
        !runner.state().objects[&plains].tapped,
        "CR 502.3 + CR 805.4: normal shared-turn untap must untap active teammate P1's Plains on Team 0's turn"
    );
    assert!(
        runner.state().objects[&monolith].tapped,
        "CR 102.3 + CR 805.4 + CR 502.3: neither Teferi's emblem nor Seedborn Muse may untap P1's Grim Monolith during P1's own team's untap step"
    );

    // Advance into Team 0's draw step: Team 0 chooses its draw order and P1
    // draws only once (shared-team draw, CR 805.4b), not an extra emblem draw.
    let mut team0_draw_events =
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P0);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder { player, candidates, .. }
                if *player == P0 && candidates == &[P0, P1]
        ),
        "CR 121.2d: Team 0 must choose its draw order; got {:?}",
        runner.state().waiting_for
    );
    let team0_order_result = runner
        .act(GameAction::ChooseDrawStepPlayer { player: P1 })
        .expect("Team 0 chooses P1 to draw first");
    team0_draw_events.extend(team0_order_result.events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "Team 0 must hold priority after draw step finishes; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        draw_event_players(&team0_draw_events),
        vec![P1, P0],
        "CR 102.3 + CR 805.4b + CR 121.2d: Team 0 draws in its chosen order without an extra emblem draw for P1"
    );
}

/// CR 121.2d + CR 805.6a + CR 614.11a: In Two-Headed Giant, P1 has Teferi's
/// emblem, P2 activates Words of Wind during Team 1's upkeep, and P3 controls
/// Quantum Riddler (the only permanent P3 controls) with an empty hand.
/// - Selecting P3 first lets P3 draw two cards via Quantum Riddler BEFORE P2's
///   Words of Wind bounces Quantum Riddler, and then P1 draws from Teferi's
///   emblem before priority (`[P3, P3, P1]`).
/// - Selecting P2 first settles Words of Wind first, bouncing Quantum Riddler
///   before P3 draws so P3 draws only one card (`[P3, P1]`).
#[test]
fn two_headed_giant_active_team_chooses_draw_order_with_riddler_words_of_wind_and_emblem() {
    for choose_p3_first in [true, false] {
        let db = crate::support::shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);

        let teferi =
            scenario.add_real_card(P1, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
        let p0_plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        let p1_plains = scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
        let words = scenario.add_real_card(P2, "Words of Wind", Zone::Battlefield, db);
        let p2_island = scenario.add_real_card(P2, "Island", Zone::Battlefield, db);
        let riddler = scenario.add_real_card(P3, "Quantum Riddler", Zone::Battlefield, db);

        for seat in [P0, P1, P2, P3] {
            for _ in 0..6 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }

        let mut runner = scenario.build();
        set_teferi_loyalty(&mut runner, teferi, 7);

        // P1 resolves Teferi's −7 emblem on Team 0's main phase.
        let minus_seven = teferi_minus_seven_index(&runner, teferi);
        apply(
            runner.state_mut(),
            P1,
            GameAction::ActivateAbility {
                source_id: teferi,
                ability_index: minus_seven,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P1 activates Teferi −7");
        runner.advance_until_stack_empty();

        // Advance to Team 1's (P2+P3) upkeep.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P2);
        assert_eq!(runner.state().active_player, P2);
        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert!(
            runner.state().players[P3.0 as usize].hand.is_empty(),
            "reach: P3 has an empty hand so Quantum Riddler's replacement applies"
        );

        // P2 taps Island for {U} and activates Words of Wind ({1}).
        apply(
            runner.state_mut(),
            P2,
            GameAction::ActivateAbility {
                source_id: p2_island,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P2 taps Island for mana");
        apply(
            runner.state_mut(),
            P2,
            GameAction::ActivateAbility {
                source_id: words,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P2 activates Words of Wind");
        runner.advance_until_stack_empty();

        // Pass upkeep priority into Team 1's draw step.
        let mut draw_step_events =
            advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
        assert_eq!(runner.state().active_player, P2);
        assert_eq!(runner.state().phase, Phase::Draw);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::ChooseDrawStepOrder { player, candidates, .. }
                    if *player == P2 && candidates == &[P2, P3]
            ),
            "CR 121.2d: active team must choose its draw order; got {:?}",
            runner.state().waiting_for
        );
        assert!(
            draw_event_players(&draw_step_events).is_empty(),
            "no cards may be drawn before the active team chooses its draw order"
        );

        // Active team picks P3 first (or P2 first for the discriminating control).
        let first_drawer = if choose_p3_first { P3 } else { P2 };
        let order_res = runner
            .act(GameAction::ChooseDrawStepPlayer {
                player: first_drawer,
            })
            .expect("active team submits draw-step order choice");
        draw_step_events.extend(order_res.events);

        if choose_p3_first {
            // P3 drew both Riddler cards immediately, then P2 paused on Words of Wind.
            assert_eq!(
                draw_event_players(&draw_step_events),
                vec![P3, P3],
                "CR 121.2d: selecting P3 first must emit both Quantum Riddler draws before Words of Wind"
            );
            assert!(
                runner.state().objects[&riddler].zone == Zone::Battlefield,
                "Quantum Riddler is still on the battlefield while Words of Wind prompts"
            );
        } else {
            assert!(
                draw_event_players(&draw_step_events).is_empty(),
                "selecting P2 first must pause on Words of Wind before anyone draws"
            );
        }

        // Words of Wind must be open on EffectZoneChoice (each player returns a
        // permanent they control), with P1's emblem draw still waiting behind it.
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { .. }
            ),
            "reach: Words of Wind must pause on permanent-return choice; got {:?}",
            runner.state().waiting_for
        );

        // Answer every player's Words of Wind return choice (P3 returns Riddler).
        for _ in 0..16 {
            match runner.state().waiting_for.clone() {
                WaitingFor::EffectZoneChoice { player, cards, .. } => {
                    let pick = if player == P3 {
                        assert!(
                            cards.contains(&riddler),
                            "P3 must choose Quantum Riddler to return"
                        );
                        riddler
                    } else if player == P0 && cards.contains(&p0_plains) {
                        p0_plains
                    } else if player == P1 && cards.contains(&p1_plains) {
                        p1_plains
                    } else {
                        cards[0]
                    };
                    let res = runner
                        .act(GameAction::SelectCards { cards: vec![pick] })
                        .expect("answer Words of Wind return choice");
                    draw_step_events.extend(res.events);
                }
                WaitingFor::Priority { .. } => break,
                other => panic!("unexpected waiting state while settling Words of Wind: {other:?}"),
            }
        }

        assert_eq!(
            runner.state().objects[&riddler].zone,
            Zone::Hand,
            "Words of Wind returned Quantum Riddler to P3's hand"
        );
        assert_eq!(runner.state().phase, Phase::Draw);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
            "draw step must land on Team 1's priority window after Words of Wind and P1's emblem draw; got {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().pending_team_draw_step.is_empty());
        assert!(runner.state().pending_draw_step_teams.is_empty());
        assert!(runner.state().resolution_stack.is_empty());

        let expected_draws = if choose_p3_first {
            vec![P3, P3, P1]
        } else {
            vec![P3, P1]
        };
        assert_eq!(
            draw_event_players(&draw_step_events),
            expected_draws,
            "CR 121.2d + CR 805.6a (choose_p3_first={choose_p3_first}): draw order must match team choice, then P1's emblem draw"
        );
    }
}

/// CR 121.2d + CR 805.6a: When BOTH players on a nonactive team (P0 and P1)
/// hold Teferi emblems, the active team (P2+P3) first chooses its own draw
/// order and completes its draws, and then the nonactive team (P0+P1) chooses
/// the order of its emblem draws before priority.
#[test]
fn two_headed_giant_nonactive_team_with_two_emblems_orders_emblem_draws() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let p0_teferi =
        scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    let p1_teferi =
        scenario.add_real_card(P1, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    for seat in [P0, P1, P2, P3] {
        for _ in 0..6 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, p0_teferi, 7);
    set_teferi_loyalty(&mut runner, p1_teferi, 7);

    // Both P0 and P1 resolve Teferi's −7 during Team 0's shared main phase.
    let p0_idx = teferi_minus_seven_index(&runner, p0_teferi);
    apply(
        runner.state_mut(),
        P0,
        GameAction::ActivateAbility {
            source_id: p0_teferi,
            ability_index: p0_idx,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P0 activates Teferi −7");
    runner.advance_until_stack_empty();

    let p1_idx = teferi_minus_seven_index(&runner, p1_teferi);
    apply(
        runner.state_mut(),
        P1,
        GameAction::ActivateAbility {
            source_id: p1_teferi,
            ability_index: p1_idx,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P1 activates Teferi −7");
    runner.advance_until_stack_empty();

    // Advance to Team 1's upkeep, then step into Team 1's draw step.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P2);
    let mut draw_events = advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);

    // 1. Active team (P2+P3) orders its draws: pick P3 first.
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder { player, candidates, .. }
                if *player == P2 && candidates == &[P2, P3]
        ),
        "active team must order its draws first; got {:?}",
        runner.state().waiting_for
    );
    let active_order_res = runner
        .act(GameAction::ChooseDrawStepPlayer { player: P3 })
        .expect("Team 1 picks P3 first");
    draw_events.extend(active_order_res.events);
    assert_eq!(
        draw_event_players(&draw_events),
        vec![P3, P2],
        "active team completes its draws before nonactive team orders its emblem draws"
    );

    // 2. Nonactive team (P0+P1) orders its emblem draws: pick P1 first.
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder { player, candidates, .. }
                if *player == P0 && candidates == &[P0, P1]
        ),
        "CR 805.6a: nonactive team with two emblem drawers must choose its order; got {:?}",
        runner.state().waiting_for
    );
    let nonactive_order_res = runner
        .act(GameAction::ChooseDrawStepPlayer { player: P1 })
        .expect("Team 0 picks P1 first");
    draw_events.extend(nonactive_order_res.events);

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "draw step must land on Team 1's priority; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        draw_event_players(&draw_events),
        vec![P3, P2, P1, P0],
        "CR 121.2d + CR 805.6a: active team draws in chosen order (P3, P2), then nonactive team draws in chosen order (P1, P0)"
    );
}

/// CR 114.4: Serializing and deserializing a live `GameState` holding Teferi's
/// command-zone emblem preserves both static modes (`DrawsDuringEachOtherPlayersDrawStep`
/// must not degrade to `StaticMode::Other`), and advancing the restored state
/// into the opponent's draw step still grants the emblem draw.
#[test]
fn emblem_draw_mode_survives_serialized_game_state_round_trip() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Plains", Zone::Library, db);
        scenario.add_real_card(P1, "Island", Zone::Library, db);
    }

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    let minus_seven = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, minus_seven).resolve();

    // Round-trip the full GameState through JSON (the wire/persistence codec).
    let wire_json =
        serde_json::to_string(runner.state()).expect("GameState with Teferi emblem must serialize");
    assert!(
        wire_json.contains("DrawsDuringEachOtherPlayersDrawStep"),
        "serialized GameState must carry the typed draw-step static mode"
    );
    let mut restored: engine::types::game_state::GameState =
        serde_json::from_str(&wire_json).expect("serialized GameState must deserialize cleanly");

    let emblem_id = restored
        .command_zone
        .iter()
        .copied()
        .find(|id| restored.objects[id].is_emblem && restored.objects[id].controller == P0)
        .expect("restored state must retain P0's emblem in the command zone");
    let emblem = &restored.objects[&emblem_id];
    assert!(
        emblem
            .static_definitions
            .iter_all()
            .any(|sd| sd.mode == StaticMode::DrawsDuringEachOtherPlayersDrawStep),
        "restored emblem live static_definitions must preserve DrawsDuringEachOtherPlayersDrawStep"
    );
    assert!(
        emblem
            .base_static_definitions
            .iter()
            .any(|sd| sd.mode == StaticMode::DrawsDuringEachOtherPlayersDrawStep),
        "restored emblem base_static_definitions must preserve DrawsDuringEachOtherPlayersDrawStep"
    );
    assert!(
        !emblem
            .static_definitions
            .iter_all()
            .any(|sd| matches!(sd.mode, StaticMode::Other(_))),
        "restored emblem must not degrade any static mode into StaticMode::Other"
    );

    // Advance the restored state into P1's draw step through production actions
    // and verify the restored emblem still grants P0 a draw.
    let p0_hand_before = restored.players[P0.0 as usize].hand.len();
    let p1_hand_before = restored.players[P1.0 as usize].hand.len();
    for _ in 0..80 {
        if restored.active_player == P1 && restored.phase == Phase::Draw {
            break;
        }
        let action = match restored.waiting_for.clone() {
            WaitingFor::Priority { player } => (player, GameAction::PassPriority),
            WaitingFor::DeclareAttackers { player, .. } => (
                player,
                GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
            ),
            WaitingFor::DeclareBlockers { player, .. } => (
                player,
                GameAction::DeclareBlockers {
                    assignments: vec![],
                },
            ),
            other => panic!("unexpected prompt on restored state: {other:?}"),
        };
        apply(&mut restored, action.0, action.1).expect("advance restored state");
    }
    assert_eq!(restored.active_player, P1);
    assert_eq!(restored.phase, Phase::Draw);
    assert_eq!(
        restored.players[P1.0 as usize].hand.len(),
        p1_hand_before + 1,
        "P1 draws for turn on restored state"
    );
    assert_eq!(
        restored.players[P0.0 as usize].hand.len(),
        p0_hand_before + 1,
        "restored Teferi emblem must still grant P0 a draw on P1's draw step"
    );
}

/// CR 121.2c + CR 616.1: When the active player's turn-based draw pauses on
/// competing instruction-count replacements (two Quantum Riddlers with empty
/// hand), answering the choice must complete all of the active player's draws
/// (`P1, P1, P1`) BEFORE the opponent's Teferi emblem draw (`P0`), all prior to
/// the draw step's priority window.
#[test]
fn emblem_draw_waits_for_active_players_resumed_replacement_draws() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Quantum Riddler", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Quantum Riddler", Zone::Battlefield, db);

    for _ in 0..3 {
        scenario.add_real_card(P0, "Plains", Zone::Library, db);
    }
    for _ in 0..5 {
        scenario.add_real_card(P1, "Island", Zone::Library, db);
    }

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);
    assert!(
        runner.state().players[P1.0 as usize].hand.is_empty(),
        "reach: P1 starts with an empty hand so both Quantum Riddlers apply"
    );

    // P0 resolves Teferi's −7 emblem.
    let minus_seven = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, minus_seven).resolve();

    // Advance to P1's upkeep first, then step into P1's draw step so we capture
    // only the draw-step events.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);

    let mut draw_step_events =
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, candidate_count, .. }
                if *player == P1 && *candidate_count == 2
        ),
        "reach: P1's draw-step draw must pause on the two Quantum Riddler replacements; got {:?}",
        runner.state().waiting_for
    );
    assert!(
        draw_event_players(&draw_step_events).is_empty(),
        "no cards may be drawn while the instruction-count replacement choice is open"
    );

    // Answer the replacement ordering choice through the public action path.
    let choice_result = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("Quantum Riddler replacement ordering choice must be accepted");
    draw_step_events.extend(choice_result.events);

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "draw step must land on P1's priority window after all draws complete; got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_team_draw_step.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
    assert_eq!(
        draw_event_players(&draw_step_events),
        vec![P1, P1, P1, P0],
        "CR 121.2c: P1 must perform all three replacement-modified draws before P0's emblem draw"
    );
    assert_eq!(hand_count(&runner, P1), 3);
    assert_eq!(hand_count(&runner, P0), 1);
}

/// CR 502.3 + CR 614.1a: Freyalise's Winds replaces an untap ONLY "during its
/// controller's untap step." A wind-countered permanent untapping during an
/// opponent's untap step via Teferi's emblem must untap normally and retain its
/// wind counter; during its own controller's untap step, Freyalise's Winds
/// replaces the untap by removing all wind counters and keeping it tapped.
/// Winds is controlled by P1 while the emblem and affected Plains are controlled
/// by P0, so the test distinguishes "its controller's" (the affected permanent's
/// controller) from the replacement source's controller.
#[test]
fn freyalises_winds_does_not_replace_teferi_emblem_opponent_step_untap() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Freyalise's Winds", Zone::Battlefield, db);
    let plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Plains", Zone::Library, db);
        scenario.add_real_card(P1, "Island", Zone::Library, db);
    }

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    // P0 resolves Teferi's −7 emblem.
    let minus_seven = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, minus_seven).resolve();

    // P0 taps Plains for mana; P1's Freyalise's Winds triggers and puts a wind counter on it.
    apply(
        runner.state_mut(),
        P0,
        GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P0 taps Plains for mana");
    runner.advance_until_stack_empty();

    let wind = CounterType::Generic("wind".to_string());
    assert!(
        runner.state().objects[&plains].tapped,
        "reach: Plains is tapped before P1's turn"
    );
    assert_eq!(
        runner.state().objects[&plains]
            .counters(Reader::Outside)
            .get(&wind)
            .copied()
            .unwrap_or(0),
        1,
        "reach: Freyalise's Winds put 1 wind counter on Plains"
    );

    // Advance to P1's upkeep: Teferi's emblem untaps Plains during P1's untap
    // step, which is NOT Plains's controller's untap step. Even though P1
    // controls Freyalise's Winds, the replacement must not apply.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(
        !runner.state().objects[&plains].tapped,
        "CR 502.3 + CR 614.1a: Plains must untap during opponent's untap step via Teferi's emblem, even when the opponent controls Freyalise's Winds"
    );
    assert_eq!(
        runner.state().objects[&plains]
            .counters(Reader::Outside)
            .get(&wind)
            .copied()
            .unwrap_or(0),
        1,
        "Freyalise's Winds must NOT remove the wind counter during an opponent's untap step"
    );

    // Pass priority to P0 during P1's upkeep, tap Plains again (Winds adds a
    // second wind counter), and advance to P0's own upkeep.
    pass_until_priority_of(&mut runner, P0);
    apply(
        runner.state_mut(),
        P0,
        GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P0 taps Plains again during P1's upkeep");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&plains]
            .counters(Reader::Outside)
            .get(&wind)
            .copied()
            .unwrap_or(0),
        2,
        "reach: Plains now carries 2 wind counters"
    );

    // During P0's own untap step, Freyalise's Winds MUST replace the untap
    // even though P1 controls Winds, because it is Plains's controller's untap step.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(
        runner.state().objects[&plains].tapped,
        "CR 614.1a: Freyalise's Winds must replace Plains's untap during P0's own untap step even when P1 controls Winds"
    );
    assert_eq!(
        runner.state().objects[&plains]
            .counters(Reader::Outside)
            .get(&wind)
            .copied()
            .unwrap_or(0),
        0,
        "Freyalise's Winds must remove all wind counters when replacing P0's own-step untap"
    );
}

/// CR 121.2d + CR 805.6a + CR 500.6: Re-entering the draw-step turn interpreter
/// while a 3-hero team is mid-way through `ChooseDrawStepOrder` preserves both
/// the already-recorded first pick (`ordered: [P3]`) and the exact single set
/// of beginning-of-draw-step triggers from a printed Howling Mine. Removing the
/// `ChooseDrawStepOrder` re-entry guard wipes `ordered` and duplicates the
/// Howling Mine trigger(s).
#[test]
fn archenemy_draw_order_reentry_preserves_recorded_choice_and_single_howling_mine_trigger() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_real_card(P0, "Howling Mine", Zone::Battlefield, db);
    for seat in [P0, P1, P2, P3] {
        for _ in 0..4 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }

    let mut runner = scenario.build();
    // Advance from Archenemy P0's main phase into the Hero team's (P1/P2/P3) draw step.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder {
                player,
                candidates,
                ordered,
            } if *player == P1 && candidates == &[P1, P2, P3] && ordered.is_empty()
        ),
        "reach: Hero team draw step must open ChooseDrawStepOrder for all 3 heroes; got {:?}",
        runner.state().waiting_for
    );
    let initial_held_triggers = runner.state().deferred_triggers.len();
    assert!(
        initial_held_triggers > 0,
        "reach: Howling Mine must have held its beginning-of-draw-step trigger(s)"
    );

    // Submit the first hero choice through the public reducer.
    apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseDrawStepPlayer { player: P3 },
    )
    .expect("P1 selects P3 first");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder {
                player,
                candidates,
                ordered,
            } if *player == P1 && candidates == &[P1, P2] && ordered == &[P3]
        ),
        "after 1st pick, prompt must retain ordered=[P3] and remaining=[P1, P2]; got {:?}",
        runner.state().waiting_for
    );

    // Re-enter the draw-step turn interpreter while mid-choice.
    let mut reentry_events = Vec::new();
    let reentered = engine::game::turns::auto_advance(runner.state_mut(), &mut reentry_events);
    assert!(
        reentry_events.is_empty(),
        "re-entry must not emit draw or step events; got {reentry_events:?}"
    );
    assert!(
        matches!(
            &reentered,
            WaitingFor::ChooseDrawStepOrder {
                player,
                candidates,
                ordered,
            } if *player == P1 && candidates == &[P1, P2] && ordered == &[P3]
        ),
        "re-entry must keep recorded choice ordered=[P3] intact; got {reentered:?}"
    );
    assert_eq!(
        runner.state().deferred_triggers.len(),
        initial_held_triggers,
        "re-entry must not hold Howling Mine's beginning-of-draw-step trigger a second time"
    );

    // Finish the draw-order choice through the public reducer.
    let finish = apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseDrawStepPlayer { player: P1 },
    )
    .expect("P1 selects P1 second");
    assert_eq!(
        draw_event_players(&finish.events),
        vec![P3, P1, P2],
        "CR 121.2d: heroes must draw in the recorded order [P3, P1, P2]"
    );
    assert!(runner.state().pending_team_draw_step.is_empty());
    assert!(runner.state().pending_draw_step_teams.is_empty());

    // Resolve any trigger-ordering prompt if multiple Howling Mine triggers exist
    // and verify the stack carries the exact initial trigger count (not doubled).
    let mut howling_mine_triggers_on_stack = runner.state().stack.len();
    if let WaitingFor::OrderTriggers {
        player, triggers, ..
    } = runner.state().waiting_for.clone()
    {
        howling_mine_triggers_on_stack = triggers.len();
        apply(
            runner.state_mut(),
            player,
            GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
        )
        .expect("order Howling Mine triggers");
    }
    assert_eq!(
        howling_mine_triggers_on_stack, initial_held_triggers,
        "CR 500.6: exactly the original Howling Mine trigger count must reach the stack"
    );
    assert_eq!(
        runner.state().stack.len(),
        initial_held_triggers,
        "stack must contain the exact initial Howling Mine trigger count"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "draw step must settle at priority with Howling Mine trigger(s) on stack; got {:?}",
        runner.state().waiting_for
    );
}

/// CR 502.1 + CR 502.3 + CR 805.4: Printed cards in 4-player Two-Headed Giant
/// exercise active teammate P1's phasing (`Teferi's Imp`), optional decline
/// (`Vedalken Shackles`), one-step freeze expiry (`Tamiyo, the Moon Sage`), and
/// capped untap selection (`Winter Orb`) through public actions.
#[test]
fn shared_team_untap_printed_cards_cover_active_teammate_phasing_optional_freeze_and_cap() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");

    // Part A: Phasing (`Teferi's Imp`) + Optional decline (`Vedalken Shackles`)
    // + One-step freeze expiry (`Tamiyo, the Moon Sage`).
    {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);

        let p1_imp = scenario.add_real_card(P1, "Teferi's Imp", Zone::Battlefield, db);
        let p2_imp = scenario.add_real_card(P2, "Teferi's Imp", Zone::Battlefield, db);
        let p1_shackles = scenario.add_real_card(P1, "Vedalken Shackles", Zone::Battlefield, db);
        let p1_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let p1_plains = scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
        let p2_tamiyo = scenario.add_real_card(P2, "Tamiyo, the Moon Sage", Zone::Battlefield, db);

        for seat in [P0, P1, P2, P3] {
            for _ in 0..8 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }

        let mut runner = scenario.build();
        // Tap P1's Plains and Vedalken Shackles (Shackles is tapped; P1 will decline untap).
        runner
            .state_mut()
            .objects
            .get_mut(&p1_plains)
            .unwrap()
            .tapped = true;
        runner
            .state_mut()
            .objects
            .get_mut(&p1_shackles)
            .unwrap()
            .tapped = true;

        // Advance through Team 1's draw step (answering Team 1's draw-order
        // prompt) into Team 1's main phase so P2 can activate Tamiyo's +1 on
        // P1's Grizzly Bears. During Team 1's untap step, P2's Teferi's Imp
        // phases out while P1's stays phased in.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
        if let WaitingFor::ChooseDrawStepOrder {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        {
            apply(
                runner.state_mut(),
                player,
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                },
            )
            .expect("Team 1 chooses draw order");
        }
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P2);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P2);
        assert!(
            runner.state().objects[&p2_imp].is_phased_out(),
            "CR 502.1: P2's Teferi's Imp phases out during Team 1's untap step"
        );
        assert!(
            runner.state().objects[&p1_imp].is_phased_in(),
            "P1's Teferi's Imp stays phased in during Team 1's untap step"
        );

        // P2 activates Tamiyo's +1 ("Tap target permanent. It doesn't untap
        // during its controller's next untap step.") targeting P1's Grizzly Bears.
        let tamiyo_plus_one = runner.state().objects[&p2_tamiyo]
            .abilities
            .iter()
            .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: 1 })))
            .expect("Tamiyo's +1 ability must be present");
        apply(
            runner.state_mut(),
            P2,
            GameAction::ActivateAbility {
                source_id: p2_tamiyo,
                ability_index: tamiyo_plus_one,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P2 activates Tamiyo +1");
        apply(
            runner.state_mut(),
            P2,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(p1_bears)],
            },
        )
        .expect("P2 targets P1's Grizzly Bears");
        runner.advance_until_stack_empty();
        assert!(
            runner.state().objects[&p1_bears].tapped,
            "reach: Tamiyo's +1 tapped P1's Grizzly Bears"
        );

        // Advance into Team 0's untap step: P1's Teferi's Imp phases out AND
        // P1 is prompted for Vedalken Shackles's optional untap choice.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().phase, Phase::Untap);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::UntapChoice { player, candidates, .. }
                    if *player == P1 && candidates == &[p1_shackles]
            ),
            "CR 502.3 + CR 805.4: Team 0's untap must prompt P1 for Vedalken Shackles; got {:?}",
            runner.state().waiting_for
        );

        // Answer Vedalken Shackles decline through the public reducer.
        apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseUntap {
                object_id: p1_shackles,
                untap: false,
            },
        )
        .expect("P1 declines untapping Vedalken Shackles");

        assert_eq!(
            runner.state().phase,
            Phase::Upkeep,
            "answering P1's UntapChoice must complete untap and advance to Upkeep"
        );
        assert!(
            runner.state().objects[&p1_imp].is_phased_out(),
            "CR 502.1 + CR 805.4: active teammate P1's Teferi's Imp must phase out on Team 0's untap"
        );
        assert!(
            runner.state().objects[&p2_imp].is_phased_out(),
            "nonactive P2's Teferi's Imp remains phased out during Team 0's untap"
        );
        assert!(
            !runner.state().objects[&p1_plains].tapped,
            "active teammate P1's Plains must untap during Team 0's untap"
        );
        assert!(
            runner.state().objects[&p1_shackles].tapped,
            "P1's declined Vedalken Shackles must stay tapped"
        );
        assert!(
            runner.state().objects[&p1_bears].tapped,
            "Tamiyo-frozen Grizzly Bears must stay tapped on Team 0's first untap"
        );
        assert!(
            runner.state().transient_continuous_effects.is_empty(),
            "CR 502.3 + CR 805.4: Tamiyo's one-step freeze on P1's Bears must expire after Team 0's untap"
        );

        // Advance one full round back to Team 0's next untap:
        // - P1's Teferi's Imp phases back in (triggering "Whenever this creature phases in, draw a card")
        // - P1's Grizzly Bears untaps now that Tamiyo's freeze expired
        // - Answer Shackles prompt with untap=true.
        // First settle Team 0's draw step and Team 1's turn (P2's Imp phases in and triggers draw).
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P0);
        if let WaitingFor::ChooseDrawStepOrder {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        {
            apply(
                runner.state_mut(),
                player,
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                },
            )
            .expect("Team 0 chooses draw order");
        }
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P2);
        runner.advance_until_stack_empty();
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
        if let WaitingFor::ChooseDrawStepOrder {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        {
            apply(
                runner.state_mut(),
                player,
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                },
            )
            .expect("Team 1 chooses draw order");
        }
        let p1_hand_before_phase_in = hand_count(&runner, P1);

        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
        assert_eq!(runner.state().phase, Phase::Untap);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::UntapChoice { player, candidates, .. }
                    if *player == P1 && candidates == &[p1_shackles]
            ),
            "reach: Shackles prompts again on Team 0's next untap; got {:?}",
            runner.state().waiting_for
        );
        apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseUntap {
                object_id: p1_shackles,
                untap: true,
            },
        )
        .expect("P1 chooses to untap Vedalken Shackles");
        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert!(
            runner.state().objects[&p1_imp].is_phased_in(),
            "CR 502.1 + CR 805.4: active teammate P1's Teferi's Imp phases back in on Team 0's next untap"
        );
        assert!(
            !runner.state().objects[&p1_bears].tapped,
            "P1's Grizzly Bears untaps on Team 0's next untap once Tamiyo's freeze has expired"
        );
        assert!(
            !runner.state().objects[&p1_shackles].tapped,
            "P1's Vedalken Shackles untaps when accepted"
        );
        // Resolve Teferi's Imp phase-in trigger on the stack.
        runner.advance_until_stack_empty();
        assert_eq!(
            hand_count(&runner, P1),
            p1_hand_before_phase_in + 1,
            "Teferi's Imp printed phase-in trigger must draw 1 card for P1"
        );
    }

    // Part B: Capped selection (`Winter Orb`) through public actions in 2HG.
    {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);

        scenario.add_real_card(P2, "Winter Orb", Zone::Battlefield, db);
        let p0_plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        let p1_plains_a = scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
        let p1_plains_b = scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
        for seat in [P0, P1, P2, P3] {
            for _ in 0..6 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }

        let mut runner = scenario.build();
        // Advance through Team 1's draw step to Team 1's main phase, tap Team 0's lands, then advance to Team 0's untap.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
        if let WaitingFor::ChooseDrawStepOrder {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        {
            apply(
                runner.state_mut(),
                player,
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                },
            )
            .expect("Team 1 chooses draw order");
        }
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P2);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P2);
        runner
            .state_mut()
            .objects
            .get_mut(&p0_plains)
            .unwrap()
            .tapped = true;
        runner
            .state_mut()
            .objects
            .get_mut(&p1_plains_a)
            .unwrap()
            .tapped = true;
        runner
            .state_mut()
            .objects
            .get_mut(&p1_plains_b)
            .unwrap()
            .tapped = true;

        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().phase, Phase::Untap);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::ChooseUntapSubset { player, group, max, .. }
                    if *player == P1
                        && *max == 1
                        && group.len() == 2
                        && group.contains(&p1_plains_a)
                        && group.contains(&p1_plains_b)
            ),
            "CR 502.3 + CR 805.4: Winter Orb must prompt active teammate P1 to choose 1 of 2 lands; got {:?}",
            runner.state().waiting_for
        );

        apply(
            runner.state_mut(),
            P1,
            GameAction::SelectCards {
                cards: vec![p1_plains_a],
            },
        )
        .expect("P1 selects p1_plains_a to untap under Winter Orb");

        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert!(
            !runner.state().objects[&p0_plains].tapped,
            "P0's single Plains untaps"
        );
        assert!(
            !runner.state().objects[&p1_plains_a].tapped,
            "P1's chosen Plains untaps under Winter Orb"
        );
        assert!(
            runner.state().objects[&p1_plains_b].tapped,
            "P1's unchosen Plains stays tapped under Winter Orb"
        );
    }
}

/// CR 723.5 + CR 805.8: In 4-player Two-Headed Giant, when P2 resolves
/// Mindslaver targeting P1 on Team 0 (P0/P1), P1's Vedalken Shackles
/// `UntapChoice` on Team 0's turn projects P2 as `unique_authorized_submitter`,
/// rejects P1's answer, and accepts P2's answer through to Upkeep.
#[test]
fn mindslaver_on_2hg_teammate_authorizes_controller_for_untap_choice() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let shackles = scenario.add_real_card(P1, "Vedalken Shackles", Zone::Battlefield, db);
    let mindslaver = scenario.add_real_card(P2, "Mindslaver", Zone::Battlefield, db);
    let p2_lands: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_real_card(P2, "Plains", Zone::Battlefield, db))
        .collect();
    for seat in [P0, P1, P2, P3] {
        for _ in 0..6 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }

    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&shackles)
        .unwrap()
        .tapped = true;

    // Advance through Team 1's draw step to Team 1's main phase so P2 taps 4 lands and activates Mindslaver targeting P1.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
    if let WaitingFor::ChooseDrawStepOrder {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    {
        apply(
            runner.state_mut(),
            player,
            GameAction::ChooseDrawStepPlayer {
                player: candidates[0],
            },
        )
        .expect("Team 1 chooses draw order");
    }
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P2);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P2);
    for land in p2_lands {
        apply(
            runner.state_mut(),
            P2,
            GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P2 taps Plains for Mindslaver");
    }
    apply(
        runner.state_mut(),
        P2,
        GameAction::ActivateAbility {
            source_id: mindslaver,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P2 activates Mindslaver");
    apply(
        runner.state_mut(),
        P2,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        },
    )
    .expect("P2 targets teammate P1 with Mindslaver");
    runner.advance_until_stack_empty();

    // Advance into Team 0's untap step: Shackles prompts with semantic player P1.
    advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Untap);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::UntapChoice { player, candidates, .. }
                if *player == P1 && candidates == &[shackles]
        ),
        "reach: Shackles must prompt UntapChoice naming P1; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        engine::game::derived_views::derive_views(runner.state(), None).unique_authorized_submitter,
        Some(P2),
        "CR 723.5 + CR 805.8: engine must project Mindslaver controller P2 as unique_authorized_submitter"
    );

    // P1 is NOT authorized to submit the answer.
    let p1_attempt = apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseUntap {
            object_id: shackles,
            untap: false,
        },
    );
    assert!(
        p1_attempt.is_err(),
        "CR 723.5: controlled teammate P1 must not be allowed to answer UntapChoice"
    );

    // P2 IS authorized and advances the untap step to Upkeep.
    apply(
        runner.state_mut(),
        P2,
        GameAction::ChooseUntap {
            object_id: shackles,
            untap: false,
        },
    )
    .expect("CR 723.5 + CR 805.8: Mindslaver controller P2 must answer P1's UntapChoice");
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(
        runner.state().objects[&shackles].tapped,
        "Shackles must remain tapped after P2 declines to untap it"
    );
}

/// CR 104.3a + CR 121.2c + CR 504.2: In a 3-player free-for-all where P1 and
/// P2 both hold Teferi's emblem and P1 controls Abundance, if P1 accepts
/// Abundance on P0's draw step and concedes at Abundance's land/nonland prompt
/// (or at its revealed-misses bottom-order prompt), P2 still receives exactly
/// one emblem draw, both draw-step queues drain, and P0 receives draw-step
/// priority.
#[test]
fn conceding_during_abundance_delivers_remaining_emblem_draw() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");

    for concede_at_bottom_order in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);

        let p1_teferi =
            scenario.add_real_card(P1, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
        let p2_teferi =
            scenario.add_real_card(P2, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);

        for _ in 0..4 {
            scenario.add_real_card(P0, "Plains", Zone::Library, db);
            scenario.add_real_card(P2, "Forest", Zone::Library, db);
        }
        // Build P1's library in exact top-down order (index 0 = top of library):
        // - Island 1: drawn during P1's own turn draw step (Abundance declined)
        // - Island 2: drawn during P2's draw step via P1's emblem (Abundance declined)
        // - Bear 1, Bear 2, Plains: top 3 cards when P0's draw step opens Abundance,
        //   so choosing "Land" reveals 2 nonland misses and opens RevealUntilBottomOrder.
        let p1_island_1 = scenario.add_real_card(P1, "Island", Zone::Library, db);
        let p1_island_2 = scenario.add_real_card(P1, "Island", Zone::Library, db);
        let p1_bear_1 = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
        let p1_bear_2 = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
        let p1_plains = scenario.add_real_card(P1, "Plains", Zone::Library, db);

        let mut runner = scenario.build();
        runner.state_mut().players[P1.0 as usize].library =
            vec![p1_island_1, p1_island_2, p1_bear_1, p1_bear_2, p1_plains].into();
        set_teferi_loyalty(&mut runner, p1_teferi, 7);
        set_teferi_loyalty(&mut runner, p2_teferi, 7);

        // Advance to P1's main phase (declining Abundance on P1's own draw step)
        // and resolve P1's Teferi −7.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P1);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseReplacement { index: 1 },
            )
            .expect("P1 declines Abundance on P1's draw step");
        }
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P1);
        let p1_minus_seven = teferi_minus_seven_index(&runner, p1_teferi);
        runner.activate(p1_teferi, p1_minus_seven).resolve();

        // Advance to P2's main phase (declining P1's Abundance on P1's emblem draw
        // during P2's draw step) and resolve P2's Teferi −7.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P2);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseReplacement { index: 1 },
            )
            .expect("P1 declines Abundance during P2's draw step");
        }
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P2);
        let p2_minus_seven = teferi_minus_seven_index(&runner, p2_teferi);
        runner.activate(p2_teferi, p2_minus_seven).resolve();

        // Advance to P0's upkeep, then step into P0's draw step.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
        assert_eq!(
            runner.state().players[P1.0 as usize]
                .library
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![p1_bear_1, p1_bear_2, p1_plains],
            "reach: P1's library top is [Bear, Bear, Plains] entering P0's draw step"
        );

        let p2_hand_before = hand_count(&runner, P2);
        let draw_events = advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P0);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().phase, Phase::Draw);
        assert_eq!(
            draw_event_players(&draw_events),
            vec![P0],
            "reach: P0 drew first before P1's Abundance prompt"
        );
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player, .. } if player == P1
            ),
            "reach: P1's emblem draw must offer Abundance; got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            runner.state().pending_team_draw_step.len(),
            1,
            "reach: P1's emblem draw is the current paused draw-step entry"
        );
        assert!(
            runner
                .state()
                .pending_draw_step_teams
                .iter()
                .flatten()
                .any(|p| *p == P2),
            "reach: P2's emblem draw must remain queued behind P1's Abundance choice"
        );

        // P1 accepts Abundance (consumes pending_replacement and opens NamedChoice).
        apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("P1 accepts Abundance");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::NamedChoice { player, .. } if player == P1
            ),
            "reach: Abundance must open land/nonland NamedChoice for P1; got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            runner.state().pending_team_draw_step.len(),
            1,
            "reach: P1's accepted Abundance choice must not advance the draw-step queue"
        );
        assert!(
            runner
                .state()
                .pending_draw_step_teams
                .iter()
                .flatten()
                .any(|p| *p == P2),
            "reach: P2's emblem draw must remain queued while P1 answers Abundance"
        );

        if concede_at_bottom_order {
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseOption {
                    choice: "Land".to_string(),
                },
            )
            .expect("P1 chooses Land for Abundance");
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::RevealUntilBottomOrder { player, .. } if player == P1
                ),
                "reach: Abundance must open RevealUntilBottomOrder for P1's two Bear misses; got {:?}",
                runner.state().waiting_for
            );
            assert_eq!(
                runner.state().pending_team_draw_step.len(),
                1,
                "reach: P1's reveal-until bottom-order choice must not advance the draw-step queue"
            );
            assert!(
                runner
                    .state()
                    .pending_draw_step_teams
                    .iter()
                    .flatten()
                    .any(|p| *p == P2),
                "reach: P2's emblem draw must remain queued during P1's bottom-order choice"
            );
        }

        // P1 concedes at Abundance's interactive prompt.
        let concede_res = apply(
            runner.state_mut(),
            P1,
            GameAction::Concede { player_id: P1 },
        )
        .expect("CR 104.3a: P1 may concede at any time");
        assert_eq!(
            draw_event_players(&concede_res.events),
            vec![P2],
            "CR 121.2c: conceding during Abundance (bottom_order={concede_at_bottom_order}) must deliver P2's emblem draw"
        );
        assert_eq!(
            hand_count(&runner, P2),
            p2_hand_before + 1,
            "P2 must have drawn exactly one card"
        );
        assert!(
            runner.state().pending_team_draw_step.is_empty()
                && runner.state().pending_draw_step_teams.is_empty(),
            "both draw-step queues must be drained after concession"
        );
        assert!(
            runner.state().resolution_stack.is_empty(),
            "abandoned Abundance draw frame must not remain on the resolution stack"
        );
        assert_eq!(runner.state().phase, Phase::Draw);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
            "CR 504.2: P0 must receive draw-step priority after P2's emblem draw; got {:?}",
            runner.state().waiting_for
        );
    }
}

/// CR 805.2 + CR 121.2d + CR 805.6a: In 4-player Archenemy (P0 Archenemy,
/// [P1, P2, P3] Heroes with P1 primary), when only P2 and P3 control Teferi's
/// emblem, P0's draw step prompts the heroes' primary player P1 with candidates
/// `[P2, P3]`. P2 cannot submit the order; P1 submits P3 first and the draws
/// follow `[P0, P3, P2]`. If P1 departs while the prompt is open, authority
/// transfers to the team's new primary representative (`P2`).
#[test]
fn archenemy_primary_hero_decides_draw_order_for_teammate_emblems() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");

    for p1_concedes in [false, true] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);

        let p2_teferi =
            scenario.add_real_card(P2, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
        let p3_teferi =
            scenario.add_real_card(P3, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
        for seat in [P0, P1, P2, P3] {
            for _ in 0..6 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }

        let mut runner = scenario.build();
        set_teferi_loyalty(&mut runner, p2_teferi, 7);
        set_teferi_loyalty(&mut runner, p3_teferi, 7);

        // Advance to Hero team's draw step and answer their own draw order, then
        // resolve P2's and P3's Teferi −7 in Hero team's main phase.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P1);
        apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseDrawStepPlayer { player: P1 },
        )
        .expect("heroes pick P1 first on their own draw step");
        apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseDrawStepPlayer { player: P2 },
        )
        .expect("heroes pick P2 second on their own draw step");
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P1);

        let p2_minus_seven = teferi_minus_seven_index(&runner, p2_teferi);
        apply(
            runner.state_mut(),
            P2,
            GameAction::ActivateAbility {
                source_id: p2_teferi,
                ability_index: p2_minus_seven,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P2 activates Teferi −7 during Hero team's shared main phase");
        runner.advance_until_stack_empty();

        let p3_minus_seven = teferi_minus_seven_index(&runner, p3_teferi);
        apply(
            runner.state_mut(),
            P3,
            GameAction::ActivateAbility {
                source_id: p3_teferi,
                ability_index: p3_minus_seven,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("P3 activates Teferi −7 during Hero team's shared main phase");
        runner.advance_until_stack_empty();

        // Advance to Archenemy P0's upkeep, then step into P0's draw step.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
        let mut draw_events =
            advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P0);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().phase, Phase::Draw);
        assert_eq!(draw_event_players(&draw_events), vec![P0]);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::ChooseDrawStepOrder {
                    player,
                    candidates,
                    ordered,
                } if *player == P1 && candidates == &[P2, P3] && ordered.is_empty()
            ),
            "CR 805.2: primary hero P1 must decide draw order for [P2, P3]; got {:?}",
            runner.state().waiting_for
        );

        // Non-primary drawer P2 cannot answer while primary hero P1 is alive.
        assert!(
            apply(
                runner.state_mut(),
                P2,
                GameAction::ChooseDrawStepPlayer { player: P3 },
            )
            .is_err(),
            "CR 805.2: P2 must not override primary hero P1's draw-order authority"
        );

        let decider = if p1_concedes {
            apply(
                runner.state_mut(),
                P1,
                GameAction::Concede { player_id: P1 },
            )
            .expect("P1 concedes");
            assert!(
                matches!(
                    &runner.state().waiting_for,
                    WaitingFor::ChooseDrawStepOrder {
                        player,
                        candidates,
                        ordered,
                    } if *player == P2 && candidates == &[P2, P3] && ordered.is_empty()
                ),
                "after primary P1 departs, team's new primary representative P2 must decide; got {:?}",
                runner.state().waiting_for
            );
            P2
        } else {
            P1
        };

        let answer = apply(
            runner.state_mut(),
            decider,
            GameAction::ChooseDrawStepPlayer { player: P3 },
        )
        .expect("team representative submits P3 first");
        draw_events.extend(answer.events);

        assert_eq!(
            draw_event_players(&draw_events),
            vec![P0, P3, P2],
            "CR 121.2c + CR 805.2: draws must follow P0 then representative's chosen order [P3, P2]"
        );
        assert!(
            runner.state().pending_team_draw_step.is_empty()
                && runner.state().pending_draw_step_teams.is_empty()
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ));
    }
}

/// CR 121.4 + CR 614.6 + CR 614.11 + CR 104.4a: an empty-library turn-based
/// draw that has a pending replacement choice does not lose the game until a
/// player would receive priority. If P1's Teferi emblem draw during P0's draw
/// step is replaced by P1's Abundance, both players' empty-library draw attempts
/// must be settled together: declining Abundance means both drew from empty
/// libraries and the game is a draw; accepting and completing the substitute
/// means only P0 attempted a normal draw and P1 wins.
#[test]
fn teferi_emblem_abundance_empty_library_draw_settles_at_priority() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");

    for accept_abundance in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);

        let teferi =
            scenario.add_real_card(P1, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
        // P1 draws one card on its own draw step before resolving −7.
        scenario.add_real_card(P1, "Plains", Zone::Library, db);

        let mut runner = scenario.build();
        set_teferi_loyalty(&mut runner, teferi, 7);

        // Advance to P1's draw step; decline Abundance so P1 draws its last card.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P1);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P1
        ) {
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseReplacement { index: 1 },
            )
            .expect("P1 declines Abundance on P1 draw step");
        }
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::PreCombatMain, P1);
        let minus_seven = teferi_minus_seven_index(&runner, teferi);
        runner.activate(teferi, minus_seven).resolve();
        assert!(
            runner.state().players[P0.0 as usize].library.is_empty(),
            "reach: P0 library is empty"
        );
        assert!(
            runner.state().players[P1.0 as usize].library.is_empty(),
            "reach: P1 library is empty"
        );

        // Advance to P0's draw step. P0 attempts to draw from an empty library
        // (CR 121.4). P1's emblem then attempts a draw, but Abundance replaces
        // it and opens a choice. The game must not end while that choice is
        // pending because CR 121.4 / CR 614.11 / CR 704.3 defer the loss until
        // a player would receive priority after the draw settles.
        advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Upkeep, P0);
        let _draw_events =
            advance_to_phase_and_turn_collecting_events(&mut runner, Phase::Draw, P0);

        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player, .. } if player == P1
            ),
            "CR 121.4 + CR 614.11: P1 must receive Abundance choice before empty-library losses are checked; got {:?}",
            runner.state().waiting_for
        );
        assert!(
            !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
            "the game must not end while P1's Abundance replacement choice is pending"
        );
        assert!(
            runner.state().players[P0.0 as usize].drew_from_empty_library,
            "reach: P0 must have attempted the normal empty-library draw"
        );

        if accept_abundance {
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseReplacement { index: 0 },
            )
            .expect("P1 accepts Abundance");
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseOption {
                    choice: "Land".to_string(),
                },
            )
            .expect("P1 chooses Land for Abundance on an empty library");

            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::GameOver { winner: Some(winner) } if winner == P1
                ),
                "CR 121.4 + CR 614.6 + CR 614.11: accepting Abundance substitute means only P0 loses; got {:?}",
                runner.state().waiting_for
            );
        } else {
            apply(
                runner.state_mut(),
                P1,
                GameAction::ChooseReplacement { index: 1 },
            )
            .expect("P1 declines Abundance");

            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::GameOver { winner: None }
                ),
                "CR 121.4 + CR 104.4a: both players attempted empty-library draws, game must be a draw; got {:?}",
                runner.state().waiting_for
            );
        }
    }
}
