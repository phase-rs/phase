//! CR 733.2b — which places a responder may name when shortening a proposed loop shortcut.
//!
//! The proposal owns the range (`ShortcutProposal::shortening_places`); `apply()` enforces it,
//! the interaction projection publishes its two ends, and the engine-driven seat's own emitter
//! reads it. Every row drives real `apply()` calls on a board reached through a production path
//! — the restored four-seat drain dump, or the driven two-player optional-drain rig — the
//! zero-count proposal included: the handler floors nothing at zero, so a declaration naming it
//! mints a proposal and opens the poll on a range that holds no place at all.

use engine::ai_support::{legal_actions, AI_SHORTEN_PLACE};
use engine::analysis::decision_template::{IterationCount, ShortcutDecisionSchema};
use engine::analysis::loop_check::ShortcutResponse;
use engine::game::engine::{apply, EngineError, ShortenRefusal};
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, resolve_interaction_response,
};
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{GameRunner, P0};
use engine::game::visibility::filter_state_for_viewer;
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionResponse, InteractionResponseSpec,
    InteractionSessionId, InteractionShortcutReply, InteractionSubmission,
};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::loop_shortcut::{
    arm_responders, gunzip_dump, names_no_different_choice, reach_2p_blight_priest_drain_offer,
    restore_dump, taken_both_ways,
};
use crate::loop_shortcut_drain_boards::weird_drain_board;

/// The seat now being polled, and the seats still queued behind it.
fn window(state: &GameState) -> (PlayerId, Vec<PlayerId>) {
    let WaitingFor::RespondToShortcut {
        player,
        remaining_players,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected a live responder window, got {:?}",
            state.waiting_for
        );
    };
    (*player, remaining_players.clone())
}

/// The range the proposal on this window admits.
fn admitted_places(state: &GameState) -> std::ops::RangeInclusive<u32> {
    let WaitingFor::RespondToShortcut { proposal, .. } = &state.waiting_for else {
        panic!(
            "expected a live responder window, got {:?}",
            state.waiting_for
        );
    };
    proposal.shortening_places()
}

/// Submit a raw `GameAction` as the seat the window is polling — the boundary every emitter
/// crosses, and the one the browser and a restored save reach without the interaction layer.
fn respond(state: &mut GameState, response: ShortcutResponse) -> Result<(), EngineError> {
    let (player, _) = window(state);
    apply(state, player, GameAction::RespondToShortcut { response }).map(|_| ())
}

fn shorten(state: &mut GameState, at_iteration: u32) -> Result<(), EngineError> {
    respond(state, ShortcutResponse::Shorten { at_iteration })
}

/// The restored four-seat drain dump, its responders armed, declared at `count` and parked at its
/// first responder.
fn weird_window(count: IterationCount) -> GameState {
    weird_window_with(count, arm_responders)
}

/// The restored four-seat drain dump, `prepare`d at its offer, declared at `count` and parked at
/// its first responder. Its offer is directly declarable, so no drive stands between the restore
/// and the window.
fn weird_window_with(count: IterationCount, prepare: fn(&mut GameState)) -> GameState {
    let mut state = weird_drain_board();
    prepare(&mut state);
    let WaitingFor::LoopShortcut { proposer, .. } = state.waiting_for.clone() else {
        panic!(
            "the weird-drain fixture restores at its offer, got {:?}",
            state.waiting_for
        );
    };
    apply(
        &mut state,
        proposer,
        GameAction::DeclareShortcut {
            count: count.clone(),
            template: None,
        },
    )
    .unwrap_or_else(|error| panic!("declaring {count:?} on the drain dump: {error:?}"));
    let WaitingFor::RespondToShortcut { proposal, .. } = &state.waiting_for else {
        panic!(
            "declaring {count:?} must open a responder window, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(
        proposal.count, count,
        "the window carries the count that was declared"
    );
    state
}

/// The largest `Fixed` count this board's offer will accept, read off the offer itself so no row
/// transcribes a bound.
fn weird_offer_bound() -> u32 {
    let state = weird_drain_board();
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!(
            "the weird-drain fixture restores at its offer, got {:?}",
            state.waiting_for
        );
    };
    schema.deliverable_capacity
}

/// Marauding Blight-Priest's two-player drain, its responder armed, declared at `count` and parked
/// at its responder.
fn priest_window(count: IterationCount) -> GameState {
    priest_window_with(count, arm_responders)
}

/// Marauding Blight-Priest's two-player drain, offered at P1's 19, `prepare`d at its offer,
/// declared at `count` and parked at its responder.
fn priest_window_with(count: IterationCount, prepare: fn(&mut GameState)) -> GameState {
    let (runner, _life, _priest) = reach_2p_blight_priest_drain_offer();
    declared_window(runner, count, prepare)
}

fn declared_window(
    mut runner: engine::game::scenario::GameRunner,
    count: IterationCount,
    prepare: fn(&mut GameState),
) -> GameState {
    prepare(runner.state_mut());
    runner
        .act(GameAction::DeclareShortcut {
            count: count.clone(),
            template: None,
        })
        .unwrap_or_else(|error| panic!("declaring {count:?} on the 2p rig: {error:?}"));
    let state = runner.state().clone();
    let WaitingFor::RespondToShortcut { proposal, .. } = &state.waiting_for else {
        panic!(
            "declaring {count:?} must open a responder window, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(
        proposal.count, count,
        "the window carries the count that was declared"
    );
    state
}

/// CR 733.2b: a place at or past the proposed count names no choice different from what was
/// proposed, so `apply()` refuses it — while the last place in the sequence is answered on the
/// same board, from the state the refusal left behind. That answer rewrites the count, so the
/// seat still queued is polled on the shortened proposal and the ending point lands only once
/// the poll completes.
#[test]
fn a_place_at_the_proposed_count_is_refused_and_the_place_below_it_is_answered() {
    // Professor Dellian Fel's emblem ("Whenever you gain life, target opponent loses that much
    // life.") under Bloodthirsty Conqueror ("Whenever an opponent loses life, you gain that much
    // life.") takes one life from one opponent per repetition, so no seat leaves within the
    // smallest opponent life total and the shortener survives to hold the ending point.
    let board = weird_drain_board();
    let count = board
        .players
        .iter()
        .filter(|p| p.id != P0 && !p.is_eliminated)
        .map(|p| p.life)
        .min()
        .and_then(|life| u32::try_from(life).ok())
        .expect("the drain board seats a living opponent");
    let mut state = weird_window(IterationCount::Fixed(count));
    let (responder, queued) = window(&state);

    let refused = shorten(&mut state, count);
    assert!(
        matches!(refused, Err(EngineError::InvalidAction(_))),
        "place {count} is outside a {count}-repetition proposal: {refused:?}"
    );
    assert_eq!(
        window(&state),
        (responder, queued.clone()),
        "a refused response leaves the poll exactly as it found it"
    );

    shorten(&mut state, count - 1).expect("the last place in the sequence is a legal answer");
    assert_eq!(
        window(&state).0,
        *queued
            .first()
            .expect("a second responder is queued on this board"),
        "CR 733.2b: the shortened proposal is put to the seat still queued behind the shortener"
    );
    assert_eq!(
        admitted_places(&state),
        0..=count - 2,
        "the queued seat answers the SHORTENED count, so its own range ends one below it"
    );

    let (state, (), records) = taken_both_ways(&state, |state| {
        respond(state, ShortcutResponse::Accept).expect("the last seat accepts")
    });
    let [take] = &records[..] else {
        panic!("one take: {records:?}")
    };
    assert_eq!((take.count, take.delivered), (count - 1, count - 1));
    assert!(take.applied > 0, "{take:?}");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: responder },
        "CR 733.2b/c: the shortcut is taken to the place the shortener named, and they hold it"
    );
}

