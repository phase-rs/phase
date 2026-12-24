//! FRA Face Yourself runtime coverage for the stale confirmed-misparse hold
//! release. The `face yourself` row in
//! `crates/phase-ast/data/confirmed-misparses.toml` was a stale `target_wrong`
//! hold: the verbatim Oracle text already parses and resolves through the
//! existing copy-token and phase-trigger seams.
//!
//! Verbatim Oracle text (MTGJSON AtomicCards 5.3.0+20261217):
//!
//! > For each creature target player controls, create a token that's a copy of
//! > that creature, except it has haste and "At the beginning of the end step,
//! > if you don't control a planeswalker, sacrifice this token."
//!
//! CR references (verified against docs/MagicCompRules.txt):
//! - CR 115.1: targets are chosen as part of putting the spell on the stack.
//! - CR 608.2h: the affected creature set is read when the effect is applied.
//! - CR 111.1 + CR 111.2: the creating player owns and controls each token.
//! - CR 707.2: a copy acquires the copied object's copiable values.
//! - CR 707.9a: an "except" ability becomes part of the copy's copiable values.
//! - CR 702.10: haste is a static ability.
//! - CR 603.2b: "at the beginning of" abilities trigger as the step begins.
//! - CR 603.4: an intervening "if" is checked at trigger and at resolution.
//! - CR 109.5: "you" in the granted trigger refers to the token's controller.
//! - CR 111.7 + CR 704.5d: a token outside the battlefield ceases to exist.
//! - CR 513.1 + CR 117.3a: the active player gets priority as the end step begins.
//! - CR 603.3b: simultaneous triggers controlled by P0 are ordered before stacking.
//! - CR 608.2a + CR 603.4: a false intervening-if removes the trigger at resolution.
//! - CR 702.8a + CR 306.5b: The Wandering Emperor has Flash and enters with loyalty 3.
//! - CR 701.21a + CR 111.7 + CR 704.5d: sacrifice moves a token to the graveyard and
//!   it ceases to exist (leaves `state.objects`).

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
// Verbatim MTGJSON AtomicCards 5.3.0+20261217 Oracle text.
const FACE_YOURSELF: &str =
    "For each creature target player controls, create a token that's a copy of that creature, except it has haste and \"At the beginning of the end step, if you don't control a planeswalker, sacrifice this token.\"";
// Verbatim MTGJSON AtomicCards 5.3.0+20261217 Oracle text; matches the committed
// integration fixture card `"the wandering emperor"`.
const THE_WANDERING_EMPEROR: &str = "Flash\nAs long as The Wandering Emperor entered this turn, you may activate her loyalty abilities any time you could cast an instant.\n[+1]: Put a +1/+1 counter on up to one target creature. It gains first strike until end of turn.\n[−1]: Create a 2/2 white Samurai creature token with vigilance.\n[−2]: Exile target tapped creature. You gain 2 life.";

