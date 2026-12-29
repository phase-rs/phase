//! Presentation receipt for an applied Un-card touch (`derived.own_touch`).
//!
//! The receipt is presentation authority, not a rules fact: it tells the
//! touching player's client that the board it is now showing is the decision
//! its own press produced, so the press may carry across that decision. It is
//! published only to the authenticated submitter, only while the authoritative
//! board is still at the revision the touch produced, and only when the touch
//! was the clean ordinary-Priority action described in `boundary_touch_receipt`.

use engine::game::derived_views::ClientGameStateRef;
use engine::game::engine::{apply, select_priority_passing_mode};
use engine::game::layers::flush_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::takeback::{RewindTarget, TakebackLedger, TakebackOutcome, TakebackResolution};
use engine::types::ability::{AbilityKind, ChosenAttribute, Effect};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionDisposition, AutoPassMode, CastPaymentMode, DrainStatus, GameState, PostReplacementDrain,
    PostReplacementDrainStack, PriorityPassingMode, ResidentDrainPolicy, StackEntryKind,
    TouchReceipt, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::player::PlayerId;
use engine::types::un_actions::{PhysicalTell, UnAction, UnTell};
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const P2: PlayerId = PlayerId(2);

/// Vile Bile (Unhinged), verbatim Oracle text. Printed 2½/2½; the engine has no
/// half-point power or toughness, so the fixture body is 2/2 — the touch
/// ability is what these tests exercise.
const VILE_BILE: &str =
    "Whenever a player's skin or fingernail touches this creature, that player loses 2 life.";

/// Laughing Hyena (Unhinged), verbatim Oracle text.
const LAUGHING_HYENA: &str =
    "Gotcha — If an opponent laughs, you may say \"Gotcha!\" When you do, return this card from your graveyard to your hand.";

/// Roaming Throne (The Lost Caverns of Ixalan), verbatim Oracle text.
const ROAMING_THRONE: &str = "Ward {2}\nAs this creature enters, choose a creature type.\nThis creature is the chosen type in addition to its other types.\nIf a triggered ability of another creature you control of the chosen type triggers, it triggers an additional time.";

fn enable(runner: &mut GameRunner, player: PlayerId) {
    apply(
        runner.state_mut(),
        player,
        GameAction::UnAction {
            action: UnAction::SetEnabled { enabled: true },
        },
    )
    .expect("a player may opt in to Un-card actions");
}

fn touch_action(target: ObjectId, state: &GameState) -> GameAction {
    let incarnation = state.objects[&target].incarnation;
    GameAction::UnAction {
        action: UnAction::TouchObject {
            target: ObjectIncarnationRef::of(target, incarnation),
        },
    }
}

fn touch(
    runner: &mut GameRunner,
    actor: PlayerId,
    target: ObjectId,
) -> Result<engine::types::game_state::ActionResult, engine::game::engine::EngineError> {
    let action = touch_action(target, runner.state());
    apply(runner.state_mut(), actor, action)
}

/// Vile Bile for P0 plus, optionally, Laughing Hyena in P0's graveyard. Both
/// seats opted in; the table is at Priority in P0's main phase.
fn two_player_scene(with_hyena: bool) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bile = scenario
        .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
        .with_subtypes(vec!["Ooze"])
        .id();
    let hyena = with_hyena.then(|| {
        scenario
            .add_creature_to_graveyard(P0, "Laughing Hyena", 2, 2)
            .from_oracle_text(LAUGHING_HYENA)
            .id()
    });
    let mut runner = scenario.build();
    for seat in [P0, P1] {
        enable(&mut runner, seat);
    }
    (runner, bile, hyena)
}

fn wire(state: &GameState, viewer: Option<PlayerId>) -> serde_json::Value {
    serde_json::to_value(ClientGameStateRef::wrap(state, viewer))
        .expect("the client envelope serializes")
}

/// The published `derived.own_touch` as `(object_id, incarnation, from_revision)`.
fn own_touch(state: &GameState, viewer: Option<PlayerId>) -> Option<(u64, u64, u64)> {
    let wire = wire(state, viewer);
    let touch = wire.get("derived")?.get("own_touch")?;
    Some((
        touch.get("target")?.get("object_id")?.as_u64()?,
        touch.get("target")?.get("incarnation")?.as_u64()?,
        touch.get("from_revision")?.as_u64()?,
    ))
}

