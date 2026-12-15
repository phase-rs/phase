//! A standing `PriorityPassingMode::AutoPass` ends when its owner's next turn
//! begins, and the mode held before it comes back. That lifetime is this
//! engine's rule for the preference, not a Comprehensive Rules rule. The turn
//! boundaries it follows are CR 614.10a (a skipped turn never begins), CR 500.7
//! (extra turns) and CR 805.4 + CR 805.4a (a shared team's turn is each member's
//! turn); the pass it stops making is CR 117.3d.
//!
//! Modes are always selected through the real preference action and turns are
//! advanced by real actions. Cards and their printed text:
//!   - Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
//!   - Time Walk: "Take an extra turn after this one."
//!   - Meditate: "Draw four cards. You skip your next turn."
//!   - Mindslaver and Gemstone Caverns come from the card database.

use engine::ai_support::{
    auto_pass_recommended_for_viewer, candidate_actions, legal_actions_for_viewer,
};
use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::create_object_from_card_face;
use engine::game::engine::EngineError;
use engine::game::mulligan::resume_begin_game_abilities;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::authorized_submitter_for_player;
use engine::game::{apply, start_game_skip_mulligan, start_game_with_starting_player};
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassMode, CastPaymentMode, GameState, PassTurnShortcut, PriorityPassingMode, TurnBoundary,
    WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

use PriorityPassingMode::{AutoPass, FullControl, SkipLowUseWindows, Standard};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn select(state: &mut GameState, seat: PlayerId, mode: PriorityPassingMode) {
    engine::game::engine::select_priority_passing_mode(state, seat, mode)
        .expect("a seat may always set its own mode");
}

fn mode(runner: &GameRunner, seat: PlayerId) -> PriorityPassingMode {
    runner.state().priority_passing_mode(seat)
}

fn holder(state: &GameState) -> PlayerId {
    let WaitingFor::Priority { player } = state.waiting_for else {
        panic!("expected a priority window, got {:?}", state.waiting_for);
    };
    player
}

/// Passes the open priority window as its authorized submitter, as a client does.
/// A shared team's draw step first asks which member draws first (CR 121.2d,
/// CR 805.6a); that decision is answered with the first candidate, as any
/// player would.
fn pass(runner: &mut GameRunner) {
    if let WaitingFor::ChooseDrawStepOrder {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    {
        let submitter = authorized_submitter_for_player(runner.state(), player);
        apply(
            runner.state_mut(),
            submitter,
            GameAction::ChooseDrawStepPlayer {
                player: candidates[0],
            },
        )
        .expect("the team orders its draws");
        return;
    }
    let seat = holder(runner.state());
    let submitter = authorized_submitter_for_player(runner.state(), seat);
    apply(runner.state_mut(), submitter, GameAction::PassPriority).expect("pass");
}

/// Passes until turn `turn` has begun.
fn pass_to_turn(runner: &mut GameRunner, turn: u32) {
    for _ in 0..300 {
        if runner.state().turn_number >= turn {
            assert_eq!(runner.state().turn_number, turn, "stopped past the turn");
            return;
        }
        pass(runner);
    }
    panic!("turn {turn} never began");
}

fn pass_until_stack_empty(runner: &mut GameRunner) {
    for _ in 0..20 {
        if runner.state().stack.is_empty() {
            return;
        }
        pass(runner);
    }
    panic!("the stack never emptied");
}

fn recommended(state: &GameState, seat: PlayerId) -> bool {
    let (actions, _, _) = legal_actions_for_viewer(state, seat);
    auto_pass_recommended_for_viewer(state, seat, &actions)
}

/// Every seat holds library cards so nobody decks out.
fn stock_libraries(scenario: &mut GameScenario, seats: u8) {
    for seat in 0..seats {
        for _ in 0..12 {
            scenario.add_card_to_library_top(PlayerId(seat), "Forest");
        }
    }
}

/// `seats` players on P0's precombat main (turn 2).
fn table(seats: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, seats);
    scenario
}

