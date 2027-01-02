use crate::game::ability_utils;
use crate::game::ability_utils::{RetargetSlotBinding, SlotEnforcement};
use crate::game::engine::{validate_retarget_submission, RetargetProposal};
use crate::game::engine_resolution_choices::DepartureSettlement;
use crate::game::filter::{target_ref_matches, FilterContext};
use crate::game::retarget_completion::{RetargetPick, RetargetSearch};
use crate::game::targeting;
use crate::types::ability::{
    Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    CopyChoiceMode, GameState, NewTargetRestriction, RetargetScope, StackEntry, StackEntryKind,
    WaitingFor,
};
use crate::types::keywords::Keyword;
use crate::types::player::PlayerId;
use crate::types::ObjectId;

/// CR 115.7: Change the target(s) of a spell or ability on the stack.
///
/// Resolves in three modes:
/// - `forced_to` is `None`: set `WaitingFor::RetargetChoice` so the player selects the new target.
/// - `forced_to` names the new target ("to this creature"), and `scope` says how many targets
///   change to it. All of them do, or none, without a choice (CR 115.7a), or one of them does. That
///   one is written when no other could change; otherwise `WaitingFor::RetargetChoice` asks which
///   (CR 115.7b + CR 608.2d).
/// - `forced_to` describes the new target ("to another creature", `RetargetScope::Single`): the
///   player chooses among the spell or ability's own legal targets that match (CR 115.7a +
///   CR 608.2d). The effect doesn't target the new target (CR 115.10a), so only the changed spell
///   or ability has to be able to. When just one matches, it is written without asking.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::ChangeTargets {
        target,
        scope,
        forced_to,
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam(
            "ChangeTargets effect missing".to_string(),
        ));
    };

    // CR 115.7 + CR 608.2k: the retarget subject may be a DECLARED target
    // ("target spell") or a CONTEXT REF ("that spell" on a spell-cast trigger —
    // Perplexing Chimera's `TriggeringSource`), which surfaces no target slot.
    // Both are bound by the single 4-tier authority `targeting::resolved_targets`,
    // whose chosen-targets tier preserves the prior declared-target behavior
    // (ability.targets[0] is still the TargetRef::Object(id) of the stack entry
    // being retargeted for a declared subject).
    // CR 115.7 (Class D, OUT OF RUN): a non-`you` chooser ("the spell's
    // controller may choose new targets") needs a chooser slot on
    // `Effect::ChangeTargets`; the chooser here is `ability.controller`.
    let stack_entry_id = targeting::resolved_targets(ability, target, state)
        .into_iter()
        .find_map(|t| match t {
            TargetRef::Object(id) => Some(id),
            TargetRef::Player(_) => None,
        })
        .ok_or_else(|| {
            EffectError::MissingParam("ChangeTargets requires a stack entry target".into())
        })?;

    // CR 115.7: Find the stack entry by its object ID.
    let stack_entry_index = state
        .stack
        .iter()
        .position(|e| e.id == stack_entry_id)
        .ok_or_else(|| {
            EffectError::MissingParam("ChangeTargets: targeted entry not on stack".to_string())
        })?;

    let prompt = match forced_to {
        None => {
            // CR 115.7b: no printed card says "change a target of" without naming
            // the new target. One target changes, as for `Single`.
            let asked = match scope {
                RetargetScope::OneOf => &RetargetScope::Single,
                RetargetScope::Single | RetargetScope::All | RetargetScope::ForcedTo(_) => scope,
            };
            retarget_prompt(state, stack_entry_index, asked, ability.controller, None)
        }
        Some(filter) => match scope {
            // CR 115.7a + CR 608.2d: "change that spell's target to another
            // creature" (Meddle) describes the new target; its controller chooses.
            RetargetScope::Single if !filter.is_context_ref() => retarget_prompt(
                state,
                stack_entry_index,
                &RetargetScope::Single,
                ability.controller,
                Some(&NewTargetRestriction {
                    filter: filter.clone(),
                    source_id: ability.source_id,
                }),
            ),
            // CR 115.7a + CR 115.9c: "change the target of target spell that
            // targets only a single creature" (Muck Drubb) also finds a spell
            // that targets that creature several times (Seeds of Strength).
            // Each of those targets changes, or none does.
            RetargetScope::Single => {
                for new_target in named_new_targets(state, stack_entry_index, filter, ability) {
                    if change_every_target(state, stack_entry_index, &new_target) {
                        break;
                    }
                }
                None
            }
            // CR 115.7b: "change a target" (Spellskite) changes one of them. No
            // printed card says "choose new targets" and names the new one.
            RetargetScope::OneOf | RetargetScope::All | RetargetScope::ForcedTo(_) => {
                named_new_targets(state, stack_entry_index, filter, ability)
                    .into_iter()
                    .find_map(|new_target| {
                        retarget_prompt(
                            state,
                            stack_entry_index,
                            &RetargetScope::ForcedTo(new_target),
                            ability.controller,
                            None,
                        )
                    })
            }
        },
    };
    if let Some(prompt) = prompt {
        // CR 800.4a: an instruction can still be waiting when its controller
        // leaves the game. That player chooses nothing, so the targets stay.
        if !change_only_replaceable_target(state, &prompt)
            && crate::game::players::is_alive(state, ability.controller)
        {
            state.set_waiting_for(prompt);
            return Ok(());
        }
    }
    // CR 115.7a: a target that can't be changed to another legal target is
    // unchanged.
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// What `forced_to` names as the new target ("to this creature").
fn named_new_targets(
    state: &GameState,
    stack_entry_index: usize,
    forced_to: &TargetFilter,
    ability: &ResolvedAbility,
) -> Vec<TargetRef> {
    let trigger_context = Some(targeting::StackTriggerContext::for_entry(
        state,
        &state.stack[stack_entry_index],
    ));
    targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
        state,
        forced_to,
        ability,
        ability.controller,
        trigger_context,
    )
}

/// Write `picks`, one per position, to the stack entry when the retarget
/// validator accepts them. Reports whether it did.
fn write_retarget(state: &mut GameState, stack_entry_index: usize, picks: &[RetargetPick]) -> bool {
    let Some(post) = RetargetSearch::for_stack_entry(state, stack_entry_index)
        .and_then(|search| search.validate(picks).ok())
    else {
        return false;
    };
    let entry_id = state.stack[stack_entry_index].id;
    crate::game::stack::edit_stack_entry(state, entry_id, |entry| post.write_to(entry))
        .expect("the retargeted entry is on the stack")
        .expect("retarget completion belongs to the same stack entry");
    true
}

/// CR 115.7a: change every target of the spell or ability to `new_target`. "If
/// all the targets aren't changed to other legal targets, none of them are
/// changed", and only the final set is evaluated (CR 115.7e).
fn change_every_target(
    state: &mut GameState,
    stack_entry_index: usize,
    new_target: &TargetRef,
) -> bool {
    let positions = state.stack[stack_entry_index]
        .ability()
        .map_or(0, |ability| {
            ability_utils::chain_retarget_slots(ability).len()
        });
    write_retarget(
        state,
        stack_entry_index,
        &vec![Some(new_target.clone()); positions],
    )
}