fn window_identity(state: &GameState, viewer: Option<PlayerId>) -> Option<u64> {
    wire(state, viewer)
        .get("derived")?
        .get("priority_window_identity")?
        .as_u64()
}

fn say_laugh(runner: &mut GameRunner, actor: PlayerId) {
    apply(
        runner.state_mut(),
        actor,
        GameAction::UnAction {
            action: UnAction::PerformTell {
                tell: UnTell::Physical(PhysicalTell::Laugh),
            },
        },
    )
    .expect("an opted-in player may perform the tell");
}

/// Clean touch: published only to the actor, with the target and the revision
/// the actor pressed on; every other seat and the spectator see nothing. Two
/// reads of the board return the same visible board, revision and receipt.
#[test]
fn clean_touch_publishes_only_to_the_actor_and_survives_repeated_reads() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bile = scenario
        .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
        .with_subtypes(vec!["Ooze"])
        .id();
    let mut runner = scenario.build();
    for seat in [P0, P1, P2] {
        enable(&mut runner, seat);
    }
    let incarnation = runner.state().objects[&bile].incarnation;
    let pressed_revision = runner.state().state_revision;
    touch(&mut runner, P0, bile).expect("the touch of Vile Bile is accepted");
    let after_revision = runner.state().state_revision;
    assert_eq!(
        after_revision,
        pressed_revision + 1,
        "one applied touch boundary advances the revision once"
    );
    assert_eq!(
        runner.state().touch_receipt,
        Some(TouchReceipt {
            actor: P0,
            target: ObjectIncarnationRef::of(bile, incarnation),
            from_revision: pressed_revision,
            at_revision: after_revision,
        })
    );
    let expected = Some((bile.0, incarnation, pressed_revision));
    assert_eq!(own_touch(runner.state(), Some(P0)), expected);
    for viewer in [Some(P1), Some(P2), None] {
        assert_eq!(own_touch(runner.state(), viewer), None, "{viewer:?}");
    }

    // `first` is the board as the touch left it. Reading the board through the
    // browser's read path flushes layers on the live state first, then compares
    // the whole visible board, revision and receipt across that read and the
    // read after the browser's flush.
    let first = wire(runner.state(), Some(P0));
    let receipt = runner.state().touch_receipt;
    let revision = runner.state().state_revision;
    flush_layers(runner.state_mut());
    let second = wire(runner.state(), Some(P0));
    assert_eq!(first, second, "two reads present the same visible board");
    assert_eq!(
        second["derived"]["state_revision"].as_u64(),
        Some(after_revision)
    );
    assert_eq!(own_touch(runner.state(), Some(P0)), expected);
    assert_eq!(runner.state().touch_receipt, receipt);
    assert_eq!(runner.state().state_revision, revision);
}

/// After a clean touch, an opponent's laugh opens Laughing Hyena's Gotcha
/// offer, keeps the Priority window identity, and withdraws the receipt.
#[test]
fn opponent_laugh_with_hyena_keeps_the_window_opens_the_offer_and_drops_the_receipt() {
    let (mut runner, bile, hyena) = two_player_scene(true);
    let hyena = hyena.expect("hyena fixture");
    touch(&mut runner, P0, bile).expect("clean touch applies");
    assert!(
        own_touch(runner.state(), Some(P0)).is_some(),
        "reach guard: the touch published its receipt"
    );
    let window_before = window_identity(runner.state(), Some(P0));
    assert!(window_before.is_some(), "reach guard: at Priority");

    say_laugh(&mut runner, P1);

    let offers = &runner.state().un_actions.gotcha_offers;
    assert_eq!(offers.len(), 1, "the laugh opens Laughing Hyena's offer");
    assert_eq!(offers[0].player, P0);
    assert_eq!(offers[0].source.reference.object_id, hyena);
    assert_eq!(offers[0].returns.reference.object_id, hyena);
    assert_eq!(
        window_identity(runner.state(), Some(P0)),
        window_before,
        "PerformTell preserves the Priority window identity"
    );
    assert_eq!(runner.state().touch_receipt, None);
    assert_eq!(own_touch(runner.state(), Some(P0)), None);
}

