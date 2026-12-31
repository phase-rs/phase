//! Sibling rows for the reaction-aware "Pass turn" (an explicit
//! `FirstPass::UnlessResponse`): the objects it can be held for (a copy on the
//! stack, a special action as the only answer), the stack object being the
//! seat's own, the actions that do and do not end it, installs outside a
//! priority window, a pending Resolve All consent, both members of a controlled
//! Two-Headed Giant team armed, the engine-authored install capability, and
//! what a spectator's envelope carries. Printed cards from the integration
//! fixture only; every row goes through `apply` and `GameRunner`.

use super::pass_turn_teams::recommended;
use super::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::derived_views::{derive_views, ClientGameStateRef};
use engine::game::engine::apply;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction_with_rejection,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, FirstPass, PassTurnShortcut, PriorityPassingMode, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn armed() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::UnlessResponse,
        },
    }
}

fn set_mode(runner: &mut GameRunner, seat: PlayerId, mode: PriorityPassingMode) {
    runner.state_mut().priority_passing_modes.insert(seat, mode);
}

fn record(runner: &GameRunner, seat: PlayerId) -> Option<&PassTurnShortcut> {
    runner.state().pass_turn_shortcuts.get(&seat)
}

fn waiting_player(runner: &GameRunner) -> PlayerId {
    match runner.state().waiting_for {
        WaitingFor::Priority { player } => player,
        ref other => panic!("expected a priority window, got {other:?}"),
    }
}

fn fill_libraries(scenario: &mut GameScenario, db: &CardDatabase, seats: &[PlayerId]) {
    for &seat in seats {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
}

fn published_response(runner: &mut GameRunner, viewer: PlayerId) -> Option<u64> {
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-siblings".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer).pass_turn_response_to
}

/// P0 arms at its empty-stack window (the install passes it), handing P1 the
/// window; P1 casts `spell` ... callers continue from there.
pub(super) fn p0_arms(runner: &mut GameRunner) {
    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(
        waiting_player(runner),
        P1,
        "reach guard: P1 holds the window"
    );
}

/// Two seats: P0 (on "Fewer stops") holds `p0_hand` printed cards and the given
/// lands; P1 holds the cards named in `p1_hand` and `p1_lands`.
pub(super) fn two_seat_board(
    db: &CardDatabase,
    p0_lands: &[ManaColor],
    p0_hand: &[&str],
    p1_lands: &[ManaColor],
    p1_hand: &[&str],
) -> (GameRunner, Vec<ObjectId>, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for &color in p0_lands {
        scenario.add_basic_land(P0, color);
    }
    let p0_ids: Vec<ObjectId> = p0_hand
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    for &color in p1_lands {
        scenario.add_basic_land(P1, color);
    }
    let p1_ids: Vec<ObjectId> = p1_hand
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
    (runner, p0_ids, p1_ids)
}

pub(super) const UU: [ManaColor; 2] = [ManaColor::Blue, ManaColor::Blue];

/// A COPY on the stack: P1 casts Lightning Bolt and Twincast ("Copy target
/// instant or sorcery spell.") on it; P0 (armed, holding Counterspell) passes
/// Twincast by hand, which keeps the request, and Twincast's resolution puts a
/// copy of the Bolt on top. The window is held for the copy and the published
/// entry is the copy's, which is neither the Bolt's nor Twincast's.
#[test]
fn pass_turn_holds_and_publishes_for_a_copy_on_the_stack() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _p0, p1) = two_seat_board(
        db,
        &UU,
        &["Counterspell"],
        &[ManaColor::Red, ManaColor::Blue, ManaColor::Blue],
        &["Lightning Bolt", "Twincast"],
    );
    let (bolt, twincast) = (p1[0], p1[1]);
    p0_arms(&mut runner);
    drop(runner.cast(bolt).target_player(P0).commit());
    drop(runner.cast(twincast).target_object(bolt).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0 holds over Twincast"
    );
    assert!(record(&runner, P0).is_some());

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Twincast by hand");
    // The copy's controller keeps its targets.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
        "reach guard: Twincast's copy asks its controller to retarget, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("P1 keeps the copy's targets");

    assert_eq!(runner.state().stack.len(), 2, "the Bolt and its copy");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "the window is held for the copy"
    );
    assert!(
        record(&runner, P0).is_some() && runner.state().auto_pass.contains_key(&P0),
        "a manual pass kept the request"
    );
    let copy = runner.state().stack.back().expect("the copy").id;
    assert!(copy != bolt && copy != twincast, "the top is a new entry");
    assert_eq!(published_response(&mut runner, P0), Some(copy.0));
}