/// Cast Face Yourself targeting P1 on a three-player board with creatures
/// controlled by every player, a P1 noncreature artifact, and an optional Test
/// Walker owned by `planeswalker_owner`. Returns the resolved runner, the two
/// token ids created for P1's creatures, the ids of all non-token permanents
/// (including the optional Test Walker), and The Wandering Emperor's id staged
/// in P0's hand.
fn cast_face_yourself(
    planeswalker_owner: Option<PlayerId>,
) -> (GameRunner, Vec<ObjectId>, Vec<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 73);
    // Cast in the post-combat main phase so advancing to the end step does not
    // stop at the declare-attackers turn-based action (CR 508.1).
    scenario.at_phase(Phase::PostCombatMain);

    let own_bear = scenario.add_creature(P0, "Own Bear", 4, 4).id();
    let copied_bear = scenario.add_creature(P1, "Copied Bear", 2, 2).id();
    let copied_giant = scenario.add_creature(P1, "Copied Giant", 3, 3).id();
    let test_relic = scenario.add_artifact_from_oracle(P1, "Test Relic", "").id();
    let third_bear = scenario.add_creature(P2, "Third Bear", 5, 5).id();
    let mut originals = vec![own_bear, copied_bear, copied_giant, test_relic, third_bear];
    if let Some(owner) = planeswalker_owner {
        let walker = scenario
            .add_planeswalker_from_oracle(owner, "Test Walker", "Jace", 3, "")
            .id();
        originals.push(walker);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Face Yourself", false, FACE_YOURSELF)
        .with_mana_cost(ManaCost::zero())
        .id();
    // Supporting card for the response test: verbatim The Wandering Emperor in
    // P0's hand. Set the type before parsing (the parser needs it for loyalty
    // abilities), then re-seed loyalty after the Oracle face clears it; matches
    // the Comet, Stellar Pup hand-staged planeswalker precedent.
    let wandering_emperor = scenario
        .add_spell_to_hand(P0, "The Wandering Emperor", false)
        .as_planeswalker_with_loyalty("", 3)
        .from_oracle_text(THE_WANDERING_EMPEROR)
        .as_planeswalker_with_loyalty("", 3)
        .with_subtypes(vec![])
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_player(P1).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Face Yourself must finish resolving to priority, got {:?}",
        outcome.final_waiting_for()
    );

    let state = outcome.state();
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token)
        .collect();
    assert_eq!(
        tokens.len(),
        2,
        "CR 608.2h: exactly one token per creature target player P1 controls, got {:?}",
        tokens.iter().map(|o| o.name.as_str()).collect::<Vec<_>>()
    );
    for token in &tokens {
        // CR 111.2: The player who creates a token is its owner. The token
        // enters the battlefield under that player's control.
        assert_eq!(
            token.controller, P0,
            "CR 111.2: P0 controls every token created by its Face Yourself"
        );
        assert_eq!(
            token.owner, P0,
            "CR 111.2: P0 owns every token created by its Face Yourself"
        );
        // CR 707.9a + CR 702.10: the "except it has haste" copy exception adds
        // haste to the copy's copiable values; haste is a static ability.
        assert!(
            object_has_effective_keyword_kind(state, token.id, KeywordKind::Haste),
            "CR 707.9a + CR 702.10: {} must gain haste from the except clause",
            token.name
        );
    }
    let mut copied: Vec<_> = tokens
        .iter()
        .map(|o| {
            (
                o.name.as_str(),
                o.power(Reader::Outside),
                o.toughness(Reader::Outside),
            )
        })
        .collect();
    copied.sort();
    // CR 707.2: each token copies the copiable values of a P1 creature.
    assert_eq!(
        copied,
        vec![
            ("Copied Bear", Some(2), Some(2)),
            ("Copied Giant", Some(3), Some(3))
        ],
        "CR 608.2h + CR 707.2: copy exactly P1's creatures with their copiable values"
    );
    for excluded in ["Own Bear", "Third Bear", "Test Relic", "Test Walker"] {
        // CR 608.2h: only creatures controlled by the chosen target player are
        // copied, so P0/P2 creatures and a noncreature artifact are excluded.
        assert!(
            !tokens.iter().any(|o| o.name.as_str() == excluded),
            "CR 608.2h: {excluded} must not be copied (not a P1 creature)"
        );
    }
    for &id in &originals {
        assert!(
            state.battlefield.contains(&id),
            "the original permanent {:?} must remain on the battlefield",
            state.objects.get(&id).map(|o| o.name.as_str())
        );
    }

    let token_ids = tokens.iter().map(|o| o.id).collect();
    (runner, token_ids, originals, wandering_emperor)
}

/// CR 603.3b + CR 603.2b: answer P0's same-controller trigger-order prompt in
/// identity order, then return `(token, stack_entry_id)` for each token's
/// granted end-step trigger now on the stack.
fn order_token_triggers_onto_stack(
    runner: &mut GameRunner,
    tokens: &[ObjectId],
) -> Vec<(ObjectId, ObjectId)> {
    if let WaitingFor::OrderTriggers { player, triggers } = runner.state().waiting_for.clone() {
        assert_eq!(
            player, P0,
            "CR 603.3a: P0 controlled each token when its granted ability triggered"
        );
        assert_eq!(
            triggers.len(),
            tokens.len(),
            "CR 603.3b: one ordered trigger must be pending per token, got {triggers:?}"
        );
        runner
            .act(GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            })
            .expect("identity trigger order must be accepted");
    }
    let state = runner.state();
    assert_eq!(
        state.stack.len(),
        tokens.len(),
        "CR 603.2b + CR 603.3b: one granted end-step trigger per token must be on the stack, got {:?}",
        state.stack
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { player } if *player == P0),
        "after placing the triggers P0 must hold priority, got {:?}",
        state.waiting_for
    );
    assert!(
        state.pending_trigger.is_none()
            && state.pending_trigger_order.is_none()
            && state.pending_trigger_entry.is_none()
            && state.deferred_triggers.is_empty(),
        "the ordered triggers must all be dispatched to the stack"
    );
    tokens
        .iter()
        .map(|&token| {
            let entry = state
                .stack
                .iter()
                .find(|entry| {
                    entry.controller == P0
                        && matches!(
                            &entry.kind,
                            StackEntryKind::TriggeredAbility { source_id, .. }
                                if *source_id == token
                        )
                })
                .unwrap_or_else(|| {
                    panic!(
                        "token {token:?} must have its granted end-step trigger on the stack: {:?}",
                        state.stack
                    )
                });
            (token, entry.id)
        })
        .collect()
}