/// A laugh before the touch bumps the revision first, so the touch receipt's
/// `from_revision` is newer than the revision the player pressed on.
#[test]
fn a_laugh_before_the_touch_makes_the_receipt_start_after_the_pressed_revision() {
    let (mut clean, clean_bile, _hyena) = two_player_scene(true);
    let clean_pressed = clean.state().state_revision;
    touch(&mut clean, P0, clean_bile).expect("the same fixture's clean touch applies");
    assert_eq!(
        own_touch(clean.state(), Some(P0)).map(|(_, _, from)| from),
        Some(clean_pressed),
        "the same fixture publishes a receipt from its pressed revision"
    );

    let (mut runner, bile, _hyena) = two_player_scene(true);
    let pressed_revision = runner.state().state_revision;
    say_laugh(&mut runner, P1);
    assert_eq!(
        runner.state().state_revision,
        pressed_revision + 1,
        "reach guard: the laugh advanced the revision"
    );

    touch(&mut runner, P0, bile).expect("the later touch applies");
    let receipt = runner
        .state()
        .touch_receipt
        .expect("the clean later touch stamps a receipt");
    assert_ne!(receipt.from_revision, pressed_revision);
    assert_eq!(receipt.from_revision, pressed_revision + 1);
    assert_eq!(
        own_touch(runner.state(), Some(P0)).map(|(_, _, from)| from),
        Some(pressed_revision + 1)
    );
}

/// Scene shared by the Auto-pass touch tests: Vile Bile for P0 and eight Plains
/// in each library, both seats opted in, both on standing Auto-pass when
/// `auto_pass` is set, and the table at Priority in P0's turn in `phase`.
fn auto_pass_scene(phase: Phase, auto_pass: bool) -> (GameRunner, ObjectId) {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    let bile = scenario
        .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
        .with_subtypes(vec!["Ooze"])
        .id();
    for seat in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    for seat in [P0, P1] {
        enable(&mut runner, seat);
        if auto_pass {
            select_priority_passing_mode(runner.state_mut(), seat, PriorityPassingMode::AutoPass)
                .expect("set standing Auto-pass");
        }
    }
    (runner, bile)
}

/// Both seats on Auto-pass resolve the touch's trigger in the same boundary,
/// so the touch did not end at the decision the player saw: no receipt.
#[test]
fn auto_pass_resolving_the_touch_trigger_publishes_no_receipt() {
    let (mut clean, clean_bile) = auto_pass_scene(Phase::PreCombatMain, false);
    let clean_pressed = clean.state().state_revision;
    touch(&mut clean, P0, clean_bile).expect("the same fixture's clean touch applies");
    assert_eq!(
        own_touch(clean.state(), Some(P0)).map(|(_, _, from)| from),
        Some(clean_pressed),
        "without Auto-pass the same fixture publishes its receipt"
    );

    let (mut runner, bile) = auto_pass_scene(Phase::PreCombatMain, true);
    assert_eq!(runner.life(P0), 20);
    touch(&mut runner, P0, bile).expect("the touch applies");
    assert_eq!(
        runner.life(P0),
        18,
        "reach guard: the auto-pass loop resolved the trigger"
    );
    assert_eq!(runner.state().touch_receipt, None);
    assert_eq!(own_touch(runner.state(), Some(P0)), None);
}

/// Auto-pass resolves the touch's trigger and then stops at Priority of the
/// same player P0 at a later phase stop, so the receipt cannot rest on the
/// holder check alone: the Auto-pass advance and the pass and resolution
/// events both withdraw it.
#[test]
fn auto_pass_stopping_at_the_same_holders_priority_publishes_no_receipt() {
    let (mut runner, bile) = auto_pass_scene(Phase::PostCombatMain, true);
    // Starting in the postcombat main phase leaves no combat step between the
    // touch and the end-step stop, so P0 is never offered an attack decision.
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::End,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P0 sets an end-step stop");
    // Standing Auto-pass alone passes every ordinary window regardless of
    // phase stops; a stop ends only a bounded turn-boundary request, so install
    // the Pass turn request that the end-step stop finishes.
    runner.state_mut().auto_pass.insert(
        P0,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );

    touch(&mut runner, P0, bile).expect("the touch applies");
    assert_eq!(
        runner.life(P0),
        18,
        "reach guard: the auto-pass loop resolved the trigger"
    );
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "reach guard: the loop reached the stopped step"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "reach guard: the loop stopped at the same holder's Priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: the trigger resolved off the stack"
    );
    assert_eq!(runner.state().touch_receipt, None);
    assert_eq!(own_touch(runner.state(), Some(P0)), None);
}

