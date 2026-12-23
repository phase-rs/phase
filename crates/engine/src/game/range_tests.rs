//! Tests for the CR 801.2 range core ([`super::range`]).
//!
//! Production entry per `card-test` = the turn-begin action under test
//! (`start_game_with_starting_player`, `start_game_skip_mulligan`,
//! `start_next_turn`); completion boundary = the `TurnStarted` event plus
//! the snapshot field value (and a settled `Priority` window). Fixtures
//! build N-seat states via the `GameState::new` family and set
//! `format_config.range_of_influence` directly — legitimate fixture setup:
//! no engine path re-validates the config mid-game (V-08 census), so the
//! config survives to the snapshot call unmolested. Five or six seats
//! everywhere range must differ from "everyone".

use std::collections::{BTreeMap, BTreeSet};

use crate::game::scenario::GameScenario;
use crate::game::{elimination, engine, range, turns, zones};
use crate::types::ability::ChosenAttribute;
use crate::types::card_type::CoreType;
use crate::types::events::{GameEvent, LossReason};
use crate::types::format::{FormatConfig, RangeOfInfluenceConfig};
use crate::types::game_state::{CastingVariant, GameState, StackEntry, StackEntryKind, WaitingFor};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// An N-seat standard game with `default_range` for every seat except the
/// per-seat `overrides`.
fn n_seat_limited(seats: u8, default_range: u8, overrides: BTreeMap<PlayerId, u8>) -> GameScenario {
    let mut config = FormatConfig::standard();
    config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range,
        player_overrides: overrides,
    }));
    GameScenario::new_with_format(config, seats, 42)
}

/// A 5-seat standard game with a uniform `default_range`.
fn five_seat_limited(default_range: u8) -> GameScenario {
    n_seat_limited(5, default_range, BTreeMap::new())
}

/// The snapshot sets of a begun turn; fails when no snapshot was taken.
fn sets(state: &GameState) -> BTreeMap<PlayerId, BTreeSet<PlayerId>> {
    state
        .range_snapshot
        .as_ref()
        .expect("limited range must snapshot at turn begin")
        .0
        .clone()
}

fn set_of(ids: &[u8]) -> BTreeSet<PlayerId> {
    ids.iter().copied().map(PlayerId).collect()
}

fn turn_started(events: &[GameEvent], player: PlayerId, turn_number: u32) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::TurnStarted {
                player_id,
                turn_number: n
            } if *player_id == player && *n == turn_number
        )
    })
}

/// V-01: shortest-ring distance among living seats (CR 801.2). Uniform
/// range 1 on five seats: each observer reaches exactly self plus both
/// neighbors. Revert-failing: linearize the distance (no wrap/shortest)
/// and P0's set is wrong.
#[test]
fn range_one_snapshot_holds_self_and_neighbors_on_five_seats() {
    let mut runner = five_seat_limited(1).build();
    let result = engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0));

    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "bare board must settle at Priority, got {:?}",
        result.waiting_for
    );
    let state = runner.state();
    // Reach-guard (V-02 in the same test): the scan ran and every observer
    // holds themself.
    assert!(state.range_snapshot.is_some(), "snapshot must be Some");
    let sets = sets(state);
    for seat in 0..5 {
        assert!(
            sets[&PlayerId(seat)].contains(&PlayerId(seat)),
            "P{seat} must hold themself"
        );
    }
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 4]));
    assert_eq!(sets[&PlayerId(1)], set_of(&[0, 1, 2]));
    assert_eq!(sets[&PlayerId(2)], set_of(&[1, 2, 3]));
    assert_eq!(sets[&PlayerId(3)], set_of(&[2, 3, 4]));
    assert_eq!(sets[&PlayerId(4)], set_of(&[0, 3, 4]));
}

/// V-01 sibling: uniform range 1 on six seats reaches 3 of 6.
#[test]
fn range_one_snapshot_reaches_three_of_six_seats() {
    let mut runner = n_seat_limited(6, 1, BTreeMap::new()).build();
    let result = engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0));
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let sets = sets(runner.state());
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 5]));
    assert_eq!(sets[&PlayerId(3)], set_of(&[2, 3, 4]));
}