/// CR 117.5 + CR 603.3b: pass priority (answering trigger-order prompts in
/// identity order) until the stack is empty, returning every emitted event.
fn drain_stack_collecting_events(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected waiting state while draining the stack: {other:?}"),
        };
        events.extend(
            runner
                .act(action)
                .expect("draining the stack through priority must succeed")
                .events,
        );
    }
    panic!(
        "the stack did not empty in 64 steps; waiting_for: {:?}",
        runner.state().waiting_for
    );
}

/// `(object_id, player_id)` for every emitted `PermanentSacrificed` event.
fn permanent_sacrifices(events: &[GameEvent]) -> Vec<(ObjectId, PlayerId)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PermanentSacrificed {
                object_id,
                player_id,
                ..
            } => Some((*object_id, *player_id)),
            _ => None,
        })
        .collect()
}

/// How many times `token` moved from the battlefield to the graveyard.
fn moves_to_graveyard(events: &[GameEvent], token: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Graveyard,
                    ..
                } if *object_id == token
            )
        })
        .count()
}

/// CR 603.2b + CR 603.4 + CR 111.7 + CR 704.5d: with no planeswalker on the
/// battlefield, each token's granted "At the beginning of the end step, if you
/// don't control a planeswalker, sacrifice this token." ability triggers at the
/// beginning of the end step and sacrifices the token.
#[test]
fn face_yourself_copies_each_creature_target_player_controls_with_haste_then_sacrifices_at_end_step(
) {
    let (mut runner, tokens, originals, _) = cast_face_yourself(None);
    runner.advance_to_end_step();
    let events = drain_stack_collecting_events(&mut runner);

    let state = runner.state();
    assert_eq!(
        state.phase,
        Phase::End,
        "the end step must have begun (CR 513.1)"
    );
    assert!(
        state.stack.is_empty(),
        "the granted end-step triggers must finish resolving"
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { .. }),
        "after the end-step triggers resolve the game must stop at priority, got {:?}",
        state.waiting_for
    );
    let sacrifices = permanent_sacrifices(&events);
    assert_eq!(
        sacrifices.len(),
        tokens.len(),
        "CR 603.4 + CR 701.21a: each token's end-step trigger must sacrifice exactly that token, got {sacrifices:?}"
    );
    for &token in &tokens {
        // CR 603.2b + CR 603.4: the "at the beginning of the end step" trigger
        // fires and its intervening-if is true because P0 controls no
        // planeswalker, so the token is sacrificed.
        assert!(
            !state.battlefield.contains(&token),
            "CR 603.2b + CR 603.4: the token must be sacrificed when its controller controls no planeswalker"
        );
        assert_eq!(
            sacrifices
                .iter()
                .filter(|&&(object_id, player_id)| object_id == token && player_id == P0)
                .count(),
            1,
            "CR 701.21a: P0 (the token's controller, CR 109.5) must sacrifice token {token:?} exactly once; got {sacrifices:?}"
        );
        assert_eq!(
            moves_to_graveyard(&events, token),
            1,
            "CR 701.21a: token {token:?} must go from the battlefield to the graveyard"
        );
        assert!(
            !state.objects.contains_key(&token),
            "CR 111.7 + CR 704.5d: the sacrificed token must cease to exist and leave state.objects"
        );
    }
    for &original in &originals {
        assert!(
            state.battlefield.contains(&original),
            "the original permanents must survive the end-step sacrifice"
        );
    }
}