/// A second clean touch replaces the receipt, so its `from_revision` is the
/// board the first touch produced, not the original pressed revision.
#[test]
fn a_second_touch_moves_from_revision_past_the_first_touch() {
    let (mut runner, bile, _hyena) = two_player_scene(false);
    let pressed_revision = runner.state().state_revision;
    touch(&mut runner, P0, bile).expect("first touch applies");
    let first_revision = runner.state().state_revision;
    let first_receipt = runner.state().touch_receipt.expect("first receipt");
    assert_eq!(first_receipt.from_revision, pressed_revision);

    touch(&mut runner, P0, bile).expect("second touch applies");
    let second_receipt = runner.state().touch_receipt.expect("second receipt");
    assert_eq!(second_receipt.from_revision, first_revision);
    assert_ne!(second_receipt.from_revision, first_receipt.from_revision);
    assert_eq!(second_receipt.at_revision, first_revision + 1);
    assert_eq!(
        own_touch(runner.state(), Some(P0)).map(|(_, _, from)| from),
        Some(first_revision)
    );
}

/// Taking back the touch installs the board from before it, which never held a
/// receipt.
#[test]
fn takeback_after_a_touch_publishes_no_receipt() {
    let (mut runner, bile, _hyena) = two_player_scene(false);
    let state = runner.state_mut();
    let action = touch_action(bile, state);
    let mut ledger = TakebackLedger::new(state.game_number);
    ledger.admit_action(&action).expect("the touch is admitted");
    let capture = TakebackLedger::capture(state, Some(&action));
    let result = apply(state, P0, action.clone()).expect("touch applies");
    ledger.record_human_action(state, P0, capture, &action, &result, &[P1]);
    assert!(
        own_touch(state, Some(P0)).is_some(),
        "reach guard: the touch published its receipt"
    );
    let after_touch_revision = state.state_revision;

    let outcome = ledger
        .request(state, P0, RewindTarget::LastAction, &[P1])
        .expect("takeback request resolves");
    assert_eq!(
        outcome,
        TakebackOutcome::Resolved(TakebackResolution::Approved)
    );
    assert!(state.state_revision > after_touch_revision);
    assert_eq!(state.touch_receipt, None);
    assert_eq!(own_touch(state, Some(P0)), None);
}

/// A board that once held a receipt can come back later at a higher revision:
/// after a touch, a later action (here passing priority) withdraws the
/// receipt, and taking that action back restores the board from right after
/// the touch, receipt and all, while the takeback raises the revision. The
/// old receipt must not match the new revision, so the player sees no touch.
#[test]
fn takeback_after_a_later_action_does_not_republish_the_old_receipt() {
    let (mut runner, bile, _hyena) = two_player_scene(false);
    let state = runner.state_mut();

    let touch = touch_action(bile, state);
    apply(state, P0, touch).expect("touch applies");
    assert!(
        own_touch(state, Some(P0)).is_some(),
        "reach guard: the touch published its receipt"
    );

    let action = GameAction::PassPriority;
    let mut ledger = TakebackLedger::new(state.game_number);
    ledger.admit_action(&action).expect("the pass is admitted");
    let capture = TakebackLedger::capture(state, Some(&action));
    let result = apply(state, P0, action.clone()).expect("the pass applies");
    ledger.record_human_action(state, P0, capture, &action, &result, &[P1]);
    assert_eq!(
        own_touch(state, Some(P0)),
        None,
        "the pass moved the board past the touch's decision"
    );

    let outcome = ledger
        .request(state, P0, RewindTarget::LastAction, &[P1])
        .expect("takeback request resolves");
    assert_eq!(
        outcome,
        TakebackOutcome::Resolved(TakebackResolution::Approved)
    );
    let restored_receipt = state
        .touch_receipt
        .expect("reach guard: the restored board is the one right after the touch");
    assert!(
        state.state_revision > restored_receipt.at_revision,
        "takeback raises the revision above the restored receipt's revision"
    );
    assert_eq!(own_touch(state, Some(P0)), None);
}

