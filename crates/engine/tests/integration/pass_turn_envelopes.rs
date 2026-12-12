//! CR 117.3d + CR 723.5: the real viewer-filtered envelope the engine publishes
//! for a held reaction-aware "Pass turn" and for a plain end-of-turn request,
//! written to committed JSON fixtures the client's keyboard, board and automatic
//! controller tests mount. A test that hand-builds these fields can drift from
//! what the engine actually emits (an omitted optional field, a contradictory
//! combination); a fixture that this test compares byte for byte cannot.
//!
//! Each fixture is the fragment a viewer reads: the viewer's `ViewerInteraction`
//! (so `passTurnResponseTo`, `passTurnCancelSeats` and `autoPassRecommended`
//! exactly as derived) and the `auto_pass` map of the viewer's filtered client
//! state. Regenerate after an intended change with
//! `PHASE_UPDATE_PASS_TURN_FIXTURES=1` (the files are rewritten and the test
//! passes), then review the diff.
//!
//! The windows the automatic controller and the Pass turn controls read also
//! carry the filtered state's `waiting_for` and the derived pass offer.
//!
//! Printed cards from the integration fixture: Counterspell ("Counter target
//! spell."), Lightning Bolt ("Lightning Bolt deals 3 damage to any target."),
//! Mindslaver ("{4}, {T}, Sacrifice Mindslaver: You control target player
//! during that player's next turn.").

use super::pass_turn_siblings::{held_with_extra_card, p0_arms, two_seat_board, UU};
use super::pass_turn_teams::mindslaver_run;
use super::precast_copy_shortcut::{cast_to_offer, setup_shortcut};
use super::support::shared_card_db;
use engine::ai_support::{apply_ai_action_proposal, AiDecisionContract, AiProposalApplication};
use engine::database::card_db::CardDatabase;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::engine::apply;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, PrecastCopyShortcutResponse};
use engine::types::game_state::{
    AutoPassRequest, CastPaymentMode, FirstPass, PassedTrigger, PriorityPassingMode,
    StackEntryKind, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};
use std::path::PathBuf;

const UPDATE_VAR: &str = "PHASE_UPDATE_PASS_TURN_FIXTURES";

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("client")
        .join("src")
        .join("test-fixtures")
        .join("pass-turn-envelopes")
}

/// The fragment `viewer` reads from the engine's envelope for the current state.
fn fragment(runner: &mut GameRunner, viewer: PlayerId, scenario: &str) -> Value {
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-envelopes".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    let interaction = derive_viewer_interaction(state, &filtered, viewer);
    let wire =
        serde_json::to_value(ClientGameStateRef::wrap(state, Some(viewer))).expect("serializes");
    json!({
        "scenario": scenario,
        "viewer": viewer.0,
        "autoPass": wire["state"].get("auto_pass").cloned().unwrap_or(Value::Null),
        "viewerInteraction": serde_json::to_value(&interaction).expect("serializes"),
    })
}

/// Compares `value` with the committed fixture `name`; with the update variable
/// set, rewrites it instead. A missing or different file fails with the
/// freshly generated text in the message.
fn check_fixture(name: &str, value: &Value) {
    let mut text = serde_json::to_string_pretty(value).expect("serializes");
    text.push('\n');
    let path = fixture_dir().join(format!("{name}.json"));
    if std::env::var_os(UPDATE_VAR).is_some() {
        std::fs::create_dir_all(fixture_dir()).expect("fixture directory");
        std::fs::write(&path, &text).expect("fixture written");
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .map(|text| text.replace("\r\n", "\n"))
        .unwrap_or_default();
    assert!(
        committed == text,
        "the engine's envelope for `{name}` differs from {} (regenerate with {UPDATE_VAR}=1 \
         after review).\n<<<FIXTURE {name}\n{text}>>>",
        path.display()
    );
}

fn plain() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::Unconditional,
        },
    }
}

