//! CR 720.3a: "To solve — [Condition]" means "At the beginning of your end
//! step, if [condition] and this Case is not solved, this Case becomes solved."
//! A Case stays unsolved through every end step that is not its controller's,
//! even while its condition holds (phase-rs/phase#12873).
//!
//! Turns advance only through the engine's own turn machinery and priority
//! passes. Each negative check is made at an end step, where the solve trigger
//! would be waiting on the stack.

use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const CASE_OF_THE_LOCKED_HOTHOUSE: &str = "You may play an additional land on each of your turns.\nTo solve \u{2014} You control seven or more lands. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} You may look at the top card of your library any time, and you may play lands and cast creature and enchantment spells from the top of your library.";

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> =
        LazyLock::new(|| Arc::new(CardDatabase::from_integration_fixture_cached().unwrap()));
    &DB
}

/// Every player draws on their turns, so give each a library.
fn stock_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        for _ in 0..5 {
            scenario.add_real_card(player, "Bone Saw", Zone::Library, db());
        }
    }
}

/// Case of the Locked Hothouse and seven lands under `player`.
fn add_met_hothouse(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    for _ in 0..7 {
        scenario.add_basic_land(player, ManaColor::Green);
    }
    let mut builder =
        scenario.add_enchantment_from_oracle(player, "Case of the Locked Hothouse", "");
    builder
        .with_subtypes(vec!["Case"])
        .from_oracle_text_with_keywords(&["solved"], CASE_OF_THE_LOCKED_HOTHOUSE);
    builder.id()
}

fn is_solved(runner: &GameRunner, case: ObjectId) -> bool {
    runner.state().objects[&case]
        .case_state
        .as_ref()
        .is_some_and(|case| case.is_solved)
}

fn has_solve_on_stack(runner: &GameRunner, case: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| {
        entry.source_id == case
            && entry
                .ability()
                .is_some_and(|ability| matches!(ability.effect, Effect::SolveCase))
    })
}

fn hand(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[usize::from(player.0)]
        .hand
        .iter()
        .copied()
        .collect()
}

fn lands_controlled(runner: &GameRunner, player: PlayerId) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| {
            object.controller == player
                && object
                    .card_types
                    .core_types
                    .contains(&engine::types::card_type::CoreType::Land)
        })
        .count()
}

fn assert_end_step(runner: &GameRunner, active: PlayerId, case: ObjectId, controller: PlayerId) {
    assert_eq!(runner.state().phase, Phase::End, "REACH-GUARD: an end step");
    assert_eq!(
        runner.state().active_player,
        active,
        "REACH-GUARD: whose turn"
    );
    let object = &runner.state().objects[&case];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(
        object.controller, controller,
        "REACH-GUARD: the Case's controller"
    );
}

fn assert_no_solve(runner: &GameRunner, case: ObjectId) {
    let active = runner.state().active_player;
    assert!(
        !has_solve_on_stack(runner, case),
        "CR 720.3a: no solve trigger at this end step (active player {active:?})"
    );
    assert!(!is_solved(runner, case), "the Case is still unsolved");
}

fn assert_solves(runner: &mut GameRunner, case: ObjectId) {
    assert!(
        has_solve_on_stack(runner, case),
        "CR 720.3a: the solve trigger waits at its controller's end step"
    );
    assert!(!is_solved(runner, case), "not solved before resolution");
    runner.advance_until_stack_empty();
    assert!(is_solved(runner, case), "the Case is solved");
}

#[test]
fn a_case_solves_at_its_controllers_end_step_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let case = add_met_hothouse(&mut scenario, P1);
    stock_libraries(&mut scenario, &[P0, P1]);
    let mut runner = scenario.build();

    runner.advance_to_end_step();
    assert_end_step(&runner, P0, case, P1);
    assert_eq!(lands_controlled(&runner, P1), 7, "REACH-GUARD: condition");
    assert_no_solve(&runner, case);

    runner.advance_to_upkeep();
    runner.advance_to_end_step();
    assert_end_step(&runner, P1, case, P1);
    assert_solves(&mut runner, case);
}