/// A touch outside ordinary Priority parks its trigger and keeps the open
/// decision: no receipt.
#[test]
fn a_touch_outside_priority_publishes_no_receipt() {
    let db = load_db().expect("integration card fixture must load");
    let build = || -> (GameRunner, ObjectId, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
        let bile = scenario
            .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
            .with_subtypes(vec!["Ooze"])
            .id();
        scenario.with_mana_pool(
            P0,
            (0..4)
                .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        for seat in [P0, P1] {
            enable(&mut runner, seat);
        }
        (runner, mindslaver, bile)
    };

    let (mut clean, _mindslaver, clean_bile) = build();
    let clean_pressed = clean.state().state_revision;
    touch(&mut clean, P0, clean_bile).expect("the same fixture's clean touch applies");
    assert_eq!(
        own_touch(clean.state(), Some(P0)).map(|(_, _, from)| from),
        Some(clean_pressed),
        "at Priority the same fixture publishes its receipt"
    );

    let (mut runner, mindslaver, bile) = build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: mindslaver,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Mindslaver reaches target selection");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    touch(&mut runner, P0, bile).expect("the touch outside Priority is accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "the open prompt stands"
    );
    assert_eq!(runner.state().touch_receipt, None);
    assert_eq!(own_touch(runner.state(), Some(P0)), None);
}

/// Roaming Throne naming Ooze doubles Vile Bile's touch trigger, and the touch
/// still ends at the same ordinary Priority decision: the receipt publishes.
#[test]
fn doubled_touch_trigger_still_publishes_the_receipt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bile = scenario
        .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
        .with_subtypes(vec!["Ooze"])
        .id();
    let throne = scenario
        .add_creature(P0, "Roaming Throne", 4, 4)
        .from_oracle_text_with_keywords(&["Ward"], ROAMING_THRONE)
        .as_artifact_creature()
        .with_subtypes(vec!["Golem"])
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&throne)
        .expect("throne exists")
        .chosen_attributes
        .push(ChosenAttribute::CreatureType("Ooze".to_string()));
    for seat in [P0, P1] {
        enable(&mut runner, seat);
    }
    let pressed_revision = runner.state().state_revision;
    touch(&mut runner, P0, bile).expect("touch applies");

    let touch_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == bile)
        .count();
    assert_eq!(
        touch_triggers, 2,
        "Roaming Throne doubles the touch trigger"
    );
    assert_eq!(
        runner
            .state()
            .touch_receipt
            .map(|receipt| (receipt.actor, receipt.from_revision)),
        Some((P0, pressed_revision))
    );
    assert!(own_touch(runner.state(), Some(P0)).is_some());
}

/// A touch after the entry repair runs before the boundary snapshot advances
/// the revision itself, so the receipt's `from_revision` is not the revision
/// the player pressed on and the client press is refused.
#[test]
fn a_touch_after_an_entry_repair_starts_from_a_newer_revision() {
    let (mut clean, clean_bile, _hyena) = two_player_scene(false);
    let clean_pressed = clean.state().state_revision;
    touch(&mut clean, P0, clean_bile).expect("the same fixture's clean touch applies");
    assert_eq!(
        own_touch(clean.state(), Some(P0)).map(|(_, _, from)| from),
        Some(clean_pressed),
        "the same fixture publishes a receipt from its pressed revision"
    );

    let (mut runner, bile, _hyena) = two_player_scene(false);
    let incarnation = runner.state().objects[&bile].incarnation;
    let mut stack = PostReplacementDrainStack::default();
    let mut drain =
        PostReplacementDrain::paused_owner_of(ObjectIncarnationRef::of(bile, incarnation));
    drain.status = DrainStatus::Dispatching;
    assert!(stack.install(drain, ResidentDrainPolicy::KeepResident));
    runner
        .state_mut()
        .resolution_stack
        .push_post_replacement(stack);
    let pressed_revision = runner.state().state_revision;

    touch(&mut runner, P0, bile).expect("the touch still applies");
    assert!(
        runner.state().resolution_stack.is_empty(),
        "reach guard: the entry sweep repaired the ownerless Dispatching frame"
    );
    let receipt = runner
        .state()
        .touch_receipt
        .expect("the touch boundary stamps its receipt");
    assert_eq!(
        receipt.from_revision,
        pressed_revision + 1,
        "the entry repair advanced the revision before the snapshot"
    );
    assert_ne!(receipt.from_revision, pressed_revision);
}