/// The four-seat board the loop actually runs on, at its offer, with the responder's interrupt
/// seeded: Withering Torment created in their hand from the export's own face, and every
/// permanent they control untapped so a `{2}{B}` instant is castable off their own black
/// sources. The spliced board crosses the production decoder before any row drives it.
///
/// Returns the board, the sole living responder, the seeded instant, and Exquisite Blood — the
/// loop edge the instant can actually cut. The sibling edge is the wrong aim, and the row below
/// measures that rather than asserting it here.
fn tenacity_board_with_seeded_interrupt(
    db: &engine::database::card_db::CardDatabase,
) -> (GameState, PlayerId, ObjectId, ObjectId) {
    let mut state = restore_dump(&gunzip_dump(include_bytes!(
        "../fixtures/tenacity_exquisite_blood_4p.json.gz"
    )));
    let WaitingFor::LoopShortcut { proposer, .. } = state.waiting_for else {
        panic!(
            "the tenacity fixture restores at its offer, got {:?}",
            state.waiting_for
        );
    };
    let responder = state
        .players
        .iter()
        .find(|p| p.id != proposer && !p.is_eliminated)
        .map(|p| p.id)
        .expect("one living opponent is seated behind this offer");
    assert!(
        !state.players.iter().any(|p| {
            p.id == responder
                && p.hand.iter().any(|card| {
                    state
                        .objects
                        .get(card)
                        .is_some_and(|o| o.name == "Withering Torment")
                })
        }),
        "reach-guard: the interrupt is SEEDED — the dump's own hand does not already hold it, so \
         the splice below is what makes the cast leg reachable"
    );

    let face = db
        .get_face_by_name("Withering Torment")
        .expect("the seeded interrupt is in the curated fixture database");
    let card_id = CardId(state.next_object_id);
    let torment = create_object(
        &mut state,
        card_id,
        responder,
        face.name.clone(),
        Zone::Hand,
    );
    apply_card_face_to_object(
        state
            .objects
            .get_mut(&torment)
            .expect("the just-created interrupt is in `objects`"),
        face,
    );

    let theirs: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.controller == responder)
        })
        .collect();
    assert!(
        theirs
            .iter()
            .any(|id| state.objects.get(id).is_some_and(|o| o.tapped)),
        "reach-guard: the dump ships this seat's mana tapped, so the untap below is load-bearing"
    );
    for id in &theirs {
        state
            .objects
            .get_mut(id)
            .expect("a battlefield object this seat controls")
            .tapped = false;
    }

    let payload = serde_json::to_value(&state).expect("the spliced board serializes");
    let state: GameState =
        serde_json::from_value::<engine::types::game_state::PersistedGameState>(payload)
            .expect("it decodes through the production restore")
            .into_game_state()
            .expect("persisted test snapshot satisfies the checked restore contract");

    let blood = state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.name == "Exquisite Blood")
        })
        .expect("the loop edge the interrupt can cut is on the battlefield");
    (state, responder, torment, blood)
}

/// CR 733.2b/c end to end, on a real four-seat board: the sole responder names a place, receives
/// the ending point (CR 733.2c), and casts the instant in their hand at it — cutting the loop
/// rather than losing to it.
///
/// The queue is asserted empty first, so the answer reaches consumption in one step and nothing
/// below is attributable to a queued seat. The ending-point leg's discriminator is that the seat
/// holding it is NOT the seat a handback would route to, which a bare `Priority` wait cannot be.
/// The cast is driven through the pipeline rather than asserted around, and the life delta is
/// deliberately not asserted: the loop's pending stack entries resolve alongside the spell.
#[test]
fn the_responder_holds_the_ending_point_its_place_names_and_cuts_the_loop() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let (mut state, responder, torment, blood) = tenacity_board_with_seeded_interrupt(db);
    let WaitingFor::LoopShortcut {
        proposer,
        ref schema,
        ..
    } = state.waiting_for
    else {
        panic!("the seeded board is still at its offer")
    };
    let count = schema.iteration_count.clone();
    apply(
        &mut state,
        proposer,
        GameAction::DeclareShortcut {
            count,
            template: None,
        },
    )
    .expect("the offer's own count is declarable");

    let poll = window(&state);
    assert_eq!(
        poll,
        (responder, vec![]),
        "reach-guard: two of the three non-proposing seats are out of the game, so this answer \
         reaches consumption in one step with no queue to drain"
    );

    shorten(&mut state, 0).expect("the responder names a place this engine drives");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: responder },
        "CR 733.2c: the shortcut is taken to the place they named and they hold its ending point"
    );
    let fallback = state.active_player;
    assert!(
        fallback != responder
            && state
                .players
                .iter()
                .any(|p| p.id == fallback && !p.is_eliminated),
        "the seat a handback would route to is a DIFFERENT living seat, which is what makes the \
         wait above the ending point rather than a handback"
    );

    let mut runner = GameRunner::from_state(state);
    let outcome = runner.cast(torment).target_object(blood).resolve();
    outcome.assert_zone(&[blood], Zone::Graveyard);
    assert!(
        !matches!(outcome.final_waiting_for(), WaitingFor::GameOver { .. }),
        "the responder cut the loop at the ending point they were given, so nobody won: got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "play resumes at a priority window, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::RespondToShortcut { .. } | WaitingFor::LoopShortcut { .. }
        ),
        "the loop is gone, so nothing re-offers it"
    );
}

/// The paired control for the arc's cast leg, one target apart on the same board: aimed at the
/// OTHER loop edge the same spell resolves, the same seat spends the same priority window, and
/// the loop is still there — the engine re-offers it. Enduring Tenacity is an enchantment
/// CREATURE, so the obvious removal destroys it and its own dies-trigger returns it to the
/// battlefield as an enchantment, still carrying the trigger the loop turns on.
///
/// Without this leg the arc row's "nothing re-offers it" could be satisfied by the cast alone.
/// Here the same cast on the same board DOES
/// re-offer, so the arc row's halt is attributable to the edge that was cut.
#[test]
fn the_loop_edge_that_looks_like_the_answer_leaves_the_loop_standing() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let (mut state, _responder, torment, blood) = tenacity_board_with_seeded_interrupt(db);
    let tenacity = state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.name == "Enduring Tenacity")
        })
        .expect("the loop's creature edge is on the battlefield");
    assert!(
        state
            .objects
            .get(&tenacity)
            .is_some_and(|o| o.card_types.core_types.contains(&CoreType::Creature)),
        "reach-guard: this edge is a CREATURE going in, which is what makes it the obvious \
         target for creature removal"
    );

    let WaitingFor::LoopShortcut {
        proposer,
        ref schema,
        ..
    } = state.waiting_for
    else {
        panic!("the seeded board is still at its offer")
    };
    let count = schema.iteration_count.clone();
    apply(
        &mut state,
        proposer,
        GameAction::DeclareShortcut {
            count,
            template: None,
        },
    )
    .expect("the offer's own count is declarable");
    shorten(&mut state, 0).expect("the responder names a place this engine drives");

    let mut runner = GameRunner::from_state(state);
    let outcome = runner.cast(torment).target_object(tenacity).resolve();

    assert_eq!(
        outcome.zone_of(tenacity),
        Zone::Battlefield,
        "positive reach-guard: the spell RESOLVED and destroyed it — its own dies-trigger put it \
         back, so an unchanged zone here is the return and not a fizzle"
    );
    assert!(
        !outcome
            .state()
            .objects
            .get(&tenacity)
            .is_some_and(|o| o.card_types.core_types.contains(&CoreType::Creature)),
        "it came back as an enchantment, which is why creature removal cannot be aimed at it again"
    );
    assert_eq!(
        outcome.zone_of(blood),
        Zone::Battlefield,
        "the edge the arc row cuts is untouched here, so the two rows differ in the aim alone"
    );
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::LoopShortcut { .. } | WaitingFor::RespondToShortcut { .. }
        ),
        "the loop still closes, so the engine offers the shortcut again — got {:?}",
        outcome.final_waiting_for()
    );
}

/// The drain dump's responder window with its count tampered to the budget plus 2 and restored
/// through the production decode. The tamper is `cap + 2`, not `cap + 1`: at `cap + 1` the
/// published range ends at `cap`, so the boundary member `cap + 1` would be outside it.
fn restored_over_cap_window() -> GameState {
    let cap = ShortcutDecisionSchema::default().deliverable_capacity;
    let mut state = weird_window(IterationCount::Fixed(weird_offer_bound()));
    let WaitingFor::RespondToShortcut { proposal, .. } = &mut state.waiting_for else {
        panic!("declaring on the drain dump opens a responder window")
    };
    proposal.count = IterationCount::Fixed(cap + 2);
    let payload = serde_json::to_value(&state).expect("the tampered board serializes");
    let state: GameState =
        serde_json::from_value::<engine::types::game_state::PersistedGameState>(payload)
            .expect("it decodes through the production restore")
            .into_game_state()
            .expect("persisted test snapshot satisfies the checked restore contract");
    let WaitingFor::RespondToShortcut { proposal, .. } = &state.waiting_for else {
        panic!("the restore keeps the responder window")
    };
    assert_eq!(
        proposal.count,
        IterationCount::Fixed(cap + 2),
        "the tampered count survives the decode, so no scrubber can be doing the refusing"
    );
    state
}