/// Case of the Crimson Pulse: "To solve — You have no cards in hand." P0 holds
/// Shock at their own end step and empties their hand on P1's turn.
///
/// P0 then casts every card drawn before their next end step. How many there
/// are depends on the Case's Solved upkeep ability, which is not this test's
/// subject.
fn solve_after_empty_handed_opponent_end_steps(
    mut runner: GameRunner,
    case: ObjectId,
    shock: ObjectId,
    opponents: &[PlayerId],
) {
    runner.advance_to_end_step();
    assert_end_step(&runner, P0, case, P0);
    assert_eq!(hand(&runner, P0), [shock], "REACH-GUARD: one card in hand");
    assert_no_solve(&runner, case);

    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1);
    // P1 and every player after them pass before P0 holds priority.
    for _ in 0..opponents.len() {
        runner.pass_holding_team().unwrap();
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner.cast(shock).target_player(P1).resolve();
    assert_eq!(runner.state().objects[&shock].zone, Zone::Graveyard);

    for (index, &opponent) in opponents.iter().enumerate() {
        if index > 0 {
            runner.advance_to_upkeep();
        }
        runner.advance_to_end_step();
        assert_end_step(&runner, opponent, case, P0);
        assert!(hand(&runner, P0).is_empty(), "REACH-GUARD: condition");
        assert_no_solve(&runner, case);
    }

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    let drawn = hand(&runner, P0);
    assert!(!drawn.is_empty(), "REACH-GUARD: P0 drew");
    for card in drawn {
        assert_eq!(runner.state().objects[&card].name, "Bone Saw");
        runner
            .cast(card)
            .resolve()
            .assert_zone(&[card], Zone::Battlefield);
    }
    assert!(hand(&runner, P0).is_empty());
    assert!(!is_solved(&runner, case));

    runner.advance_to_end_step();
    assert_end_step(&runner, P0, case, P0);
    assert_solves(&mut runner, case);
}

#[test]
fn an_empty_hand_at_an_opponents_end_step_does_not_solve_a_case() {
    let mut scenario = GameScenario::new_n_player(3, 12873);
    scenario.at_phase(Phase::PostCombatMain);
    let case = scenario.add_real_card(P0, "Case of the Crimson Pulse", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    stock_libraries(&mut scenario, &[P0, P1, P2]);

    solve_after_empty_handed_opponent_end_steps(scenario.build(), case, shock, &[P1, P2]);
}

/// CR 603.3a: the solve trigger belongs to the Case's controller, so "your end
/// step" follows control of the Case, not its ownership.
#[test]
fn a_stolen_case_solves_at_its_new_controllers_end_step_not_its_owners() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let case = scenario.add_real_card(P1, "Case of the Crimson Pulse", Zone::Battlefield, db());
    for land in ["Island", "Island", "Mountain"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db());
    }
    let steal = scenario.add_real_card(P0, "Steal Enchantment", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    stock_libraries(&mut scenario, &[P0, P1]);
    let mut runner = scenario.build();

    runner.cast(steal).target_object(case).resolve();
    assert_eq!(runner.state().objects[&case].controller, P0);
    assert_eq!(runner.state().objects[&case].owner, P1);

    solve_after_empty_handed_opponent_end_steps(runner, case, shock, &[P1]);
}

/// Pass to the end step, answering the shared team's draw-order choice
/// (CR 805.6a), which `advance_to_end_step` stops at.
fn pass_to_end_step_ordering_team_draws(runner: &mut GameRunner) {
    for _ in 0..32 {
        if runner.state().phase == Phase::End {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("order the team's draws");
            }
            _ => {
                runner.pass_holding_team().unwrap();
            }
        }
    }
}

/// CR 805.4a: in Two-Headed Giant each player on the active team is taking
/// their turn, so the end step is "yours" for the teammate who is not the
/// active player too.
#[test]
fn a_teammates_case_solves_at_the_shared_end_step() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 12873);
    scenario.at_phase(Phase::PostCombatMain);
    let case = add_met_hothouse(&mut scenario, P3);
    stock_libraries(&mut scenario, &[P0, P1, P2, P3]);
    let mut runner = scenario.build();

    runner.advance_to_end_step();
    assert_end_step(&runner, P0, case, P3);
    assert_eq!(lands_controlled(&runner, P3), 7, "REACH-GUARD: condition");
    assert_no_solve(&runner, case);

    runner.advance_to_upkeep();
    pass_to_end_step_ordering_team_draws(&mut runner);
    assert_end_step(&runner, P2, case, P3);
    assert_solves(&mut runner, case);
}
