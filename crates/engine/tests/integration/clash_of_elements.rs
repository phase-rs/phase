//! Clash of Elements (FRA) — "Choose target nonland permanent. Its owner may
//! put it on top of their library. If they do, Clash of Elements deals 2
//! damage to them. If they didn't put the card on top of their library, they
//! put it on the bottom."
//!
//! CR 108.3 + CR 608.2d: the targeted permanent's OWNER announces the optional
//! top-of-library move and takes the 2 damage when they accept. CR 608.2c:
//! the last instruction puts the card on the bottom when it was not put on top,
//! whether the owner declined or the move was replaced.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const CLASH_ORACLE: &str = "Choose target nonland permanent. Its owner may put it on top of their library. If they do, Clash of Elements deals 2 damage to them. If they didn't put the card on top of their library, they put it on the bottom.";
const CRUMBLING_SANCTUARY: &str =
    "If damage would be dealt to a player, that player exiles that many cards from the top of their library instead.";

struct ClashBoard {
    runner: GameRunner,
    clash: ObjectId,
    target: ObjectId,
    old_top: ObjectId,
    old_bottom: ObjectId,
}

fn clash_board() -> ClashBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let old_bottom = scenario.add_card_to_library_top(P1, "Old Bottom");
    let old_top = scenario.add_card_to_library_top(P1, "Old Top");
    let clash = scenario
        .add_spell_to_hand_from_oracle(P0, "Clash of Elements", true, CLASH_ORACLE)
        .id();
    // CR 108.3: keep the permanent's owner (P1) distinct from its controller
    // (P0, the spell's controller) so the test discriminates the owner choice
    // and damage recipient from a controller-based or caster-based binding.
    let target = scenario
        .add_creature_from_oracle(P1, "Target Bear", 2, 2, "")
        .controlled_by(P0)
        .id();
    ClashBoard {
        runner: scenario.build(),
        clash,
        target,
        old_top,
        old_bottom,
    }
}

fn crumbling_sanctuary_clash_board() -> ClashBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(P0, "Crumbling Sanctuary", CRUMBLING_SANCTUARY);
    let old_bottom = scenario.add_card_to_library_top(P1, "Old Bottom");
    let old_top = scenario.add_card_to_library_top(P1, "Old Top");
    let clash = scenario
        .add_spell_to_hand_from_oracle(P0, "Clash of Elements", true, CLASH_ORACLE)
        .id();
    let target = scenario
        .add_creature_from_oracle(P1, "Target Bear", 2, 2, "")
        .controlled_by(P0)
        .id();
    ClashBoard {
        runner: scenario.build(),
        clash,
        target,
        old_top,
        old_bottom,
    }
}

fn commander_clash_board() -> ClashBoard {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 0xC1A5);
    scenario.at_phase(Phase::PreCombatMain);
    let old_bottom = scenario.add_card_to_library_top(P1, "Old Bottom");
    let old_top = scenario.add_card_to_library_top(P1, "Old Top");
    let clash = scenario
        .add_spell_to_hand_from_oracle(P0, "Clash of Elements", true, CLASH_ORACLE)
        .id();
    let commander = scenario
        .add_creature_from_oracle(P1, "Isamaru, Hound of Konda", 2, 2, "")
        .commander()
        .id();
    ClashBoard {
        runner: scenario.build(),
        clash,
        target: commander,
        old_top,
        old_bottom,
    }
}