/// V-01 hostile: a seat eliminated before the game closes the ring over
/// itself (first branch: the `is_alive` filter in the walk).
#[test]
fn eliminated_seat_closes_the_ring() {
    let mut runner = five_seat_limited(1).build();
    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(2))
        .expect("five seats")
        .is_eliminated = true;
    let result = engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0));
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let sets = sets(runner.state());
    // P1's clockwise neighbor is now P3 (P2 skipped); P0's sets are unchanged.
    assert_eq!(sets[&PlayerId(1)], set_of(&[0, 1, 3]));
    assert_eq!(sets[&PlayerId(3)], set_of(&[1, 3, 4]));
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 4]));
    assert!(
        !sets.contains_key(&PlayerId(2)),
        "dead seats do not observe"
    );
}

/// V-02: self always in range, even at radius 0 (CR 801.2b).
/// Revert-failing: drop the self-insert and every set is empty.
#[test]
fn radius_zero_snapshot_holds_self_only() {
    let mut runner = five_seat_limited(0).build();
    let result = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let sets = sets(runner.state());
    for seat in 0..5 {
        assert_eq!(
            sets[&PlayerId(seat)],
            set_of(&[seat]),
            "P{seat} holds only self at radius 0"
        );
    }
}

/// V-02 hostile: one seat's override-2 reaches all five while radius-0
/// seats hold only themselves (first branch: override hit vs default).
/// The 5-member set is the reach-guard proving the scan ran.
#[test]
fn radius_zero_with_single_override_reaches_from_one_seat() {
    let mut runner = n_seat_limited(5, 0, BTreeMap::from([(PlayerId(0), 2)])).build();
    let result = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let sets = sets(runner.state());
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 2, 3, 4]));
    assert_eq!(sets[&PlayerId(1)], set_of(&[1]));
    assert_eq!(sets[&PlayerId(4)], set_of(&[4]));
}

/// V-03 (phase discriminating test): per-observer asymmetric radii
/// (CR 801.2a) — P0 at radius 2 reaches P2 while P2 at radius 1 does not
/// reach back. Revert-failing: symmetrize the radius (ignore overrides)
/// and the second conjunct flips.
#[test]
fn asymmetric_radii_reach_is_not_symmetric() {
    let mut runner = n_seat_limited(5, 1, BTreeMap::from([(PlayerId(0), 2)])).build();
    let result = engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0));
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let sets = sets(runner.state());
    assert!(
        sets[&PlayerId(0)].contains(&PlayerId(2)),
        "P0 at radius 2 reaches P2"
    );
    assert!(
        !sets[&PlayerId(2)].contains(&PlayerId(0)),
        "P2 at radius 1 does not reach P0"
    );
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 2, 3, 4]));
    assert_eq!(sets[&PlayerId(2)], set_of(&[1, 2, 3]));
}

/// V-03 hostile: an override on a dead seat is ignored without panic
/// (first branch: liveness filter before radius use).
#[test]
fn override_for_dead_seat_is_ignored() {
    let mut runner = n_seat_limited(5, 1, BTreeMap::from([(PlayerId(4), 2)])).build();
    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|player| player.id == PlayerId(4))
        .expect("five seats")
        .is_eliminated = true;
    let result = engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0));
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let sets = sets(runner.state());
    assert!(!sets.contains_key(&PlayerId(4)));
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 3]));
}

/// V-04: turn-1 seeding on the starting-player path (CR 801.2c).
/// Revert-failing: remove the call and the snapshot is `None`.
#[test]
fn turn_one_snapshot_seeded_on_starting_player_path() {
    let mut runner = five_seat_limited(1).build();
    let result = engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0));
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "bare board must settle at Priority, got {:?}",
        result.waiting_for
    );
    assert_eq!(sets(runner.state())[&PlayerId(0)], set_of(&[0, 1, 4]));
}

/// V-04: turn-1 seeding on the skip-mulligan path (CR 801.2c).
/// Revert-failing: remove the call and the snapshot is `None`.
#[test]
fn turn_one_snapshot_seeded_on_skip_mulligan_path() {
    let mut runner = five_seat_limited(1).build();
    let result = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&result.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "bare board must settle at Priority, got {:?}",
        result.waiting_for
    );
    assert_eq!(sets(runner.state())[&PlayerId(0)], set_of(&[0, 1, 4]));
}

