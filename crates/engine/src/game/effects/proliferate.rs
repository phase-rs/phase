use super::player_counter::PlayerCounterSource;
use crate::game::object_reads::Reader;
use crate::game::players;
use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{EffectError, EffectKind, ResolvedAbility, TargetRef};
use crate::types::counter::{
    has_positive_counters, positive_counter_types, prune_zero_counters, CounterType,
};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::{
    GameState, PendingCounterAddition, PendingEffectResolved, WaitingFor,
    ZoneOpponentChooserPurpose,
};
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::proposed_event::{CounterCause, ProposedEvent};
use crate::types::resolution::{PendingProliferateActions, ResolutionFrame};

/// Outcome of routing proliferate through the CR 614 replacement pipeline.
pub(crate) enum ProliferateThroughReplacementOutcome {
    /// All proliferate actions completed synchronously (no target choice needed).
    Completed,
    /// A `ProliferateChoice` prompt is open; remaining actions are parked in
    /// the typed proliferate frame.
    PausedForChoice,
    /// CR 614.6: the proliferate event was fully replaced away.
    Prevented,
}

fn collect_proliferate_eligible(state: &GameState) -> Vec<TargetRef> {
    // CR 702.26b: phased-out permanents are absent for this choice.
    let mut eligible: Vec<TargetRef> = state
        .battlefield
        .iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .map(|obj| {
                    obj.is_phased_in() && has_positive_counters(obj.counters(Reader::Ability))
                })
                .unwrap_or(false)
        })
        .map(|id| TargetRef::Object(*id))
        .collect();

    // CR 701.34a: proliferate "means to choose any number of permanents and/or players
    // that have a counter" — a CHOICE, not a target (CR 115.10a), so the seat is judged by
    // the existence authority and NOT by the targeting-only exclusions.
    for player in &state.players {
        if !PlayerCounterSource::present_on(player).is_empty()
            && players::player_exists_for_choice(state, player.id)
        {
            eligible.push(TargetRef::Player(player.id));
        }
    }

    eligible
}

/// CR 701.34a + CR 702.26b: older saves could offer phased-out permanents.
/// Preserve the saved order and allow an empty choice if none remain eligible.
pub(crate) fn restore_proliferate_choice(state: &mut GameState) {
    if !matches!(state.waiting_for, WaitingFor::ProliferateChoice { .. }) {
        return;
    }
    let live = collect_proliferate_eligible(state);
    state.edit_waiting_for(|prompt| {
        if let WaitingFor::ProliferateChoice { eligible, .. } = prompt {
            eligible.retain(|recipient| live.contains(recipient));
        }
    });
}

fn emit_empty_proliferate_action(actor: PlayerId, events: &mut Vec<GameEvent>) {
    events.push(GameEvent::PlayerPerformedAction {
        player_id: actor,
        action: PlayerActionKind::Proliferate,
        look_count: None,
        scry_bottom_count: None,
        scry_top_count: None,
    });
}

/// CR 701.34a: `actor` makes the choice. CR 800.4g + CR 800.4h + CR 608.2m: when
/// they have left the game, the resolving object's controller, or the next player
/// in turn order after a departed one, chooses another player to make it.
fn proliferate_prompt(state: &GameState, actor: PlayerId, eligible: Vec<TargetRef>) -> WaitingFor {
    if players::is_alive(state, actor) {
        return WaitingFor::ProliferateChoice {
            player: actor,
            eligible,
        };
    }
    let entry = state.resolving_stack_entry.as_ref();
    let election = match entry {
        Some(entry) => players::substitute_chooser_election(state, entry),
        None => players::substitute_chooser_election_for_controller(
            state,
            actor,
            players::SubstituteChooserPreference::Unrestricted,
            players::is_alive,
        ),
    };
    // With one player left, or no resolving object to show the election for,
    // there is nothing to elect.
    match entry.and_then(|entry| entry.ability()) {
        Some(ability) if election.candidates.len() > 1 => {
            WaitingFor::ChooseFromZoneOpponentChooser {
                prior_choices: Default::default(),
                player: election.elector,
                candidates: election.candidates,
                ability: Box::new(ability.clone()),
                purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
                outside_game_subset: None,
                suspended_vote: None,
                suspended_auction: None,
            }
        }
        _ => WaitingFor::ProliferateChoice {
            player: election.elector,
            eligible,
        },
    }
}