/// CR 603.4 + CR 109.5: "you" in the granted trigger refers to the token's
/// controller P0; with P0 controlling a planeswalker the intervening-if is
/// false and the tokens survive the end step.
#[test]
fn face_yourself_tokens_survive_end_step_when_caster_controls_a_planeswalker() {
    let (mut runner, tokens, _, _) = cast_face_yourself(Some(P0));
    runner.advance_to_end_step();
    let state = runner.state();
    assert_eq!(
        state.phase,
        Phase::End,
        "the end step must have begun (CR 513.1)"
    );
    assert!(
        state.stack.is_empty(),
        "CR 603.4: no token end-step trigger may be on the stack while P0 controls Test Walker, got {:?}",
        state.stack
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { player } if *player == P0),
        "CR 603.4 + CR 603.3b: no trigger-order prompt may be pending at the start of the end step while P0 controls Test Walker, got {:?}",
        state.waiting_for
    );
    assert!(
        state.pending_trigger.is_none()
            && state.pending_trigger_order.is_none()
            && state.pending_trigger_entry.is_none()
            && state.deferred_triggers.is_empty(),
        "CR 603.4: no token trigger may be pending at the start of the end step"
    );
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        state.phase,
        Phase::End,
        "the end step must have begun (CR 513.1)"
    );
    assert!(
        state.stack.is_empty(),
        "the end step must settle at an empty stack while P0 controls a planeswalker"
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { .. }),
        "after the end step begins the game must stop at priority, got {:?}",
        state.waiting_for
    );
    for &token in &tokens {
        // CR 603.4 + CR 109.5: P0 controls Test Walker, so "you don't control a
        // planeswalker" is false for P0's token and the trigger does not fire.
        assert!(
            state.battlefield.contains(&token),
            "CR 603.4 + CR 109.5: P0's Test Walker must keep P0's token on the battlefield"
        );
        assert_eq!(state.objects[&token].controller, P0);
    }
    let walkers: Vec<_> = state
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.name == "Test Walker")
        .collect();
    assert_eq!(
        walkers.len(),
        1,
        "P0's Test Walker must remain on the battlefield"
    );
    assert_eq!(walkers[0].controller, P0);
}

/// CR 603.4 + CR 608.2a + CR 702.8a + CR 306.5b: P0 controls no planeswalker at
/// the beginning of the end step, so each token's granted trigger goes on the
/// stack. P0 casts The Wandering Emperor (Flash) in response; she resolves and
/// enters under P0's control with loyalty, so the intervening-if is false when
/// each trigger resolves and the token survives.
#[test]
fn face_yourself_tokens_survive_when_wandering_emperor_is_cast_in_response_to_end_step_trigger() {
    let (mut runner, tokens, _, emperor) = cast_face_yourself(None);
    runner.advance_to_end_step();
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "the end step must have begun (CR 513.1)"
    );
    assert!(
        !runner
            .state()
            .objects
            .values()
            .any(|object| object.zone == Zone::Battlefield
                && object.controller == P0
                && object
                    .card_types
                    .core_types
                    .contains(&CoreType::Planeswalker)),
        "reach-guard: P0 must control no planeswalker when the end step begins"
    );
    let triggers = order_token_triggers_onto_stack(&mut runner, &tokens);

    let state = runner.state();
    assert_eq!(
        state.objects[&emperor].zone,
        Zone::Hand,
        "reach-guard: The Wandering Emperor must be staged in P0's hand"
    );
    assert!(
        state.objects[&emperor].has_keyword(&Keyword::Flash),
        "reach-guard: The Wandering Emperor's verbatim Oracle text parses Flash (CR 702.8a)"
    );
    assert!(
        state.objects[&emperor]
            .card_types
            .core_types
            .contains(&CoreType::Planeswalker),
        "reach-guard: The Wandering Emperor is a planeswalker spell"
    );

    let committed = runner.cast(emperor).commit();
    let stack_state = committed.state();
    assert_eq!(
        stack_state.stack.len(),
        tokens.len() + 1,
        "CR 702.8a: The Wandering Emperor must be cast on top of the token triggers, got {:?}",
        stack_state.stack
    );
    let top = stack_state
        .stack
        .last()
        .expect("The Wandering Emperor on top");
    assert_eq!(
        top.source_id, emperor,
        "the top spell must be The Wandering Emperor"
    );
    assert_eq!(top.controller, P0, "P0 cast The Wandering Emperor");
    assert!(
        matches!(&top.kind, StackEntryKind::Spell { .. }),
        "the top stack entry must be a spell, got {:?}",
        top.kind
    );
    for (token, entry_id) in &triggers {
        assert!(
            stack_state.stack.iter().any(|entry| entry.id == *entry_id
                && matches!(
                    &entry.kind,
                    StackEntryKind::TriggeredAbility { source_id, .. }
                        if *source_id == *token
                )),
            "reach-guard: token {token:?}'s trigger {entry_id:?} must remain below The Wandering Emperor"
        );
    }
    drop(committed);

    runner.resolve_top();
    let state = runner.state();
    assert_eq!(
        state.stack.len(),
        tokens.len(),
        "resolving The Wandering Emperor must leave both token triggers on the stack, got {:?}",
        state.stack
    );
    assert!(
        triggers
            .iter()
            .all(|(_, entry_id)| state.stack.iter().any(|entry| entry.id == *entry_id)),
        "reach-guard: the same trigger entries must still await resolution"
    );
    assert_eq!(
        state.objects[&emperor].zone,
        Zone::Battlefield,
        "CR 608.3a: The Wandering Emperor must resolve onto the battlefield"
    );
    assert_eq!(state.objects[&emperor].controller, P0);
    assert!(
        state.objects[&emperor]
            .card_types
            .core_types
            .contains(&CoreType::Planeswalker),
        "reach-guard: P0 now controls a planeswalker"
    );
    assert_eq!(
        state.objects[&emperor].loyalty(Reader::Outside),
        Some(3),
        "CR 306.5b: The Wandering Emperor must enter with three loyalty counters"
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { player } if *player == P0),
        "after The Wandering Emperor resolves P0 must hold priority over the triggers, got {:?}",
        state.waiting_for
    );

    let events = drain_stack_collecting_events(&mut runner);
    let state = runner.state();
    assert!(
        state.stack.is_empty(),
        "the token triggers must resolve and leave the stack"
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { player } if *player == P0),
        "after the end-step triggers resolve the game must stop at priority, got {:?}",
        state.waiting_for
    );
    for (token, entry_id) in &triggers {
        let outcomes: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::StackResolved { object_id, outcome } if object_id == entry_id => {
                    Some(*outcome)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            outcomes,
            vec![StackResolutionOutcome::InterveningIfFalse],
            "CR 603.4 + CR 608.2a: trigger {entry_id:?} must leave the stack with a false intervening-if recheck"
        );
        assert!(
            state.battlefield.contains(token),
            "CR 603.4 + CR 608.2a: token {token:?} must survive while P0 controls The Wandering Emperor"
        );
        assert_eq!(
            state.objects[token].controller, P0,
            "the surviving token must remain under P0's control"
        );
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::PermanentSacrificed { .. }))
            .count(),
        0,
        "CR 603.4 + CR 608.2a: a false intervening-if recheck must not resolve the sacrifice instruction"
    );
}