/// A special action as the only thing P0 could do: Doomskar ("Destroy all
/// creatures. Foretell {1}{W}{W}") with two lands is foretellable, not castable
/// at instant speed. The armed seat holds exactly when the ordinary Standard
/// ladder would keep the window in the same position; the reason published is
/// the same decision, so the request never holds where the ladder passes.
#[test]
fn pass_turn_special_action_only_response_follows_the_ordinary_ladder() {
    let Some(db) = shared_card_db() else { return };
    let build = |armed_request: bool| {
        let (mut runner, _p0, p1) = two_seat_board(
            db,
            &[ManaColor::White, ManaColor::White],
            &["Doomskar"],
            &[ManaColor::Red],
            &["Lightning Bolt"],
        );
        if !armed_request {
            set_mode(&mut runner, P0, PriorityPassingMode::Standard);
            runner
                .act(GameAction::PassPriority)
                .expect("P0 passes the empty window");
        } else {
            p0_arms(&mut runner);
        }
        drop(runner.cast(p1[0]).target_player(P0).commit());
        runner.act(GameAction::PassPriority).expect("P1 passes");
        (runner, p1[0])
    };

    let (standard, _) = build(false);
    let actions = engine::ai_support::legal_actions(standard.state());
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, GameAction::Foretell { .. })),
        "reach guard: Foretell is offered, got {actions:?}"
    );
    let ladder_passes =
        engine::ai_support::auto_pass_recommended_for_viewer(standard.state(), P0, &actions);

    let (mut armed_runner, bolt) = build(true);
    let holds = waiting_player(&armed_runner) == P0 && armed_runner.state().stack.len() == 1;
    assert!(!ladder_passes, "the ordinary ladder keeps the window");
    assert!(
        holds,
        "the armed seat keeps P0 at priority over the live Bolt, got {:?}",
        armed_runner.state().waiting_for
    );
    // The published id is the top stack entry (the opposing Bolt), also when
    // the only meaningful action is a special action: the field is "the top
    // when the ordinary ladder keeps the window", not "an object this answers".
    assert_eq!(
        published_response(&mut armed_runner, P0),
        Some(bolt.0),
        "the reason is the top entry"
    );
}

/// An armed seat's OWN object on top (Elvish Visionary's trigger, "When this
/// creature enters, draw a card."): the standing rung passes it, the request is
/// kept and the trigger resolves.
#[test]
fn pass_turn_passes_its_own_trigger_on_top() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, p0, _p1) = two_seat_board(
        db,
        &[ManaColor::Green, ManaColor::Green],
        &["Elvish Visionary"],
        &[],
        &[],
    );
    drop(runner.cast(p0[0]).commit());
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes its spell");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0 holds the window over its own trigger"
    );
    assert_eq!(runner.state().stack.len(), 1, "reach guard: the trigger");
    let hand_before = runner.state().players[0].hand.len();

    runner.act(armed()).expect("P0 arms over its own trigger");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes the trigger");

    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "P0 drew a card"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P0) && record(&runner, P0).is_some(),
        "the request is kept"
    );
}

/// A held seat: P0 holds Counterspell and an extra card against an opposing
/// Bolt, armed. Returns the runner at the held window.
pub(super) fn held_with_extra_card(
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut runner, p0, p1) = two_seat_board(
        db,
        &UU,
        &["Counterspell", "Plains"],
        &[ManaColor::Red],
        &["Lightning Bolt"],
    );
    p0_arms(&mut runner);
    drop(runner.cast(p1[0]).target_player(P0).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: held for the response"
    );
    assert!(record(&runner, P0).is_some());
    (runner, p0[0], p0[1], p1[0])
}