/// CR 800.4g: the elected player makes the proliferate choice of the player who
/// left. The parked frame still names that player: only the choice changes hands.
pub(crate) fn seat_elected_proliferate_chooser(state: &mut GameState, elected: PlayerId) {
    let eligible = collect_proliferate_eligible(state);
    state.set_waiting_for(WaitingFor::ProliferateChoice {
        player: elected,
        eligible,
    });
    state.priority_player = elected;
}

/// CR 701.34a: Drive one proliferate action for `actor`. Returns `true` when the
/// action completed synchronously, `false` when a `ProliferateChoice` was opened.
fn drive_single_proliferate_action(
    state: &mut GameState,
    actor: PlayerId,
    source_id: ObjectId,
    referent_set: Option<TrackedSetId>,
    remaining_after_this: u32,
    events: &mut Vec<GameEvent>,
) -> bool {
    let eligible = collect_proliferate_eligible(state);
    if eligible.is_empty() {
        emit_empty_proliferate_action(actor, events);
        return true;
    }

    let prompt = proliferate_prompt(state, actor, eligible);
    state
        .install_direct_choice_frame(
            ResolutionFrame::Proliferate(PendingProliferateActions {
                actor,
                source_id,
                referent_set,
                remaining: remaining_after_this,
            }),
            prompt,
        )
        .expect("a proliferate owner installs with its own prompt");
    false
}

/// CR 701.34a + CR 614.1a: Perform `count` proliferate actions after replacement
/// effects have modified the count. Returns `false` when paused on a choice.
pub(crate) fn drive_proliferate_actions(
    state: &mut GameState,
    actor: PlayerId,
    source_id: ObjectId,
    referent_set: Option<TrackedSetId>,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> bool {
    // CR 608.2c: the tail reads this instruction's result even if the last
    // action placed nothing or replacement ordering left no actions to perform.
    if let Some(set) = referent_set {
        state.chain_tracked_set_id = Some(set);
    }

    for index in 0..count {
        let remaining_after_this = count - index - 1;
        if !drive_single_proliferate_action(
            state,
            actor,
            source_id,
            referent_set,
            remaining_after_this,
            events,
        ) {
            return false;
        }
    }
    true
}

/// CR 701.34a + CR 614.1a: Resume a proliferate frame after its
/// `ProliferateChoice`. Returns `true` when all remaining actions completed.
pub fn resume_proliferate_actions(
    state: &mut GameState,
    pending: PendingProliferateActions,
    events: &mut Vec<GameEvent>,
) -> bool {
    drive_proliferate_actions(
        state,
        pending.actor,
        pending.source_id,
        pending.referent_set,
        pending.remaining,
        events,
    )
}

/// CR 800.4g: ask the unanswered action of `pending` again, then the ones after
/// it. Returns `true` when they all completed without a prompt.
pub(crate) fn redrive_open_proliferate_action(
    state: &mut GameState,
    mut pending: PendingProliferateActions,
    events: &mut Vec<GameEvent>,
) -> bool {
    pending.remaining += 1;
    resume_proliferate_actions(state, pending, events)
}

/// CR 701.34a + CR 608.2c: The single authority for finishing one proliferate
/// action and continuing to the next.
///
/// Publishes the player-action event for the action that just completed — so
/// "whenever you proliferate" triggers observe each action in the order it
/// happened — then drives the actions still owed, emitting `EffectResolved`
/// only once every one of them has finished.
///
/// Returns `false` when a further `ProliferateChoice` is now open, in which case
/// the fresh frame owns finishing the resolution on its own handler cycle.
///
/// Both the direct `ProliferateChoice` handler and the
/// `ContinueProliferateActions` post-action route through here, so a PROMPTED
/// action's ordering is stated exactly once (issue #7384). CR 701.34a is that
/// every action emits exactly one player-action event, from one of two sites:
/// an action with no eligible permanents or players never prompts and is
/// published by `emit_empty_proliferate_action` instead — do not delete that
/// emit on the strength of this one.
pub(crate) fn continue_proliferate_actions(
    state: &mut GameState,
    pending: PendingProliferateActions,
    events: &mut Vec<GameEvent>,
) -> bool {
    let source_id = pending.source_id;
    let actor = pending.actor;
    events.push(GameEvent::PlayerPerformedAction {
        player_id: actor,
        action: PlayerActionKind::Proliferate,
        look_count: None,
        scry_bottom_count: None,
        scry_top_count: None,
    });
    // CR 701.34a: this event is published after the choice, outside any chain
    // window, so record it here.
    super::record_player_action_this_turn(state, actor, PlayerActionKind::Proliferate);
    if !resume_proliferate_actions(state, pending, events) {
        return false;
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Proliferate,
        source_id,
        subject: None,
    });
    true
}