/// V-04 negative siblings + V-10: unlimited config leaves the snapshot
/// `None` on both start paths and across `start_next_turn` while the game
/// proceeds normally.
#[test]
fn unlimited_config_leaves_snapshot_none_on_both_start_paths() {
    for entry in [0, 1] {
        let mut runner = GameScenario::new_n_player(5, 42).build();
        let result = if entry == 0 {
            engine::start_game_with_starting_player(runner.state_mut(), PlayerId(0))
        } else {
            engine::start_game_skip_mulligan(runner.state_mut())
        };
        assert!(
            turn_started(&result.events, PlayerId(0), 1),
            "path {entry}: turn 1 must begin"
        );
        assert!(
            runner.state().range_snapshot.is_none(),
            "path {entry}: unlimited must not snapshot"
        );
        assert!(
            matches!(result.waiting_for, WaitingFor::Priority { .. }),
            "path {entry}: must settle at Priority, got {:?}",
            result.waiting_for
        );
        let mut turn_events = Vec::new();
        turns::start_next_turn(runner.state_mut(), &mut turn_events);
        assert!(
            turn_started(&turn_events, PlayerId(1), 2),
            "path {entry}: turn 2 must begin"
        );
        assert!(
            runner.state().range_snapshot.is_none(),
            "path {entry}: unlimited must not snapshot at turn 2"
        );
    }
}

/// V-06 + V-05: the snapshot is frozen mid-turn (a mid-turn elimination
/// does not update it) and refreshed at the next turn begin (CR 801.2c).
/// Revert-failing either way: a mid-turn re-snapshot breaks the frozen
/// assertions; removing the turn-begin call leaves P4 in the turn-2 sets.
#[test]
fn snapshot_frozen_mid_turn_and_refreshed_at_next_turn_begin() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    assert_eq!(sets(runner.state())[&PlayerId(0)], set_of(&[0, 1, 4]));

    let mut events = Vec::new();
    elimination::eliminate_player(
        runner.state_mut(),
        PlayerId(4),
        LossReason::Conceded,
        &mut events,
    );
    // V-06: frozen — P4 is still in P0's set although no longer in the game.
    assert_eq!(sets(runner.state())[&PlayerId(0)], set_of(&[0, 1, 4]));
    assert!(
        runner
            .state()
            .players
            .iter()
            .any(|player| player.id == PlayerId(4) && player.is_eliminated),
        "P4 must be eliminated before the frozen assertion"
    );

    let mut turn_events = Vec::new();
    turns::start_next_turn(runner.state_mut(), &mut turn_events);
    // V-05: refreshed — turn 2 begins for P1 with P4 gone from every set.
    assert!(
        turn_started(&turn_events, PlayerId(1), 2),
        "turn 2 must begin for P1"
    );
    let state = runner.state();
    assert_eq!(state.active_player, PlayerId(1));
    let sets = sets(state);
    assert_eq!(sets[&PlayerId(0)], set_of(&[0, 1, 3]));
    for seat in [0, 1, 2, 3] {
        assert!(
            !sets[&PlayerId(seat)].contains(&PlayerId(4)),
            "P4 must be out of P{seat}'s turn-2 set"
        );
    }
}

/// V-06 hostile: eliminating the active player mid-turn leaves the
/// snapshot untouched (no writer exists outside the three turn-begin
/// call sites — proven by construction, this row is the runtime guard).
#[test]
fn eliminating_active_player_mid_turn_leaves_snapshot_untouched() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let before = sets(runner.state());
    let mut events = Vec::new();
    elimination::eliminate_player(
        runner.state_mut(),
        PlayerId(0),
        LossReason::Conceded,
        &mut events,
    );
    assert_eq!(sets(runner.state()), before);
}

/// V-05 sibling: an extra turn re-enters `begin_next_turn` and
/// re-snapshots like any other turn (CR 801.2c + CR 500.7).
#[test]
fn extra_turn_begin_re_snapshots() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let mut events = Vec::new();
    elimination::eliminate_player(
        runner.state_mut(),
        PlayerId(4),
        LossReason::Conceded,
        &mut events,
    );
    let _ = turns::enqueue_extra_turn(runner.state_mut(), PlayerId(0), PlayerId(0), &mut events);
    let mut turn_events = Vec::new();
    turns::start_next_turn(runner.state_mut(), &mut turn_events);
    assert!(
        turn_started(&turn_events, PlayerId(0), 2),
        "P0's extra turn must begin as turn 2"
    );
    assert_eq!(sets(runner.state())[&PlayerId(0)], set_of(&[0, 1, 3]));
}