/// The class boundary on a RESTORED proposal carrying an over-cap `Fixed` count — the ingress the
/// declare firewall never saw. CR 733.2b publishes every place below that count, and the seam
/// refuses exactly the ones the drive cannot take: the boundary member one above the global
/// budget, and a place INSIDE the budget but above the CR 704.5a ceiling this board re-derives.
/// The place that rewrites the count to a drivable one is ADMITTED and drives, which is what
/// separates a guard reading the place a responder named from one reading the proposal's count.
///
/// Reds under keying the guard on `proposal.count` (the admitted leg goes red — the proposal's
/// own count is over-cap, so every place on it would be refused) and under dropping the ceiling
/// disjunct from the predicate (the middle leg goes red).
#[test]
fn a_restored_over_cap_proposal_refuses_what_it_cannot_drive_and_admits_the_repairing_place() {
    let cap = ShortcutDecisionSchema::default().deliverable_capacity;
    let tampered = restored_over_cap_window;

    let places = admitted_places(&tampered());
    assert_eq!(
        places,
        0..=cap + 1,
        "CR 733.2b: the restored proposal publishes every place below its own count"
    );
    // Inside the budget, and above the ceiling this board's per-cycle charge re-derives: the
    // victim seat cannot survive this many repetitions.
    let above_ceiling = 100u32;
    let admitted_place = 9u32;
    assert!(
        places.contains(&(cap + 1)) && cap + 1 > cap,
        "reach-guard: the first place is published AND above the budget, so it is the budget \
         disjunct at its boundary member"
    );
    assert!(
        places.contains(&above_ceiling) && above_ceiling <= cap,
        "reach-guard: the second place is published and INSIDE the budget, so refusing it is the \
         re-derived CR 704.5a ceiling's doing and not the budget's"
    );
    assert!(
        places.contains(&admitted_place) && admitted_place <= cap,
        "reach-guard: the third place is published and inside the budget"
    );

    for place in [cap + 1, above_ceiling] {
        let mut state = tampered();
        let poll = window(&state);
        let before: Vec<i32> = state.players.iter().map(|p| p.life).collect();
        let refused = shorten(&mut state, place);
        assert!(
            matches!(refused, Err(EngineError::InvalidAction(_))),
            "place {place} is one this engine will not drive: {refused:?}"
        );
        assert_eq!(
            window(&state),
            poll,
            "place {place}: the refusal leaves the poll exactly as it found it"
        );
        assert_eq!(
            state.players.iter().map(|p| p.life).collect::<Vec<_>>(),
            before,
            "place {place}: not one repetition commits"
        );
    }

    // The magnitude of one repetition, driven on this same board rather than transcribed.
    let charge = {
        let mut one = tampered();
        let before: Vec<i32> = one.players.iter().map(|p| p.life).collect();
        shorten(&mut one, 1).expect("one repetition is inside both ceilings");
        respond(&mut one, ShortcutResponse::Accept).expect("the queued seat accepts");
        one.players
            .iter()
            .map(|p| p.life)
            .zip(before)
            .map(|(after, before)| after - before)
            .collect::<Vec<_>>()
    };
    assert!(
        charge.iter().any(|delta| *delta != 0),
        "reach-guard: one repetition of this loop must move a life total, got {charge:?}"
    );

    let mut state = tampered();
    let (shortener, queued) = window(&state);
    let next = *queued
        .first()
        .expect("a second responder is queued on this board");
    let before: Vec<i32> = state.players.iter().map(|p| p.life).collect();
    shorten(&mut state, admitted_place)
        .expect("an in-budget, in-ceiling place REPAIRS the restored count and is admitted");
    assert_eq!(
        window(&state).0,
        next,
        "CR 733.2b: the shortened proposal is put to the seat still queued"
    );
    let (state, (), records) = taken_both_ways(&state, |state| {
        respond(state, ShortcutResponse::Accept).expect("the last seat accepts")
    });
    let [take] = &records[..] else {
        panic!("one take: {records:?}")
    };
    assert_eq!(
        (take.count, take.delivered),
        (admitted_place, admitted_place)
    );
    assert!(take.applied > 0, "{take:?}");
    assert_eq!(
        state
            .players
            .iter()
            .map(|p| p.life)
            .zip(before)
            .map(|(after, before)| after - before)
            .collect::<Vec<_>>(),
        charge
            .iter()
            .map(|delta| delta * admitted_place as i32)
            .collect::<Vec<_>>(),
        "CR 733.2c: the named number of repetitions commit, measured against one of them on this \
         same board"
    );
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: shortener },
        "the drive reached the place they named, so the shortener holds the ending point"
    );
}

/// Where the seam's extraction stops, pinned by TAKING the answer. An `Err` that leaves the
/// window intact is sound only for a condition the responder's own next answer can change; a
/// foreign-owner template is not one, so refusing it there would wedge the seat instead of
/// refusing the answer. The seam therefore answers, the poll drains, and CONSUMPTION refuses on
/// the disjunct the extraction left behind — which is also what proves that guard did not become
/// unreachable.
///
/// The matched control is the same board ONE FIELD apart: with the owner untampered the same
/// place drives and the ending point lands on the shortener. Without it the tampered leg's
/// no-delta observation is satisfied by a fixture that never reached the guard.
///
/// Reds under widening the extraction past the count arm — lift the `template.owner` disjunct to
/// the responder's seam too and the `Ok` assertion fails, the responder refused for a fact no
/// answer of theirs can change.
#[test]
fn a_foreign_owner_template_is_answered_at_the_seam_and_refused_at_consumption() {
    let place = 1u32;
    let board = |tamper: bool| {
        let mut state = weird_window(IterationCount::Fixed(weird_offer_bound()));
        let WaitingFor::RespondToShortcut { proposal, .. } = &state.waiting_for else {
            panic!("declaring on the drain dump opens a responder window")
        };
        let proposer = proposal.proposer;
        assert_eq!(
            proposal.template.as_ref().map(|t| t.owner),
            Some(proposer),
            "reach-guard: a `template: None` declaration resolves to the offer's OWN \
             engine-issued one, so the tamper below is a single field off an honest board"
        );
        if tamper {
            let foreign = state
                .players
                .iter()
                .map(|p| p.id)
                .find(|id| *id != proposer)
                .expect("another seat is at the table");
            let WaitingFor::RespondToShortcut { proposal, .. } = &mut state.waiting_for else {
                unreachable!("the window was just destructured")
            };
            proposal
                .template
                .as_mut()
                .expect("the template just read")
                .owner = foreign;
        }
        let payload = serde_json::to_value(&state).expect("the board serializes");
        serde_json::from_value::<engine::types::game_state::PersistedGameState>(payload)
            .expect("it decodes through the production restore")
            .into_game_state()
            .expect("persisted test snapshot satisfies the checked restore contract")
    };

    for tamper in [false, true] {
        let mut state: GameState = board(tamper);
        let (shortener, _) = window(&state);
        let fallback = state.active_player;
        let before: Vec<i32> = state.players.iter().map(|p| p.life).collect();

        shorten(&mut state, place).unwrap_or_else(|error| {
            panic!(
                "tampered={tamper}: the seam takes an in-budget place whatever the template \
                 says: {error:?}"
            )
        });
        while matches!(state.waiting_for, WaitingFor::RespondToShortcut { .. }) {
            respond(&mut state, ShortcutResponse::Accept).expect("each queued seat accepts");
        }
        let after: Vec<i32> = state.players.iter().map(|p| p.life).collect();

        if tamper {
            assert_eq!(
                after, before,
                "consumption refuses the foreign-owner template, so not one repetition commits"
            );
            assert_eq!(
                state.waiting_for,
                WaitingFor::Priority { player: fallback },
                "the fail-closed handback routes to a living seat, NOT to the shortener \
                 {shortener:?} — no ending point was reached"
            );
            assert_ne!(
                fallback, shortener,
                "reach-guard: the handback seat and the shortener are different seats, so the \
                 assertion above discriminates"
            );
        } else {
            assert_ne!(
                after, before,
                "matched control: one field apart the same place DRIVES, without which the \
                 no-delta observation above is satisfied by a board that never reached the guard"
            );
            assert_eq!(
                state.waiting_for,
                WaitingFor::Priority { player: shortener },
                "the drive reached the named place, so the shortener holds the ending point"
            );
        }
    }
}

/// The member the class must refuse, reached the way the engine reaches one: the handler floors
/// nothing at zero, so a `Fixed(0)` declaration mints a proposal and polls on it. A
/// zero-repetition proposal offers nothing to diverge from, so it admits no place at all — while
/// `Accept` still answers, which is what proves the refusal is scoped to the shortening response
/// and did not swallow the reply path.
#[test]
fn a_zero_count_proposal_admits_no_place_while_accept_still_answers() {
    let mut state = weird_window(IterationCount::Fixed(0));
    let (responder, queued) = window(&state);
    let next = *queued.first().expect("two seats are polled on this board");
    assert!(
        admitted_places(&state).is_empty(),
        "a zero-count proposal admits no place"
    );

    for place in [0u32, 1] {
        let refused = shorten(&mut state, place);
        assert!(
            matches!(refused, Err(EngineError::InvalidAction(_))),
            "place {place} on a zero-count proposal: {refused:?}"
        );
        assert_eq!(
            window(&state),
            (responder, queued.clone()),
            "the window survives the refusal of place {place}"
        );
    }

    respond(&mut state, ShortcutResponse::Accept).expect("Accept answers a zero-count proposal");
    assert_eq!(
        window(&state).0,
        next,
        "CR 733.2b: accepting advances the poll to the queued seat"
    );
    respond(&mut state, ShortcutResponse::Accept).expect("the last seat accepts");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "CR 733.2c: the last acceptance takes the shortcut and lands on a priority point, got {:?}",
        state.waiting_for
    );
}