/// CR 614.6 + CR 614.1a: Single authority for propose → replace → apply.
pub(crate) fn proliferate_through_replacement(
    state: &mut GameState,
    actor: PlayerId,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> ProliferateThroughReplacementOutcome {
    let proposed = ProposedEvent::proliferate(actor, source_id, 1);
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(ProposedEvent::Proliferate {
            player_id,
            source_id,
            referent_set,
            count,
            ..
        }) => {
            if count == 0 {
                return ProliferateThroughReplacementOutcome::Prevented;
            }
            if drive_proliferate_actions(state, player_id, source_id, referent_set, count, events) {
                ProliferateThroughReplacementOutcome::Completed
            } else {
                ProliferateThroughReplacementOutcome::PausedForChoice
            }
        }
        ReplacementResult::Execute(_) => ProliferateThroughReplacementOutcome::Completed,
        ReplacementResult::Prevented => ProliferateThroughReplacementOutcome::Prevented,
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            ProliferateThroughReplacementOutcome::PausedForChoice
        }
    }
}

/// CR 701.34a: Proliferate — controller chooses any number of permanents and/or
/// players that already have counters, then gives each another counter of a kind
/// already there. Sets `WaitingFor::ProliferateChoice` for the player to choose.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    match proliferate_through_replacement(state, ability.controller, ability.source_id, events) {
        ProliferateThroughReplacementOutcome::Completed
        | ProliferateThroughReplacementOutcome::Prevented => {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
        }
        ProliferateThroughReplacementOutcome::PausedForChoice => {}
    }

    Ok(())
}