/// A rejected action restores the pre-action snapshot without advancing the
/// revision, so the earlier touch receipt stays current and still publishes.
#[test]
fn a_rejected_action_after_a_touch_keeps_the_receipt() {
    let (mut runner, bile, _hyena) = two_player_scene(false);
    touch(&mut runner, P0, bile).expect("touch applies");
    assert!(
        own_touch(runner.state(), Some(P0)).is_some(),
        "reach guard: the touch published its receipt"
    );
    let receipt = runner
        .state()
        .touch_receipt
        .expect("reach: receipt present");
    let revision = runner.state().state_revision;

    let rejected = apply(runner.state_mut(), P1, GameAction::PassPriority);
    assert!(rejected.is_err(), "P1 cannot pass P0's priority");
    assert_eq!(runner.state().state_revision, revision);
    assert_eq!(runner.state().touch_receipt, Some(receipt));
    assert!(own_touch(runner.state(), Some(P0)).is_some());
}

/// A reversed action raises the revision and clears the receipt. The board is
/// the printed Golden Egg under P0 along with the printed Sam, Loyal Attendant
/// ("Activated abilities of Foods you control cost {1} less to activate.") and
/// Forensic Gadgeteer ("Activated abilities of artifacts you control cost {1}
/// less to activate. This effect can't reduce the mana in that cost to less
/// than one mana."). P0 has no mana. Golden Egg's life ability costs
/// {2}, {T}, Sacrifice this artifact: You gain 3 life. Applying Forensic
/// Gadgeteer then Sam reduces it to {0}; applying Sam then Forensic Gadgeteer
/// reduces it to {1}, which P0 cannot pay (CR 601.2f). Activating that ability
/// opens WaitingFor::OrderCostReductions directly, with no X announcement.
///
/// In play no current receipt can exist while this prompt is open: opening the
/// prompt is itself an action, which clears the receipt and raises the
/// revision. The test installs a receipt by hand only to check that electing
/// the unpayable order reverses and cleans it up.
#[test]
fn a_reversed_action_raises_the_revision_and_clears_the_receipt() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let egg = scenario.add_real_card(P0, "Golden Egg", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Sam, Loyal Attendant", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forensic Gadgeteer", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let ability_index = runner.state().objects[&egg]
        .abilities
        .iter()
        .position(|ability| {
            matches!(ability.kind, AbilityKind::Activated)
                && matches!(&*ability.effect, Effect::GainLife { .. })
        })
        .expect("Golden Egg has its {2} life ability");
    let life_before = runner.life(P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: egg,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation reaches its cost election");
    let state = runner.state_mut();
    let (order, hybrid_announcement) = match &state.waiting_for {
        WaitingFor::OrderCostReductions { outcomes, .. } => {
            assert_eq!(
                outcomes.len(),
                2,
                "the two orders lock two distinct costs: {outcomes:?}"
            );
            let mut costs: Vec<u32> = outcomes
                .iter()
                .map(|outcome| outcome.locked_cost.mana_value())
                .collect();
            costs.sort_unstable();
            assert_eq!(costs, vec![0, 1]);
            let outcome = outcomes
                .iter()
                .find(|outcome| outcome.locked_cost.mana_value() == 1)
                .expect("one order locks {1}");
            (outcome.order.clone(), outcome.hybrid_announcement.clone())
        }
        other => panic!("expected the cost election, got {other:?}"),
    };
    let revision = state.state_revision;
    let incarnation = state.objects[&egg].incarnation;
    state.touch_receipt = Some(TouchReceipt {
        actor: P0,
        target: ObjectIncarnationRef::of(egg, incarnation),
        from_revision: revision.saturating_sub(1),
        at_revision: revision,
    });
    assert!(
        own_touch(state, Some(P0)).is_some(),
        "reach guard: the installed receipt publishes"
    );

    let result = apply(
        runner.state_mut(),
        P0,
        GameAction::OrderCostReductions {
            order,
            hybrid_announcement,
        },
    )
    .expect("a legal election is not an error");
    assert_eq!(result.disposition, ActionDisposition::Reversed);
    assert_eq!(runner.state().state_revision, revision + 1);
    assert_eq!(runner.state().touch_receipt, None);
    assert_eq!(own_touch(runner.state(), Some(P0)), None);
    let egg_after = &runner.state().objects[&egg];
    assert_eq!(egg_after.zone, Zone::Battlefield);
    assert!(!egg_after.tapped);
    assert_eq!(runner.life(P0), life_before);
}

/// An error after the revision bump leaves no receipt behind. A fresh scene
/// puts Vile Bile and the real Primal Prayers under P0 with Primal Prayers'
/// enter trigger ("you get {E}{E}") waiting on the stack at P0's Priority.
/// The clean instance touches without Auto-pass and publishes a receipt from
/// the pressed revision. The error instance sets P0's energy to `u32::MAX`
/// and puts both seats on Auto-pass, so the touch boundary's loop resolves the
/// touch trigger and then the energy trigger, which overflows after the
/// revision bump. The touch fails with `LifeChangeUnrepresentable`; the
/// rolled-back state keeps its revision, stack length and life, and publishes
/// no receipt.
#[test]
fn an_error_after_the_revision_bump_leaves_no_receipt() {
    let db = load_db().expect("integration card fixture must load");
    let build = |auto_pass: bool| -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bile = scenario
            .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
            .with_subtypes(vec!["Ooze"])
            .id();
        let prayers = scenario.add_real_card(P0, "Primal Prayers", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ],
        );
        for seat in [P0, P1] {
            for _ in 0..8 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        for seat in [P0, P1] {
            enable(&mut runner, seat);
        }
        runner.cast(prayers).commit();
        runner.pass_both_players();
        assert_eq!(
            runner.state().stack.len(),
            1,
            "only Primal Prayers' enter trigger waits on the stack"
        );
        let trigger = &runner.state().stack[0];
        assert!(matches!(
            trigger.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        assert_eq!(trigger.source_id, prayers);
        assert_eq!(trigger.controller, P0);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
            "reach guard: P0 holds Priority with the energy trigger on the stack"
        );
        if auto_pass {
            // Setting Auto-pass is an actor-scoped preference write: it skips
            // the auto-pass loop, so the enter trigger stays on the stack.
            for seat in [P0, P1] {
                select_priority_passing_mode(
                    runner.state_mut(),
                    seat,
                    PriorityPassingMode::AutoPass,
                )
                .expect("set standing Auto-pass");
            }
            assert_eq!(
                runner.state().stack.len(),
                1,
                "setting Auto-pass leaves the enter trigger on the stack"
            );
        }
        (runner, bile)
    };

    // Clean case: no Auto-pass, so the touch trigger joins the stack without
    // resolving and the touch ends at the pressed revision.
    let (mut clean, clean_bile) = build(false);
    let clean_pressed = clean.state().state_revision;
    touch(&mut clean, P0, clean_bile).expect("the same fixture's clean touch applies");
    let clean_receipt = clean
        .state()
        .touch_receipt
        .expect("the same fixture stamps its receipt");
    assert_eq!(clean_receipt.actor, P0);
    assert_eq!(clean_receipt.from_revision, clean_pressed);
    assert_eq!(
        own_touch(clean.state(), Some(P0)).map(|(_, _, from)| from),
        Some(clean_pressed),
        "the same fixture publishes its receipt from its pressed revision"
    );

    // Error case: the auto-pass loop resolves the touch trigger (P0 loses 2
    // life), then the energy trigger, which overflows after the revision bump.
    let (mut runner, bile) = build(true);
    runner.state_mut().players[P0.0 as usize].energy = u32::MAX;
    let before_revision = runner.state().state_revision;
    let before_stack_len = runner.state().stack.len();
    let before_life = runner.life(P0);
    let failed = touch(&mut runner, P0, bile);
    assert!(
        matches!(
            failed,
            Err(engine::game::engine::EngineError::LifeChangeUnrepresentable { player }) if player == P0
        ),
        "expected the energy gain to overflow for P0, got {failed:?}"
    );
    assert_eq!(runner.state().state_revision, before_revision);
    assert_eq!(runner.state().stack.len(), before_stack_len);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.life(P0), before_life);
    assert_eq!(runner.state().touch_receipt, None);
    assert_eq!(own_touch(runner.state(), Some(P0)), None);
}