fn add_bolt(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario.add_basic_land(owner, ManaColor::Red);
    scenario
        .add_spell_to_hand_from_oracle(
            owner,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

fn add_time_walk(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    for _ in 0..2 {
        scenario.add_basic_land(owner, ManaColor::Blue);
    }
    scenario
        .add_spell_to_hand_from_oracle(
            owner,
            "Time Walk",
            false,
            "Take an extra turn after this one.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id()
}

fn cast(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    apply(
        runner.state_mut(),
        caster,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("the spell is castable");
}

fn cast_bolt_at(runner: &mut GameRunner, caster: PlayerId, bolt: ObjectId, target: PlayerId) {
    cast(runner, caster, bolt);
    apply(
        runner.state_mut(),
        caster,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(target)),
        },
    )
    .expect("a player is a legal target");
}

#[test]
fn auto_pass_ends_when_its_owners_next_turn_begins() {
    let mut scenario = table(3);
    let bolt = add_bolt(&mut scenario, P1);
    let mut runner = scenario.build();
    select(runner.state_mut(), P0, FullControl);
    select(runner.state_mut(), P0, AutoPass);

    // P0's held window is passed by its client.
    assert!(recommended(runner.state(), P0));
    pass(&mut runner);

    // The rest of this turn and both opponents' turns: P0 never holds a window.
    let mut bolt_cast = false;
    while runner.state().turn_number < 5 {
        assert_eq!(mode(&runner, P0), AutoPass);
        let seat = holder(runner.state());
        assert_ne!(seat, P0, "the standing pass takes P0's windows");
        if !bolt_cast && runner.state().turn_number == 3 && seat == P1 {
            cast_bolt_at(&mut runner, P1, bolt, P0);
            bolt_cast = true;
            continue;
        }
        pass(&mut runner);
    }
    assert!(bolt_cast, "reach guard: P1 cast the Bolt in its own turn");
    assert_eq!(runner.life(P0), 17, "P0 passed over the opposing Bolt");

    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(holder(runner.state()), P0);
    assert_eq!(mode(&runner, P0), FullControl);
    assert!(runner.state().priority_passing_returns.is_empty());
    assert!(!recommended(runner.state(), P0));
}

#[test]
fn each_seats_auto_pass_ends_at_that_seats_own_turn() {
    let mut runner = table(4).build();
    select(runner.state_mut(), P0, AutoPass);
    select(runner.state_mut(), P1, FullControl);
    select(runner.state_mut(), P2, AutoPass);
    select(runner.state_mut(), P3, SkipLowUseWindows);

    pass_to_turn(&mut runner, 3);
    assert_eq!(mode(&runner, P0), AutoPass);
    assert_eq!(mode(&runner, P2), AutoPass);

    pass_to_turn(&mut runner, 4);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(mode(&runner, P2), Standard);
    assert_eq!(mode(&runner, P0), AutoPass);

    pass_to_turn(&mut runner, 6);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(mode(&runner, P0), Standard);
    assert_eq!(mode(&runner, P1), FullControl);
    assert_eq!(mode(&runner, P3), SkipLowUseWindows);
}

#[test]
fn the_owner_keeps_the_window_over_a_spell_cast_in_its_new_turn() {
    let mut scenario = table(3);
    let bolt = add_bolt(&mut scenario, P1);
    let mut runner = scenario.build();
    select(runner.state_mut(), P0, AutoPass);
    pass_to_turn(&mut runner, 5);
    assert_eq!(holder(runner.state()), P0);

    pass(&mut runner);
    assert_eq!(holder(runner.state()), P1);
    cast_bolt_at(&mut runner, P1, bolt, P0);
    pass(&mut runner);
    pass(&mut runner);

    assert_eq!(holder(runner.state()), P0, "the Bolt waits for P0");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.life(P0), 20);
}

#[test]
fn the_mode_held_before_auto_pass_comes_back() {
    for base in [SkipLowUseWindows, FullControl] {
        let mut runner = table(2).build();
        select(runner.state_mut(), P0, base);
        select(runner.state_mut(), P0, AutoPass);
        pass_to_turn(&mut runner, 4);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(mode(&runner, P0), base);
        assert!(runner.state().priority_passing_returns.is_empty());
    }
}

#[test]
fn the_return_mode_is_the_latest_base_pick() {
    let mut state = GameState::new_two_player(7);
    let returns = |state: &GameState| state.priority_passing_returns.get(&P0).copied();

    select(&mut state, P0, FullControl);
    select(&mut state, P0, AutoPass);
    assert_eq!(returns(&state), Some(FullControl));
    select(&mut state, P0, AutoPass);
    assert_eq!(returns(&state), Some(FullControl), "a re-send keeps it");

    select(&mut state, P0, Standard);
    assert_eq!(returns(&state), None);
    assert!(state.priority_passing_modes.is_empty());

    select(&mut state, P0, AutoPass);
    assert_eq!(returns(&state), None, "Standard is the sparse default");

    select(&mut state, P0, SkipLowUseWindows);
    select(&mut state, P0, AutoPass);
    assert_eq!(returns(&state), Some(SkipLowUseWindows));
}

/// CR 500.7: an extra turn of the owner's is its next turn.
#[test]
fn the_owners_extra_turn_ends_auto_pass() {
    let mut scenario = table(2);
    let time_walk = add_time_walk(&mut scenario, P0);
    let mut runner = scenario.build();
    cast(&mut runner, P0, time_walk);
    select(runner.state_mut(), P0, FullControl);
    select(runner.state_mut(), P0, AutoPass);
    assert_eq!(runner.stack_names(), ["Time Walk"]);

    pass_to_turn(&mut runner, 3);
    assert_eq!(runner.state().active_player, P0, "reach guard: extra turn");
    assert_eq!(mode(&runner, P0), FullControl);
    assert_eq!(holder(runner.state()), P0);
}

#[test]
fn an_opponents_extra_turn_leaves_auto_pass_on() {
    let mut scenario = table(2);
    let time_walk = add_time_walk(&mut scenario, P1);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    select(runner.state_mut(), P0, AutoPass);
    cast(&mut runner, P1, time_walk);

    pass_to_turn(&mut runner, 3);
    assert_eq!(runner.state().active_player, P1, "reach guard: extra turn");
    assert_eq!(mode(&runner, P0), AutoPass);

    pass_to_turn(&mut runner, 4);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(mode(&runner, P0), Standard);
}

/// CR 500.11 + CR 614.10a: a skipped turn never begins, so the mode lasts to the
/// owner's next turn that does.
#[test]
fn a_skipped_turn_does_not_end_auto_pass() {
    let mut scenario = table(2);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let meditate = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Meditate",
            true,
            "Draw four cards. You skip your next turn.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, P0, meditate);
    select(runner.state_mut(), P0, FullControl);
    select(runner.state_mut(), P0, AutoPass);
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.state().turns_to_skip[0], 1, "reach guard");

    pass_to_turn(&mut runner, 3);
    // P0's turn 4 is skipped, so the next turn to begin is P1's turn 5.
    pass_to_turn(&mut runner, 5);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().turns_to_skip[0], 0, "the skip was consumed");
    assert_eq!(mode(&runner, P0), AutoPass);

    pass_to_turn(&mut runner, 6);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(mode(&runner, P0), FullControl);
}