/// The engine-driven seat at a window whose range is empty. The reducer filter drops the issued
/// `Shorten`, which names a place the proposal admits nowhere, and leaves the `Accept` the reducer
/// takes. The guard is the same rig at a count whose range does hold a place, where the issued
/// `Shorten` survives beside the `Accept` — so a builder that issued only `Accept` could not
/// satisfy the row.
#[test]
fn the_engine_driven_seat_can_answer_a_window_whose_range_is_empty() {
    let mut state = priest_window(IterationCount::Fixed(0));
    assert!(
        admitted_places(&state).is_empty(),
        "reach-guard: this window's proposal admits no place"
    );
    let (responder, _) = window(&state);
    let candidates = legal_actions(&state);
    assert_eq!(
        candidates,
        vec![GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept
        }],
        "the polled seat holds only the Accept against an empty range"
    );
    apply(&mut state, responder, candidates[0].clone())
        .expect("the generated candidate must be one the reducer accepts");

    let mut guard = priest_window(IterationCount::Fixed(2));
    assert_eq!(
        admitted_places(&guard),
        0..=1,
        "reach-guard: a two-repetition proposal admits places 0 and 1"
    );
    let (guard_responder, _) = window(&guard);
    let guard_candidates = legal_actions(&guard);
    let issued = GameAction::RespondToShortcut {
        response: ShortcutResponse::Shorten {
            at_iteration: AI_SHORTEN_PLACE,
        },
    };
    assert_eq!(
        guard_candidates,
        vec![
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept
            },
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Shorten { at_iteration: 0 }
            },
            issued.clone(),
        ],
        "reach-guard: on a range that holds a place this seat, seated there with Relic of \
         Progenitus to activate, keeps the issued Shortens"
    );
    apply(&mut guard, guard_responder, issued)
        .expect("the named place is legal on the proposal that admits it");
}

/// Place 0 is in range on every proposal whose range holds a place at all — `Fixed(n >= 1)` —
/// which is the place every emitter that names a constant one emits. `Fixed(1)`
/// carries the boundary: there 0 is simultaneously the only legal place and the last one. The
/// zero count is the complementary class, and the row above owns it.
#[test]
fn place_zero_is_answered_on_every_proposal_whose_range_holds_a_place() {
    let bounded = IterationCount::Fixed(weird_offer_bound());
    for mut state in [
        weird_window(bounded),
        priest_window(IterationCount::Fixed(1)),
        priest_window(IterationCount::Fixed(19)),
    ] {
        let (responder, _) = window(&state);
        let places = admitted_places(&state);
        shorten(&mut state, 0)
            .unwrap_or_else(|error| panic!("place 0 against {places:?}: {error:?}"));
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority { player: responder },
            "CR 733.2c: the shortening responder receives priority"
        );
    }
}

/// CR 724.5 + CR 724.5a + CR 733.2c: P0 makes the loop responder's decisions,
/// but P1 still owns the priority window and pays for its Lightning Bolt.
#[test]
fn a_controlled_loop_responder_can_shorten_and_cast_its_bolt() {
    use engine::game::scenario::P1;
    use engine::types::ability::TargetRef;
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    let (mut runner, _, _) = reach_2p_blight_priest_drain_offer();
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(2),
            template: None,
        })
        .expect("P0 declares the drain loop");
    let state = runner.state_mut();
    assert_eq!(window(state), (P1, vec![]));

    // Seed an ongoing turn-control window at place zero: no recorded loop
    // cycle will run before P1 gets priority. Bolt is P1's only available cast.
    state.active_player = P1;
    state.turn_decision_controller = Some(P0);
    let bolt = state.players[1].hand[0];
    // The fixture's Bolt carries no cost; give it the printed {R} so casting
    // it has to spend P1's mana.
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    };
    let card = state.objects.get_mut(&bolt).expect("P1's Lightning Bolt");
    card.base_mana_cost = cost.clone();
    card.mana_cost = cost;
    let mountain = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].controller == P1)
        .expect("P1's Mountain");
    state.objects.get_mut(&mountain).unwrap().tapped = true;
    state
        .add_mana_to_pool(P1, ManaUnit::new(ManaType::Red, mountain, false, vec![]))
        .expect("P1 gets one red mana");
    let waiting = state.waiting_for.clone();
    engine::game::public_state::sync_waiting_for(state, &waiting);
    engine::game::public_state::bump_state_revision(state);

    apply(
        state,
        P0,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Shorten { at_iteration: 0 },
        },
    )
    .expect("P0 can name the place where P1 can cast its Bolt");
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    assert!(apply(state, P0, GameAction::PassPriority).is_err());
    let (actions, _, _) = engine::ai_support::legal_actions_for_viewer(state, P0);
    let cast = actions
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt)
        })
        .expect("P0 is offered P1's Bolt");
    apply(state, P0, cast).expect("P0 casts P1's Bolt");
    apply(
        state,
        P0,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        },
    )
    .expect("P0 targets themself for P1");
    assert_eq!(state.players[1].mana_pool.total(), 0);
    let spell = state.stack.last().expect("the Bolt is on the stack");
    assert_eq!(spell.source_id, bolt);
    assert_eq!(spell.controller, P1);
    apply(state, P0, GameAction::PassPriority).expect("P0 can pass for P1 after the Bolt");
}

/// The `[min, max]` the interaction layer publishes to the seat it is polling.
fn published_ends(state: &GameState) -> (u32, u32) {
    let (responder, _) = window(state);
    let filtered = filter_state_for_viewer(state, responder);
    derive_viewer_interaction(state, &filtered, responder)
        .opportunities
        .iter()
        .find_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::Schema {
                spec:
                    InteractionResponseSpec::ShortcutReply {
                        min_iteration,
                        max_iteration,
                        ..
                    },
                ..
            } => Some((*min_iteration, *max_iteration)),
            _ => None,
        })
        .expect("the responder window publishes a shortcut-reply opportunity")
}

/// Does the interaction layer let this seat submit this place?
fn interaction_admits(state: &GameState, at_iteration: u32) -> bool {
    let (responder, _) = window(state);
    let filtered = filter_state_for_viewer(state, responder);
    let interaction_id = derive_viewer_interaction(state, &filtered, responder)
        .opportunities
        .iter()
        .find(|opportunity| {
            matches!(
                &opportunity.response,
                InteractionOpportunityResponse::Schema {
                    spec: InteractionResponseSpec::ShortcutReply { .. },
                    ..
                }
            )
        })
        .map(|opportunity| opportunity.interaction_id.clone())
        .expect("the responder window publishes a shortcut-reply opportunity");
    resolve_interaction_response(
        state,
        responder,
        &InteractionSubmission {
            interaction_id,
            response: InteractionResponse::ShortcutReply {
                reply: InteractionShortcutReply::Shorten { at_iteration },
            },
        },
    )
    .is_ok()
}