/// V-07: a skipped turn never binds a snapshot of its own; turn flow is
/// unperturbed and the begun turn snapshots normally (CR 801.2c +
/// CR 614.10). Non-perturbation row: past-skip-gate placement itself is a
/// code-review invariant (a pre-gate write would be unconditionally
/// overwritten by the recursive begun-seat write).
#[test]
fn skipped_turn_binds_snapshot_only_to_the_begun_turn() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    runner.state_mut().turns_to_skip[PlayerId(1).0 as usize] = 1;
    let mut turn_events = Vec::new();
    turns::start_next_turn(runner.state_mut(), &mut turn_events);
    // Skipped turns consume turn numbers (begin_next_turn increments before
    // the CR 614.10 skip recursion), so P2 begins turn 3, not 2.
    assert!(
        turn_started(&turn_events, PlayerId(2), 3),
        "turn 3 must begin for post-skip P2"
    );
    assert_eq!(
        runner.state().turns_to_skip[PlayerId(1).0 as usize],
        0,
        "the skip counter was consumed"
    );
    let state = runner.state();
    assert_eq!(state.active_player, PlayerId(2));
    assert_eq!(
        state
            .players
            .iter()
            .find(|player| player.id == PlayerId(1))
            .expect("five seats")
            .turns_taken,
        0,
        "skipped seat took no turn"
    );
    assert_eq!(
        state
            .players
            .iter()
            .find(|player| player.id == PlayerId(2))
            .expect("five seats")
            .turns_taken,
        1
    );
    assert_eq!(sets(state)[&PlayerId(2)], set_of(&[1, 2, 3]));
}

/// V-09a: battlefield authority is the controller (CR 801.2d). Positive:
/// P1's creature is in range for P0; negative: P2's is not.
#[test]
fn battlefield_object_authority_is_its_controller() {
    let mut scenario = five_seat_limited(1);
    let near = scenario.add_vanilla(PlayerId(1), 2, 2);
    let far = scenario.add_vanilla(PlayerId(2), 2, 2);
    let mut runner = scenario.build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let state = runner.state();
    let snapshot = state.range_snapshot.as_ref().expect("snapshot");
    assert!(
        range::object_in_range(state, snapshot, PlayerId(0), near),
        "P1's creature is in P0's range"
    );
    assert!(
        !range::object_in_range(state, snapshot, PlayerId(0), far),
        "P2's creature is out of P0's range"
    );
    assert_eq!(range::object_authorities(state, near), vec![PlayerId(1)]);
}

/// Stage a spell on the stack controlled by `controller`; returns its id.
fn push_spell(state: &mut GameState, controller: PlayerId) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let id = zones::create_object(
        state,
        card_id,
        controller,
        "Test Spell".to_string(),
        Zone::Stack,
    );
    state.stack.push_back(StackEntry {
        id,
        source_id: id,
        controller,
        kind: StackEntryKind::Spell {
            card_id,
            ability: None,
            casting_variant: CastingVariant::default(),
            actual_mana_spent: 0,
        },
    });
    id
}

/// V-09b: stack authority is the entry's controller (CR 801.2d; spells
/// have controllers per CR 112.2 via CR 108.4). The entry is staged after
/// the game begins: the snapshot covers players, never objects, so staging
/// order cannot move it.
#[test]
fn stack_object_authority_is_the_entry_controller() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let near = push_spell(runner.state_mut(), PlayerId(1));
    let far = push_spell(runner.state_mut(), PlayerId(2));
    let state = runner.state();
    let snapshot = state.range_snapshot.as_ref().expect("snapshot");
    assert!(
        range::object_in_range(state, snapshot, PlayerId(0), near),
        "P1's spell is in P0's range"
    );
    assert!(
        !range::object_in_range(state, snapshot, PlayerId(0), far),
        "P2's spell is out of P0's range"
    );
    assert_eq!(range::object_authorities(state, near), vec![PlayerId(1)]);
}