/// When there is nothing to choose, make the change. `false` when the prompt has
/// to be answered.
///
/// - CR 115.7a: the effect describes the new target, and just one legal target
///   matches ("to another creature").
/// - CR 115.7b: just one target can be changed to the named object.
///
/// An effect that says nothing about the new target asks even when one legal
/// target is left.
fn change_only_replaceable_target(state: &mut GameState, prompt: &WaitingFor) -> bool {
    let WaitingFor::RetargetChoice {
        stack_entry_index,
        scope,
        slot_pools,
        new_target: restriction,
        ..
    } = prompt
    else {
        return false;
    };
    let new_target = match scope {
        RetargetScope::ForcedTo(new_target) => new_target,
        RetargetScope::Single if restriction.is_some() => {
            return match slot_pools.first().map(Vec::as_slice) {
                Some([only]) => change_every_target(state, *stack_entry_index, only),
                _ => false,
            };
        }
        RetargetScope::Single | RetargetScope::OneOf | RetargetScope::All => return false,
    };
    let mut replaceable = (0..slot_pools.len()).filter(|&i| !slot_pools[i].is_empty());
    let (Some(position), None) = (replaceable.next(), replaceable.next()) else {
        return false;
    };
    write_retarget(
        state,
        *stack_entry_index,
        &one_new_target(slot_pools.len(), position, new_target),
    )
}

/// CR 115.7b: the picks that change only `position`.
pub(crate) fn one_new_target(
    len: usize,
    position: usize,
    new_target: &TargetRef,
) -> Vec<RetargetPick> {
    let mut picks = vec![None; len];
    picks[position] = Some(new_target.clone());
    picks
}

/// CR 115.7a + CR 115.7d: construct an answerable prompt from the live
/// entry. Resolution, restore and a player leaving all use this authority; no
/// target is elected. `new_target` is the instruction's description of the new
/// target, if it gives one: `chooser` is offered only what matches it.
pub(crate) fn retarget_prompt(
    state: &GameState,
    stack_entry_index: usize,
    scope: &RetargetScope,
    chooser: PlayerId,
    new_target: Option<&NewTargetRestriction>,
) -> Option<WaitingFor> {
    let entry = state.stack.get(stack_entry_index)?;
    let stack_ability = entry.ability()?;
    let bindings = ability_utils::chain_retarget_slots(stack_ability);
    // CR 115.7a vs CR 115.7b + CR 115.7d: "choose new targets" (`All`) and "change
    // a target ... to this creature" (`ForcedTo`) are answered with one pick per
    // position (`GameAction::RetargetSpell.new_targets`), so every target in the
    // chain can be named. "Change the target" (`Single`) is answered with one bare
    // `TargetRef` and no position, so it exposes only the BASE-exposed prefix,
    // which `chain_retarget_slots` guarantees equals the declared positions of
    // `stack_ability.targets`. CR 115.10a: a value the base holds without having
    // received it as a choice is not exposed; when the base declares nothing, the
    // prefix is the first node that does.
    let exposed = match scope {
        RetargetScope::All | RetargetScope::ForcedTo(_) => &bindings[..],
        RetargetScope::Single | RetargetScope::OneOf => base_exposed_prefix(&bindings),
    };
    debug_assert!(
        !ability_utils::declared_position_addresses(stack_ability)
            .iter()
            .flatten()
            .any(|address| address.path.is_empty())
            || !exposed.is_empty(),
        "CR 115.7: a root's declared target must expose >=1 position"
    );
    let current_targets: Vec<_> = exposed.iter().map(|b| b.current.clone()).collect();
    // CR 115.7: retargeting changes existing targets. An entry without any has no
    // choice to make.
    if current_targets.is_empty() {
        return None;
    }
    let slots: Vec<_> = exposed.iter().map(|b| b.address.clone()).collect();
    let trigger_context = Some(crate::game::targeting::StackTriggerContext::for_entry(
        state, entry,
    ));
    let mut slot_pools: Vec<Vec<TargetRef>> = match scope {
        // CR 115.7e: only the final set of targets is evaluated, so a position
        // offers the targets that some legal final set holds there, as far as
        // that is known without trying every combination.
        RetargetScope::All => RetargetSearch::for_entry(state, entry)?.completable_pools(),
        // CR 115.7a + CR 400.7: Single must elect a different target occurrence.
        RetargetScope::Single | RetargetScope::OneOf => {
            let mut pools =
                derive_slot_pools(state, entry, stack_ability, exposed, trigger_context);
            for (address, pool) in slots.iter().zip(&mut pools) {
                pool.retain(|target| {
                    ability_utils::retarget_positions_changed(
                        state,
                        stack_ability,
                        std::slice::from_ref(address),
                        &[Some(target.clone())],
                    )[0]
                });
            }
            pools
        }
        // CR 115.7b + CR 115.7e: a target can be changed when the reducer accepts
        // that change with every other target kept.
        RetargetScope::ForcedTo(new_target) => {
            let pools = derive_slot_pools(state, entry, stack_ability, exposed, trigger_context);
            (0..slots.len())
                .map(|position| {
                    let picks = one_new_target(slots.len(), position, new_target);
                    let accepted = validate_retarget_submission(
                        state,
                        entry,
                        &RetargetProposal {
                            scope,
                            current_targets: &current_targets,
                            slots: &slots,
                            slot_pools: &pools,
                            legal_new_targets: std::slice::from_ref(new_target),
                            new_targets: &picks,
                        },
                    );
                    accepted
                        .is_ok()
                        .then(|| new_target.clone())
                        .into_iter()
                        .collect()
                })
                .collect()
        }
    };
    // CR 115.7a + CR 608.2d: the new target has to match the description as well as
    // be legal for this spell or ability. "You" there is the chooser (CR 109.5).
    if let Some(NewTargetRestriction { filter, source_id }) = new_target {
        let ctx = FilterContext::from_source_with_controller(*source_id, chooser);
        for pool in &mut slot_pools {
            pool.retain(|target| target_ref_matches(state, target, filter, &ctx));
        }
    }
    let mut legal_new_targets: Vec<TargetRef> = Vec::new();
    for target in slot_pools.iter().flatten() {
        if !legal_new_targets.contains(target) {
            legal_new_targets.push(target.clone());
        }
    }

    // CR 115.7a: "If a target can't be changed to another legal target, the
    // original target is unchanged, even if the original target is itself
    // illegal by then." An unanswerable prompt IS that case, so there is no
    // choice to make. Parking anyway produces a prompt nothing can discharge:
    // `apply_retarget`'s `Single` arm requires membership in the ADDRESSED
    // POSITION'S pool (INVARIANT SC) and has no unchanged-position exemption,
    // and `interaction.rs`'s projection asks for N picks from that prompt's
    // candidates. Resolve as a no-change instead — mirroring the empty-
    // `current_targets` no-op guard above.
    //
    // THIS GUARD MUST BE ASKED IN THE INDEX SPACE ADMISSION USES. At BASE
    // admission was membership in the flat cascade, so
    // `legal_new_targets.is_empty()` was the whole question. Under INVARIANT
    // SC admission is per position, and a `Single` prompt whose position 0 has
    // an empty pool is unanswerable even though the UNION is not empty —
    // measured on Hallow whose declared target spell left the stack
    // (phase-rs/phase#8355 round-6 defect B10). `All` always admits the
    // no-change submission (CR 115.7d), so there the union is the whole
    // question.
    if !retarget_prompt_is_dischargeable(scope, &slot_pools, &legal_new_targets)
        // CR 115.7d: park only when the reducer accepts at least one response
        // (`ai_support::retarget_response_exists`, through
        // `engine::validate_retarget_submission`). Otherwise every target is
        // left unchanged, with its announced pin.
        || !crate::ai_support::retarget_response_exists(
            state,
            stack_entry_index,
            scope,
            &slots,
            &slot_pools,
            &current_targets,
            &legal_new_targets,
        )
    {
        return None;
    }

    let keep_is_distinct = ability_utils::retarget_keep_is_distinct(state, stack_ability, &slots);
    Some(WaitingFor::RetargetChoice {
        player: chooser,
        stack_entry_index,
        stack_entry_id: Some(state.stack[stack_entry_index].id),
        scope: scope.clone(),
        current_targets,
        slots,
        slot_pools,
        keep_is_distinct,
        legal_new_targets,
        new_target: new_target.cloned(),
    })
}