fn cancel_seats(value: &Value) -> Vec<u64> {
    value["viewerInteraction"]["passTurnCancelSeats"]
        .as_array()
        .map(|seats| seats.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

fn response_to(value: &Value) -> Option<u64> {
    value["viewerInteraction"]["passTurnResponseTo"].as_u64()
}

fn auto_pass_seats(value: &Value) -> Vec<String> {
    value["autoPass"]
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}

/// A seat on "Fewer stops" holds its armed Pass turn for an opposing Bolt it can
/// answer: the response reason and the viewer's own cancel seat travel together
/// with the live request.
#[test]
fn envelope_of_a_held_reaction_aware_pass_turn() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _counterspell, _plains, bolt) = held_with_extra_card(db);
    let value = fragment(&mut runner, P0, "held reaction-aware Pass turn, own seat");
    assert_eq!(response_to(&value), Some(bolt.0), "held for the Bolt");
    assert_eq!(
        cancel_seats(&value),
        vec![0],
        "the viewer can cancel its own request"
    );
    assert_eq!(auto_pass_seats(&value), vec!["0".to_string()]);
    check_fixture("held-own-seat", &value);
}

/// A plain end-of-turn request (no reaction-aware hint) stopped at an opposing
/// Bolt: no response reason, but the viewer's own request is live and
/// cancellable.
#[test]
fn envelope_of_a_plain_end_of_turn_request_stopped_at_an_opposing_object() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _p0, p1) = two_seat_board(
        db,
        &UU,
        &["Counterspell", "Plains"],
        &[ManaColor::Red],
        &["Lightning Bolt"],
    );
    runner.act(plain()).expect("P0 installs a plain request");
    drop(runner.cast(p1[0]).target_player(P0).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach guard: the opposing object ended the run at P0's window"
    );
    let value = fragment(&mut runner, P0, "plain end-of-turn request, own seat");
    assert_eq!(response_to(&value), None, "no reaction-aware reason");
    assert_eq!(cancel_seats(&value), vec![0]);
    assert_eq!(auto_pass_seats(&value), vec!["0".to_string()]);
    check_fixture("plain-own-request", &value);
}

/// The controller armed the controlled seat, which holds a Bolt it can answer
/// with: the controller is told what the window is held for and can cancel the
/// controlled seat's request; its filtered state carries no entry for it.
#[test]
fn envelope_of_a_delegated_request_for_the_controller() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    let value = fragment(&mut runner, P0, "delegated request, controller's view");
    assert_eq!(response_to(&value), Some(bolt.0));
    assert_eq!(cancel_seats(&value), vec![1]);
    check_fixture("delegated-controller", &value);
}

/// The same state for the controlled seat's own viewer: nothing to cancel and no
/// reason (the decision is the controller's).
#[test]
fn envelope_of_a_delegated_request_for_the_controlled_seat() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    let value = fragment(&mut runner, P1, "delegated request, controlled seat's view");
    assert_eq!(response_to(&value), None);
    assert_eq!(cancel_seats(&value), Vec::<u64>::new());
    check_fixture("delegated-controlled", &value);
}

/// An armed install that has not yet held anything: still the viewer's own
/// cancellable request with no reason (the window passed to the opponent).
#[test]
fn envelope_of_an_armed_install_that_has_not_held() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _p0, _p1) = two_seat_board(
        db,
        &UU,
        &["Counterspell", "Plains"],
        &[ManaColor::Red],
        &["Lightning Bolt"],
    );
    p0_arms(&mut runner);
    let value = fragment(
        &mut runner,
        P0,
        "armed Pass turn, window passed to the opponent",
    );
    assert_eq!(response_to(&value), None);
    assert_eq!(cancel_seats(&value), vec![0]);
    check_fixture("armed-not-held", &value);
}

