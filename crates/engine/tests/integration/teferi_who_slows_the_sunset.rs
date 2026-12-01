//! Teferi, Who Slows the Sunset — the [+1] has three independent optional
//! target slots and applies the two tap-state instructions to their union.
//!
//! CR 115.1c + CR 115.6: each printed "up to one target" is an independent
//! target occurrence that may be declined. CR 608.2c: "the chosen permanents"
//! names the complete set announced by that instruction. CR 701.26a-b: tap and
//! untap are status changes; CR 119.3: the ability still gains 2 life.

use engine::game::engine::apply;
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
            .counters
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
    obj.loyalty = Some(loyalty);
    obj.counters.insert(CounterType::Loyalty, loyalty);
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
            .counters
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
            .counters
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