/// CR 115.7a: a parked `RetargetChoice` must be DISCHARGEABLE — at least one
/// submission `engine::apply_retarget` accepts must exist. This is the SAME
/// question the flat `legal_new_targets.is_empty()` guard asked at BASE;
/// it is asked here in the index space admission now uses
/// (INVARIANT SC: position `i` is admitted by `slot_pools[i]`, nothing else).
///
/// "If a target can't be changed to another legal target, the original target
/// is unchanged, even if the original target is itself illegal by then."
/// (CR 115.7a). An addressed position with an empty pool IS that case, so the
/// effect resolves as a no-change rather than parking a prompt with no answer.
///
/// `pub(crate)` (phase-rs/phase#8355 round-8 review finding H1, second pass):
/// `resolve` is not this predicate's only caller. `engine::apply_retarget` and
/// `ai_support::candidates::retarget_actions` re-derive per-position pools for
/// an outer-empty compat payload (`derive_slot_pools`, H3) whose per-position
/// legality can disagree with the payload's OWN `legal_new_targets` (a
/// `Single` position can re-derive to an empty pool while the stored union is
/// non-empty — measured on a B10-shaped Hallow board). Neither call site ran
/// this gate before using the re-derived pools, so a re-derived-undischargeable
/// position was admitted nothing, including its own unchanged current target,
/// with no fallback: an unconditional hang. Both call sites now ask this
/// SAME question of the re-derived pools before trusting them, exactly as
/// `resolve` asks it before parking; when it says no, they fall back to
/// `legal_new_targets` — the field's own doc's promise "behaves as at BASE".
pub(crate) fn retarget_prompt_is_dischargeable(
    scope: &RetargetScope,
    slot_pools: &[Vec<TargetRef>],
    legal_new_targets: &[TargetRef],
) -> bool {
    match scope {
        // `Single` writes position 0 and ONLY position 0 (`apply_retarget`'s
        // `Single` arm requires `new_targets.len() == 1`). Its admit set is
        // `slot_pools[0]`, with NO unchanged-position exemption — CR 115.7a/b
        // make "change a target" mandatory where an alternative exists, so the
        // exemption `All` has under CR 115.7d must NOT be granted here.
        RetargetScope::Single | RetargetScope::OneOf => {
            slot_pools.first().is_some_and(|p| !p.is_empty())
        }
        // CR 115.7d: `All` always admits the no-change submission (every
        // position takes `apply_retarget`'s unchanged-position skip), so it is
        // dischargeable whenever there is anything to RENDER. That is the
        // union.
        RetargetScope::All => !legal_new_targets.is_empty(),
        // CR 115.7b: one target must change to the named one, so some position
        // has to admit it.
        RetargetScope::ForcedTo(new_target) => {
            slot_pools.iter().any(|pool| pool.contains(new_target))
        }
    }
}

/// CR 115.7a: `Single` may change only a target the operation itself exposes,
/// which is the BASE-exposed node's own slots. THE single definition of "the
/// BASE-exposed prefix"; the exposure gate above and row P-NO-LEGACY-SUB both
/// ask this one question.
///
/// Correct exactly where `bindings` came from `chain_retarget_slots` on an
/// entry past the `current_targets.is_empty()` guard: exactly one node is
/// emitted with `base_exposed = true` (emitted first, so its bindings are the
/// contiguous front of the vector); no descended node can share its path
/// (descent strictly grows paths); and a node with non-empty `targets` always
/// emits >=1 binding, so `bindings[0]` is always a BASE-exposed binding at
/// this seam.
fn base_exposed_prefix(bindings: &[RetargetSlotBinding]) -> &[RetargetSlotBinding] {
    let n = bindings.first().map_or(0, |first| {
        bindings
            .iter()
            .take_while(|b| b.address.path == first.address.path)
            .count()
    });
    &bindings[..n]
}

/// CR 608.2c: report the instruction finished and return priority to `player`.
/// The caller resumes what is left of the resolution. The effect's source is
/// that of the spell or ability now resolving (CR 113.7), never of the one whose
/// targets changed. `ObjectId(0)` when nothing is resolving.
pub(crate) fn finish_retarget_instruction(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    player: PlayerId,
) {
    let source_id = state
        .resolving_stack_entry
        .as_ref()
        .map_or(ObjectId(0), |entry| entry.source_id);
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ChangeTargets,
        source_id,
        subject: None,
    });
    state.set_waiting_for(WaitingFor::Priority { player });
    state.priority_player = player;
}

/// CR 104.3a + CR 800.4a + CR 115.7d: bring an open "choose new targets",
/// "change the target" or "change a target ... to this creature" choice back in
/// line with the game after a player left.
/// The new targets are judged on the board the departure leaves behind: the
/// departed player's permanents and the effects they controlled are gone, and
/// "opponent" names the players who are left.
///
/// - The prompt is built again for its chooser, from the same spell or ability,
///   found by identity because the departure can remove stack objects below it.
/// - When the chooser left and had taken control of the resolving spell, it is
///   its previous controller's again (CR 109.5: "you" is that player now), and
///   the choice is theirs. `spell_controller` is who controlled the resolving
///   spell before the departure.
/// - When the spell or ability left the stack, no legal target is left to
///   offer, or nobody is left to choose, the instruction is finished with its
///   targets as they are (CR 115.7a, CR 115.7d).
/// - A chooser who leaves during a copy's choice takes the copy with them (see
///   [`settle_copy_walk_of_departed_chooser`]).
///
/// Reports `Settled` in the last two cases, so the caller resumes the rest of
/// the resolution. A resolution that left with its chooser and has no
/// instruction to follow is not settled: the departure retires it.
pub(crate) fn reconcile_retarget_prompt_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    spell_controller: Option<PlayerId>,
) -> DepartureSettlement {
    let WaitingFor::RetargetChoice {
        player,
        stack_entry_index,
        stack_entry_id,
        scope,
        new_target,
        ..
    } = state.waiting_for.clone()
    else {
        return settle_copy_walk_of_departed_chooser(state, spell_controller);
    };
    let live_index = match stack_entry_id {
        Some(id) => state.stack.iter().position(|entry| entry.id == id),
        // Only a prompt saved by an older version lacks the identity, and
        // loading one builds it again.
        None => Some(stack_entry_index),
    };
    let Some(chooser) = surviving_retarget_chooser(state, player, spell_controller) else {
        if state.resolution_stack.is_empty() {
            return DepartureSettlement::NotSettled;
        }
        let next = crate::game::players::next_player(state, player);
        finish_retarget_instruction(state, events, next);
        return DepartureSettlement::Settled;
    };
    let rebuilt = live_index
        .and_then(|index| retarget_prompt(state, index, &scope, chooser, new_target.as_ref()));
    match rebuilt {
        Some(prompt) => {
            state.set_waiting_for(prompt);
            DepartureSettlement::NotSettled
        }
        None => {
            finish_retarget_instruction(state, events, chooser);
            DepartureSettlement::Settled
        }
    }
}