/// V-09c: elsewhere authority is the owner (CR 108.4a) — a graveyard card
/// owned by in-range P1 stays in range although its stale controller field
/// names out-of-range P3. Hostile: a token reads its owner likewise while
/// it exists; past the first SBA pass the token has ceased to exist
/// (CR 704.5d) and names no authorities at all.
#[test]
fn elsewhere_object_authority_is_its_owner() {
    let mut scenario = five_seat_limited(1);
    let grave = scenario
        .add_creature_to_graveyard(PlayerId(1), "Fallen", 2, 2)
        .id();
    let token = scenario
        .add_creature_to_graveyard(PlayerId(1), "Token Remnant", 1, 1)
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state
            .objects
            .get_mut(&grave)
            .expect("staged card")
            .controller = PlayerId(3);
        state
            .objects
            .get_mut(&token)
            .expect("staged token")
            .is_token = true;
    }
    // The token reads its owner while it exists (pre-start: no SBA yet).
    assert_eq!(
        range::object_authorities(runner.state(), token),
        vec![PlayerId(1)]
    );
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let state = runner.state();
    let snapshot = state.range_snapshot.as_ref().expect("snapshot");
    assert_eq!(range::object_authorities(state, grave), vec![PlayerId(1)]);
    assert!(
        range::object_in_range(state, snapshot, PlayerId(0), grave),
        "owner P1 is in P0's range; stale controller P3 must not decide"
    );
    assert!(
        !state.objects.contains_key(&token),
        "CR 704.5d: the graveyard token ceased to exist at the first SBA pass"
    );
    assert_eq!(
        range::object_authorities(state, token),
        Vec::<PlayerId>::new()
    );
}

/// V-09d: a battle adds its protector (CR 801.2d, second sentence) — a
/// battle controlled by out-of-range P2 is in range for P0 via in-range
/// protector P1. Hostile: a battle with no protector is controller-only.
#[test]
fn battle_object_authority_adds_its_protector() {
    let mut scenario = five_seat_limited(1);
    let siege = scenario.add_creature(PlayerId(2), "Test Siege", 0, 5).id();
    let lonely = scenario
        .add_creature(PlayerId(1), "Lonely Siege", 0, 5)
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&siege).expect("staged siege");
        obj.controller = PlayerId(2);
        obj.card_types.core_types.push(CoreType::Battle);
        obj.base_card_types = obj.card_types.clone();
        // Defense 5: without it CR 704.5v/w puts the battle in its owner's
        // graveyard at the first SBA pass and the protector gate (correctly)
        // reports controller-only.
        obj.set_defense(Some(5));
        obj.chosen_attributes
            .push(ChosenAttribute::Player(PlayerId(1)));
        let obj = state.objects.get_mut(&lonely).expect("staged siege");
        obj.card_types.core_types.push(CoreType::Battle);
        obj.base_card_types = obj.card_types.clone();
        obj.set_defense(Some(5));
    }
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let state = runner.state();
    let snapshot = state.range_snapshot.as_ref().expect("snapshot");
    assert_eq!(
        range::object_authorities(state, siege),
        vec![PlayerId(2), PlayerId(1)]
    );
    assert!(
        range::object_in_range(state, snapshot, PlayerId(0), siege),
        "protector P1 brings the battle into P0's range"
    );
    assert!(
        !range::object_in_range(state, snapshot, PlayerId(4), siege),
        "P4 reaches neither controller P2 nor protector P1"
    );
    assert_eq!(range::object_authorities(state, lonely), vec![PlayerId(1)]);
}