/// A laugh queued during another decision is announced at the boundary that
/// next reaches Priority; a later touch at that Priority opens no offer of its
/// own and publishes its receipt.
#[test]
fn a_laugh_queued_during_a_decision_is_announced_before_the_next_touch() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bile = scenario
        .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
        .with_subtypes(vec!["Ooze"])
        .id();
    let _hyena = scenario
        .add_creature_to_graveyard(P0, "Laughing Hyena", 2, 2)
        .from_oracle_text(LAUGHING_HYENA)
        .id();
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();
    for seat in [P0, P1] {
        enable(&mut runner, seat);
    }
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Bolt pauses for its target");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    say_laugh(&mut runner, P1);
    assert!(
        runner.state().un_actions.gotcha_offers.is_empty(),
        "not at Priority yet: the offer waits in pending_offers"
    );
    assert_eq!(runner.state().un_actions.pending_offers.len(), 1);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Player(P1)),
        })
        .expect("targeting resolves to Priority");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().un_actions.gotcha_offers.len(),
        1,
        "the queued offer was announced before Priority"
    );
    assert!(runner.state().un_actions.pending_offers.is_empty());

    let pressed_revision = runner.state().state_revision;
    touch(&mut runner, P0, bile).expect("the touch at Priority applies");
    assert_eq!(
        runner
            .state()
            .touch_receipt
            .map(|receipt| receipt.from_revision),
        Some(pressed_revision)
    );
    assert_eq!(runner.state().un_actions.gotcha_offers.len(), 1);
}