/// CR 805.4 + CR 805.4a: the team's turn is each member's turn.
#[test]
fn a_shared_team_turn_ends_each_members_auto_pass() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, 4);
    let mut runner = scenario.build();
    // P1 is the member that does not represent the team.
    select(runner.state_mut(), P0, FullControl);
    select(runner.state_mut(), P0, AutoPass);
    select(runner.state_mut(), P1, SkipLowUseWindows);
    select(runner.state_mut(), P1, AutoPass);

    // The scenario starts on turn 2 with P0's team active; turn 3 is the other team's.
    assert_eq!(runner.state().turn_number, 2, "reach guard: starting turn");
    pass_to_turn(&mut runner, 3);
    assert_eq!(runner.state().active_player, P2, "reach guard: other team");
    assert_eq!(mode(&runner, P0), AutoPass);
    assert_eq!(mode(&runner, P1), AutoPass);
    select(runner.state_mut(), P2, AutoPass);

    pass_to_turn(&mut runner, 4);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(mode(&runner, P0), FullControl);
    assert_eq!(mode(&runner, P1), SkipLowUseWindows);
    assert_eq!(
        mode(&runner, P2),
        AutoPass,
        "the opposing seat keeps its own"
    );
}

/// CR 723.3 + CR 723.5: Mindslaver ("{4}, {T}, Sacrifice Mindslaver: You control
/// target player during that player's next turn."). The controlled player is
/// still the active player, so its own AutoPass ends there; the controller's
/// does not, and keeps passing the controlled windows.
#[test]
fn a_controlled_turn_ends_the_controlled_players_auto_pass_only() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    stock_libraries(&mut scenario, 3);
    let mut runner = scenario.build();
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    assert_eq!(runner.state().scheduled_turn_controls.len(), 1);
    select(runner.state_mut(), P2, SkipLowUseWindows);
    for seat in [P0, P1] {
        select(runner.state_mut(), seat, FullControl);
        select(runner.state_mut(), seat, AutoPass);
    }

    pass_to_turn(&mut runner, 3);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P0),
        "reach guard: P0 controls P1's turn"
    );
    assert_eq!(mode(&runner, P1), FullControl);
    assert_eq!(mode(&runner, P0), AutoPass);
    assert_eq!(holder(runner.state()), P2);
    assert!(
        runner.state().priority_passes.contains(&P1),
        "the controller's standing pass took the controlled window"
    );

    pass_to_turn(&mut runner, 4);
    assert_eq!(mode(&runner, P0), AutoPass);

    pass_to_turn(&mut runner, 5);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(mode(&runner, P0), FullControl);
    assert_eq!(mode(&runner, P2), SkipLowUseWindows);
}

/// Starts a two-player game at the mulligan decision with P0 to play first.
/// With `caverns`, P1's seven-card library is its whole opening hand, so its
/// Gemstone Caverns is there ("If this card is in your opening hand and you're
/// not the starting player, you may begin the game with Gemstone Caverns on the
/// battlefield with a luck counter on it. If you do, exile a card from your
/// hand.").
fn mulligan_game(db: &CardDatabase, caverns: bool) -> GameState {
    let mut state = GameState::new_two_player(42);
    let forest = db.get_face_by_name("Forest").expect("Forest");
    for player in [P0, P1] {
        let holds_caverns = caverns && player == P1;
        if holds_caverns {
            let face = db
                .get_face_by_name("Gemstone Caverns")
                .expect("Gemstone Caverns");
            create_object_from_card_face(&mut state, face, player);
        }
        for _ in 0..if holds_caverns { 6 } else { 7 } {
            create_object_from_card_face(&mut state, forest, player);
        }
    }
    let result = start_game_with_starting_player(&mut state, P0);
    state.waiting_for = result.waiting_for;
    assert!(
        matches!(state.waiting_for, WaitingFor::MulliganDecision { .. }),
        "reach guard: the mulligan flow is open"
    );
    state
}