/// The line between a range the responder is SHOWN and a range `apply()` honors is drivability:
/// the projection publishes the proposal's own two ends on every shape, and the reducer refuses
/// every place this engine will not drive. Being above the budget is one way to be undrivable —
/// a board whose per-cycle charge re-derives a lower CR 704.5a ceiling refuses places well
/// inside it — and it is the only one the places probed here meet, so this row's boards part at
/// the budget. Reds if either layer derives its ends a second time — the empty range is the leg
/// that catches it, since a second derivation of it publishes `[0, 0]` and admits a place the
/// reducer refuses.
///
/// ABOVE the budget the two layers deliberately DISAGREE: the projection still admits, and the
/// reducer alone refuses. That is how a responder is TOLD rather than pre-refused by their own
/// client, which would be a second derivation of the same bound in a layer that cannot see the
/// board. CR 733.2b's published range keeps both its ends; the budget is the engine's and is not
/// published as one.
///
/// At or below the budget the reducer also refuses a published place where the responder has no
/// game choice but passing (CR 733.2b), with that typed reason; each board is probed with its
/// responders armed and bare, so both the agreement and that refusal are reached.
///
/// The at-or-below partition keeps its own counting reach-guard — a dead projection and a
/// blanket refusal both fail it — and above the budget a restored over-cap proposal's place
/// `cap + 1` must be published, so routing the submission gate through the same predicate fires.
///
/// A proposal with no counted take publishes and honors the current place alone.
#[test]
fn the_published_range_and_the_reducer_agree_below_the_budget_and_part_above_it() {
    let bound = weird_offer_bound();
    let cap = ShortcutDecisionSchema::default().deliverable_capacity;
    let mut admitted = 0usize;
    let mut refused = 0usize;
    let mut no_choice = 0usize;
    let mut takes = Vec::new();
    let bare: fn(&mut GameState) = |_| {};
    let counters = engine::game::perf_counters::period_batch_counters();

    for mut state in [arm_responders, bare].into_iter().flat_map(|prepare| {
        [
            weird_window_with(IterationCount::Fixed(0), prepare),
            weird_window_with(IterationCount::Fixed(bound), prepare),
            priest_window_with(IterationCount::Fixed(1), prepare),
            priest_window_with(IterationCount::Fixed(19), prepare),
        ]
    }) {
        bind_interaction_authority(&mut state, InteractionSessionId("shortening".to_string()))
            .expect("the responder window binds interaction authority");
        let places = admitted_places(&state);
        assert_eq!(
            published_ends(&state),
            (*places.start(), *places.end()),
            "the projection publishes the proposal's own ends for {places:?}"
        );

        let probes = [
            places.start().saturating_sub(1),
            *places.start(),
            places.end().saturating_sub(1),
            *places.end(),
            places.end().saturating_add(1),
        ];
        for place in probes {
            let (_, reply, records) = taken_both_ways(&state, |board| shorten(board, place));
            takes.extend(records);
            let honored = reply.is_ok();
            let published = interaction_admits(&state, place);
            if place <= cap {
                match (published, reply) {
                    (true, Ok(())) => admitted += 1,
                    (false, Err(_)) => refused += 1,
                    (true, Err(EngineError::InvalidAction(reason)))
                        if reason.ends_with(ShortenRefusal::NoDifferentChoice.reason()) =>
                    {
                        no_choice += 1
                    }
                    (published, reply) => panic!(
                        "the two layers disagree on place {place} against {places:?}: published \
                         {published}, reducer {reply:?}"
                    ),
                }
            } else {
                assert!(
                    published,
                    "place {place} is inside the proposal's own range {places:?}, so the \
                     projection publishes it rather than pre-refusing on a budget it cannot see"
                );
                assert!(
                    !honored,
                    "place {place} is above the budget this engine drives, so the reducer alone \
                     refuses it — which is how the responder is told"
                );
            }
        }
    }

    // No live proposal's range reaches past the budget; a restored over-cap one does.
    let mut over = restored_over_cap_window();
    bind_interaction_authority(&mut over, InteractionSessionId("shortening".to_string()))
        .expect("the responder window binds interaction authority");
    assert!(
        interaction_admits(&over, cap + 1) && shorten(&mut over.clone(), cap + 1).is_err(),
        "place {} is published above the budget and refused by the reducer alone",
        cap + 1
    );

    assert!(
        admitted > 0 && refused > 0,
        "reach-guard on the agreeing partition itself: {admitted} admitted and {refused} refused \
         at or below the budget, so neither a dead projection nor a blanket refusal can satisfy \
         the agreement"
    );
    assert!(
        no_choice > 0,
        "reach-guard on the no-choice refusal: no published place was refused for a responder \
         with nothing but a pass"
    );
    // CR 733.2c: each long take adopts the frame its shortener's run performed, and the runs
    // applied stretches in closed form.
    let long: Vec<_> = takes.iter().filter(|take| take.count > 3).collect();
    assert!(
        !long.is_empty()
            && long.iter().all(|take| {
                (take.delivered, take.applied, take.cycles.len()) == (take.count, 0, 0)
            }),
        "every take long enough to hold a stretch adopts its run's frame: {long:?}"
    );
    assert!(
        engine::game::perf_counters::period_batch_counters()
            .since(counters)
            .applied
            > 0
    );

    let Some(mut state) = crate::mandatory_loop_draws::two_targets_without_end_window() else {
        return;
    };
    bind_interaction_authority(&mut state, InteractionSessionId("shortening".to_string()))
        .expect("the responder window binds interaction authority");
    assert!(
        !crate::mandatory_loop_draws::counted_take(&state).is_performs(),
        "reach-guard: the proposal carries no counted take"
    );
    assert_eq!(published_ends(&state), (0, 0));
    for place in [0, 1, 2] {
        let mut board = state.clone();
        let honored = shorten(&mut board, place).is_ok();
        assert_eq!(honored, place == 0, "the reducer honors place {place}");
        assert_eq!(
            interaction_admits(&state, place),
            honored,
            "the two layers disagree on place {place}"
        );
    }
}

/// One proposal, two responders queued behind it: the refusal binds to the proposal, not to
/// whoever is answering, so it must leave the poll untouched — against an `Accept` on the same
/// board, which does advance it.
#[test]
fn a_refusal_does_not_advance_the_poll() {
    let count = weird_offer_bound();
    let mut refusal_board = weird_window(IterationCount::Fixed(count));
    let before = window(&refusal_board);
    assert!(
        !before.1.is_empty(),
        "reach-guard: this board queues a second responder behind the one being polled"
    );

    assert!(
        shorten(&mut refusal_board, count).is_err(),
        "place {count} is outside a {count}-repetition proposal"
    );
    assert_eq!(
        window(&refusal_board),
        before,
        "the refused response advanced neither the acting responder nor the queue"
    );

    let mut accept_board = weird_window(IterationCount::Fixed(count));
    respond(&mut accept_board, ShortcutResponse::Accept).expect("Accept answers");
    assert_ne!(
        window(&accept_board).0,
        before.0,
        "positive control: an answered response does advance the poll on this same board"
    );
}

/// Every seat's board state, keyed by seat — the axes a drain period can move, plus the object
/// identities a materialization would mint. Read off the state rather than transcribed, so a row
/// comparing two runs compares what the engine produced on both.
fn board_by_seat(state: &GameState) -> Vec<(PlayerId, i32, usize, usize, usize, Vec<ObjectId>)> {
    state
        .players
        .iter()
        .map(|p| {
            let controlled: Vec<ObjectId> = state
                .battlefield
                .iter()
                .filter(|id| state.objects.get(id).is_some_and(|o| o.controller == p.id))
                .copied()
                .collect();
            (
                p.id,
                p.life,
                p.hand.len(),
                p.library.len(),
                p.graveyard.len(),
                controlled,
            )
        })
        .collect()
}

/// Submit the response the window is polling for and keep the events it produced.
fn respond_with_events(
    state: &mut GameState,
    response: ShortcutResponse,
) -> Vec<engine::types::events::GameEvent> {
    let (player, _) = window(state);
    apply(state, player, GameAction::RespondToShortcut { response })
        .expect("the response is one the reducer takes")
        .events
}

/// Drain the rest of the poll with `Accept`, returning the events of the call that took the
/// shortcut — the last one, which is the only one that can materialize anything.
fn accept_out(state: &mut GameState) -> Vec<engine::types::events::GameEvent> {
    let mut last = Vec::new();
    while matches!(state.waiting_for, WaitingFor::RespondToShortcut { .. }) {
        last = respond_with_events(state, ShortcutResponse::Accept);
    }
    last
}