/// The receipt is runtime-only: it never reaches a serialized save and a
/// restored state starts with none.
#[test]
fn touch_receipt_never_reaches_a_save() {
    let (mut runner, bile, _hyena) = two_player_scene(false);
    touch(&mut runner, P0, bile).expect("touch applies");
    assert!(
        runner.state().touch_receipt.is_some(),
        "reach guard: the receipt is present"
    );
    let json = serde_json::to_value(runner.state()).expect("state serializes");
    assert!(json.get("touch_receipt").is_none());
    let restored: GameState = serde_json::from_value(json).expect("state deserializes");
    assert_eq!(restored.touch_receipt, None);
}

/// Under turn control the authenticated submitter receives the receipt;
/// the controlled player does not.
#[test]
fn turn_control_gives_the_receipt_to_the_submitter_only() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    let bile = scenario
        .add_creature_from_oracle(P1, "Vile Bile", 2, 2, VILE_BILE)
        .with_subtypes(vec!["Ooze"])
        .id();
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    for seat in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    for seat in [P0, P1] {
        enable(&mut runner, seat);
    }
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    for _ in 0..64 {
        if runner.state().active_player == P1
            && runner.state().phase == Phase::PreCombatMain
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("advance to the controlled turn");
    }
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P0),
        "reach guard: P0 controls P1's turn"
    );
    let pressed_revision = runner.state().state_revision;
    touch(&mut runner, P0, bile).expect("P0 submits the touch for P1");
    let receipt = runner
        .state()
        .touch_receipt
        .expect("the clean touch stamps a receipt");
    assert_eq!(receipt.actor, P0);
    assert_eq!(receipt.from_revision, pressed_revision);
    assert!(own_touch(runner.state(), Some(P0)).is_some());
    assert_eq!(own_touch(runner.state(), Some(P1)), None);
}