/// The request survives a hand reorder and an unchanged preference resend
/// (preference actions are not deliberate actions), and an ACTUAL response (casting
/// Counterspell) ends it, as every deliberate action does.
#[test]
fn pass_turn_survives_preferences_and_ends_with_a_real_response() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, counterspell, plains, bolt) = held_with_extra_card(db);

    apply(
        runner.state_mut(),
        P0,
        GameAction::ReorderHand {
            order: vec![plains, counterspell],
        },
    )
    .expect("P0 reorders its hand");
    assert!(
        record(&runner, P0).is_some() && runner.state().auto_pass.contains_key(&P0),
        "a hand reorder keeps the request"
    );

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("P0 resends the same mode");
    assert!(
        record(&runner, P0).is_some() && runner.state().auto_pass.contains_key(&P0),
        "an unchanged preference resend keeps the request"
    );

    drop(runner.cast(counterspell).target_object(bolt).commit());
    assert!(
        !runner.state().auto_pass.contains_key(&P0) && record(&runner, P0).is_none(),
        "casting the response ends the request"
    );
}

/// An armed install while declaring attackers is stored with its record and
/// does not move the prompt; one outside any priority-like prompt is refused
/// and leaves nothing behind.
#[test]
fn pass_turn_installs_while_declaring_attackers_and_is_refused_off_priority() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);

    // Off priority: the cast's target prompt is open.
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("P0 starts casting Lightning Bolt");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the target prompt is open, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.act(armed()).is_err(),
        "an armed install outside a priority prompt is refused"
    );
    assert!(runner.state().pass_turn_shortcuts.is_empty());
    assert!(runner.state().auto_pass.is_empty());
    runner
        .act(GameAction::CancelCast)
        .expect("P0 backs out of the cast");

    // Declaring attackers.
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "reach guard: P0 declares attackers, got {:?}",
        runner.state().waiting_for
    );
    let _ = elves;
    runner
        .act(armed())
        .expect("P0 arms while declaring attackers");
    // An end-of-turn request auto-declares no attackers, so the prompt moves on.
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "the armed request declared the empty attack"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P0)
            && record(&runner, P0).is_some_and(|rec| rec.consumed_step.is_none()),
        "the request and its record are stored with no consumed stop"
    );
}

/// A pending Resolve All consent: the armed request is cancelled by
/// `CancelAutoPass` in both representations (live map and rollback baseline),
/// and the decline restore does not bring it back.
#[test]
fn pass_turn_cancel_during_a_pending_resolve_all_consent_stays_cancelled() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _counterspell, _plains, _bolt) = held_with_extra_card(db);

    runner
        .act(GameAction::BeginResolveAll {
            max_resolutions: 5,
            scope: ResolveAllScope::Shared,
        })
        .expect("P0 asks the table to resolve the stack");
    let WaitingFor::ResolveAllConsent { epoch, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "reach guard: a consent prompt is open, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        runner.state().resolve_all_consent_run.is_some(),
        "reach guard: a consent run is pending"
    );

    apply(runner.state_mut(), P0, GameAction::CancelAutoPass).expect("P0 cancels");
    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());

    // The other seat declines: the rollback restores the baseline, which no
    // longer holds the cancelled request.
    apply(
        runner.state_mut(),
        P1,
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Decline,
        },
    )
    .expect("P1 declines");
    assert!(
        !runner.state().auto_pass.contains_key(&P0) && record(&runner, P0).is_none(),
        "the decline restore did not resurrect the cancelled request"
    );
}