/// L3 PREFIX CONSENT under partial materialization (CR 733.2b/c): declaring a count and
/// shortening it to `k` reaches the board — and the event sequence — that declaring `k` outright
/// reaches. The seam is the count rewrite plus the drive it hands an unchanged materializer, or the
/// frame the shortener's run performed when the window's last responder shortens and its run
/// reached `k` with no seat leaving (CR 733.2c).
///
/// Reds if the taking materializes the ORIGINAL count or one cycle too many, and reds on the
/// event leg if `k` copies of the per-cycle delta are ever batched into one lump instead of
/// driven. The reach-guard is that both runs MOVED from the offer board: without it two no-ops
/// compare equal. `waiting_for` is deliberately not compared — the two runs end at different
/// seats by the rule the ending-point rows own, and that is not this row's claim.
#[test]
fn shortening_to_a_place_reaches_the_board_declaring_it_outright_reaches() {
    let bound = weird_offer_bound();
    // As the row above derives it: no seat leaves within the smallest opponent life total.
    let m = weird_drain_board()
        .players
        .iter()
        .filter(|p| p.id != P0 && !p.is_eliminated)
        .map(|p| p.life)
        .min()
        .and_then(|life| u32::try_from(life).ok())
        .expect("the drain board seats a living opponent");
    for k in [1u32, m - 1, bound - 1] {
        let at_offer = board_by_seat(&weird_window(IterationCount::Fixed(k)));

        let mut declared = weird_window(IterationCount::Fixed(k));
        let declared_events = accept_out(&mut declared);
        if k > 1 {
            let take = engine::game::perf_counters::take_cost_records()
                .pop()
                .expect("the declared take is recorded");
            assert!(take.applied > 0, "reach at k={k}: {take:?}");
            let mut performed = weird_window(IterationCount::Fixed(k));
            let performed_events = {
                let _every = engine::game::period_batch::PerformEveryRepetition::enter();
                accept_out(&mut performed)
            };
            assert_eq!(
                engine::analysis::repetition_delta::repetition_state_diff(&declared, &performed),
                vec![],
                "CR 733.1b at k={k}: the applied take reaches the performed one"
            );
            assert_eq!(declared_events, performed_events, "k={k}");
        }

        let mut shortened = weird_window(IterationCount::Fixed(bound));
        while !window(&shortened).1.is_empty() {
            respond_with_events(&mut shortened, ShortcutResponse::Accept);
        }
        let counters = engine::game::perf_counters::period_batch_counters();
        let shortened_events = respond_with_events(
            &mut shortened,
            ShortcutResponse::Shorten { at_iteration: k },
        );
        let applied = engine::game::perf_counters::period_batch_counters()
            .since(counters)
            .applied;
        let take = engine::game::perf_counters::take_cost_records()
            .pop()
            .expect("the shortened take is recorded");
        if k == bound - 1 {
            // The run sees a seat leave on the way, so the take performs.
            assert!(
                take.count == k && take.applied > 0,
                "reach at k={k}: {take:?}"
            );
        } else {
            assert_eq!(
                (take.count, take.delivered, take.applied),
                (k, k, 0),
                "k={k}: the take adopts its run's frame"
            );
            assert!(take.cycles.is_empty(), "k={k}: {take:?}");
            assert!(k == 1 || applied > 0, "k={k}: the run batched");
        }

        assert_ne!(
            board_by_seat(&declared),
            at_offer,
            "reach-guard at k={k}: the declared-{k} run must have MOVED from the offer board, or \
             two no-ops compare equal"
        );
        assert_eq!(
            board_by_seat(&shortened),
            board_by_seat(&declared),
            "CR 733.2c at k={k}: shortening to {k} advances to the same place declaring {k} does"
        );
        assert_eq!(
            format!("{shortened_events:?}"),
            format!("{declared_events:?}"),
            "CR 733.2c at k={k}: the same choices were taken, so the same events were produced — \
             a batched lump would collapse {k} periods into one"
        );
    }
}

/// L5 THIRD-PARTY INVARIANCE under partial materialization (CR 733.2b/c): two shortening lengths
/// leave the seat this period neither charges nor credits identical on every axis, while the
/// proposer's and the victim's lives differ by exactly the length difference times the period's
/// own charge — read off a one-cycle run of this same board rather than transcribed.
///
/// Reds if the drain is driven at the priority seat instead of the pinned one, or if the pin's
/// per-iteration re-resolution is skipped. The two runs are required to DIFFER on the proposer
/// and the victim, or the invariance is satisfied by a board that never moved.
#[test]
fn a_bystander_seat_is_untouched_by_the_length_a_responder_names() {
    let bound = weird_offer_bound();
    let (j, k) = (1u32, 4u32);

    let charge = {
        let mut one = weird_window(IterationCount::Fixed(bound));
        let before = board_by_seat(&one);
        respond_with_events(&mut one, ShortcutResponse::Shorten { at_iteration: 1 });
        accept_out(&mut one);
        let after = board_by_seat(&one);
        before
            .iter()
            .zip(after.iter())
            .map(|(b, a)| (b.0, a.1 - b.1))
            .collect::<Vec<_>>()
    };
    assert!(
        charge.iter().any(|(_, delta)| *delta != 0),
        "reach-guard: one cycle of this loop must move SOME seat's life, got {charge:?}"
    );

    let run = |place: u32| {
        let mut state = weird_window(IterationCount::Fixed(bound));
        respond_with_events(
            &mut state,
            ShortcutResponse::Shorten {
                at_iteration: place,
            },
        );
        accept_out(&mut state);
        board_by_seat(&state)
    };
    let short = run(j);
    let long = run(k);

    for ((seat, per_cycle), (short_row, long_row)) in
        charge.iter().zip(short.iter().zip(long.iter()))
    {
        assert_eq!((*seat, short_row.0, long_row.0), (*seat, *seat, *seat));
        if *per_cycle == 0 {
            assert_eq!(
                short_row, long_row,
                "seat {seat:?} is neither charged nor credited by this period, so the length the \
                 responder named must not reach it on ANY axis"
            );
        } else {
            assert_eq!(
                long_row.1 - short_row.1,
                per_cycle * (k as i32 - j as i32),
                "seat {seat:?} moves by exactly the extra cycles times this loop's own charge"
            );
        }
    }
    assert!(
        charge.iter().filter(|(_, delta)| *delta != 0).count() >= 2,
        "reach-guard: the two runs must differ on the proposer AND the victim, or the invariance \
         above is asserted over a board that never moved; charge={charge:?}"
    );
}

/// CR 733.2c: a place of ZERO rewrites the proposal to one that admits no place, so the shortcut
/// is taken at once — nothing is performed, nobody else is polled, and the shortener holds the
/// ending point. Its pair is the same board at a NON-ZERO place, where the poll advances to the
/// next living opponent instead. Neither leg ships alone: the non-zero leg is what reds at base,
/// where the same response moves no board and hands its responder a window.
///
/// The non-empty queue assertion is the zero leg's guard — without it the leg passes on a queue
/// that had nowhere to advance. The zero leg reds under its own restoration: let the zero case
/// fall through to the poll advance and the queued opponent is prompted.
#[test]
fn a_zero_place_takes_the_empty_shortcut_while_a_named_place_polls_on() {
    let bound = weird_offer_bound();

    let mut zero = weird_window(IterationCount::Fixed(bound));
    let (shortener, queued) = window(&zero);
    assert!(
        !queued.is_empty(),
        "reach-guard: a seat is still queued, so eliding the poll is a real decision"
    );
    let before = board_by_seat(&zero);
    respond_with_events(&mut zero, ShortcutResponse::Shorten { at_iteration: 0 });
    assert_eq!(
        board_by_seat(&zero),
        before,
        "CR 733.2c: arriving at the zero place means performing no iteration"
    );
    assert_eq!(
        zero.waiting_for,
        WaitingFor::Priority { player: shortener },
        "the empty shortcut is taken and its ending point is the shortener's, never a further \
         responder window"
    );

    let mut named = weird_window(IterationCount::Fixed(bound));
    let (named_shortener, named_queued) = window(&named);
    let next = *named_queued.first().expect("a second responder is queued");
    respond_with_events(&mut named, ShortcutResponse::Shorten { at_iteration: 2 });
    assert_eq!(
        window(&named).0,
        next,
        "CR 733.2b: a named place advances the poll to the next living opponent"
    );
    accept_out(&mut named);
    assert_ne!(
        board_by_seat(&named),
        before,
        "the named place drives the cycles the zero place did not — which is what makes the zero \
         leg's unchanged board a statement about the count and not about the fixture"
    );
    assert_eq!(
        named.waiting_for,
        WaitingFor::Priority {
            player: named_shortener
        },
        "once the poll completes, the shortener holds the ending point"
    );
}

/// The colorless mana floating in `player`'s pool.
fn colorless(state: &GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| {
            p.mana_pool
                .count_color(engine::types::mana::ManaType::Colorless)
        })
        .unwrap_or(0)
}

const RELIC: &str = "Relic of Progenitus";

/// The mana engine, the `cards` placed on its responder's battlefield at the offer, declared at
/// `count`.
fn mana_engine_window(
    db: &engine::database::card_db::CardDatabase,
    count: u32,
    cards: &[&str],
) -> GameState {
    mana_engine_window_with(db, count, cards, |_| {})
}

/// [`mana_engine_window`] over a board `prepare`d before the engine is driven.
fn mana_engine_window_with(
    db: &engine::database::card_db::CardDatabase,
    count: u32,
    cards: &[&str],
    prepare: impl FnOnce(&mut GameState),
) -> GameState {
    use crate::loop_shortcut_mana_engine as rig;
    let mut engine_rig = rig::setup(true, LoopDetectionMode::Interactive, db);
    prepare(engine_rig.runner.state_mut());
    let mana = rig::mana_ability_index(engine_rig.runner.state(), engine_rig.basalt)
        .expect("Basalt publishes its mana ability");
    let untap = rig::untap_ability_index(engine_rig.runner.state(), engine_rig.basalt)
        .expect("Basalt publishes its untap ability");
    rig::drive_one_period(&mut engine_rig, mana, untap);
    // CR 117.3b: on the responder's turn the untap's resolution gives it priority, and its pass
    // reaches the offer.
    if engine_rig.runner.state().active_player == PlayerId(1) {
        engine_rig
            .runner
            .act(GameAction::PassPriority)
            .expect("P1 passes");
    }
    assert!(
        matches!(
            engine_rig.runner.state().waiting_for,
            WaitingFor::LoopShortcut { .. }
        ),
        "reach-guard: the mana engine must OFFER before a response can be tested, got {:?}",
        engine_rig.runner.state().waiting_for
    );
    for name in cards {
        crate::play_trace::place(engine_rig.runner.state_mut(), PlayerId(1), name, db);
    }
    engine_rig
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        })
        .expect("the proposer declares");
    engine_rig.runner.state().clone()
}

