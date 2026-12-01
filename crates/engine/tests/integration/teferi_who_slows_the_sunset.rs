//! Teferi, Who Slows the Sunset — the [+1] has three independent optional
//! target slots and applies the two tap-state instructions to their union.
//!
//! CR 115.1c + CR 115.6: each printed "up to one target" is an independent
//! target occurrence that may be declined. CR 608.2c: "the chosen permanents"
//! names the complete set announced by that instruction. CR 701.26a-b: tap and
//! untap are status changes; CR 119.3: the ability still gains 2 life.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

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
    assert_eq!(untap_static.active_zones, vec![Zone::Command]);

    let draw_static = emblem
        .static_definitions
        .iter_unchecked()
        .find(|d| d.mode == StaticMode::DrawsDuringEachOpponentsDrawStep)
        .expect("emblem must have DrawsDuringEachOpponentsDrawStep");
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

fn advance_to_phase_and_turn(
    runner: &mut engine::game::scenario::GameRunner,
    target_phase: Phase,
    target_player: PlayerId,
) {
    for _ in 0..100 {
        if runner.state().phase == target_phase && runner.state().active_player == target_player {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                let _ = runner.pass_holding_team();
            }
            WaitingFor::DeclareAttackers { .. } => {
                let _ = runner.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                });
            }
            WaitingFor::DeclareBlockers { .. } => {
                let _ = runner.act(GameAction::DeclareBlockers {
                    assignments: vec![],
                });
            }
            _ => break,
        }
    }
}

/// CR 504.1 + CR 121.2c + CR 800.1: In multiplayer games, the emblem grants an additional draw only
/// during opponents' draw steps, follows APNAP order, and does not draw extra cards
/// during the emblem controller's own draw step.
#[test]
fn emblem_multiplayer_apnap_order_and_no_self_draw() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let p2 = PlayerId(2);
    let teferi = scenario.add_real_card(P0, "Teferi, Who Slows the Sunset", Zone::Battlefield, db);

    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario.add_real_card(P0, "Plains", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    scenario.add_real_card(p2, "Forest", Zone::Library, db);

    let mut runner = scenario.build();
    set_teferi_loyalty(&mut runner, teferi, 7);

    // Create emblem for P0
    let ability_index = teferi_minus_seven_index(&runner, teferi);
    runner.activate(teferi, ability_index).resolve();

    let p0_hand_before = hand_count(&runner, P0);
    let p1_hand_before = hand_count(&runner, P1);
    let p2_hand_before = hand_count(&runner, p2);

    // Advance to P1's draw step (opponent P1's turn)
    advance_to_phase_and_turn(&mut runner, Phase::Draw, P1);
    assert_eq!(runner.state().active_player, P1);

    // P1 draws (turn-based)
    assert_eq!(hand_count(&runner, P1), p1_hand_before + 1);
    // P2 does not have an emblem, does not draw
    assert_eq!(hand_count(&runner, p2), p2_hand_before);
    // P0 has emblem, draws
    assert_eq!(hand_count(&runner, P0), p0_hand_before + 1);

    // Advance to P2's draw step (opponent P2's turn)
    advance_to_phase_and_turn(&mut runner, Phase::Draw, p2);
    assert_eq!(runner.state().active_player, p2);

    // P2 draws (turn-based)
    assert_eq!(hand_count(&runner, p2), p2_hand_before + 1);
    // P1 does not have emblem, does not draw
    assert_eq!(hand_count(&runner, P1), p1_hand_before + 1);
    // P0 has emblem, draws again
    assert_eq!(hand_count(&runner, P0), p0_hand_before + 2);

    // Advance to P0's draw step (P0's OWN turn)
    advance_to_phase_and_turn(&mut runner, Phase::Draw, P0);
    assert_eq!(runner.state().active_player, P0);

    // P0 draws 1 card for their own normal turn draw
    assert_eq!(
        hand_count(&runner, P0),
        p0_hand_before + 3,
        "P0 should only draw 1 card on their own turn (emblem is during OPPONENT'S draw step)"
    );
    // P1 and P2 do not draw
    assert_eq!(hand_count(&runner, P1), p1_hand_before + 1);
    assert_eq!(hand_count(&runner, p2), p2_hand_before + 1);
}