/// Two-Headed Giant with the printed Mindslaver on P2 ("{4}, {T}, Sacrifice
/// Mindslaver: You control target player during that player's next turn."),
/// activated on P1 and the turns played through to the controlled team's main
/// phase: P2 answers for both members of the team (P0, P1). `customize` adds the
/// cards of the row; libraries are filled so that turns can be played through.
pub(super) fn controlled_team_run(
    db: &CardDatabase,
    customize: impl FnOnce(&mut GameScenario, &CardDatabase),
) -> GameRunner {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P2, "Mindslaver", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P2,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    customize(&mut scenario, db);
    fill_libraries(&mut scenario, db, &[P0, P1, P2, P3]);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;
    runner
        .pass_holding_team()
        .expect("the active team passes to P2");
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number > turn
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        if let WaitingFor::ChooseDrawStepOrder { candidates, .. } =
            runner.state().waiting_for.clone()
        {
            runner
                .act(GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                })
                .expect("the draw step order is chosen");
            continue;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            runner
                .act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                })
                .expect("no attackers are declared");
            continue;
        }
        runner.pass_holding_team().expect("the turn advances");
    }
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P2),
        "reach guard: P2 controls P0's team"
    );
    runner
}

/// Both members of a controlled Two-Headed Giant team armed by their controller
/// (printed Mindslaver on P2): the viewer P2 answers for both seats. P1 holds
/// Lightning Bolt, and because a team window offers every member's actions the
/// held reason is published for the team; P2 can cancel both requests. (The
/// row where only the later binding supplies the reason is
/// `pass_turn_controlled_team_later_binding_supplies_the_held_reason`.)
#[test]
fn pass_turn_controlled_team_both_armed_holds_and_publishes_to_the_controller() {
    let Some(db) = shared_card_db() else { return };
    let mut bolt = None;
    let mut runner = controlled_team_run(db, |scenario, db| {
        scenario.add_basic_land(P1, ManaColor::Red);
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        scenario.add_basic_land(P3, ManaColor::Red);
        bolt = Some(scenario.add_real_card(P3, "Lightning Bolt", Zone::Hand, db));
    });
    let bolt = bolt.expect("P3's Bolt was added");
    set_mode(&mut runner, P2, PriorityPassingMode::SkipLowUseWindows);

    runner.act(armed()).expect("P2 arms the holder P0");
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: the window rotated to the second member"
    );
    runner.act(armed()).expect("P2 arms the second member P1");
    assert!(
        record(&runner, P0).is_some() && record(&runner, P1).is_some(),
        "reach guard: both members are armed"
    );
    assert_eq!(
        waiting_player(&runner),
        P2,
        "reach guard: the opposing team"
    );
    runner.act(GameAction::PassPriority).expect("P2 passes");
    assert_eq!(waiting_player(&runner), P3, "reach guard: P3 casts");
    drop(runner.cast(bolt).target_player(P0).commit());
    runner
        .pass_holding_team()
        .expect("the opposing team passes back");

    // A shared team's window offers every member's actions (CR 805.5a), so P0's
    // armed request sees P1's Lightning Bolt as an answer too: neither member
    // passes, and the team's window is held.
    assert!(
        !runner.state().priority_passes.contains(&P0)
            && !runner.state().priority_passes.contains(&P1),
        "the team window is held: passes {:?}",
        runner.state().priority_passes
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        published_response(&mut runner, P2),
        Some(bolt.0),
        "the controller is told what the held window is held for"
    );
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-siblings".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, P2);
    assert_eq!(
        derive_viewer_interaction(state, &filtered, P2).pass_turn_cancel_seats,
        vec![0, 1],
        "the controller can cancel both members' requests"
    );
}

