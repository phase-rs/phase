//! Gonti, Night Minister: "Whenever a creature deals combat damage to one of
//! your opponents, its controller looks at the top card of that opponent's
//! library and exiles it face down. They may play that card for as long as it
//! remains exiled."
//!
//! CR 608.2c + CR 115.1: the named subject ("its controller") is neither the
//! ability's controller nor the library's owner, so the ExileTop actor is that
//! subject — the recorded exiler is the damaging creature's controller. CR
//! 406.3: the look-then-exile fold keeps that player's look via a conceal
//! granted to the recorded exiler.
//!
//! The divergent case needs three players: P2's creature deals combat damage
//! to P1 (P0's opponent), so P0's Gonti triggers but P2 — not P0 — looks,
//! exiles, and may play. A two-player game cannot separate the two (the
//! trigger controller is always the damaging creature's controller there).
//!
//! Revert guards: with the actor back at its controller default, the exiler
//! records P0, the lookers set is {P0}, P0's filtered view exposes the card,
//! and the play grant names P0 — every discriminating assertion below flips.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::CastingPermission;
use engine::types::actions::GameAction;
use engine::types::game_state::{ExileLinkKind, WaitingFor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

/// Verbatim Gonti, Night Minister (both triggers, as printed).
const GONTI_ORACLE: &str = "Whenever a player casts a spell they don't own, that player creates a Treasure token.\nWhenever a creature deals combat damage to one of your opponents, its controller looks at the top card of that opponent's library and exiles it face down. They may play that card for as long as it remains exiled. Mana of any type can be spent to cast a spell this way.";

/// Make `player` the active player with priority in their precombat main phase.
fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.phase = Phase::PreCombatMain;
    state.waiting_for = WaitingFor::Priority { player };
}

#[test]
fn gonti_divergent_exiler_looks_and_may_play_while_controller_cannot() {
    let mut scenario = GameScenario::new_n_player(3, 9_101);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Gonti, Night Minister", 2, 2, GONTI_ORACLE);
    let raider = scenario.add_creature(P2, "Raider", 2, 2).id();
    let p1_top = scenario.add_card_to_library_top(P1, "P1 Top");
    let mut runner = scenario.build();
    give_turn(&mut runner, P2);

    let p1_life_before = runner.life(P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(raider, AttackTarget::Player(P1))])
        .expect("P2 declares Raider attacking P1");

    // Hand-driven multiplayer combat (run_combat is 2-seat only): declare no
    // blockers, pass priority through damage. Gonti's trigger has no targets
    // and no choices, so any other prompt is a defect — fail loudly showing it.
    for _ in 0..80 {
        if matches!(
            runner.state().phase,
            Phase::PostCombatMain | Phase::End | Phase::Cleanup
        ) {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while driving combat: {other:?}"),
        }
    }
    runner.advance_until_stack_empty();

    // Reach guards: combat damage happened and the top card left the library.
    assert_eq!(
        runner.life(P1),
        p1_life_before - 2,
        "Raider dealt 2 combat damage to P1"
    );
    let exiled = &runner.state().objects[&p1_top];
    assert_eq!(exiled.zone, Zone::Exile, "P1's top card is exiled");
    assert!(exiled.face_down, "the exiled card is face down (CR 406.3)");

    // The damaging creature's controller performed the exile — not Gonti's.
    assert_eq!(
        exiled.exiled_by,
        Some(P2),
        "the recorded exiler is the Raider's controller"
    );

    // The CR 406.3 look belongs to the exiler alone.
    let link = runner
        .state()
        .exile_links
        .iter()
        .find(|link| link.exiled_id == p1_top)
        .expect("look link for the exiled card");
    match &link.kind {
        ExileLinkKind::HideawayLookable { lookers, .. } => {
            assert!(
                lookers.contains(&P2),
                "the exiler keeps the look (CR 406.3)"
            );
            assert!(
                !lookers.contains(&P0),
                "Gonti's controller was never admitted"
            );
            assert!(!lookers.contains(&P1), "the victim was never admitted");
        }
        other => panic!("expected a look link, got {other:?}"),
    }
    let state = runner.state();
    assert!(
        filter_state_for_viewer(state, P2).objects[&p1_top].display_visible_to_viewer,
        "the exiler examines the exiled card"
    );
    assert!(
        !filter_state_for_viewer(state, P0).objects[&p1_top].display_visible_to_viewer,
        "Gonti's controller cannot examine the exiled card"
    );
    assert!(
        !filter_state_for_viewer(state, P1).objects[&p1_top].display_visible_to_viewer,
        "the victim cannot examine the exiled card"
    );

    // "They may play that card" names the same subject — the exiler.
    let permissions = &state.objects[&p1_top].casting_permissions;
    assert!(
        permissions.iter().any(|permission| matches!(
            permission,
            CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P2
        )),
        "the exiled card must carry a PlayFromExile grant for P2; permissions={permissions:?}"
    );
    assert!(
        permissions.iter().all(|permission| !matches!(
            permission,
            CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P0
        )),
        "Gonti's controller must receive no play grant; permissions={permissions:?}"
    );
}