fn library(
    state: &engine::types::game_state::GameState,
    player: engine::types::player::PlayerId,
) -> Vec<ObjectId> {
    state.players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn answer_owner_choice(board: ClashBoard, accept: bool) -> GameRunner {
    let ClashBoard {
        mut runner,
        clash,
        target,
        ..
    } = board;
    let outcome = runner
        .cast(clash)
        .target_objects(&[target])
        .commit()
        .stop_at_optional()
        .resolve();
    let WaitingFor::OptionalEffectChoice { player, .. } = outcome.final_waiting_for() else {
        panic!(
            "Clash of Elements must pause for its owner's optional choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(
        *player, P1,
        "CR 108.3 + CR 608.2d: the targeted permanent's owner chooses, not the spell's controller"
    );
    drop(outcome);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the targeted permanent's owner must be able to answer the optional move");
    runner
}

#[test]
fn clash_owner_accepting_puts_target_on_top_and_takes_two_damage() {
    let board = clash_board();
    let target = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let runner = answer_owner_choice(board, true);

    assert_eq!(
        runner.state().objects[&target].zone,
        Zone::Library,
        "accepting the optional move must put the permanent into its owner's library"
    );
    assert_eq!(
        library(runner.state(), P1),
        vec![target, old_top, old_bottom],
        "the accepted placement goes on top of the owner's library"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        18,
        "CR 120.1: Clash of Elements deals 2 damage to the targeted permanent's owner"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        20,
        "the spell's controller must not take the owner's damage"
    );
    assert!(runner.state().stack.is_empty());
}

/// CR 614.6 + CR 608.2c: the damage rider's replacement moves cards too, but
/// it does not change where the accepted top move put the targeted card. With
/// Crumbling Sanctuary, the 2 damage is replaced by exiling the top two cards
/// (the targeted card and the former top card); because the target did go on
/// top of the library, the final sentence does nothing and both cards stay in
/// exile.
#[test]
fn clash_owner_accepting_top_move_damage_replaced_by_exiling_does_not_bottom_the_card() {
    let board = crumbling_sanctuary_clash_board();
    let target = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let runner = answer_owner_choice(board, true);

    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        20,
        "CR 614.1a: Crumbling Sanctuary replaces the 2 damage, so the permanent's owner loses no life"
    );
    assert_eq!(
        runner.state().objects[&target].zone,
        Zone::Exile,
        "the targeted card was put on top, then exiled by the replaced damage"
    );
    assert_eq!(
        runner.state().objects[&old_top].zone,
        Zone::Exile,
        "the former top card was the second card exiled by the replaced damage"
    );
    assert_eq!(
        library(runner.state(), P1),
        vec![old_bottom],
        "CR 608.2c + CR 614.6: the accepted top move happened, so the final sentence must not put the exiled card on the bottom"
    );
    assert_eq!(runner.state().players[P0.0 as usize].life, 20);
    assert!(runner.state().stack.is_empty());
}

#[test]
fn clash_owner_declining_puts_target_on_bottom_without_damage() {
    let board = clash_board();
    let target = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let runner = answer_owner_choice(board, false);

    assert_eq!(
        library(runner.state(), P1),
        vec![old_top, old_bottom, target],
        "declining the optional top move must put the permanent on the bottom"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        20,
        "the decline branch must not deal damage"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        20,
        "the decline branch must not deal damage to the controller"
    );
    assert_eq!(runner.state().objects[&target].zone, Zone::Library);
    assert!(runner.state().stack.is_empty());
}

/// CR 903.9b + CR 614.6 + CR 118.12 + CR 608.2c: accepting the top-of-library
/// move does not mean the card arrived there. A commander's owner may replace
/// that library move with the command zone; "If they do" still deals 2 damage
/// (it checks the choice), and the card never went on top of the library, so
/// "If they didn't put the card on top of their library" puts it on the bottom,
/// which the owner may again replace (this test declines the second replacement).
#[test]
fn clash_owner_accepting_top_move_replaced_to_command_zone_still_bottoms_commander() {
    let board = commander_clash_board();
    let commander = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let mut runner = answer_owner_choice(board, true);
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "CR 903.9b: the accepted top move must offer the command-zone replacement, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "the commander's owner chooses its destination");
    assert_eq!(kind, ReplacementChoiceKind::OptionalBranch);
    assert_eq!(candidates.len(), 2);
    let command_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Move to command zone")
        .expect("the CR 903.9b choice offers the Command destination");
    runner
        .act(GameAction::ChooseReplacement {
            index: command_index,
        })
        .expect("accepting the CR 903.9b command-zone replacement is valid");

    // The damage rider reads the accept/decline choice (CR 118.12), so it has
    // already resolved even though the card was redirected away from the library.
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        38,
        "CR 118.12: accepting the optional move still deals 2 damage from the Commander starting life of 40"
    );
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the bottom placement after the redirected top move must ask CR 903.9b again, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);
    assert_eq!(kind, ReplacementChoiceKind::OptionalBranch);
    assert_eq!(candidates.len(), 2);
    let second_command_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Move to command zone")
        .expect("the second CR 903.9b choice offers the Command destination");
    let bottom_index = usize::from(second_command_index == 0);
    runner
        .act(GameAction::ChooseReplacement {
            index: bottom_index,
        })
        .expect("declining the second replacement puts the commander on the bottom");

    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        38,
        "the damage rider resolves once"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        40,
        "the spell's controller takes no damage"
    );
    assert_eq!(runner.state().objects[&commander].zone, Zone::Library);
    assert_eq!(
        library(runner.state(), P1),
        vec![old_top, old_bottom, commander],
        "the redirected commander must still be put on the bottom of its owner's library"
    );
    assert!(runner.state().stack.is_empty());
}

/// CR 903.9b + CR 614.6 + CR 118.12 + CR 608.2c: a top move that pauses for
/// the commander's CR 903.9b replacement choice still publishes its settled
/// library arrival once the owner keeps the card in the library. The card
/// stays on top with 2 damage dealt and must not receive a spurious second
/// bottom-placement prompt.
#[test]
fn clash_owner_accepting_top_move_keeping_in_library_stays_on_top_after_replacement_choice() {
    let board = commander_clash_board();
    let commander = board.target;
    let old_top = board.old_top;
    let old_bottom = board.old_bottom;
    let mut runner = answer_owner_choice(board, true);
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "CR 903.9b: the accepted top move must offer the command-zone replacement, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "the commander's owner chooses its destination");
    assert_eq!(kind, ReplacementChoiceKind::OptionalBranch);
    let library_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Put into library")
        .expect("the CR 903.9b choice offers the Library destination");
    runner
        .act(GameAction::ChooseReplacement {
            index: library_index,
        })
        .expect("declining the CR 903.9b replacement keeps the commander in the library");

    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        38,
        "CR 118.12: accepting the optional move still deals 2 damage from the Commander starting life of 40"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        40,
        "the spell's controller takes no damage"
    );
    assert_eq!(runner.state().objects[&commander].zone, Zone::Library);
    assert_eq!(
        library(runner.state(), P1),
        vec![commander, old_top, old_bottom],
        "CR 614.6: the accepted top move settled into the library and must not be moved to the bottom"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "the accepted top move must not prompt for a second bottom placement, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}