fn keep_both_hands(state: &mut GameState) {
    while let WaitingFor::MulliganDecision { pending, .. } = &state.waiting_for {
        let Some(entry) = pending.first() else {
            break;
        };
        let seat = entry.player;
        apply(
            state,
            seat,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        )
        .expect("keep");
    }
}

fn decide_caverns(state: &mut GameState, accept: bool) {
    assert!(
        matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if player == P1),
        "reach guard: P1's Gemstone Caverns prompt, got {:?}",
        state.waiting_for
    );
    apply(state, P1, GameAction::DecideOptionalEffect { accept }).expect("decide");
}

/// CR 103.6 + CR 103.8: the opening-hand actions follow the mulligans and the
/// first turn follows them. The standing Auto-pass ends early, once the
/// mulligans are done (a product rule), so it is gone before the first turn.
#[test]
fn a_mulligan_time_auto_pass_ends_for_the_starting_player_at_turn_one() {
    let Some(db) = shared_card_db() else { return };
    let mut state = mulligan_game(db, false);
    select(&mut state, P0, FullControl);
    select(&mut state, P0, AutoPass);
    select(&mut state, P1, AutoPass);

    keep_both_hands(&mut state);

    assert_eq!(state.turn_number, 1);
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(holder(&state), P0);
    assert_eq!(state.priority_passing_mode(P0), FullControl);
    assert_eq!(state.priority_passing_mode(P1), AutoPass);
}

/// The accepted Gemstone Caverns goes on to an exile choice; its answer returns
/// to the beginning-of-game drain, which ends the mode before the first turn.
/// Two picks make the two pregame expiry points observable apart: the
/// mulligan-time pick ends when the mulligans finish, at the opt-in prompt, and
/// a pick made at the exile prompt ends only when the drain does.
#[test]
fn an_accepted_begin_game_ability_does_not_keep_auto_pass() {
    let Some(db) = shared_card_db() else { return };
    let mut state = mulligan_game(db, true);
    select(&mut state, P0, FullControl);
    select(&mut state, P0, AutoPass);
    keep_both_hands(&mut state);

    // The mulligans are done and the opt-in prompt is open: the mulligan-time
    // pick has already ended, ahead of any beginning-of-game prompt.
    assert!(
        matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if player == P1),
        "reach guard: P1's Gemstone Caverns prompt, got {:?}",
        state.waiting_for
    );
    assert_eq!(
        state.priority_passing_mode(P0),
        FullControl,
        "the mulligan-time Auto-pass must already have ended at the opt-in prompt"
    );
    assert!(
        state.priority_passing_returns.is_empty(),
        "the mulligan-time Auto-pass's return memory must be cleared at the opt-in prompt"
    );

    decide_caverns(&mut state, true);
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!("expected the exile choice, got {:?}", state.waiting_for);
    };
    let exiled = cards[0];

    // A pick made at the exile prompt is a new standing mode: nothing but the
    // end of the drain can end it before the first turn.
    select(&mut state, P0, AutoPass);
    assert_eq!(
        state.priority_passing_mode(P0),
        AutoPass,
        "reach guard: the pick made at the exile prompt is live"
    );
    assert_eq!(
        state.priority_passing_returns.get(&P0),
        Some(&FullControl),
        "reach guard: the pick made at the exile prompt remembers the mode it replaced"
    );
    apply(
        &mut state,
        P1,
        GameAction::SelectCards {
            cards: vec![exiled],
        },
    )
    .expect("exile");

    assert_eq!(
        state.priority_passing_mode(P0),
        FullControl,
        "the Auto-pass picked at the exile prompt must end when the begin-game drain finishes"
    );
    assert!(
        state.priority_passing_returns.is_empty(),
        "the drain's expiry must clear the return memory"
    );
    assert_eq!(state.turn_number, 1, "reach guard: the first turn began");
    assert_eq!(
        holder(&state),
        P0,
        "the starting player holds the first priority window"
    );
}

#[test]
fn auto_pass_chosen_during_a_begin_game_prompt_ends_at_turn_one() {
    let Some(db) = shared_card_db() else { return };
    let mut state = mulligan_game(db, true);
    keep_both_hands(&mut state);
    select(&mut state, P0, AutoPass);

    decide_caverns(&mut state, false);

    assert_eq!(state.priority_passing_mode(P0), Standard);
    assert_eq!(holder(&state), P0);
}

/// Turn 1 set up without a mulligan (no libraries, or the skip entry point).
#[test]
fn turn_one_without_mulligans_ends_the_starting_players_auto_pass() {
    for skip_mulligan in [false, true] {
        let mut state = GameState::new_two_player(42);
        select(&mut state, P0, AutoPass);
        select(&mut state, P1, AutoPass);

        if skip_mulligan {
            start_game_skip_mulligan(&mut state);
        } else {
            start_game_with_starting_player(&mut state, P0);
        }

        assert_eq!(state.priority_passing_mode(P0), Standard, "{skip_mulligan}");
        assert_eq!(state.priority_passing_mode(P1), AutoPass, "{skip_mulligan}");
    }
}

