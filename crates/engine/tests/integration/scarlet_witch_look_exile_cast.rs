//! Scarlet Witch, Chaotic Avenger: "Whenever Scarlet Witch deals combat damage
//! to a player, look at the top two cards of your library, then exile them
//! face down. Then you may cast a Hero or noncreature spell from among cards
//! exiled with Scarlet Witch without paying its mana cost."
//!
//! CR 406.3: a player instructed to look at cards and then exile them face down
//! may continue to look at them. The look-then-exile fold keeps the
//! controller's look via a conceal on the just-published exiled set — without
//! it the cards are redacted even from their controller. Scope: look access
//! only. This test declines the trailing cast offer; accepted-cast
//! resolution-time selection (one eligible spell onto the stack during
//! resolution, CR 608.2g) is a separate pre-existing defect, still open.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{CastingPermission, ExileGrantCostProvenance};
use engine::types::actions::GameAction;
use engine::types::game_state::{ExileLinkKind, WaitingFor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use super::rules::run_combat;
use crate::support::shared_card_db;

const SCARLET_ORACLE: &str = "Flying\nWhenever Scarlet Witch deals combat damage to a player, look at the top two cards of your library, then exile them face down. Then you may cast a Hero or noncreature spell from among cards exiled with Scarlet Witch without paying its mana cost.";

fn top_ids(
    runner: &GameRunner,
    player: engine::types::player::PlayerId,
    n: usize,
) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .library
        .iter()
        .take(n)
        .copied()
        .collect()
}

#[test]
fn scarlet_witch_exile_keeps_controller_look_but_hides_from_opponent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for i in (1..=4).rev() {
        scenario.add_card_to_library_top(P0, &format!("Lib Card {i}"));
    }
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();

    let top_two = top_ids(&runner, P0, 2);
    assert_eq!(top_two.len(), 2);

    run_combat(&mut runner, vec![scarlet], vec![]);
    let mut declined = 0;
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                declined += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the cast");
            }
            other => panic!("unexpected prompt while driving Scarlet's trigger: {other:?}"),
        }
    }
    assert_eq!(declined, 1, "the optional cast was offered exactly once");

    let state = runner.state();
    for id in &top_two {
        assert_eq!(state.objects[id].zone, Zone::Exile, "top two are exiled");
        assert!(
            state.objects[id].face_down,
            "exiled cards are face down (CR 406.3)"
        );
        let link = state
            .exile_links
            .iter()
            .find(|link| link.exiled_id == *id)
            .expect("look link for the exiled card");
        match &link.kind {
            ExileLinkKind::HideawayLookable { lookers, .. } => {
                assert!(
                    lookers.contains(&P0),
                    "the controller keeps the look (CR 406.3)"
                );
                assert!(!lookers.contains(&P1), "the opponent was never admitted");
            }
            other => panic!("expected a look link, got {other:?}"),
        }
    }

    let controller_view = filter_state_for_viewer(state, P0);
    let opponent_view = filter_state_for_viewer(state, P1);
    for id in &top_two {
        assert!(
            controller_view.objects[id].display_visible_to_viewer,
            "controller examines the exiled cards"
        );
        assert!(
            !opponent_view.objects[id].display_visible_to_viewer,
            "opponent cannot examine the exiled cards"
        );
    }
}

/// F1: on Scarlet Witch's FIRST unblocked hit the two just-exiled spells must
/// reach the accepted cast path through the conceal step, even though the
/// linked pile starts empty.
///
/// CR 406.3b: "A player may cast such a spell only if they are allowed to
/// look at the face-down card in exile and if the resulting spell has the
/// specified qualities." Real Lightning Bolt + Shock (noncreature spells)
/// sit atop the controller's library. Under the standing
/// `PER_OBJECT_LINGERING` driver (F2, still open) "reach" means the accept
/// writes the without-paying grant on each of them — this test accepts and
/// asserts both grants, not a resolution-time selection (which F2 covers).
/// Concealment emits no zone moves, so a fix that only preserves the ledger
/// or the pile read — but not the current resolution's exile batch — leaves
/// both grants missing and fails here.
#[test]
fn scarlet_witch_first_hit_accept_grants_both_exiled_spells() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Precondition: first hit — nothing exiled with Scarlet Witch yet.
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .all(|link| link.source_id != scarlet),
        "the linked pile starts empty on the first hit"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);
    let mut accepted = 0;
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(player, P0, "the offer goes to Scarlet's controller");
                assert_eq!(source_id, scarlet, "the offer comes from Scarlet Witch");
                accepted += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
            }
            other => panic!("unexpected prompt while driving Scarlet's trigger: {other:?}"),
        }
    }
    assert_eq!(accepted, 1, "the optional cast was offered exactly once");
    assert!(
        runner.state().stack.is_empty(),
        "resolution returns to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution returns to priority after acceptance"
    );

    let state = runner.state();
    for id in [bolt, shock] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Exile,
            "both top cards are exiled"
        );
        assert!(
            state.objects[&id].face_down,
            "exiled cards are face down (CR 406.3)"
        );
        assert!(
            state.objects[&id]
                .casting_permissions
                .iter()
                .any(|permission| matches!(
                    permission,
                    CastingPermission::ExileWithAltCost {
                        cost,
                        cost_provenance: ExileGrantCostProvenance::Alternative,
                        granted_to: Some(grantee),
                        source_id: Some(source),
                        ..
                    } if *grantee == P0
                        && *source == scarlet
                        && *cost == engine::types::mana::ManaCost::zero()
                )),
            "the existing lingering driver receives this first-hit candidate"
        );
    }
}