/// CR 800.4a + CR 608.2c: the player choosing a copy's new targets left, and the
/// copy ceased to exist with them. What the resolution still owes, further
/// copies and the instructions after them, is followed now by whoever controls
/// the resolving spell, before any player gets priority (CR 117.2e). A
/// surviving chooser's walk is replayed by
/// `copy_choice::reconcile_copy_target_walk_after_departure`.
fn settle_copy_walk_of_departed_chooser(
    state: &mut GameState,
    spell_controller: Option<PlayerId>,
) -> DepartureSettlement {
    let Some((walk, _)) = super::copy_choice::walk_of(&state.waiting_for) else {
        return DepartureSettlement::NotSettled;
    };
    if walk.mode != CopyChoiceMode::Retarget
        || crate::game::players::is_alive(state, walk.player)
        || state.resolution_stack.is_empty()
    {
        return DepartureSettlement::NotSettled;
    }
    let next = surviving_retarget_chooser(state, walk.player, spell_controller)
        .unwrap_or_else(|| crate::game::players::next_player(state, walk.player));
    state.set_waiting_for(WaitingFor::Priority { player: next });
    state.priority_player = next;
    DepartureSettlement::Settled
}

/// CR 109.5 + CR 800.4a: who chooses the new targets now — `chooser`, or the
/// player the resolving spell reverted to when `chooser` controlled it and left.
/// That player also follows the instructions that are left. `None` when the
/// spell has no controller in the game, or asked `chooser` as another player.
fn surviving_retarget_chooser(
    state: &mut GameState,
    chooser: PlayerId,
    spell_controller: Option<PlayerId>,
) -> Option<PlayerId> {
    if crate::game::players::is_alive(state, chooser) {
        return Some(chooser);
    }
    if spell_controller != Some(chooser) {
        return None;
    }
    let resolving = state.resolving_stack_entry.as_ref()?;
    let live = crate::game::stack::resolving_object_controller(state, resolving);
    if !crate::game::players::is_alive(state, live) {
        return None;
    }
    super::rebind_parked_ability_to_live_controller(state, |state| {
        if state.active_repeat_for().is_some() {
            return Some(state.active_repeat_for_mut()?.ability.as_mut());
        }
        Some(
            state
                .active_ability_continuation_frame_mut()?
                .pending
                .chain
                .as_mut(),
        )
    });
    Some(live)
}

/// CR 109.5 (+ CR 400.7a for a permanent spell whose controller changed):
/// during the CR 115.7d window, "you" in this entry's filters is the spell's
/// CURRENT controller — the live object row, not `ResolvedAbility.controller`,
/// which is still the caster until `stack::resolve_top` re-stamps after the
/// window closes. Extracted VERBATIM from the cascade's own expression so the
/// cascade and every per-position pool read one authority. Falls back to
/// `stack_ability.controller` for a triggered/activated entry with no
/// `state.objects` row (CR 113.7a).
///
/// THIS IS THE SEAM'S ONLY CONTROLLER SOURCE. No other player value may be
/// passed to a legal-set producer anywhere in the retarget path
/// (phase-rs/phase#8355 round-5 defect B8). `pub(crate)` so
/// `engine.rs::apply_retarget`'s CR 115.7d second-clause pass (Step 2.6b) can
/// obtain the value by CALLING it rather than by receiving it on the payload —
/// its call sites are enumerated by row V-CTRL(2), not bounded by privacy.
pub(crate) fn retarget_pool_controller(
    state: &GameState,
    entry: &StackEntry,
    stack_ability: &ResolvedAbility,
) -> PlayerId {
    state
        .objects
        .get(&entry.id)
        .map_or(stack_ability.controller, |obj| obj.controller)
}

/// CR 115.7d + INVARIANT SC: THE candidate set for ONE addressed position.
/// This is the ONLY expression in the engine that produces one at an addressed
/// position. Its value is stored in `WaitingFor::RetargetChoice::slot_pools[i]`;
/// `apply_retarget`, `retarget_slot_violation` and
/// `ai_support::candidates::retarget_actions` all READ that stored vector and
/// none derives another. For `All` and `ForcedTo`, `retarget_prompt` leaves
/// out members no legal final set can hold (CR 115.7e).
///
/// `find_legal_targets_for_ability_with_controller` is the one constructor
/// that can serve both roles: it carries the addressed NODE
/// (so a filter's node-relative predicates resolve against the node that
/// declares it) AND an explicit controller (CR 109.5 + CR 400.7a). Also CR
/// 115.1 + CR 702.11b + CR 702.16b + CR 702.18a: that controller drives
/// `can_target`'s hexproof / protection / shroud checks under the spell's
/// CURRENT controller, not the caster.
///
/// NO root/sub branch and NO scope branch. Both are position-independent
/// facts, and treating either as a pool concept is what produced round-4
/// defect B7 and round-5 defect B9. Module-private — its one call site is
/// `derive_slot_pools` (used by the shared prompt builder, the completion search
/// and the outer-empty-payload re-derivation in `engine::apply_retarget` and
/// `ai_support::candidates::retarget_actions`). This is what INVARIANT SC's compile-enforced half rests on (row
/// V-ONE-SITES): no OTHER module can call `slot_pool` itself, whatever calls
/// through it.
fn slot_pool(
    state: &GameState,
    node: &ResolvedAbility,
    enforcement: &SlotEnforcement,
    pool_controller: PlayerId,
    base: &[TargetRef],
    trigger_context: Option<crate::game::targeting::StackTriggerContext<'_>>,
) -> Vec<TargetRef> {
    match enforcement {
        // No per-slot authority exists here, so BASE's cascade IS this
        // position's authority — cloned verbatim (review-round3's Invariant C;
        // round-3 defect B6).
        SlotEnforcement::Legacy => base.to_vec(),
        // `f` is the whole authority for this slot, so its own legal set IS
        // the candidate set.
        SlotEnforcement::Filtered(f) => {
            targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
                state,
                f,
                node,
                pool_controller,
                trigger_context,
            )
        }
    }
}