#[test]
fn the_return_mode_is_saved_and_an_old_save_returns_to_standard() {
    let mut runner = table(2).build();
    let empty = serde_json::to_value(runner.state()).expect("serializes");
    assert!(empty.get("priority_passing_returns").is_none());

    select(runner.state_mut(), P0, FullControl);
    select(runner.state_mut(), P0, AutoPass);
    let mut saved = serde_json::to_value(runner.state()).expect("serializes");
    assert_eq!(saved["priority_passing_returns"]["0"], "FullControl");
    let loaded: GameState = serde_json::from_value(saved.clone()).expect("loads");
    assert_eq!(
        loaded.priority_passing_returns,
        runner.state().priority_passing_returns
    );

    // A save written before the return memory existed.
    saved
        .as_object_mut()
        .expect("an object")
        .remove("priority_passing_returns");
    *runner.state_mut() = serde_json::from_value(saved).expect("loads");
    assert_eq!(mode(&runner, P0), AutoPass);

    pass_to_turn(&mut runner, 4);
    assert_eq!(mode(&runner, P0), Standard);
    assert!(runner.state().priority_passing_modes.is_empty());
}

#[test]
fn the_ai_is_never_offered_a_priority_mode() {
    let mut scenario = table(3);
    add_bolt(&mut scenario, P0);
    let runner = scenario.build();

    let candidates = candidate_actions(runner.state());
    assert!(!candidates.is_empty(), "reach guard");
    assert!(!candidates
        .iter()
        .any(|candidate| matches!(candidate.action, GameAction::SetPriorityPassingMode { .. })));
}

/// A return entry only ever holds a base mode: a hand-edited save whose return
/// memory itself says AutoPass must not keep the seat on it at the expiry.
#[test]
fn a_stored_auto_pass_return_never_keeps_the_seat_on_auto_pass() {
    let mut runner = table(3).build();
    select(runner.state_mut(), P0, AutoPass);
    runner
        .state_mut()
        .priority_passing_returns
        .insert(P0, AutoPass);

    pass_to_turn(&mut runner, 5);

    assert_eq!(runner.state().active_player, P0);
    assert_eq!(mode(&runner, P0), Standard);
    assert!(runner.state().priority_passing_returns.is_empty());
}

/// CR 103.8: only the first turn's beginning ends an AutoPass in the begin-game
/// drain. A later optional effect can re-enter it (the flag can stay set after a
/// beginning-of-game choice) and must leave a live AutoPass alone.
#[test]
fn a_mid_game_re_entry_of_the_begin_game_drain_keeps_auto_pass() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 3;
    state.phase = Phase::PreCombatMain;
    state.resolving_begin_game_abilities = true;
    let owner = state.active_player;
    state
        .priority_passing_modes
        .insert(owner, PriorityPassingMode::AutoPass);

    resume_begin_game_abilities(&mut state, &mut Vec::new());

    assert!(!state.resolving_begin_game_abilities, "reach guard");
    assert_eq!(state.priority_passing_mode(owner), AutoPass);
}

/// CR 103.8: only turn 1's untap step is the game's beginning. A re-entry in a
/// later turn's untap step (the flag can stay set after a beginning-of-game
/// choice) must leave a live AutoPass alone too.
#[test]
fn a_later_turns_untap_re_entry_of_the_begin_game_drain_keeps_auto_pass() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 3;
    state.phase = Phase::Untap;
    state.resolving_begin_game_abilities = true;
    let owner = state.active_player;
    state
        .priority_passing_modes
        .insert(owner, PriorityPassingMode::AutoPass);

    resume_begin_game_abilities(&mut state, &mut Vec::new());

    assert!(!state.resolving_begin_game_abilities, "reach guard");
    assert_eq!(state.priority_passing_mode(owner), AutoPass);
}

/// CR 103.8: the same re-entry during turn 1 *after* the untap step (a later
/// optional effect in the first turn) is not the game's beginning either, so it
/// leaves a live AutoPass alone; only the untap-step drain ends it.
#[test]
fn a_turn_one_re_entry_after_untap_keeps_auto_pass() {
    let mut state = GameState::new_two_player(42);
    state.turn_number = 1;
    state.phase = Phase::PreCombatMain;
    state.resolving_begin_game_abilities = true;
    let owner = state.active_player;
    state
        .priority_passing_modes
        .insert(owner, PriorityPassingMode::AutoPass);

    resume_begin_game_abilities(&mut state, &mut Vec::new());

    assert!(!state.resolving_begin_game_abilities, "reach guard");
    assert_eq!(state.priority_passing_mode(owner), AutoPass);
}