/// `fragment` plus what a control that sends a pass reads: the window itself and
/// the engine's pass offer and Pass turn refusal for this viewer.
fn window_fragment(runner: &mut GameRunner, viewer: PlayerId, scenario: &str) -> Value {
    let mut value = fragment(runner, viewer, scenario);
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(viewer)))
        .expect("serializes");
    value["waitingFor"] = wire["state"]["waiting_for"].clone();
    value["passDestination"] = wire["derived"]["pass_destination"].clone();
    value["autoPassRefusal"] = wire["derived"]["auto_pass_refusal"].clone();
    value
}

/// CR 732.2b: P0 returns Worldgorger Dragon with Animate Dead and runs a plain
/// Pass turn; P1 ("Fewer stops", nothing to respond with) runs an armed one. The
/// engine hands P1 the window over P0's recurring trigger and does not recommend
/// an automatic pass there, this time round the loop or the next.
#[test]
fn envelope_of_a_window_the_loop_guard_hands_back() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .state_mut()
        .priority_passing_modes
        .insert(P1, PriorityPassingMode::SkipLowUseWindows);
    drop(runner.cast(animate).target_object(dragon).commit());
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Animate Dead");
    runner
        .act(GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::UnlessResponse,
            },
        })
        .expect("P1 arms");
    runner.act(plain()).expect("P0 arms");

    let hands_back = |runner: &mut GameRunner| {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
            "reach guard: P1 holds the window, got {:?}",
            runner.state().waiting_for
        );
        let value = window_fragment(runner, P1, "window handed back by the loop guard");
        assert_eq!(
            value["viewerInteraction"]["autoPassRecommended"],
            json!(false)
        );
        let top = runner.state().stack.back().expect("a trigger is on top");
        assert!(
            matches!(top.kind, StackEntryKind::TriggeredAbility { .. }) && top.controller == P0,
            "reach guard: the top is P0's triggered ability"
        );
        assert_eq!(
            response_to(&value),
            Some(top.id.0),
            "the window reads as held for that trigger"
        );
        value
    };
    let value = hands_back(&mut runner);
    check_fixture("loop-handed-back", &value);
    // Four rounds were passed; this is the fifth, and the count stops there.
    let spent = runner.state().pass_turn_shortcuts[&P1]
        .passed_triggers
        .clone();
    assert!(
        spent
            .iter()
            .any(|passed| passed.rounds == PassedTrigger::HOLD_FROM_ROUND - 1),
        "the held trigger has spent its rounds: {spent:?}"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P1 chooses to pass");
    hands_back(&mut runner);

    // Stop passing gives P1 that window: no request, no automatic pass.
    runner
        .act(GameAction::CancelAutoPass)
        .expect("P1 stops passing");
    let value = window_fragment(&mut runner, P1, "handed-back window after Stop passing");
    assert_eq!(
        value["viewerInteraction"]["autoPassRecommended"],
        json!(false),
        "the stopped window stays P1's"
    );
    assert_eq!(response_to(&value), None);
    assert_eq!(cancel_seats(&value), Vec::<u64>::new());
    check_fixture("loop-cancelled", &value);
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P1)))
        .expect("serializes");
    assert!(wire["state"].get("pass_turn_shortcuts").is_none());
    runner
        .act(GameAction::CancelAutoPass)
        .expect("a repeated cancel is accepted");
    let again = window_fragment(&mut runner, P1, "second cancel");
    assert_eq!(
        again["viewerInteraction"]["autoPassRecommended"],
        json!(false)
    );

    // P1's own pass ends it. The next time round there is no Pass turn to hold.
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach guard: P1 holds the next window, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().pass_turn_shortcuts.is_empty());
    let next = window_fragment(&mut runner, P1, "the next time round");
    assert_eq!(
        next["viewerInteraction"]["autoPassRecommended"],
        json!(true)
    );
}