/// CR 109.5 + CR 603.4: "you" refers to P0, who controlled the token when the
/// ability triggered. A planeswalker controlled only by P1 or P2 leaves the
/// condition true, so P0 sacrifices the tokens at the end step.
#[test]
fn face_yourself_sacrifices_tokens_when_only_non_caster_controls_planeswalker() {
    for owner in [P1, P2] {
        let (mut runner, tokens, _, _) = cast_face_yourself(Some(owner));
        runner.advance_to_end_step();
        let events = drain_stack_collecting_events(&mut runner);

        let state = runner.state();
        assert_eq!(
            state.phase,
            Phase::End,
            "the end step must have begun (CR 513.1)"
        );
        assert!(
            state.stack.is_empty(),
            "the granted end-step triggers must finish resolving"
        );
        assert!(
            matches!(&state.waiting_for, WaitingFor::Priority { .. }),
            "after the end-step triggers resolve the game must stop at priority, got {:?}",
            state.waiting_for
        );
        let sacrifices = permanent_sacrifices(&events);
        assert_eq!(
            sacrifices.len(),
            tokens.len(),
            "CR 603.4 + CR 701.21a: each token's end-step trigger must sacrifice exactly that token, got {sacrifices:?}"
        );
        for &token in &tokens {
            // CR 603.4 + CR 109.5: P0 controls no planeswalker, so the
            // intervening-if is true and the token is sacrificed.
            assert!(
                !state.battlefield.contains(&token),
                "CR 603.4 + CR 109.5: P{}'s Test Walker must not save P0's token",
                owner.0
            );
            assert_eq!(
                sacrifices
                    .iter()
                    .filter(|&&(object_id, player_id)| object_id == token && player_id == P0)
                    .count(),
                1,
                "CR 701.21a: P0 (the token's controller, CR 109.5) must sacrifice token {token:?} exactly once; got {sacrifices:?}"
            );
            assert_eq!(
                moves_to_graveyard(&events, token),
                1,
                "CR 701.21a: token {token:?} must go from the battlefield to the graveyard"
            );
            assert!(
                !state.objects.contains_key(&token),
                "CR 111.7 + CR 704.5d: the sacrificed token must cease to exist and leave state.objects"
            );
        }
        let walkers: Vec<_> = state
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield && o.name == "Test Walker")
            .collect();
        assert_eq!(
            walkers.len(),
            1,
            "P{}'s Test Walker must remain on the battlefield",
            owner.0
        );
        assert_eq!(walkers[0].controller, owner);
    }
}