/// CR 115.7d + INVARIANT SC + N16 (phase-rs/phase#8355 round-8 review finding
/// H3): reconstruct real per-position pools for a `#[serde(default)]` payload
/// whose OUTER `slot_pools` is empty (a payload predating the field, or a
/// version-skewed persisted state). Calls the SAME one expression (`slot_pool`)
/// a live prompt uses, so such a payload gets the identical
/// per-position enforcement a live prompt would have stored, instead of
/// `apply_retarget`'s / `retarget_actions`' `pool_for`/`retarget_slot_violation`
/// degrading EVERY position to the flat union.
///
/// That flat-union degrade is not merely weaker — it is exactly round-5 defect
/// B2's shape reopened: `retarget_slot_violation` no longer takes `&GameState`
/// (Invariant SC), so a filter like `PreventDamage`'s source slot or a
/// mana-role's per-role split can no longer be re-derived INSIDE the
/// validator, and pool membership against the union admits candidates a real
/// per-position pool would reject. The shared prompt builder and the legacy
/// payload consumers (`engine::apply_retarget` and
/// `ai_support::candidates::retarget_actions`) use this computation without
/// widening `slot_pool`'s own visibility.
///
/// `pub(crate)` — its callers are outside this file (unlike `slot_pool`
/// itself, which stays module-private); the caller passes `bindings` FRESHLY
/// derived from the live stack entry (`chain_retarget_slots`), not the
/// prompt's stale `slots` addresses, so the returned pools are index-aligned
/// with that fresh derivation.
pub(crate) fn derive_slot_pools(
    state: &GameState,
    entry: &StackEntry,
    stack_ability: &ResolvedAbility,
    bindings: &[RetargetSlotBinding],
    trigger_context: Option<crate::game::targeting::StackTriggerContext<'_>>,
) -> Vec<Vec<TargetRef>> {
    let base = legal_new_targets_for_entry(state, entry, trigger_context);
    let pool_controller = retarget_pool_controller(state, entry, stack_ability);
    let mut pools: Vec<Vec<TargetRef>> = bindings
        .iter()
        .map(|b| {
            let node =
                ability_utils::node_at(stack_ability, &b.address.path).unwrap_or(stack_ability);
            slot_pool(
                state,
                node,
                &b.enforcement,
                pool_controller,
                &base,
                trigger_context,
            )
        })
        .collect();
    ability_utils::widen_dependent_retarget_pools(
        state,
        stack_ability,
        bindings,
        &mut pools,
        pool_controller,
        trigger_context,
    );
    pools
}

/// Extract the target filter from an effect variant, if it has a standard `target` field.
/// Used to compute legal alternative targets for retargeting (CR 115.7).
fn extract_target_filter(effect: &Effect) -> Option<&TargetFilter> {
    effect.target_filter()
}

/// CR 115.7: Enumerate the legal replacement targets for a spell or ability on
/// the stack by re-evaluating that stack entry's own target restriction against
/// current game state. Shared by interactive retargets, forced retargets, and AI
/// policy scoring so they cannot disagree about what can be changed to what.
pub fn legal_new_targets_for_stack_entry(
    state: &GameState,
    stack_entry_index: usize,
) -> Vec<TargetRef> {
    state
        .stack
        .get(stack_entry_index)
        .map(|entry| {
            let context = Some(crate::game::targeting::StackTriggerContext::for_entry(
                state, entry,
            ));
            legal_new_targets_for_entry(state, entry, context)
        })
        .unwrap_or_default()
}