/// CR 805.5a + CR 805.5b + CR 117.1d + CR 605.3a: the team's two bindings answer
/// on their own. P0's own Unsummon ("Return target creature to its owner's
/// hand.") on its own Llanowar Elves is on top: for P0 that is the standing hold
/// of a mana activation its resolution would lose (`Held`, no response reason).
/// P1's armed request, set earlier, sees the same object as the teammate's, and
/// holds because P1 can answer with Lightning Bolt: the held reason the
/// controller reads comes from the SECOND binding alone. Without P1's request
/// there is none.
#[test]
fn pass_turn_controlled_team_later_binding_supplies_the_held_reason() {
    let Some(db) = shared_card_db() else { return };
    let mut ids = None;
    let mut p3_bolt = None;
    let mut runner = controlled_team_run(db, |scenario, db| {
        scenario.add_basic_land(P0, ManaColor::Blue);
        let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
        let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
        scenario.add_basic_land(P1, ManaColor::Red);
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        scenario.add_basic_land(P3, ManaColor::Red);
        p3_bolt = Some(scenario.add_real_card(P3, "Lightning Bolt", Zone::Hand, db));
        ids = Some((unsummon, elves));
    });
    let (unsummon, elves) = ids.expect("P0's cards were added");
    let p3_bolt = p3_bolt.expect("P3's Bolt was added");
    set_mode(&mut runner, P2, PriorityPassingMode::SkipLowUseWindows);

    // P1 is armed first, at its own empty-stack window.
    runner
        .act(GameAction::PassPriority)
        .expect("P2 passes for P0");
    assert_eq!(waiting_player(&runner), P1, "reach guard: P1's window");
    runner.act(armed()).expect("P2 arms P1");
    assert!(
        record(&runner, P1).is_some() && record(&runner, P0).is_none(),
        "reach guard: only P1 is armed"
    );
    runner.act(GameAction::PassPriority).expect("P2 passes");
    assert_eq!(waiting_player(&runner), P3, "reach guard: P3 casts");
    drop(runner.cast(p3_bolt).target_player(P3).commit());
    runner
        .pass_holding_team()
        .expect("the opposing team passes back");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0's window over P3's Bolt"
    );

    // P0 puts its own Unsummon on its own Elves on top, then P2 arms P0.
    drop(runner.cast(unsummon).target_object(elves).commit());
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Unsummon"]);
    assert!(
        record(&runner, P1).is_some(),
        "reach guard: P1's request survived P0's cast"
    );
    runner.act(armed()).expect("P2 arms P0");
    assert!(
        record(&runner, P0).is_some() && record(&runner, P1).is_some(),
        "reach guard: both members are armed"
    );
    assert_eq!(
        waiting_player(&runner),
        P0,
        "P0 holds its own object: the window stays"
    );
    assert_eq!(
        published_response(&mut runner, P2),
        Some(unsummon.0),
        "the held reason comes from P1's binding"
    );

    // The same state without P1's request: P0's own hold names no reason.
    let mut without = GameRunner::from_state(runner.state().clone());
    without.state_mut().auto_pass.remove(&P1);
    without.state_mut().pass_turn_shortcuts.remove(&P1);
    assert_eq!(
        published_response(&mut without, P2),
        None,
        "reach guard: P0's own hold has no reason"
    );
}

/// CR 117.3d: a standing `AutoPass` preference is a full pass and overrides a
/// held reaction-aware request. The record survives the preference write (a
/// mode change neither downgrades nor deletes the explicit intent), but the
/// seat now passes the window the request would have held.
#[test]
fn pass_turn_standing_auto_pass_overrides_the_response_hold() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _counterspell, _plains, bolt) = held_with_extra_card(db);
    assert!(
        record(&runner, P0).is_some(),
        "reach guard: the explicit request is armed"
    );
    assert_eq!(
        published_response(&mut runner, P0),
        Some(bolt.0),
        "reach guard: the request holds the Bolt"
    );
    assert!(!recommended(&mut runner, P0), "reach guard: the hold wins");

    engine::game::engine::select_priority_passing_mode(
        runner.state_mut(),
        P0,
        PriorityPassingMode::AutoPass,
    )
    .expect("P0 switches to Auto-pass");
    assert!(
        record(&runner, P0).is_some(),
        "the preference write does not downgrade the record"
    );
    assert_eq!(
        published_response(&mut runner, P0),
        None,
        "standing Auto-pass overrides the response hold"
    );
    assert!(
        recommended(&mut runner, P0),
        "standing Auto-pass passes the window despite the castable response"
    );
}