/// The mana engine's own per-period charge, driven on a detector-`Off` rig of the same shape so
/// no row transcribes it and no offer interferes with the measurement.
fn mana_period_charge(db: &engine::database::card_db::CardDatabase) -> usize {
    use crate::loop_shortcut_mana_engine as rig;
    let mut off = rig::setup(true, LoopDetectionMode::Off, db);
    let mana = rig::mana_ability_index(off.runner.state(), off.basalt).expect("mana ability");
    let untap = rig::untap_ability_index(off.runner.state(), off.basalt).expect("untap ability");
    let before = colorless(off.runner.state(), P0);
    rig::drive_one_period(&mut off, mana, untap);
    let charge = colorless(off.runner.state(), P0) - before;
    assert!(
        charge > 0,
        "reach-guard: one period of this engine must add mana, or every leg below is vacuous"
    );
    charge
}

/// CR 733.2c + CR 106.4: the accepted proposal of five performs its five periods and marks the
/// Mana axis; a shortened one performs the named number of periods and marks nothing. The 2k leg
/// separates performing the named number of periods from performing one.
#[test]
fn a_shortened_mana_engine_is_performed_while_an_accepted_one_is_marked_unbounded() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let charge = mana_period_charge(db);
    let k = 1usize;

    // Control: the same proposal ACCEPTED performs its five periods.
    let mut accepted = mana_engine_window(db, 5, &[RELIC]);
    let accepted_before = colorless(&accepted, P0);
    respond(&mut accepted, ShortcutResponse::Accept).expect("the opponent accepts");
    assert_eq!(
        colorless(&accepted, P0) - accepted_before,
        charge * 5,
        "control: the pool holds what five periods add, not a refill"
    );
    assert!(
        accepted
            .unbounded_resources
            .get(&P0)
            .is_some_and(|axes| axes
                .iter()
                .any(|axis| matches!(axis, engine::analysis::resource::ResourceAxis::Mana(..)))),
        "control: an accepted mana engine marks an unbounded Mana axis"
    );

    for periods in [k, 2 * k] {
        let mut state = mana_engine_window(db, 5, &[RELIC]);
        let (shortener, _) = window(&state);
        let before = colorless(&state, P0);
        shorten(&mut state, periods as u32).expect("the named place is in range");

        assert!(
            state.unbounded_resources.get(&P0).is_none_or(|axes| !axes
                .iter()
                .any(|axis| matches!(axis, engine::analysis::resource::ResourceAxis::Mana(..)))),
            "a shortened advance is finite, so NO unbounded Mana axis may be marked at {periods} \
             periods"
        );
        assert_eq!(
            colorless(&state, P0) - before,
            charge * periods,
            "CR 733.2c: {periods} periods are PERFORMED, so the pool grows by exactly that many \
             times this loop's own charge"
        );
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority { player: shortener },
            "the drive reached the place the responder named, so they hold the ending point"
        );
    }
}

/// CR 733.2c: an in-cap place drives that many cycles: below the crossing the cycles commit, no
/// game ends and the ending point lands on the shortener.
#[test]
fn an_in_cap_place_drives_its_cycles() {
    let below = 5u32;
    let short = priest_window(IterationCount::Fixed(19));
    let (shortener, _) = window(&short);
    let victim_before = short
        .players
        .iter()
        .map(|p| (p.id, p.life))
        .collect::<Vec<_>>();

    let per_cycle = {
        let mut one = priest_window(IterationCount::Fixed(19));
        shorten(&mut one, 1).expect("one cycle is in range");
        one.players
            .iter()
            .zip(victim_before.iter())
            .map(|(p, (_, before))| p.life - before)
            .collect::<Vec<_>>()
    };
    assert!(
        per_cycle.iter().any(|delta| *delta != 0),
        "reach-guard: one cycle of this loop must move a life total, got {per_cycle:?}"
    );

    let counters = engine::game::perf_counters::period_batch_counters();
    let (short, (), records) = taken_both_ways(&short, |state| {
        shorten(state, below).expect("an in-cap place is in range")
    });
    let [take] = &records[..] else {
        panic!("one take: {records:?}")
    };
    // CR 733.2c: the take adopts the frame the shortener's run performed, whose first measured
    // window refuses, slides once and applies the slid window's stretch.
    assert_eq!(
        (take.count, take.delivered, take.applied),
        (below, below, 0)
    );
    assert!(take.cycles.is_empty(), "{take:?}");
    assert!(
        engine::game::perf_counters::period_batch_counters()
            .since(counters)
            .applied
            > 0
    );
    assert_eq!(
        short
            .players
            .iter()
            .zip(victim_before.iter())
            .map(|(p, (_, before))| p.life - before)
            .collect::<Vec<_>>(),
        per_cycle
            .iter()
            .map(|delta| delta * below as i32)
            .collect::<Vec<_>>(),
        "CR 733.2c: the named number of cycles commit, measured against one cycle of this board"
    );
    assert_eq!(
        short.waiting_for,
        WaitingFor::Priority { player: shortener },
        "below the crossing no game ends and the shortener holds the ending point"
    );
}

/// CR 733.2b: successive shortenings are MONOTONE, and the ending point belongs to the LAST
/// place named. After the first responder shortens to `k`, the second is polled on the live
/// count — its published range narrows to it and `apply()` refuses a place at or past `k` —
/// and shortening again to `j < k` lands the ending point on the SECOND responder.
///
/// Without the paired sibling (the second seat ACCEPTS instead, where the point lands on the
/// first) a handler that seated the first shortener unconditionally would pass. `k - 1` is
/// asserted still legal on the same window, so the refusal is a boundary and not a blanket one.
#[test]
fn the_second_shortener_narrows_the_range_and_holds_the_ending_point() {
    let bound = weird_offer_bound();
    let (k, j) = (4u32, 2u32);

    let mut state = weird_window(IterationCount::Fixed(bound));
    let (first, queued) = window(&state);
    let second = *queued.first().expect("a second responder is queued");
    shorten(&mut state, k).expect("the first responder shortens");

    assert_eq!(
        window(&state).0,
        second,
        "the poll advances to the second responder"
    );
    assert_eq!(
        admitted_places(&state),
        0..=k - 1,
        "CR 733.2b: the second seat's range is derived from the LIVE count, not the declared one"
    );
    let mut refusal_board = state.clone();
    assert!(
        shorten(&mut refusal_board, k).is_err(),
        "a place at the live count names no further divergence and is refused"
    );
    let mut boundary_board = state.clone();
    assert!(
        shorten(&mut boundary_board, k - 1).is_ok(),
        "paired positive: the place one below the live count is still accepted"
    );

    let mut accepting = state.clone();
    respond(&mut accepting, ShortcutResponse::Accept).expect("the second seat accepts instead");
    assert_eq!(
        accepting.waiting_for,
        WaitingFor::Priority { player: first },
        "an Accept names no place, so the FIRST shortener keeps the ending point"
    );

    shorten(&mut state, j).expect("the second responder shortens again");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: second },
        "CR 733.2b: the last named place is the new ending point, and its namer holds it"
    );
    assert_ne!(
        board_by_seat(&state),
        board_by_seat(&accepting),
        "the two runs took different lengths, so the shorter one is not the same board"
    );
}

/// **CR 733.2b when the accepted count spans a cascade.** A two-segment declaration accepted at a
/// count containing a predicted CR 704.5a crossing is shortened inside that count: the ending
/// point is the shortener, exactly as at a count that spans none.
///
/// The paired accept leg — same board, same declaration, nobody naming a place — supplies the
/// fallback seat this row asserts the shortener differs from, so the claim cannot be satisfied by
/// an ending-point rule that ignores who shortened.
#[test]
fn a_shortened_cascade_spanning_declaration_seats_the_shortener() {
    let (open_window, count, crossing) =
        crate::fantastic_four_bounded_loop::f4_cascade_spanning_window();

    // Nobody shortens: the ending point falls back to the living priority seat.
    let mut accepted = open_window.clone();
    while matches!(accepted.waiting_for, WaitingFor::RespondToShortcut { .. }) {
        respond(&mut accepted, ShortcutResponse::Accept).expect("CR 733.2c: an accept is legal");
    }
    let WaitingFor::Priority { player: fallback } = accepted.waiting_for else {
        panic!(
            "CR 733.2c: an all-accepted proposal is taken and the game advances to its ending \
             point, got {:?}",
            accepted.waiting_for
        );
    };

    let mut shortened = open_window;
    let (shortener, queued) = window(&shortened);
    assert!(
        !queued.is_empty(),
        "reach-guard: seats must remain behind the shortener, else the accepts below are vacuous"
    );
    assert_ne!(
        shortener, fallback,
        "reach-guard: the shortener must differ from the seat an accept-only drive hands back, \
         else the claim below is satisfied by an engine that never reads `shortened_by`"
    );
    // Strictly inside the accepted count and strictly before the crossing, so the drive performs
    // to the named place rather than stopping short of it on a departure.
    let place = crossing - 1;
    assert!(
        place > 0 && admitted_places(&shortened).contains(&place),
        "reach-guard: the named place must lie inside the proposal's own admitted range; \
         place={place} count={count} range={:?}",
        admitted_places(&shortened)
    );
    shorten(&mut shortened, place).expect("CR 733.2b: naming a place inside the count is legal");
    while matches!(shortened.waiting_for, WaitingFor::RespondToShortcut { .. }) {
        respond(&mut shortened, ShortcutResponse::Accept).expect("CR 733.2c: an accept is legal");
    }
    assert_eq!(
        shortened.waiting_for,
        WaitingFor::Priority { player: shortener },
        "CR 733.2b + CR 733.2c: the responder who named the ending point receives priority there, \
         and a count containing a crossing does not move that seat"
    );
}