/// A rewind installs an earlier state but keeps every seat's live modes, return
/// memory and legacy interruption latch; the checkpoint's copies do not return.
#[test]
fn carrying_priority_preferences_replaces_modes_returns_and_latch() {
    let mut live = GameState::new_two_player(7);
    live.priority_passing_modes.insert(P0, AutoPass);
    live.priority_passing_returns.insert(P0, FullControl);
    // P1 carries a live latch that the checkpoint does not know.
    live.priority_passing_interrupted.insert(P1);
    // The checkpoint predates the selection and holds an old interruption.
    let mut checkpoint = GameState::new_two_player(7);
    checkpoint.priority_passing_interrupted.insert(P0);
    checkpoint
        .priority_passing_modes
        .insert(P1, SkipLowUseWindows);

    checkpoint.carry_priority_preferences_from(&live);

    assert_eq!(checkpoint.priority_passing_mode(P0), AutoPass);
    assert_eq!(
        checkpoint.priority_passing_mode(P1),
        Standard,
        "a seat with no live entry has none after the carry"
    );
    assert_eq!(
        checkpoint.priority_passing_returns.get(&P0),
        Some(&FullControl)
    );
    assert!(!checkpoint.priority_passing_interrupted(P0));
    assert!(
        checkpoint.priority_passing_interrupted(P1),
        "the live latch is kept"
    );
}

/// Choosing AutoPass drops the seat's kept-window Pass turn records. A rewind
/// that carries the live AutoPass must not bring one back from the checkpoint,
/// and must leave another seat's record alone.
#[test]
fn a_rewind_does_not_restore_a_kept_window_the_auto_pass_pick_released() {
    let kept = |installer: PlayerId| PassTurnShortcut {
        installer,
        mode: AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
        consumed_step: None,
        held_for: None,
        passed_triggers: Vec::new(),
        released_window: Some(serde_json::from_str::<ObjectIncarnationRef>("7").unwrap()),
    };
    let mut live = GameState::new_two_player(7);
    live.priority_passing_modes.insert(P0, AutoPass);
    let mut checkpoint = GameState::new_two_player(7);
    checkpoint.pass_turn_shortcuts.insert(P0, kept(P0));
    checkpoint.pass_turn_shortcuts.insert(P1, kept(P1));

    checkpoint.carry_priority_preferences_from(&live);

    assert!(!checkpoint.pass_turn_shortcuts.contains_key(&P0));
    assert!(
        checkpoint.pass_turn_shortcuts.contains_key(&P1),
        "a seat that is not on AutoPass keeps its record"
    );
}

/// The kept-window Pass turn record a pick of Auto-pass would release.
fn kept_window(installer: PlayerId) -> PassTurnShortcut {
    PassTurnShortcut {
        installer,
        mode: AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
        consumed_step: None,
        held_for: None,
        passed_triggers: Vec::new(),
        released_window: Some(serde_json::from_str::<ObjectIncarnationRef>("7").unwrap()),
    }
}

/// The pick `seat` makes of `mode` on `board`, as a client does.
fn pick(board: &GameState, seat: PlayerId, mode: PriorityPassingMode) -> GameAction {
    GameAction::pick_priority_passing_mode(board, seat, mode)
}

/// A pick that arrives after the boundary it was made against is dropped before
/// it changes anything: the seat keeps its mode and the first window of its new
/// turn, and the kept Pass turn window a pick of Auto-pass would release stays.
fn assert_dropped(
    state: &mut GameState,
    seat: PlayerId,
    stale: GameAction,
    kept: PriorityPassingMode,
) {
    state.pass_turn_shortcuts.insert(seat, kept_window(seat));
    let before = state.priority_passing_returns.clone();
    apply(state, seat, stale).expect("a stale pick is dropped, not refused");
    assert_eq!(
        state.priority_passing_mode(seat),
        kept,
        "the stale pick must not start Auto-pass"
    );
    assert_eq!(
        state.priority_passing_returns, before,
        "the stale pick must not record a return mode"
    );
    assert!(
        state.pass_turn_shortcuts.contains_key(&seat),
        "the stale pick must not release the kept window"
    );
}

/// A pick made before its owner's turn began and applied after it is dropped:
/// the mode it would have started was due to end at that turn start.
#[test]
fn an_auto_pass_pick_that_crossed_its_owners_turn_start_is_dropped() {
    let mut runner = table(2).build();
    pass_to_turn(&mut runner, 3);
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach guard: the opposing turn"
    );
    let stale = pick(runner.state(), P0, AutoPass);

    pass_to_turn(&mut runner, 4);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: P0's turn began"
    );
    assert_eq!(
        holder(runner.state()),
        P0,
        "reach guard: P0 holds the first window"
    );
    assert_eq!(
        runner.state().auto_pass_boundary(P0),
        1,
        "reach guard: the boundary advanced"
    );

    assert_dropped(runner.state_mut(), P0, stale, Standard);
    assert_eq!(
        holder(runner.state()),
        P0,
        "P0 keeps the first window of its turn"
    );

    // A pick made on the board after the boundary starts it.
    select(runner.state_mut(), P0, AutoPass);
    assert_eq!(mode(&runner, P0), AutoPass);
}

