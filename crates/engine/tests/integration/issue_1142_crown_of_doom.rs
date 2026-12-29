//! Issue #1142 — Crown of Doom's "{2}: Target player other than this
//! artifact's owner gains control of it" must offer every non-owner as the
//! announcement target, refuse the owner, and transfer control on resolution
//! (ownership stays put).

use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::CastPaymentMode;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::advance_until_stack_empty_and_collect_events;

const P2: PlayerId = PlayerId(2);

const CROWN_OF_DOOM: &str = "Whenever a creature attacks you or a planeswalker you control, it gets +2/+0 until end of turn.\n{2}: Target player other than this artifact's owner gains control of it. Activate only during your turn.";

fn colorless() -> ManaUnit {
    ManaUnit::new(ManaType::Colorless, ObjectId(9_900), false, vec![])
}

fn crown_board(players: u8) -> (GameRunner, ObjectId) {
    let mut scenario = if players == 2 {
        GameScenario::new()
    } else {
        GameScenario::new_n_player(3, 7)
    };
    scenario.at_phase(Phase::PreCombatMain);
    let crown = scenario
        .add_artifact_from_oracle(P0, "Crown of Doom", CROWN_OF_DOOM)
        .id();
    scenario.with_mana_pool(P0, vec![colorless(), colorless()]);
    (scenario.build(), crown)
}

fn announce_crown(runner: &mut GameRunner, crown: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: crown,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 may activate Crown of Doom on their own main phase");
}

fn offered_player_targets(runner: &GameRunner) -> Vec<PlayerId> {
    engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            } => Some(player),
            _ => None,
        })
        .collect()
}

/// CR 115.1 + CR 108.3 (2-player): the owner is not a legal announcement
/// target; the opponent is. Choosing the owner is refused, choosing the
/// opponent transfers control while ownership stays with P0.
#[test]
fn crown_of_doom_excludes_owner_offers_opponent_and_transfers_control() {
    let (mut runner, crown) = crown_board(2);
    announce_crown(&mut runner, crown);

    // One legal target, so the engine auto-assigns instead of prompting: the
    // announcement itself is the exclusion proof.
    let announced = runner.state().stack[0]
        .ability()
        .expect("Crown's ability is on the stack")
        .targets
        .clone();
    assert_eq!(
        announced,
        vec![TargetRef::Player(P1)],
        "the lone legal target is the non-owner, {announced:?}"
    );

    advance_until_stack_empty_and_collect_events(&mut runner);

    let crown_object = &runner.state().objects[&crown];
    assert_eq!(crown_object.controller, P1, "control passes to P1");
    assert_eq!(crown_object.owner, P0, "ownership stays with P0");
}

/// CR 115.1 + CR 108.3 (3-player): both non-owners are offered, the owner is
/// not, and the handoff lands on the chosen non-owner.
#[test]
fn crown_of_doom_three_player_offers_both_non_owners() {
    let (mut runner, crown) = crown_board(3);
    announce_crown(&mut runner, crown);

    let mut offered = offered_player_targets(&runner);
    offered.sort();
    assert_eq!(
        offered,
        vec![P1, P2],
        "both non-owners are offered, never the owner: {offered:?}"
    );

    let error = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect_err("the owner is not a legal target");
    assert!(
        matches!(error, EngineError::InvalidAction(_)),
        "owner refusal is an invalid action, got {error:?}"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("the P2 choice is accepted");
    advance_until_stack_empty_and_collect_events(&mut runner);

    let crown_object = &runner.state().objects[&crown];
    assert_eq!(crown_object.controller, P2, "control passes to P2");
    assert_eq!(crown_object.owner, P0, "ownership stays with P0");
    assert_eq!(
        runner.state().objects[&crown].zone,
        Zone::Battlefield,
        "Crown stays on the battlefield"
    );
}