fn legal_new_targets_for_entry(
    state: &GameState,
    entry: &StackEntry,
    trigger_context: Option<crate::game::targeting::StackTriggerContext<'_>>,
) -> Vec<TargetRef> {
    let Some(stack_ability) = entry.ability() else {
        return Vec::new();
    };
    // CR 601.2b + CR 608.2c: A paid "instead" branch re-roots the whole
    // declaration. Its targets are the ones the cast path announced and the
    // parent merely mirrors, so the cascade below must read the paid node's
    // filter/pool — not the unkicked parent's (issue #10266: Bolt Bend could
    // target kicked Galadriel's Dismissal but was offered its base creature
    // filter instead of the announced player slot).
    let active_ability = crate::game::ability_utils::base_exposed_node(stack_ability);

    // CR 115.7 + CR 608.2c: enumerate the replacement pool against the spell's
    // CURRENT controller, not the caster. Perplexing Chimera's printed ruling is
    // explicit: "The change of control happens before new targets are chosen, so
    // any targeting restrictions such as 'target opponent' or 'target creature
    // you control' are now made in reference to you, not the spell's original
    // controller." `ResolvedAbility.controller` is still the caster at this
    // point — the exchange installs a layer-2 `ChangeController` on the OBJECT,
    // and the stack entry's ability is only re-stamped later, in
    // `stack::resolve_top`, by which time the retarget window has closed. So the
    // pool must come from the object, exactly as the other stack-time
    // controller readers this branch introduced already do
    // (`derived_views`, `casting::targets_commit_crime`,
    // `ability_utils::parent_target_controller`).
    //
    // Falls back to `stack_ability.controller` rather than
    // `stack::stack_object_controller`'s `entry.controller`: a triggered or
    // activated ability entry has a freshly-allocated id with no `state.objects`
    // row (CR 113.7a), and the ability's own controller is the authority there.
    // For a spell entry the object row always exists, so the live value wins.
    //
    // Extracted into `retarget_pool_controller` — THE SEAM'S ONLY CONTROLLER
    // SOURCE — so the cascade and every per-position pool (`slot_pool`) read
    // one expression (row V-CTRL(2)).
    let pool_controller = retarget_pool_controller(state, entry, stack_ability);

    // CR 303.4a: "An Aura spell requires a target, which is defined by its
    // enchant ability." That is a statement about the Aura SPELL — the object on
    // the stack whose resolution puts the Aura onto the battlefield — and it is
    // needed here only because the cast path synthesizes a placeholder spell
    // ability whose `target_filter()` is `None`.
    //
    // CR 115.1b + CR 113.7a: A triggered or activated ability of an Aura already
    // on the battlefield is a DIFFERENT object on the stack — 113.7a, "once
    // activated or triggered, an ability exists on the stack independently of its
    // source" — and 115.1b says outright that "an Aura permanent doesn't target
    // anything; only the spell is targeted. (An activated or triggered ability of
    // an Aura permanent can also be targeted.)" So it declares its own target
    // through its own effect (Pain for All: "When this Aura enters, enchanted
    // creature deals damage equal to its power to any other target").
    // Keying this branch on "the source object is an Aura" instead of on the
    // stack entry claimed those abilities too and handed back the Aura's
    // "creature you control" enchant pool for them — a pool that cannot even
    // contain the ability's current target, so every retarget submission was
    // rejected and no actor could discharge the prompt.
    if matches!(entry.kind, StackEntryKind::Spell { .. }) {
        if let Some((filter, _)) =
            crate::game::casting::keyword_spell_target_filter(state, stack_ability.source_id)
        {
            return targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
                state,
                &filter,
                stack_ability,
                pool_controller,
                trigger_context,
            );
        }
    }

    // CR 115.7 + CR 601.2c: A multi-role mana declares its recipient AND its
    // count source as independent instances of "target"; both are legally
    // retargetable. The standard branch below reads `Effect::target_filter()`,
    // which returns only the FIRST DECLARED role filter and RETURNS
    // UNCONDITIONALLY — so it must not run first here, or the second role would
    // be silently unretargetable. Build the pool over ALL surfaced role filters
    // instead. Placed like the Aura branch above for the same reason: this
    // node's real target restriction is not the one the generic accessor
    // reports.
    //
    // The pool is necessarily FLAT (`Vec<TargetRef>`, no slot structure), so it
    // is a SUPERSET pre-filter for the UI/AI. Per-slot CR 115.7a legality is
    // enforced at the assignment seam by `retarget_slot_violation`, consulted by
    // BOTH `engine.rs::apply_retarget` and the AI generator
    // (`ai_support::candidates::retarget_actions`) so the two cannot propose and
    // reject different sets. Single-role manas take
    // `mana_multi_role == None` and are served entirely by the standard branch,
    // exactly as before.
    if let Some(role) = crate::types::ability::mana_multi_role(&active_ability.effect) {
        let options: Vec<TargetRef> = role
            .surfaced_filters()
            .flat_map(|(_slot, filter)| {
                targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
                    state,
                    filter,
                    active_ability,
                    pool_controller,
                    trigger_context,
                )
            })
            .collect();
        if !options.is_empty() {
            return options;
        }
    }

    // CR 115.1 + CR 115.7d: the flat fanout pool is the union of the legal
    // object pools for the seats in the fanout, as the entry's current
    // controller counts them (CR 109.5). Each position offers this same pool;
    // the retarget validator keeps the final set to one target per seat (CR
    // 115.7e). An empty union still belongs to this branch so the generic
    // filter cannot offer unrelated objects.
    if crate::game::ability_utils::per_player_target_fanout_population(active_ability).is_some() {
        return crate::game::ability_utils::per_player_fanout_retarget_options(
            state,
            active_ability,
            pool_controller,
            trigger_context,
        );
    }

    // CR 115.7: Standard targeted spell/ability — re-evaluate its own declared
    // target filter against current game state. Ask the mass-aware declaration
    // authority first: a population filter that merely reads a target player
    // ("each creature target player controls phases out") is not a declared
    // target, and must fall through to the companion player pool below instead
    // of being offered as if it were the announced slot (issue #10266: Bolt
    // Bend was offered the unkicked base creature pool).
    let declares_primary_target =
        crate::types::ability::extract_target_filter_from_effect(&active_ability.effect).is_some();
    if declares_primary_target {
        if let Some(filter) = extract_target_filter(&active_ability.effect) {
            return targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
                state,
                filter,
                active_ability,
                pool_controller,
                trigger_context,
            );
        }
    }

    // CR 109.4 + CR 115.7: A mass effect that targets a player via a population
    // filter surfaces a player target slot with no primary declared target.
    // Enumerate the legal replacement *players* via the same companion-slot
    // authority the cast path uses.
    // The entry's own triggering events, not whichever trigger is constructing.
    // Multi-event batches are stored per entry; a single event stays on the
    // entry, the same fallback resolution uses when binding its scope.
    if let Some(players) = crate::game::ability_utils::companion_target_player_retarget_options(
        state,
        active_ability,
        trigger_context.map_or(&[][..], |context| context.events),
        pool_controller,
    ) {
        return players;
    }

    // A paid "instead" branch can inherit the parent's target ("that
    // permanent", "it") while the base branch owns the real declared target.
    // The inherited anaphor is not a retargetable filter, so fall back to the
    // pre-delegation branch's declared primary filter before attempting the
    // context filter (kicked Rite of Replication, bargained Torch the Tower).
    if !std::ptr::eq(active_ability, stack_ability) {
        if let Some(filter) = extract_target_filter(&stack_ability.effect) {
            if !filter.is_context_ref() {
                return targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
                    state,
                    filter,
                    stack_ability,
                    pool_controller,
                    trigger_context,
                );
            }
        }
    }

    // Shapes whose only target is a context reference (SelfRef, …) still keep
    // their standard pool when the mass-aware authority was not the decider.
    if let Some(filter) = extract_target_filter(&active_ability.effect) {
        return targeting::find_legal_targets_for_ability_with_controller_and_trigger_context(
            state,
            filter,
            active_ability,
            pool_controller,
            trigger_context,
        );
    }

    // CR 115.7a: No declared or derived target filter (e.g. a placeholder spell
    // effect) — keep the current targets unchanged.
    active_ability.targets.clone()
}