/// A pick that crossed only an opponent's turn crossed no boundary of its own:
/// it starts, and lasts until its owner's own next turn.
#[test]
fn an_auto_pass_pick_that_crossed_only_an_opponents_turn_still_starts() {
    let mut runner = table(2).build();
    let early = pick(runner.state(), P0, AutoPass);

    pass_to_turn(&mut runner, 3);
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach guard: the opposing turn"
    );
    assert_eq!(
        runner.state().auto_pass_boundary(P0),
        0,
        "reach guard: no boundary of P0's"
    );
    apply(runner.state_mut(), P0, early).expect("the pick is taken");
    assert_eq!(mode(&runner, P0), AutoPass);

    pass_to_turn(&mut runner, 4);
    assert_eq!(mode(&runner, P0), Standard, "it ended at P0's own turn");
}

/// A pick that names no boundary cannot be checked against one, so it is refused.
#[test]
fn an_auto_pass_pick_without_a_boundary_is_refused() {
    let mut runner = table(2).build();
    let unbound = GameAction::SetPriorityPassingMode {
        mode: AutoPass,
        boundary: None,
    };
    let refused = apply(runner.state_mut(), P0, unbound);
    assert!(
        matches!(&refused, Err(EngineError::ActionNotAllowed(why)) if why.contains("expiry boundary")),
        "an unbound Auto-pass pick is refused: {refused:?}"
    );
    assert_eq!(mode(&runner, P0), Standard);

    // Every other mode needs no boundary.
    let base = GameAction::SetPriorityPassingMode {
        mode: FullControl,
        boundary: None,
    };
    apply(runner.state_mut(), P0, base).expect("a base mode names no boundary");
    assert_eq!(mode(&runner, P0), FullControl);
}

/// CR 103.6 + CR 103.8: a pick made while the mulligans were still open and
/// applied once they were done crossed the expiry boundary of the opening
/// hands, though no turn number moved.
#[test]
fn an_auto_pass_pick_made_during_the_mulligans_is_dropped_once_they_finish() {
    let Some(db) = shared_card_db() else { return };
    let mut state = mulligan_game(db, false);
    select(&mut state, P0, FullControl);
    let stale = pick(&state, P0, AutoPass);

    keep_both_hands(&mut state);
    assert_eq!(state.turn_number, 1, "reach guard: the first turn began");
    assert_eq!(holder(&state), P0, "reach guard: P0 holds the first window");

    assert_dropped(&mut state, P0, stale, FullControl);
    assert_eq!(holder(&state), P0);
}

/// CR 103.6 + CR 103.8: a pick made at the published exile prompt of an accepted
/// Gemstone Caverns and applied after the begin-game drain crossed the boundary
/// of that drain, though `turn_number` was 1 before and after it.
#[test]
fn an_auto_pass_pick_made_at_the_exile_prompt_is_dropped_once_the_drain_finishes() {
    let Some(db) = shared_card_db() else { return };
    let mut state = mulligan_game(db, true);
    select(&mut state, P0, FullControl);
    keep_both_hands(&mut state);
    decide_caverns(&mut state, true);
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!("expected the exile choice, got {:?}", state.waiting_for);
    };
    let exiled = cards[0];
    let stale = pick(&state, P0, AutoPass);
    assert_eq!(
        state.turn_number, 1,
        "reach guard: the prompt is in turn one's lead-up"
    );

    apply(
        &mut state,
        P1,
        GameAction::SelectCards {
            cards: vec![exiled],
        },
    )
    .expect("exile");
    assert_eq!(
        state.turn_number, 1,
        "reach guard: the drain finished in the same turn number"
    );
    assert_eq!(holder(&state), P0, "reach guard: P0 holds the first window");

    assert_dropped(&mut state, P0, stale, FullControl);
    assert_eq!(holder(&state), P0);
}

/// Three Free-for-All seats, P0 to play first, P1's opening hand holding Gemstone
/// Caverns: P0 is on Full Control, both hands are kept and P1 has accepted the
/// begin-game offer, so the game waits on P1's exile choice.
fn three_seat_game_at_the_exile_prompt(db: &CardDatabase) -> GameState {
    let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
    let forest = db.get_face_by_name("Forest").expect("Forest");
    let caverns = db
        .get_face_by_name("Gemstone Caverns")
        .expect("Gemstone Caverns");
    create_object_from_card_face(&mut state, caverns, P1);
    for (seat, forests) in [(P0, 7), (P1, 6), (P2, 7)] {
        for _ in 0..forests {
            create_object_from_card_face(&mut state, forest, seat);
        }
    }
    let result = start_game_with_starting_player(&mut state, P0);
    state.waiting_for = result.waiting_for;
    select(&mut state, P0, FullControl);
    keep_both_hands(&mut state);
    decide_caverns(&mut state, true);
    assert!(
        matches!(state.waiting_for, WaitingFor::EffectZoneChoice { player, .. } if player == P1),
        "reach guard: P1 owes the exile choice, got {:?}",
        state.waiting_for
    );
    state
}