/// A Worldgorger Dragon loop for P0 with `armed` seats on "Fewer stops", each of
/// which arms its Pass turn in turn order over Animate Dead.
fn armed_against_the_loop(db: &CardDatabase, seats: u8, armed: &[PlayerId]) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    for &seat in armed {
        scenario.add_basic_land(seat, ManaColor::Red);
        scenario.add_real_card(seat, "Lightning Bolt", Zone::Hand, db);
    }
    let mut runner = scenario.build();
    for &seat in armed {
        runner
            .state_mut()
            .priority_passing_modes
            .insert(seat, PriorityPassingMode::SkipLowUseWindows);
    }
    for &seat in armed {
        // A tapped Mountain and a Bolt: nothing to respond with until a test
        // untaps the land.
        let land = runner.state().battlefield.iter().copied().find(|id| {
            let object = &runner.state().objects[id];
            object.controller == seat && object.name == "Mountain"
        });
        let land = land.expect("the seat's Mountain");
        runner
            .state_mut()
            .objects
            .get_mut(&land)
            .expect("land")
            .tapped = true;
    }
    drop(runner.cast(animate).target_object(dragon).commit());
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Animate Dead");
    for &seat in armed {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == seat),
            "reach guard: {seat:?} holds the window, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass: FirstPass::UnlessResponse,
                },
            })
            .expect("the seat arms");
    }
    runner
}

/// Passes P0's own windows by hand, as its client would, until another seat's
/// window is held for it.
fn run_until_held(runner: &mut GameRunner) -> PlayerId {
    for _ in 0..200 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            panic!("a priority window, got {:?}", runner.state().waiting_for);
        };
        if player != P0 && response_to(&window_fragment(runner, player, "probe")).is_some() {
            return player;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    panic!("the loop was never handed back");
}

/// The trigger's controller is on Standard with no request and passes by hand:
/// the engine's recurrence rule still hands the armed seat the window.
#[test]
fn pass_turn_hands_back_a_loop_its_controller_passes_by_hand() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = armed_against_the_loop(db, 2, &[P1]);
    assert!(!runner.state().auto_pass.contains_key(&P0), "reach guard");
    assert_eq!(run_until_held(&mut runner), P1);
}

/// Three seats: each armed seat is handed its own window, and one seat's Stop
/// passing keeps that seat's window and leaves the other's request alone.
#[test]
fn pass_turn_stop_keeps_only_the_stopping_seats_window_with_three_seats() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let mut runner = armed_against_the_loop(db, 3, &[P1, p2]);
    let recommended = |runner: &mut GameRunner, seat| {
        window_fragment(runner, seat, "three seats")["viewerInteraction"]["autoPassRecommended"]
            .clone()
    };

    assert_eq!(run_until_held(&mut runner), P1);
    runner
        .act(GameAction::CancelAutoPass)
        .expect("P1 stops passing");
    assert_eq!(recommended(&mut runner, P1), json!(false));
    assert!(
        runner.state().auto_pass.contains_key(&p2),
        "P2's request is untouched"
    );

    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == p2),
        "P2 is handed its own window, got {:?}",
        runner.state().waiting_for
    );
    assert!(response_to(&window_fragment(&mut runner, p2, "three seats")).is_some());
    runner
        .act(GameAction::CancelAutoPass)
        .expect("P2 stops passing");
    assert_eq!(recommended(&mut runner, p2), json!(false));
    assert_eq!(
        runner
            .state()
            .pass_turn_shortcuts
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![p2],
        "only P2 keeps a window"
    );
}