/// V-09d hostile: a battle off the battlefield has no protector (CR 400.7
/// and CR 310.9a) — a graveyard battle with a stale protector attribute
/// reports owner-only authorities. Witness shape: Noxious Revival ("Put
/// target card from a graveyard on top of its owner's library") naming a
/// battle card whose owner P2 is out of P0's range while the stale
/// protector P1 is in range. Revert-failing: drop the battlefield gate and
/// the stale P1 protector leaks into the authorities.
#[test]
fn graveyard_battle_with_stale_protector_is_owner_only() {
    let mut scenario = five_seat_limited(1);
    let fallen_siege = scenario
        .add_creature_to_graveyard(PlayerId(2), "Fallen Siege", 0, 5)
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&fallen_siege).expect("staged siege");
        obj.card_types.core_types.push(CoreType::Battle);
        obj.base_card_types = obj.card_types.clone();
        // Stale: the protector designated when this battle was last on the
        // battlefield (CR 310.9a); the zone pipeline clears chosen
        // attributes only on battlefield entry, so it survives off it.
        obj.chosen_attributes
            .push(ChosenAttribute::Player(PlayerId(1)));
    }
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let state = runner.state();
    assert!(
        !state.battlefield.contains(&fallen_siege),
        "fixture must be off the battlefield"
    );
    // Reach-guard: the stale attribute survived setup, so the test reaches
    // the gated arm rather than the no-protector path.
    assert_eq!(
        state
            .objects
            .get(&fallen_siege)
            .expect("staged siege")
            .protector(),
        Some(PlayerId(1)),
        "stale protector attribute must survive to the assertion"
    );
    let snapshot = state.range_snapshot.as_ref().expect("snapshot");
    assert_eq!(
        range::object_authorities(state, fallen_siege),
        vec![PlayerId(2)]
    );
    assert!(
        !range::object_in_range(state, snapshot, PlayerId(0), fallen_siege),
        "owner P2 is out of P0's range; stale protector P1 must not decide"
    );
}

/// An id naming neither a known object nor a stack entry has no authority
/// and reaches nothing.
#[test]
fn unknown_object_id_has_no_authorities() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let state = runner.state();
    let snapshot = state.range_snapshot.as_ref().expect("snapshot");
    assert!(range::object_authorities(state, ObjectId(9999)).is_empty());
    assert!(!range::object_in_range(
        state,
        snapshot,
        PlayerId(0),
        ObjectId(9999)
    ));
}

/// V-12a: a limited-range snapshot round-trips through raw serde with no
/// gate in the serde layer.
#[test]
fn snapshot_round_trips_through_raw_serde() {
    let mut runner = five_seat_limited(1).build();
    let started = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        turn_started(&started.events, PlayerId(0), 1),
        "turn 1 must begin for the starting player"
    );
    let state = runner.state();
    // Reach-guard: the pre-save snapshot is Some with V-01 membership, so
    // the round-trip preserves rather than vacuously defaults.
    assert_eq!(sets(state)[&PlayerId(0)], set_of(&[0, 1, 4]));
    let json = serde_json::to_string(state).expect("state serializes");
    let restored: GameState = serde_json::from_str(&json).expect("state deserializes");
    assert_eq!(restored.range_snapshot, state.range_snapshot);
    assert_eq!(
        restored
            .range_snapshot
            .as_ref()
            .expect("restored snapshot")
            .0[&PlayerId(0)],
        set_of(&[0, 1, 4])
    );
    assert!(
        restored.format_config.range_of_influence.is_some(),
        "limited config survives the round-trip"
    );
}

/// V-12c: a legacy payload without the field restores with `None`
/// (`#[serde(default)]`).
#[test]
fn legacy_payload_without_snapshot_restores_as_none() {
    let state = GameState::new(FormatConfig::standard(), 2, 42);
    let mut value = serde_json::to_value(&state).expect("state serializes");
    assert!(
        value.get("range_snapshot").is_some(),
        "current payloads carry the field"
    );
    value
        .as_object_mut()
        .expect("state is an object")
        .remove("range_snapshot");
    let restored: GameState = serde_json::from_value(value).expect("legacy payload restores");
    assert!(restored.range_snapshot.is_none());
    assert_eq!(restored.turn_number, state.turn_number);
    assert_eq!(restored.players.len(), state.players.len());
}

/// The `impl PartialEq for GameState` classification probe: two states
/// differing only in the snapshot must not compare equal (mirrors
/// `direct_attack_ledger_compared_in_state_equality`). Revert-failing:
/// drop the conjunct and the inequality flips.
#[test]
fn range_snapshot_compared_in_state_equality() {
    let base = GameState::new(FormatConfig::standard(), 5, 7);
    let mut configured = base.clone();
    configured.format_config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range: 1,
        player_overrides: BTreeMap::new(),
    }));
    let snapshot = range::snapshot(&configured).expect("limited config snapshots");
    let mut different = base.clone();
    different.range_snapshot = Some(snapshot);
    assert_eq!(base, base.clone(), "identical states compare equal");
    assert_ne!(
        base, different,
        "states differing only in the snapshot must not compare equal"
    );
}