/// CR 103.6 + CR 104.3a + CR 800.4a: the player an accepted Gemstone Caverns
/// waits on may concede instead of answering its exile choice. The begin-game
/// queue still finishes, so the first turn begins and a pick made at that prompt
/// has crossed the same boundary as when the choice is answered.
#[test]
fn an_auto_pass_pick_made_at_the_exile_prompt_is_dropped_when_its_chooser_concedes() {
    let Some(db) = shared_card_db() else { return };
    let mut state = three_seat_game_at_the_exile_prompt(db);
    let stale = pick(&state, P0, AutoPass);

    apply(&mut state, P1, GameAction::Concede { player_id: P1 }).expect("concede");

    assert!(
        !state.resolving_begin_game_abilities,
        "the begin-game queue finished"
    );
    assert_eq!(
        (state.turn_number, state.phase, holder(&state)),
        (1, Phase::Upkeep, P0),
        "reach guard: the first turn began and P0 holds its first window"
    );
    assert_dropped(&mut state, P0, stale, FullControl);
}

/// A save an earlier version wrote can hold the begin-game flag after the pregame
/// is over. A concession in the middle of such a game must not drain the queue,
/// which would advance the turn again.
#[test]
fn a_concession_in_a_started_game_does_not_resume_the_begin_game_queue() {
    let Some(db) = shared_card_db() else { return };
    let mut state = three_seat_game_at_the_exile_prompt(db);
    let exiled = match &state.waiting_for {
        WaitingFor::EffectZoneChoice { cards, .. } => cards[0],
        other => panic!("expected the exile choice, got {other:?}"),
    };
    apply(
        &mut state,
        P1,
        GameAction::SelectCards {
            cards: vec![exiled],
        },
    )
    .expect("exile");
    // The opening hands were each library's whole contents: stock the libraries so
    // the draw step does not decide the game.
    let forest = db.get_face_by_name("Forest").expect("Forest");
    for seat in [P0, P1, P2] {
        for _ in 0..3 {
            create_object_from_card_face(&mut state, forest, seat);
        }
    }
    for _ in 0..40 {
        if state.phase == Phase::Draw && matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        let seat = holder(&state);
        apply(&mut state, seat, GameAction::PassPriority).expect("pass");
    }
    assert_eq!(
        state.phase,
        Phase::Draw,
        "reach guard: the draw step is open"
    );
    let open = holder(&state);
    let conceder = if open == P2 { P1 } else { P2 };
    state.resolving_begin_game_abilities = true;
    let hand = state.players[0].hand.len();

    apply(
        &mut state,
        conceder,
        GameAction::Concede {
            player_id: conceder,
        },
    )
    .expect("concede");

    assert_eq!(
        (state.phase, state.players[0].hand.len(), holder(&state)),
        (Phase::Draw, hand, open),
        "the draw step must not run again"
    );
}

/// CR 805.4 + CR 805.4a: the team's turn is each member's turn, so a pick by the
/// member that does not represent the team crosses the same boundary.
#[test]
fn a_teammates_auto_pass_pick_that_crossed_the_team_turn_start_is_dropped() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, 4);
    let mut runner = scenario.build();
    pass_to_turn(&mut runner, 3);
    assert_eq!(
        runner.state().active_player,
        P2,
        "reach guard: the other team's turn"
    );
    let stale = [P0, P1].map(|seat| pick(runner.state(), seat, AutoPass));

    pass_to_turn(&mut runner, 4);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: P0's team's turn began"
    );
    for seat in [P0, P1] {
        assert_eq!(
            runner.state().auto_pass_boundary(seat),
            1,
            "every member of the team crossed the boundary"
        );
    }
    for (seat, stale) in [P0, P1].into_iter().zip(stale) {
        assert_dropped(runner.state_mut(), seat, stale, Standard);
    }
}

/// CR 723.3 + CR 723.5: Mindslaver. The controlled player is still the active
/// player, so its boundary advances; the controller's does not, and the
/// controller's earlier pick still starts.
#[test]
fn a_controlled_turn_advances_only_the_controlled_players_boundary() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    stock_libraries(&mut scenario, 3);
    let mut runner = scenario.build();
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    let stale_controlled = pick(runner.state(), P1, AutoPass);
    let controller = pick(runner.state(), P0, AutoPass);

    pass_to_turn(&mut runner, 3);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P0),
        "reach guard: P0 controls P1's turn"
    );
    assert_eq!(
        runner.state().auto_pass_boundary(P1),
        1,
        "the controlled seat crossed its boundary"
    );
    assert_eq!(
        runner.state().auto_pass_boundary(P0),
        0,
        "the controller crossed none"
    );

    assert_dropped(runner.state_mut(), P1, stale_controlled, Standard);
    apply(runner.state_mut(), P0, controller).expect("the controller's pick is taken");
    assert_eq!(mode(&runner, P0), AutoPass);
}