/// CR 732.2c: after a shortened Chain of Smog shortcut P1 must act differently,
/// so Pass turn is refused to P1 until Lightning Bolt is cast.
#[test]
fn envelopes_of_a_shortened_shortcut_before_and_after_divergence() {
    let (mut runner, chain, _) = setup_shortcut(2);
    let bolt = runner.state().players[1].hand[0];
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    let breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } => breakpoint_ids[0],
        other => panic!("expected responder window, got {other:?}"),
    };
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint,
            },
        })
        .expect("shorten at the issued boundary");
    let shortened = window_fragment(&mut runner, P1, "shortened shortcut, obliged seat");
    assert_eq!(shortened["autoPassRefusal"], json!("ShortenedShortcut"));
    check_fixture("shortened-window", &shortened);
    assert!(runner.act(plain()).is_err(), "the reducer refuses it too");

    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a different instant is a meaningful divergence");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("complete the Bolt cast");
    let diverged = window_fragment(&mut runner, P1, "shortened shortcut, after divergence");
    assert_eq!(diverged["autoPassRefusal"], Value::Null);
    check_fixture("shortened-diverged", &diverged);
    runner.act(plain()).expect("Pass turn is accepted again");
}

/// The kept window through what the player does at it. Mana at the held window
/// leaves it held; after Stop passing, a Bolt cast and passed over it leaves it
/// kept; choosing Auto-pass gives it up.
#[test]
fn pass_turn_the_kept_window_survives_what_the_player_does_at_it() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = armed_against_the_loop(db, 2, &[P1]);
    assert_eq!(run_until_held(&mut runner), P1);
    let held = response_to(&window_fragment(&mut runner, P1, "lifetime"));
    let state = runner.state();
    let land = *state
        .battlefield
        .iter()
        .find(|id| state.objects[id].controller == P1)
        .expect("P1's Mountain");
    let bolt = state.players[1].hand[0];
    runner
        .state_mut()
        .objects
        .get_mut(&land)
        .expect("land")
        .tapped = false;

    runner
        .act(GameAction::ActivateAbility {
            source_id: land,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P1 taps for mana");
    assert_eq!(
        response_to(&window_fragment(&mut runner, P1, "lifetime")),
        held,
        "producing mana does not start a new chain"
    );
    // The Bolt is payable now, so the hold above would stand either way.
    assert!(
        !runner.state().pass_turn_shortcuts[&P1]
            .passed_triggers
            .is_empty(),
        "the triggers passed earlier are still remembered"
    );

    runner
        .act(GameAction::CancelAutoPass)
        .expect("P1 stops passing");
    drop(runner.cast(bolt).target_player(P0).commit());
    assert!(
        !runner.state().pass_turn_shortcuts.is_empty(),
        "a deliberate action keeps the record"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes Bolt");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 lets it resolve");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes again");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach guard: back at P1 over the trigger, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[1].hand.len(), 0, "reach guard");
    let value = window_fragment(&mut runner, P1, "lifetime");
    assert_eq!(
        value["viewerInteraction"]["autoPassRecommended"],
        json!(false),
        "the trigger is still P1's own window"
    );

    apply(
        runner.state_mut(),
        P1,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::AutoPass,
        },
    )
    .expect("P1 chooses Auto-pass");
    assert!(runner.state().pass_turn_shortcuts.is_empty());
}

/// The AI answers every one of P0's windows through its verified stack-priority
/// path, which installs a rechecking session over both seats; P1's client passes
/// only what the engine recommends. The loop is still handed to P1, and Stop
/// passing there keeps the window.
#[test]
fn pass_turn_an_ai_stack_pass_does_not_switch_off_the_hand_back() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = armed_against_the_loop(db, 2, &[P1]);
    let mut ai_passes = 0;
    let mut held = false;
    for _ in 0..200 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            panic!("a priority window, got {:?}", runner.state().waiting_for);
        };
        if player == P0 {
            let contract = AiDecisionContract::issue(runner.state(), P0);
            let applied = apply_ai_action_proposal(
                runner.state_mut(),
                &contract,
                P0,
                GameAction::PassPriority,
                0,
            );
            assert!(
                matches!(applied, AiProposalApplication::AppliedStackPass { .. }),
                "the AI's verified pass, got {applied:?}"
            );
            ai_passes += 1;
            continue;
        }
        let value = window_fragment(&mut runner, P1, "against the AI");
        if value["viewerInteraction"]["autoPassRecommended"] == json!(false) {
            assert!(response_to(&value).is_some(), "held for the trigger");
            assert_eq!(cancel_seats(&value), vec![1]);
            held = true;
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("P1's client passes");
    }
    assert!(ai_passes > 0, "reach guard: the AI path ran");
    assert!(held, "the loop was handed to P1");

    runner
        .act(GameAction::CancelAutoPass)
        .expect("P1 stops passing");
    let value = window_fragment(&mut runner, P1, "against the AI, stopped");
    assert_eq!(
        value["viewerInteraction"]["autoPassRecommended"],
        json!(false)
    );
}