/// The declared mana engine's per-cycle pool walk does not grow with its count.
#[test]
fn mana_engine_take_pool_walk_is_flat_per_cycle() {
    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    crate::loop_shortcut::assert_take_pool_walk_is_flat(32, |n| {
        let mut state = mana_engine_window(db, n, &[]);
        engine::game::perf_counters::reset();
        respond(&mut state, ShortcutResponse::Accept).expect("P1 accepts");
        state
    });
}

/// The declared mana engine's per-cycle history work does not grow with its count.
#[test]
fn mana_engine_take_history_work_is_flat_per_cycle() {
    use crate::loop_shortcut::{
        assert_take_history_work_is_within_chunk_ceiling, TakeHistoryMap, TakeHistoryVector,
    };

    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    assert_take_history_work_is_within_chunk_ceiling(
        512,
        &[
            TakeHistoryVector::JournalEntries,
            TakeHistoryVector::ProducedMana,
            TakeHistoryVector::SpentMana,
        ],
        &[
            TakeHistoryMap::AbilityResolutions,
            TakeHistoryMap::ActivatedAbilities,
        ],
        |n| {
            let mut state = mana_engine_window(db, n, &[]);
            engine::game::perf_counters::reset();
            respond(&mut state, ShortcutResponse::Accept).expect("P1 accepts");
            state
        },
    );
    let records = engine::game::perf_counters::take_cost_records();
    let [large] = &records[..] else {
        panic!("one take since the last reset: {records:?}")
    };
    assert_eq!(large.count, 512);
    assert!(
        large.applied > 0,
        "the large take applies a certified stretch: {large:?}"
    );
}

/// The polled seat's Shorten at `place`, inside `PerformEveryRepetition` when `every`, with the
/// repetitions every performance over it performed and applied.
fn shorten_counted(
    state: &mut GameState,
    place: u32,
    every: bool,
) -> (Result<(), EngineError>, (u64, u64)) {
    let before = engine::game::perf_counters::period_batch_counters();
    let answered = {
        let _every = every.then(engine::game::period_batch::PerformEveryRepetition::enter);
        shorten(state, place)
    };
    let since = engine::game::perf_counters::period_batch_counters().since(before);
    (answered, (since.performed, since.applied))
}

/// CR 733.2b: P1 holding only a Forest has no game choice but passing at any place of the mana
/// engine, a basic land's mana ability being no meaningful priority action, so its Shorten at 998
/// of a declared 999 is refused: the performance deciding it measures repetitions 1 and 2, applies
/// 3 to 997 and performs 998, and performing all 998 decides the same. Holding Relic of Progenitus
/// ("{T}: Target player exiles a card from their graveyard."), P1 has a different choice there, and
/// the take performs 998 periods, each netting {C}{C}: Basalt Monolith's "{T}: Add {C}{C}{C}." less
/// its "{3}: Untap this artifact." paid at {1} under Power Artifact.
#[test]
fn a_far_shorten_reads_the_batched_take() {
    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    let forest = mana_engine_window(db, 999, &["Forest"]);
    for (every, counts) in [(false, (3, 995)), (true, (998, 0))] {
        let mut state = forest.clone();
        let (answered, performed) = shorten_counted(&mut state, 998, every);
        assert!(
            names_no_different_choice(&answered),
            "every={every}: {answered:?}"
        );
        assert_eq!(performed, counts, "every={every}");
        let mut state = forest.clone();
        let (answered, performed) = shorten_counted(&mut state, 1, every);
        assert!(
            names_no_different_choice(&answered),
            "every={every}: {answered:?}"
        );
        assert_eq!(performed, (1, 0), "every={every}");
    }
    let relic = mana_engine_window(db, 999, &[RELIC]);
    for every in [false, true] {
        let mut state = relic.clone();
        let (answered, _) = shorten_counted(&mut state, 998, every);
        answered.expect("Relic's ability is a different choice at place 998");
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(1)
            },
            "every={every}"
        );
        assert_eq!(
            colorless(&state, P0) - colorless(&relic, P0),
            2 * 998,
            "every={every}"
        );
    }
}

/// CR 733.2b + CR 733.2c: each place inside the stretch the far Shorten applied is performed at
/// most once across the window, so refused Shortens at 900 and 500, in either order, cost together
/// at most the stretch's 995 repetitions, and a later one at 700 costs nothing.
#[test]
fn inner_shortens_perform_each_place_of_a_stretch_once() {
    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    let window = mana_engine_window(db, 999, &["Forest"]);
    for order in [[900, 500], [500, 900]] {
        let mut state = window.clone();
        let (answered, _) = shorten_counted(&mut state, 998, false);
        assert!(names_no_different_choice(&answered), "{answered:?}");
        let costs: Vec<u64> = order
            .iter()
            .map(|&place| {
                let (answered, (performed, applied)) = shorten_counted(&mut state, place, false);
                assert!(
                    names_no_different_choice(&answered),
                    "{order:?} at {place}: {answered:?}"
                );
                performed + applied
            })
            .collect();
        assert!(
            costs[0] > 0,
            "{order:?}: reach: the first inner Shorten performs"
        );
        assert!(costs.iter().sum::<u64>() <= 995, "{order:?}: {costs:?}");
        let (answered, (performed, applied)) = shorten_counted(&mut state, 700, false);
        assert!(names_no_different_choice(&answered), "{answered:?}");
        assert_eq!(performed + applied, 0, "{order:?}");
    }
}

/// CR 117.1 + CR 733.2b: P1 holding nothing at the mana engine has no game choice but passing at
/// any place, so its Shorten at 998 of a declared 999 is refused by the measured repetitions 1 and
/// 2 and a count of the rest, as performing all 998 decides.
#[test]
fn a_bare_seat_is_refused_by_the_count() {
    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    let window = mana_engine_window(db, 999, &[]);
    for (every, counts) in [(false, (2, 0)), (true, (998, 0))] {
        let mut state = window.clone();
        let (answered, performed) = shorten_counted(&mut state, 998, every);
        assert!(
            names_no_different_choice(&answered),
            "every={every}: {answered:?}"
        );
        assert_eq!(performed, counts, "every={every}");
    }
}

/// CR 608.2h + CR 733.2b: P1 holding a Forest and The Great Henge ("This spell costs {X} less to
/// cast, where X is the greatest power among creatures you control.") in its own main phase reads
/// a greatest wherever its castability is probed, but only a repetition's own reads refuse a
/// measured window, so its Shorten at 998 of a declared 999 is refused as the Forest seat's is.
#[test]
fn a_place_probe_reading_a_greatest_leaves_the_run_batched() {
    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    let window = mana_engine_window_with(db, 999, &["Forest"], |state| {
        state.active_player = PlayerId(1);
        let face = db
            .get_face_by_name("The Great Henge")
            .expect("card in fixture");
        let henge =
            engine::game::deck_loading::create_object_from_card_face(state, face, PlayerId(1));
        engine::game::zones::remove_from_zone(state, henge, Zone::Library, PlayerId(1));
        engine::game::zones::add_to_zone(state, henge, Zone::Hand, PlayerId(1));
        state.objects.get_mut(&henge).expect("created").zone = Zone::Hand;
    });
    assert_eq!(window.active_player, PlayerId(1), "reach: P1's turn");
    for (every, counts) in [(false, (3, 995)), (true, (998, 0))] {
        let mut state = window.clone();
        let (answered, performed) = shorten_counted(&mut state, 998, every);
        assert!(
            names_no_different_choice(&answered),
            "every={every}: {answered:?}"
        );
        assert_eq!(performed, counts, "every={every}");
    }
}