/// CR 608.2c + CR 122.1: Resolve `Effect::ProliferateTarget` as its direct
/// counter instruction ("for each kind of counter on target permanent or player,
/// give that permanent or player another counter of that kind"). This is not the
/// CR 701.34a proliferate keyword action.
///
/// Unlike `resolve` (the chooser-driven `Proliferate`), the target is already
/// fixed in `ability.targets`, so there is no `ProliferateChoice` prompt: it
/// reuses `apply_proliferate` directly on the resolved target(s). It also does
/// NOT emit `PlayerActionKind::Proliferate` — the card spells out the
/// counter-add rather than using the proliferate keyword action, so it must not
/// fire "whenever you proliferate" triggers.
pub fn resolve_target(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let kind = EffectKind::from(&ability.effect);
    // CR 614.1a: a counter-placement replacement may pause mid-application. The
    // completion carries this effect's own identity so the paused path emits the
    // same single `EffectResolved` the synchronous path does — and no
    // `PlayerActionKind::Proliferate`, which this forced-target form must never
    // publish.
    if !apply_proliferate(
        state,
        ability.controller,
        &ability.targets,
        PendingEffectResolved::new(kind, ability.source_id),
        events,
    ) {
        return Ok(());
    }
    events.push(GameEvent::EffectResolved {
        kind,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// Apply proliferate to the selected targets — adds one counter of each kind
/// already present. Called from the engine handler after player makes their choice.
///
/// `completion` is the work owed once every counter has landed. It is supplied
/// by the caller rather than assumed here because the two callers owe different
/// things: the chooser-driven `Proliferate` continues its remaining actions and
/// publishes `PlayerActionKind::Proliferate`, while `Effect::ProliferateTarget`
/// must do neither (CR 122.1 — the card spells out the counter-add instead of
/// using the keyword action, so it must not fire "whenever you proliferate").
///
/// Returns `false` when a counter-placement replacement opened a choice; the
/// remaining additions and `completion` are parked on a `CounterAdditions` frame
/// and resume through `drain_pending_counter_additions`.
pub fn apply_proliferate(
    state: &mut GameState,
    actor: PlayerId,
    selected: &[TargetRef],
    completion: PendingEffectResolved,
    events: &mut Vec<GameEvent>,
) -> bool {
    for target in selected {
        if let TargetRef::Object(obj_id) = target {
            if let Some(obj) = state.objects.get_mut(obj_id) {
                prune_zero_counters(obj.counters_mut(Reader::Bookkeeping));
            }
        }
    }

    let additions = proliferate_addition_plan(state, actor, selected);
    let referent_set = completion.proliferate_referent_set();

    for (index, addition) in additions.iter().cloned().enumerate() {
        if !super::counters::apply_counter_addition_plan_item(state, addition, referent_set, events)
        {
            super::counters::stash_pending_counter_additions(
                state,
                additions[index + 1..].to_vec(),
                completion,
            );
            return false;
        }
    }
    true
}

fn proliferate_addition_plan(
    state: &GameState,
    actor: PlayerId,
    selected: &[TargetRef],
) -> Vec<PendingCounterAddition> {
    let mut additions = Vec::new();
    for target in selected {
        match target {
            TargetRef::Object(obj_id) => {
                let counter_types: Vec<CounterType> = state
                    .objects
                    .get(obj_id)
                    .map(|obj| positive_counter_types(obj.counters(Reader::Ability)))
                    .unwrap_or_default();

                for ct in counter_types {
                    additions.push(PendingCounterAddition::Object {
                        actor,
                        object_id: *obj_id,
                        counter_type: ct,
                        count: 1,
                        // CR 614.16: proliferate (CR 701.34a) is a resolving
                        // effect instruction.
                        cause: CounterCause::ResolvingEffect,
                        ability_tag: None,
                    });
                }
            }
            TargetRef::Player(pid) => {
                let counters = state
                    .players
                    .iter()
                    .find(|p| p.id == *pid)
                    .map(PlayerCounterSource::present_on)
                    .unwrap_or_default();

                additions.extend(
                    counters
                        .into_iter()
                        .map(|counter| counter.addition(actor, *pid, 1)),
                );
            }
        }
    }
    additions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        Effect, QuantityModification, ReplacementDefinition, ReplacementPlayerScope, TargetFilter,
        TypedFilter,
    };
    use crate::types::game_state::{PendingCounterPostAction, PendingEffectResolutionEvent};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::{PlayerCounterKind, PlayerId};
    use crate::types::replacements::ReplacementEvent;
    use crate::types::zones::Zone;

    fn make_proliferate_ability() -> ResolvedAbility {
        ResolvedAbility::new(Effect::Proliferate, vec![], ObjectId(100), PlayerId(0))
    }

    /// A completion for rows that exercise counter placement only and never
    /// reach the paused path. Rows that assert the parked completion's shape
    /// build the real chooser-driven one instead.
    fn proliferate_test_completion() -> PendingEffectResolved {
        PendingEffectResolved::new(EffectKind::Proliferate, ObjectId(100))
    }

    #[test]
    fn proliferate_frame_preserves_its_set_and_decodes_legacy_choices() {
        let mut pending = PendingProliferateActions {
            actor: PlayerId(0),
            source_id: ObjectId(100),
            referent_set: Some(TrackedSetId(7)),
            remaining: 1,
        };
        let mut wire = serde_json::to_value(&pending).unwrap();
        assert_eq!(
            serde_json::from_value::<PendingProliferateActions>(wire.clone()).unwrap(),
            pending
        );
        wire.as_object_mut().unwrap().remove("referent_set");
        pending.referent_set = None;
        assert_eq!(
            serde_json::from_value::<PendingProliferateActions>(wire).unwrap(),
            pending
        );
    }

    /// CR 701.34a + CR 614.1a: Tekuthal-style proliferate replacement doubles
    /// the action count via `repeat_for` on the execute ability.
    #[test]
    fn proliferate_replacement_doubles_action_count() {
        use crate::game::replacement::{replace_event, ReplacementResult};
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, QuantityExpr, ReplacementDefinition,
            ReplacementPlayerScope,
        };
        use crate::types::proposed_event::ProposedEvent;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let tekuthal = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Tekuthal".to_string(),
            Zone::Battlefield,
        );
        let mut execute = AbilityDefinition::new(AbilityKind::Spell, Effect::Proliferate);
        execute.repeat_for = Some(QuantityExpr::Fixed { value: 2 });
        let mut replacement =
            ReplacementDefinition::new(ReplacementEvent::Proliferate).execute(execute);
        replacement.valid_player = Some(ReplacementPlayerScope::You);
        state
            .objects
            .get_mut(&tekuthal)
            .unwrap()
            .replacement_definitions = vec![replacement].into();

        let mut events = Vec::new();
        match replace_event(
            &mut state,
            ProposedEvent::proliferate(PlayerId(0), ObjectId(42), 1),
            &mut events,
        ) {
            ReplacementResult::Execute(ProposedEvent::Proliferate { count, .. }) => {
                assert_eq!(count, 2);
            }
            other => panic!("expected doubled proliferate event, got {other:?}"),
        }
    }

    #[test]
    fn resolve_sets_proliferate_choice() {
        let mut state = GameState::new_two_player(42);
        let obj1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature A".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj1)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);

        let ability = make_proliferate_ability();
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Should set WaitingFor::ProliferateChoice with the eligible permanent.
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ProliferateChoice { .. }
        ));
        if let WaitingFor::ProliferateChoice { eligible, .. } = &state.waiting_for {
            assert_eq!(eligible.len(), 1);
            assert!(matches!(eligible[0], TargetRef::Object(id) if id == obj1));
        }
    }

    #[test]
    fn resolve_skips_choice_when_no_eligible() {
        let mut state = GameState::new_two_player(42);
        // No permanents with counters.
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Empty".to_string(),
            Zone::Battlefield,
        );

        let ability = make_proliferate_ability();
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Should resolve immediately with EffectResolved event.
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn apply_proliferate_adds_counters() {
        let mut state = GameState::new_two_player(42);
        let obj1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature A".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj1)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj1)],
            proliferate_test_completion(),
            &mut events,
        );

        assert_eq!(
            state.objects[&obj1].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            3
        );
    }

    #[test]
    fn apply_proliferate_multiple_counter_types() {
        let mut state = GameState::new_two_player(42);
        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Artifact".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        state
            .objects
            .get_mut(&obj)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("charge".to_string()), 3);

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj)],
            proliferate_test_completion(),
            &mut events,
        );

        assert_eq!(
            state.objects[&obj].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2
        );
        assert_eq!(
            state.objects[&obj].counters(Reader::Outside)
                [&CounterType::Generic("charge".to_string())],
            4
        );
    }

    #[test]
    fn apply_proliferate_emits_counter_added_events() {
        let mut state = GameState::new_two_player(42);
        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj)],
            proliferate_test_completion(),
            &mut events,
        );

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::CounterAdded {
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                ..
            }
        )));
    }

    #[test]
    fn proliferate_includes_poisoned_players() {
        let mut state = GameState::new_two_player(42);
        state.players[1].poison_counters = 3;

        let ability = make_proliferate_ability();
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        if let WaitingFor::ProliferateChoice { eligible, .. } = &state.waiting_for {
            assert!(eligible
                .iter()
                .any(|t| matches!(t, TargetRef::Player(pid) if *pid == PlayerId(1))));
        } else {
            panic!("Expected ProliferateChoice");
        }
    }

    /// R4a — CR 701.34a + CR 102.1 + the CR 702.26b MIRROR: the proliferate offer is a
    /// production-observable MINT, and item 1 changes what it publishes. A seat that has
    /// left the game, and a seat that is phased out, are not among the "permanents and/or
    /// players" a proliferate choice may range over, however many counters they carry.
    ///
    /// THE ELIMINATED HALF IS STRICTLY LIVE, independent of phasing: at HEAD this seam had
    /// ZERO existence conjuncts of any kind, so a poisoned seat that had already lost the
    /// game was still offered to the chooser.
    ///
    /// TOTAL EQUALITY, never `!contains` — exclusion AND identity in one assertion. Four
    /// discriminators ride on the one `assert_eq!`:
    ///   * P0 IN — the offer still fires and still reaches valid seats (the reach-guard:
    ///     `drive_single_proliferate_action` publishes NO prompt at all when the eligible
    ///     set is empty, so an exclusion-only row could pass on an offer that never fired);
    ///   * P1 OUT by phasing, P2 OUT by elimination — the two behaviour changes;
    ///   * P3 IN — a valid seat is not lost along with them;
    ///   * P4 OUT for having no counters — the COUNTER-DISCRIMINATION control, which proves
    ///     the list is "seats with counters, narrowed by existence" and not "every seat".
    ///
    /// REVERT-PROBE: drop the `player_exists_for_choice` conjunct ⇒ P1 and P2 reappear ⇒
    /// FAILS. NARROWER PROBE: replace it with bare `is_alive` ⇒ P1 alone reappears ⇒ FAILS,
    /// which separates the phasing half from the elimination half.
    #[test]
    fn proliferate_offer_excludes_eliminated_and_phased_out_seats_and_keeps_the_rest() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 5, 42);
        let mut events = Vec::new();

        // Every seat but P4 is counter-eligible, so EXISTENCE is the only thing that can
        // exclude P1 and P2 below.
        for seat in [0usize, 1, 2, 3] {
            state.players[seat].poison_counters = 1;
        }

        // Setup anti-vacuity, asserted before anything is measured: the production APIs
        // report what they transitioned, so a silent no-op fails loudly here.
        let transitioned =
            crate::game::phasing::phase_out_player(&mut state, PlayerId(1), &mut events);
        assert_eq!(
            transitioned,
            vec![PlayerId(1)],
            "phase_out_player must actually transition P1"
        );
        assert!(
            state.players[1].is_phased_out(),
            "P1 must read as phased out"
        );
        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(2),
            crate::types::events::LossReason::Conceded,
            &mut events,
        );
        assert!(state.players[2].is_eliminated, "P2 must read as eliminated");
        assert!(
            state.players[1].poison_counters > 0 && state.players[2].poison_counters > 0,
            "both excluded seats must still CARRY counters, or the counter filter would \
             drop them first and this row would never reach the existence conjunct"
        );

        let ability = make_proliferate_ability();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let WaitingFor::ProliferateChoice { eligible, .. } = &state.waiting_for else {
            panic!("expected ProliferateChoice, got {:?}", state.waiting_for);
        };
        assert_eq!(
            eligible,
            &vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(3)),
            ],
            "the offer ranges over counter-carrying seats that still exist: P1 is phased \
             out, P2 has left the game, P4 has no counters"
        );
    }

    #[test]
    fn proliferate_includes_players_with_generic_player_counters() {
        let mut state = GameState::new_two_player(42);
        state.players[1].add_player_counters(&PlayerCounterKind::Experience, 2);

        let ability = make_proliferate_ability();
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        if let WaitingFor::ProliferateChoice { eligible, .. } = &state.waiting_for {
            assert!(eligible
                .iter()
                .any(|t| matches!(t, TargetRef::Player(pid) if *pid == PlayerId(1))));
        } else {
            panic!("Expected ProliferateChoice");
        }
    }

    #[test]
    fn proliferate_includes_players_with_energy() {
        let mut state = GameState::new_two_player(42);
        state.players[1].energy = 2;

        let ability = make_proliferate_ability();
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        if let WaitingFor::ProliferateChoice { eligible, .. } = &state.waiting_for {
            assert!(eligible
                .iter()
                .any(|t| matches!(t, TargetRef::Player(pid) if *pid == PlayerId(1))));
        } else {
            panic!("Expected ProliferateChoice");
        }
    }

    #[test]
    fn apply_proliferate_adds_all_player_counter_kinds_and_energy() {
        let mut state = GameState::new_two_player(42);
        state.players[1].poison_counters = 1;
        state.players[1].add_player_counters(&PlayerCounterKind::Experience, 2);
        state.players[1].add_player_counters(&PlayerCounterKind::Rad, 3);
        state.players[1].energy = 4;

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Player(PlayerId(1))],
            proliferate_test_completion(),
            &mut events,
        );

        assert_eq!(state.players[1].poison_counters, 2);
        assert_eq!(
            state.players[1].player_counter(&PlayerCounterKind::Experience),
            3
        );
        assert_eq!(state.players[1].player_counter(&PlayerCounterKind::Rad), 4);
        assert_eq!(state.players[1].energy, 5);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerCounterChanged {
                player: PlayerId(1),
                counter_kind: PlayerCounterKind::Poison,
                delta: 1,
            }
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerCounterChanged {
                player: PlayerId(1),
                counter_kind: PlayerCounterKind::Experience,
                delta: 1,
            }
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerCounterChanged {
                player: PlayerId(1),
                counter_kind: PlayerCounterKind::Rad,
                delta: 1,
            }
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::EnergyChanged {
                player: PlayerId(1),
                delta: 1,
            }
        )));
    }

    #[test]
    fn apply_proliferate_replacement_choice_stashes_remaining_counter_additions() {
        let mut state = GameState::new_two_player(42);
        for (id, modification) in [
            (ObjectId(90), QuantityModification::DOUBLE),
            (ObjectId(91), QuantityModification::Plus { value: 1 }),
        ] {
            let source = create_object(
                &mut state,
                CardId(id.0),
                PlayerId(0),
                "Counter Modifier".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .replacement_definitions =
                vec![ReplacementDefinition::new(ReplacementEvent::AddCounter)
                    .valid_card(TargetFilter::Typed(TypedFilter::creature()))
                    .quantity_modification(modification)]
                .into();
        }

        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&obj).unwrap();
        object
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        // The completion the `ProliferateChoice` handler actually supplies: the
        // player-action event and the remaining actions both ride
        // `ContinueProliferateActions`, so the completion itself owes neither.
        let pending_frame = PendingProliferateActions {
            actor: PlayerId(0),
            source_id: ObjectId(77),
            referent_set: None,
            remaining: 1,
        };
        let mut events = Vec::new();
        assert!(!apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj)],
            PendingEffectResolved::with_post_actions_without_effect(
                EffectKind::Proliferate,
                pending_frame.source_id,
                vec![PendingCounterPostAction::ContinueProliferateActions {
                    pending: pending_frame.clone(),
                }],
            ),
            &mut events,
        ));

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let queued = state
            .active_counter_additions()
            .expect("remaining proliferate additions should be queued");
        assert_eq!(queued.remaining.len(), 1);
        let completion = queued
            .completion
            .as_ref()
            .expect("the paused proliferate must park its completion");
        assert_eq!(completion.kind, EffectKind::Proliferate);
        assert_eq!(
            completion.source_id, pending_frame.source_id,
            "the completion must carry the real source, not ObjectId(0)"
        );
        assert!(
            completion.player_action.is_none(),
            "the proliferate player action is published by ContinueProliferateActions, \
             so parking it here too would double-fire proliferate triggers"
        );
        assert!(matches!(
            completion.resolution_event,
            PendingEffectResolutionEvent::Suppress
        ));
        assert_eq!(
            completion.post_actions,
            vec![PendingCounterPostAction::ContinueProliferateActions {
                pending: pending_frame
            }],
            "the parked completion must carry the resume that keeps the remaining \
             proliferate actions alive across the replacement choice"
        );
    }

    #[test]
    fn apply_proliferate_object_counter_is_prevented_by_solemnity() {
        let mut state = GameState::new_two_player(42);
        let solemnity = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Solemnity".to_string(),
            Zone::Battlefield,
        );
        let replacement = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .valid_card(TargetFilter::Typed(TypedFilter::creature()))
            .quantity_modification(QuantityModification::Prevent);
        state
            .objects
            .get_mut(&solemnity)
            .unwrap()
            .replacement_definitions = vec![replacement].into();

        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&obj).unwrap();
        object
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj)],
            proliferate_test_completion(),
            &mut events,
        );

        assert_eq!(
            state.objects[&obj].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            1
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::CounterAdded { .. })),
            "Solemnity must prevent proliferate from adding object counters"
        );
    }

    #[test]
    fn apply_proliferate_player_counter_is_prevented_by_solemnity() {
        let mut state = GameState::new_two_player(42);
        let solemnity = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Solemnity".to_string(),
            Zone::Battlefield,
        );
        let mut replacement = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .quantity_modification(QuantityModification::Prevent);
        replacement.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
        state
            .objects
            .get_mut(&solemnity)
            .unwrap()
            .replacement_definitions = vec![replacement].into();
        state.players[1].poison_counters = 1;

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Player(PlayerId(1))],
            proliferate_test_completion(),
            &mut events,
        );

        assert_eq!(state.players[1].poison_counters, 1);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::PlayerCounterChanged { .. })),
            "Solemnity must prevent proliferate from adding player counters"
        );
    }

    #[test]
    fn apply_proliferate_energy_counter_is_prevented_by_solemnity() {
        let mut state = GameState::new_two_player(42);
        let solemnity = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Solemnity".to_string(),
            Zone::Battlefield,
        );
        let mut replacement = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .quantity_modification(QuantityModification::Prevent);
        replacement.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
        state
            .objects
            .get_mut(&solemnity)
            .unwrap()
            .replacement_definitions = vec![replacement].into();
        state.players[1].energy = 1;

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Player(PlayerId(1))],
            proliferate_test_completion(),
            &mut events,
        );

        assert_eq!(state.players[1].energy, 1);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::EnergyChanged { .. })),
            "Solemnity must prevent proliferate from adding energy counters"
        );
    }

    #[test]
    fn resolve_excludes_permanent_with_only_zero_count_entries() {
        let mut state = GameState::new_two_player(42);
        let stale = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Stale Counter Map".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&stale)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 0);

        let pumped = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Still Pumped".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&pumped)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let ability = make_proliferate_ability();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        if let WaitingFor::ProliferateChoice { eligible, .. } = &state.waiting_for {
            assert!(
                !eligible
                    .iter()
                    .any(|t| matches!(t, TargetRef::Object(id) if *id == stale)),
                "zero-count stale entry must not make a permanent proliferate-eligible"
            );
            assert!(
                eligible
                    .iter()
                    .any(|t| matches!(t, TargetRef::Object(id) if *id == pumped)),
                "permanent with a positive counter must remain eligible"
            );
        } else {
            panic!("Expected ProliferateChoice");
        }
    }

    #[test]
    fn apply_proliferate_skips_zero_count_counter_types() {
        let mut state = GameState::new_two_player(42);
        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mixed Counters".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 0);
        state
            .objects
            .get_mut(&obj)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("charge".to_string()), 2);

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj)],
            proliferate_test_completion(),
            &mut events,
        );

        assert!(
            !state.objects[&obj]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "proliferate must not add a counter type that was at zero"
        );
        assert_eq!(
            state.objects[&obj].counters(Reader::Outside)
                [&CounterType::Generic("charge".to_string())],
            3
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::CounterAdded {
                    counter_type: CounterType::Plus1Plus1,
                    ..
                }
            )),
            "no CounterAdded event for the zero-count type"
        );
    }

    #[test]
    fn apply_proliferate_after_counter_removal_does_not_restore_lost_type() {
        let mut state = GameState::new_two_player(42);
        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        super::super::counters::apply_counter_removal(
            &mut state,
            obj,
            CounterType::Plus1Plus1,
            1,
            &mut Vec::new(),
        );
        assert!(
            state.objects[&obj].counters(Reader::Outside).is_empty(),
            "removal should prune the last +1/+1 counter"
        );

        let mut events = Vec::new();
        apply_proliferate(
            &mut state,
            PlayerId(0),
            &[TargetRef::Object(obj)],
            proliferate_test_completion(),
            &mut events,
        );

        assert!(
            state.objects[&obj].counters(Reader::Outside).is_empty(),
            "proliferate must not add +1/+1 back after the permanent lost its last one"
        );
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, GameEvent::CounterAdded { .. })),
            "no counter should be added"
        );
    }

    #[test]
    fn resolve_skips_choice_when_only_zero_count_permanents_exist() {
        let mut state = GameState::new_two_player(42);
        let stale = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Stale".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&stale)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 0);

        let ability = make_proliferate_ability();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::ProliferateChoice { .. }),
            "only stale zero-count entries should not open a proliferate choice"
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn resolve_target_adds_one_of_each_kind_without_prompt() {
        use crate::types::ability::TargetFilter;

        // CR 701.34a + CR 122.1: Skyship Plunderer — the forced single-target
        // form adds one counter of each kind already present on the chosen
        // target, with no ProliferateChoice prompt.
        let mut state = GameState::new_two_player(42);
        let obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let counters = state
                .objects
                .get_mut(&obj)
                .unwrap()
                .counters_mut(Reader::Outside);
            counters.insert(CounterType::Plus1Plus1, 2);
            counters.insert(CounterType::Generic("charge".to_string()), 1);
        }

        let ability = ResolvedAbility::new(
            Effect::ProliferateTarget {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(obj)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_target(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&obj].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            3
        );
        assert_eq!(
            state.objects[&obj].counters(Reader::Outside)
                [&CounterType::Generic("charge".to_string())],
            2
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::ProliferateChoice { .. }),
            "the targeted form must not open a proliferate choice"
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn resolve_target_adds_to_targeted_player() {
        use crate::types::ability::TargetFilter;

        // The target pool is "permanent or player": a poisoned player gets one
        // more poison counter.
        let mut state = GameState::new_two_player(42);
        state.players[1].poison_counters = 2;

        let ability = ResolvedAbility::new(
            Effect::ProliferateTarget {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_target(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].poison_counters, 3);
    }
}