/// CR 723.5: the controller of the armed seat is the one handed the window. Turn
/// control is set directly here: an instant-speed start for this loop does not
/// exist on a controlled turn.
#[test]
fn pass_turn_hands_a_controlled_seats_loop_window_to_its_controller() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let mut runner = armed_against_the_loop(db, 3, &[]);
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.turn_decision_controller = Some(p2);
        state
            .priority_passing_modes
            .insert(p2, PriorityPassingMode::SkipLowUseWindows);
    }
    apply(
        runner.state_mut(),
        p2,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::UnlessResponse,
            },
        },
    )
    .expect("the controller arms the controlled seat");
    assert_eq!(runner.state().pass_turn_shortcuts[&P1].installer, p2);

    for _ in 0..200 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            panic!("a priority window, got {:?}", runner.state().waiting_for);
        };
        if player == P1 {
            let value = window_fragment(&mut runner, p2, "controlled seat");
            if response_to(&value).is_some() {
                assert_eq!(
                    value["viewerInteraction"]["autoPassRecommended"],
                    json!(false)
                );
                assert_eq!(cancel_seats(&value), vec![1]);
                return;
            }
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    panic!("the loop was never handed to the controller");
}

/// Once every trigger of the loop has spent its rounds, what the record means
/// stops changing: each pass still acknowledges the round it passed, so the raw
/// cutoff moves, but the rounds stay spent and the cutoff leaves the same
/// stacked entries eligible lap after lap. That is the form loop comparison
/// reads, so the loop's states can still compare equal (CR 104.4b).
///
/// This is the live semantic-stability check: it recomputes the eligible count
/// from the public record and stack itself rather than calling the crate's
/// comparison normalization. Regressions in that canonicalization are caught
/// by the `pass_turn_recurrence_loop_tests` in `types/game_state.rs` and the
/// projected Pass turn tests in `analysis/resource.rs`.
#[test]
fn pass_turn_a_spent_record_stops_changing() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = armed_against_the_loop(db, 2, &[P1]);
    assert_eq!(run_until_held(&mut runner), P1);
    let lap = |runner: &mut GameRunner| {
        for _ in 0..8 {
            runner.act(GameAction::PassPriority).expect("pass the lap");
        }
        let state = runner.state();
        state.pass_turn_shortcuts[&P1]
            .passed_triggers
            .iter()
            .map(|passed| {
                let eligible = state
                    .stack
                    .iter()
                    .filter(|entry| passed.reads_as(entry) && entry.id.0 >= passed.later_from)
                    .count();
                (
                    passed.controller,
                    passed.source_name.clone(),
                    passed.description.clone(),
                    passed.rounds,
                    eligible,
                )
            })
            .collect::<Vec<_>>()
    };
    let settled = lap(&mut runner);
    assert!(!settled.is_empty(), "reach guard: the loop's triggers");
    assert!(
        settled
            .iter()
            .all(|(.., rounds, _)| *rounds == PassedTrigger::HOLD_FROM_ROUND - 1),
        "reach guard: every round is spent, got {settled:?}"
    );
    assert_eq!(
        lap(&mut runner),
        settled,
        "a spent record's comparison form no longer changes"
    );
}