/// CR 303.4a: An Aura spell's legal targets are defined by its enchant ability —
/// modeled here as the source object's `Keyword::Enchant(filter)` — not by its
/// (placeholder) spell effect. Returns that filter when `source_id` is an Aura,
/// so retargeting an Aura spell (CR 115.7) enumerates the permanents it could
/// legally enchant. Mirrors the Aura branch of `casting::spell_has_legal_targets`.
pub(crate) fn aura_enchant_filter(state: &GameState, source_id: ObjectId) -> Option<TargetFilter> {
    let obj = state.targeting_source_object(source_id)?;
    if !obj.card_types.subtypes.iter().any(|s| s == "Aura") {
        return None;
    }
    obj.keywords.iter().find_map(|k| match k {
        Keyword::Enchant(filter) => Some(filter.clone()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{TypeFilter, TypedFilter};
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{CastingVariant, RetargetScope, StackEntry, StackEntryKind};
    use crate::types::identifiers::CardId;

    /// P-GATE — `retarget_prompt_is_dischargeable` asks `Single` about position 0,
    /// `All` about the union, and `ForcedTo` whether some position admits the named
    /// target. Each arm is exercised with BOTH verdicts, so no arm passes by being
    /// constantly true or false.
    #[test]
    fn retarget_prompt_is_dischargeable_asks_each_scope_its_own_question() {
        // (a) `Single` at a `Legacy` position: the verdict equals
        // `!base.is_empty()` — here, `slot_pools[0] == base`, since a `Legacy`
        // position's pool IS the cascade.
        assert!(retarget_prompt_is_dischargeable(
            &RetargetScope::Single,
            &[vec![TargetRef::Player(PlayerId(0))]],
            &[TargetRef::Player(PlayerId(0))],
        ));
        assert!(!retarget_prompt_is_dischargeable(
            &RetargetScope::Single,
            &[vec![]],
            &[TargetRef::Player(PlayerId(0))],
        ));

        // (b) `All`: the verdict equals `!legal_new_targets.is_empty()`,
        // regardless of any individual position's pool.
        assert!(retarget_prompt_is_dischargeable(
            &RetargetScope::All,
            &[vec![]],
            &[TargetRef::Player(PlayerId(0))],
        ));
        assert!(!retarget_prompt_is_dischargeable(
            &RetargetScope::All,
            &[vec![]],
            &[],
        ));

        // (c) `ForcedTo`: some position admits the named target (CR 115.7b).
        let named = TargetRef::Player(PlayerId(0));
        assert!(retarget_prompt_is_dischargeable(
            &RetargetScope::ForcedTo(named.clone()),
            &[vec![], vec![named.clone()]],
            std::slice::from_ref(&named),
        ));
        assert!(!retarget_prompt_is_dischargeable(
            &RetargetScope::ForcedTo(named),
            &[vec![], vec![TargetRef::Player(PlayerId(1))]],
            &[TargetRef::Player(PlayerId(1))],
        ));
    }

    /// B10's class, structurally: a `Single` prompt whose position 0 has an
    /// empty pool is undischargeable even though the union is not.
    #[test]
    fn retarget_prompt_is_dischargeable_single_position_empty_pool_union_nonempty() {
        assert!(!retarget_prompt_is_dischargeable(
            &RetargetScope::Single,
            &[vec![]],
            &[
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
        ));
    }
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    /// CR 303.4a + CR 115.7: Retargeting an Aura spell must enumerate every
    /// permanent the Aura could legally enchant (via its `Keyword::Enchant`
    /// filter), not just keep the original host. Regression test for Bolt Bend
    /// vs. an Aura on the stack: before the fix, the Aura's placeholder spell
    /// effect (`Unimplemented`, whose `target_filter()` is `None`) collapsed the
    /// legal set to the current target, so the player could never pick a new host.
    #[test]
    fn retarget_aura_spell_enumerates_other_enchantable_hosts() {
        let mut state = GameState::new_two_player(42);

        // Two enchantable creatures on the battlefield: the current host and an
        // alternative the player should be able to redirect the Aura onto.
        let host_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear A".into(),
            Zone::Battlefield,
        );
        let host_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear B".into(),
            Zone::Battlefield,
        );
        for id in [host_a, host_b] {
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Creature];
        }

        // An Aura spell on the stack, currently targeting host_a, carrying the
        // placeholder spell ability the cast path synthesizes for Auras (its
        // effect has no target filter; targeting is via the Enchant keyword).
        let aura_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Test Aura".into(),
            Zone::Stack,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types = vec![CoreType::Enchantment];
            aura.card_types.subtypes = vec!["Aura".to_string()];
            aura.keywords = vec![Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature(),
            ))];
        }
        let aura_spell_ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: String::new(),
                description: None,
            },
            vec![TargetRef::Object(host_a)],
            aura_id,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: aura_id,
            source_id: aura_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(3),
                ability: Some(Box::new(aura_spell_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        // Bolt Bend: ChangeTargets targeting the Aura spell, no forced target.
        let bolt_bend = ResolvedAbility::new(
            Effect::ChangeTargets {
                target: TargetFilter::Any,
                scope: RetargetScope::Single,
                forced_to: None,
            },
            vec![TargetRef::Object(aura_id)],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &bolt_bend, &mut events).unwrap();

        let WaitingFor::RetargetChoice {
            current_targets,
            legal_new_targets,
            ..
        } = &state.waiting_for
        else {
            panic!("expected RetargetChoice, got {:?}", state.waiting_for);
        };
        assert_eq!(current_targets, &vec![TargetRef::Object(host_a)]);
        // Discriminating assertion: the alternative host is offered, so the
        // player can actually redirect the Aura. Pre-fix this list was [host_a].
        assert!(
            legal_new_targets.contains(&TargetRef::Object(host_b)),
            "expected alternative enchantable host in legal targets, got {legal_new_targets:?}"
        );
        assert!(!legal_new_targets.contains(&TargetRef::Object(host_a)));
    }

    /// CR 608.2b + CR 115.7 + CR 303.4a: End-to-end regression for Bolt Bend
    /// retargeting an Aura spell, driving the real `stack::resolve_top` pipeline.
    /// Guards two stacked bugs:
    ///   1. `Effect::ChangeTargets` was absent from `Effect::target_filter()`, so
    ///      resolution-time re-validation (CR 608.2b) fell to the battlefield-only
    ///      default and dropped the stack-spell target → Bolt Bend always fizzled
    ///      before its effect ran (no `RetargetChoice`).
    ///   2. Once it stopped fizzling, the Aura's hosts had to be enumerated via
    ///      its `Keyword::Enchant` filter (CR 303.4a), not its placeholder effect.
    ///
    /// Pre-fix, `resolve_top` left `waiting_for == Priority` with Bolt Bend in the
    /// graveyard and the Aura untouched. Post-fix it pauses on `RetargetChoice`
    /// offering every other enchantable creature.
    #[test]
    fn bolt_bend_retargets_aura_spell_via_resolve_top() {
        use crate::types::ability::{FilterProp, TypedFilter};

        let mut state = GameState::new_two_player(42);

        // Current host + an alternative host on the battlefield.
        let host_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear A".into(),
            Zone::Battlefield,
        );
        let host_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear B".into(),
            Zone::Battlefield,
        );
        for id in [host_a, host_b] {
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Creature];
        }

        // Aura spell on the stack, targeting host_a, with the placeholder spell
        // ability the cast path synthesizes for Auras.
        let aura_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Test Aura".into(),
            Zone::Stack,
        );
        {
            let aura = state.objects.get_mut(&aura_id).unwrap();
            aura.card_types.core_types = vec![CoreType::Enchantment];
            aura.card_types.subtypes = vec!["Aura".to_string()];
            aura.keywords = vec![Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature(),
            ))];
        }
        let mut aura_spell_ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: String::new(),
                description: None,
            },
            vec![],
            aura_id,
            PlayerId(0),
        );
        ability_utils::assign_targets_in_chain(
            &state,
            &mut aura_spell_ability,
            &[TargetRef::Object(host_a)],
        )
        .expect("the Aura spell takes one target");
        state.stack.push_back(StackEntry {
            id: aura_id,
            source_id: aura_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(3),
                ability: Some(Box::new(aura_spell_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        // Bolt Bend on top of the stack, targeting the Aura spell, with its real
        // filter: (StackSpell & HasSingleTarget) | (StackAbility & HasSingleTarget).
        let single = TargetFilter::Typed(TypedFilter {
            type_filters: vec![],
            controller: None,
            properties: vec![FilterProp::HasSingleTarget],
        });
        let bb_filter = TargetFilter::Or {
            filters: vec![
                TargetFilter::And {
                    filters: vec![TargetFilter::StackSpell, single.clone()],
                },
                TargetFilter::And {
                    filters: vec![
                        TargetFilter::StackAbility {
                            controller: None,
                            tag: None,
                            kind: None,
                        },
                        single,
                    ],
                },
            ],
        };
        let bolt_bend = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Bolt Bend".into(),
            Zone::Stack,
        );
        let bb_ability = ResolvedAbility::new(
            Effect::ChangeTargets {
                target: bb_filter,
                scope: RetargetScope::Single,
                forced_to: None,
            },
            vec![TargetRef::Object(aura_id)],
            bolt_bend,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: bolt_bend,
            source_id: bolt_bend,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(4),
                ability: Some(Box::new(bb_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        crate::game::stack::resolve_top(&mut state, &mut events);

        // Bolt Bend must NOT fizzle: it pauses on RetargetChoice (the aura spell
        // stays on the stack awaiting the new host), rather than going to the
        // graveyard with waiting_for == Priority.
        let WaitingFor::RetargetChoice {
            current_targets,
            legal_new_targets,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "expected RetargetChoice (Bolt Bend fizzled instead), got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(current_targets, &vec![TargetRef::Object(host_a)]);
        assert!(
            legal_new_targets.contains(&TargetRef::Object(host_b)),
            "alternative enchantable host must be offered, got {legal_new_targets:?}"
        );
        assert!(state.stack.iter().any(|e| e.id == aura_id));

        // CR 115.7: A single-target retarget resolves through the universal
        // `ChooseTarget` board-click action — the player picks the new host
        // directly on the battlefield rather than through the dialog. The Aura
        // spell's target must update to the chosen host and priority resumes.
        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(host_b)),
            },
        )
        .expect("board-click retarget should succeed");

        let aura_targets = state
            .stack
            .iter()
            .find(|e| e.id == aura_id)
            .and_then(|e| e.ability())
            .map(|a| a.targets.clone())
            .expect("aura spell still on stack with targets");
        assert_eq!(
            aura_targets,
            vec![TargetRef::Object(host_b)],
            "ChooseTarget board-click must retarget the Aura to the chosen host"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// CR 115.7 + CR 109.4: Retargeting a mass effect that targets a player via
    /// a population filter ("tap all creatures target player controls" —
    /// `SetTapState { scope: All, target: Typed{Creature, controller:
    /// TargetPlayer} }`) must enumerate the *other* player as a legal new
    /// target. Such effects surface a player target slot, but their
    /// `Effect::target_filter()` is `None` (the `target` field is a
    /// resolution-time population scan). Pre-fix, `legal_new_targets` collapsed
    /// to the current target, so Deflecting Swat offered the retarget dialog but
    /// no actual alternative — the player could never redirect the spell.
    /// Regression test for the reported Deflecting Swat bug.
    #[test]
    fn retarget_mass_player_effect_offers_other_player() {
        use crate::types::ability::{ControllerRef, EffectScope, TapStateChange};

        let mut state = GameState::new_two_player(42);

        // "Tap all creatures target player controls" on the stack, cast by
        // PlayerId(1), currently targeting PlayerId(0).
        let spell_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Sleep-like Spell".into(),
            Zone::Stack,
        );
        let population_filter =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::TargetPlayer));
        let tap_ability = ResolvedAbility::new(
            Effect::SetTapState {
                target: population_filter,
                scope: EffectScope::All,
                state: TapStateChange::Tap,
            },
            vec![TargetRef::Player(PlayerId(0))],
            spell_id,
            PlayerId(1),
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(tap_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        // Deflecting Swat: ChangeTargets (scope All — "choose new targets")
        // targeting the spell, cast by PlayerId(0).
        let deflecting_swat = ResolvedAbility::new(
            Effect::ChangeTargets {
                target: TargetFilter::Any,
                scope: RetargetScope::All,
                forced_to: None,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &deflecting_swat, &mut events).unwrap();

        let WaitingFor::RetargetChoice {
            current_targets,
            legal_new_targets,
            ..
        } = &state.waiting_for
        else {
            panic!("expected RetargetChoice, got {:?}", state.waiting_for);
        };
        assert_eq!(current_targets, &vec![TargetRef::Player(PlayerId(0))]);
        // Discriminating assertion: the OTHER player must be offered so the
        // retarget can actually change the target. Pre-fix this was [Player(0)].
        assert!(
            legal_new_targets.contains(&TargetRef::Player(PlayerId(1))),
            "expected the other player offered as a legal new target, got {legal_new_targets:?}"
        );

        // CR 115.7d: Drive the production retarget action end-to-end — submitting
        // the new player must actually redirect the spell to PlayerId(1), so the
        // "tap all creatures" effect will resolve against the opponent's board.
        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::RetargetSpell {
                new_targets: vec![Some(TargetRef::Player(PlayerId(1)))],
            },
        )
        .expect("retarget submission should succeed");
        let new_targets = state
            .stack
            .iter()
            .find(|e| e.id == spell_id)
            .and_then(|e| e.ability())
            .map(|a| a.targets.clone())
            .expect("spell remains on stack with targets");
        assert_eq!(new_targets, vec![TargetRef::Player(PlayerId(1))]);
    }

    /// CR 115.7: Retarget effects operate on the existing targets of the target
    /// spell or ability. If the chosen stack entry has no targets, Deflecting
    /// Swat resolves as a no-op instead of opening an impossible
    /// `RetargetChoice` with zero slots.
    #[test]
    fn choose_new_targets_on_targetless_spell_resolves_without_choice() {
        let mut state = GameState::new_two_player(42);

        let targetless_spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Targetless Spell".into(),
            Zone::Stack,
        );
        let targetless_ability =
            ResolvedAbility::new(Effect::NoOp, vec![], targetless_spell, PlayerId(1));
        state.stack.push_back(StackEntry {
            id: targetless_spell,
            source_id: targetless_spell,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(targetless_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let deflecting_swat = ResolvedAbility::new(
            Effect::ChangeTargets {
                target: TargetFilter::Any,
                scope: RetargetScope::All,
                forced_to: None,
            },
            vec![TargetRef::Object(targetless_spell)],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &deflecting_swat, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::RetargetChoice { .. }),
            "targetless spell must not open RetargetChoice"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, GameEvent::EffectResolved { .. })),
            "targetless retarget should resolve as a no-op"
        );
        let targets = state
            .stack
            .front()
            .and_then(|entry| entry.ability())
            .map(|ability| ability.targets.clone())
            .expect("targetless spell remains on stack");
        assert!(targets.is_empty());
    }

    /// CR 115.7b: "Change a target ... to this permanent" still has to obey
    /// the targeted spell's own target restriction. Spellskite cannot become
    /// the target of "destroy target nonartifact creature" because it is an
    /// artifact creature.
    #[test]
    fn forced_retarget_ignores_illegal_self_target() {
        let mut state = GameState::new_two_player(42);

        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".into(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&bear).unwrap().card_types.core_types = vec![CoreType::Creature];

        let spellskite = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Spellskite".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&spellskite)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Artifact, CoreType::Creature];

        let spell_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Test Doom Blade".into(),
            Zone::Stack,
        );
        let nonartifact_creature = TargetFilter::Typed(
            TypedFilter::creature().with_type(TypeFilter::Non(Box::new(TypeFilter::Artifact))),
        );
        let destroy_ability = ResolvedAbility::new(
            Effect::Destroy {
                target: nonartifact_creature,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(bear)],
            spell_id,
            PlayerId(1),
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(3),
                ability: Some(Box::new(destroy_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let spellskite_ability = ResolvedAbility::new(
            Effect::ChangeTargets {
                target: TargetFilter::Any,
                scope: RetargetScope::OneOf,
                forced_to: Some(TargetFilter::SelfRef),
            },
            vec![TargetRef::Object(spell_id)],
            spellskite,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &spellskite_ability, &mut events).unwrap();

        let targets = state
            .stack
            .front()
            .and_then(|entry| entry.ability())
            .map(|ability| ability.targets.clone())
            .expect("targeted spell remains on stack");
        assert_eq!(targets, vec![TargetRef::Object(bear)]);
    }
}
