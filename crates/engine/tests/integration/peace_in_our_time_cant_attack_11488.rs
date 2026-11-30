//! Issue #11488: Peace in Our Time's "they can't attack this turn" binds the
//! phase trigger's scoped player ("that player") to a player-scoped transient
//! effect, which the creature-level "can't attack" authority then honors.
//!
//! CR 603.2b + CR 102.1: the trigger fires on each player's turn and "that
//! player" is the active player, whoever controls the enchantment.
//! CR 508.1c + CR 611.2c: the restriction covers every creature the player
//! controls, including ones that enter after the effect begins.

use engine::game::combat::{build_declare_attackers_waiting_for, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const PEACE_IN_OUR_TIME: &str = "At the beginning of combat on each player's turn, that player may draw a card. If they do, they can't attack this turn and you put a peace counter on this enchantment.\nAt the beginning of your upkeep, if this enchantment has twelve or more peace counters on it, you win the game.";

/// Returns (runner, peace, active player's creature) with `active` on turn at precombat main.
fn setup(active: PlayerId) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let peace = scenario
        .add_enchantment_from_oracle(P0, "Peace in Our Time", PEACE_IN_OUR_TIME)
        .id();
    let creature = scenario.add_vanilla(active, 2, 2);
    for _ in 0..3 {
        scenario.add_card_to_library_top(active, "Plains");
    }
    let mut runner = scenario.build();
    runner.state_mut().active_player = active;
    runner.state_mut().priority_player = active;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: active };
    (runner, peace, creature)
}

/// Pass priority until the beginning-of-combat trigger resolves, answering the
/// optional draw with `accept`. Returns the number of `OptionalEffectChoice` prompts observed.
fn drive_trigger(runner: &mut GameRunner, accept: bool) -> usize {
    let mut prompts = 0;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                prompts += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("optional decision accepted");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().phase == Phase::BeginCombat && runner.state().stack.is_empty() {
                    return prompts;
                }
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected waiting_for during drive_trigger: {other:?}"),
        }
    }
    panic!("drive_trigger timed out before trigger completed resolution");
}

/// Legal attack targets the production declare-attackers prompt offers `creature`
/// (CR 508.1b); empty means no legal attack declaration includes it.
fn legal_targets(runner: &GameRunner, creature: ObjectId) -> Vec<AttackTarget> {
    match build_declare_attackers_waiting_for(runner.state()) {
        WaitingFor::DeclareAttackers {
            valid_attack_targets_by_attacker: Some(by_attacker),
            ..
        } => by_attacker.get(&creature).cloned().unwrap_or_default(),
        other => panic!("expected DeclareAttackers with a per-attacker map, got {other:?}"),
    }
}

fn peace_counters(runner: &GameRunner, peace: ObjectId) -> u32 {
    runner.state().objects[&peace]
        .counters
        .iter()
        .map(|(_, n)| *n)
        .sum()
}

fn check(active: PlayerId) {
    let (mut runner, peace, creature) = setup(active);
    let prompts = drive_trigger(&mut runner, true);
    assert_eq!(prompts, 1, "exactly one optional draw prompt observed");
    assert_eq!(runner.state().phase, Phase::BeginCombat, "reach guard");
    assert_eq!(peace_counters(&runner, peace), 1, "draw accepted: counter");

    assert!(
        legal_targets(&runner, creature).is_empty(),
        "the drawing player's creature has no legal attack target"
    );
}

#[test]
fn controller_who_draws_cannot_attack() {
    check(P0);
}

#[test]
fn opponent_who_draws_cannot_attack() {
    check(P1);
}

#[test]
fn declining_the_draw_leaves_attacks_legal() {
    let (mut runner, peace, creature) = setup(P1);
    let prompts = drive_trigger(&mut runner, false);
    assert_eq!(prompts, 1, "exactly one optional draw prompt observed");
    assert_eq!(runner.state().phase, Phase::BeginCombat, "reach guard");
    assert_eq!(peace_counters(&runner, peace), 0);
    assert!(!legal_targets(&runner, creature).is_empty());
}