/// CR 805.5a + CR 805.8: a controller answering for both members of a shared
/// team targets the seat the `SetAutoPass` reducer would install for — the live
/// window holder — not the first authorized slot. The holder is P1 (the second
/// semantic slot) after P0 passes, and the captured capability must bind P1.
#[test]
fn pass_turn_controller_targets_the_holders_slot_not_the_first() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = controlled_team_run(db, |_, _| {});
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-slot".to_string()),
    );
    // The controller P2 passes P0's window, rotating the holder to P1.
    runner
        .act(GameAction::PassPriority)
        .expect("P2 passes for P0");
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: the window rotated to the second member"
    );
    let state = runner.state();
    let first_owner = state
        .active_interaction_slots
        .first()
        .map(|slot| slot.semantic_owner)
        .expect("bound slots");
    assert_ne!(first_owner, P1.0, "reach guard: P1 is not the first slot");

    let submission = derive_views(state, Some(P2))
        .pass_turn_submission
        .expect("the controller receives the install capability");
    let target = state
        .active_interaction_slots
        .iter()
        .find(|slot| slot.interaction_id == submission.interaction_id)
        .expect("the capability names a bound slot");
    assert_eq!(
        target.semantic_owner, P1.0,
        "the capability binds the reducer's seat, not the first authorized slot"
    );

    let applied = submit_interaction_with_rejection(runner.state_mut(), P2, submission, 0)
        .expect("the controller's captured capability admits");
    assert!(
        matches!(
            applied.action,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass: FirstPass::UnlessResponse,
                },
            }
        ),
        "the opaque choice materializes the authoritative request"
    );
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P2),
        "the request is stored under the holder with the controller as installer"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "the request is armed for the holder"
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "the first slot was not substituted"
    );
}

/// What a spectator's (and an opponent's) envelope carries of the Pass turn:
/// nothing. The record is stripped from the client wire and no reason or
/// cancel list exists for a viewer without a seat.
#[test]
fn pass_turn_spectator_and_opponent_envelopes_carry_no_pass_turn_state() {
    let Some(db) = shared_card_db() else { return };
    let (runner, _counterspell, _plains, _bolt) = held_with_extra_card(db);
    assert!(
        record(&runner, P0).is_some(),
        "reach guard: the authoritative state holds the record"
    );
    // The interaction envelope is where the hold and the cancel list travel.
    let mut bound = GameRunner::from_state(runner.state().clone());
    let _ = bind_interaction_authority(
        bound.state_mut(),
        InteractionSessionId("pass-turn-privacy".to_string()),
    );
    let interaction = |viewer: PlayerId| {
        let state = bound.state();
        let filtered = filter_state_for_viewer(state, viewer);
        serde_json::to_value(derive_viewer_interaction(state, &filtered, viewer))
            .expect("serializes")
    };
    let spectator = PlayerId(u8::MAX);
    for key in ["passTurnResponseTo", "passTurnCancelSeats"] {
        assert!(
            interaction(P0).get(key).is_some(),
            "the held seat's envelope carries `{key}`"
        );
        for outsider in [P1, spectator] {
            assert!(
                interaction(outsider).get(key).is_none(),
                "{outsider:?}'s interaction carries `{key}`"
            );
        }
    }
    // The engine-authored install capability is the held seat's alone.
    let views = |viewer: Option<PlayerId>| {
        serde_json::to_value(derive_views(bound.state(), viewer)).expect("serializes")
    };
    assert!(
        views(Some(P0)).get("pass_turn_submission").is_some(),
        "the authorized seat receives its install capability"
    );
    for outsider in [None, Some(P1), Some(spectator)] {
        assert!(
            views(outsider).get("pass_turn_submission").is_none(),
            "{outsider:?}'s derived views carry no install capability"
        );
    }
    let state = runner.state();
    for viewer in [None, Some(P1)] {
        let wire =
            serde_json::to_string(&ClientGameStateRef::wrap(state, viewer)).expect("serializes");
        let views = serde_json::to_string(&derive_views(state, viewer)).expect("serializes");
        for text in [&wire, &views] {
            for key in [
                "pass_turn_shortcuts",
                "pass_turn_submission",
                "passTurnResponseTo",
                "pass_turn_response_to",
                "passTurnCancelSeats",
            ] {
                assert!(!text.contains(key), "{viewer:?}'s envelope carries `{key}`");
            }
        }
    }
}
