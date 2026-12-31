use crate::types::game_state::{GameRng, RandomDraw};
use crate::types::resolved_commands::DrawnResult;
use rand::Rng;
use std::collections::HashSet;

use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{
    effect_owns_resolution_zone_choice, AbilityDefinition, DieRollIgnoreRule, DieRollModifier,
    Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, ResolvingTriggerContext, WaitingFor};
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::resolution::{
    DieRollContinuation, PendingDieRoll, PendingDieRollInstruction, ResolutionFrame,
};
use crate::types::resolved_commands::ResolvedFrameTransition;

use super::{resolve_ability_chain_step, ResolutionProgress};
use crate::game::ability_utils::{
    build_resolved_from_def_with_targets_and_chain_root, inherit_result_branch_source_identity,
};

/// CR 706.3b + CR 608.2c: a direct or creation-time move reads the
/// entering population before its instruction can publish another one.
fn move_reads_incoming_set(effect: &Effect) -> bool {
    let operand = match effect {
        Effect::CreateDelayedTrigger {
            uses_tracked_set: true,
            effect,
            ..
        } => &*effect.effect,
        effect => effect,
    };
    operand.zone_move_tracked_set_id() == Some(TrackedSetId(0))
}

pub(super) fn table_reads_incoming_set(effect: &Effect) -> bool {
    let Effect::RollDie { results, .. } = effect else {
        return false;
    };
    results
        .iter()
        .any(|row| row_reads_incoming_set(&row.effect))
}

fn row_reads_incoming_set(def: &AbilityDefinition) -> bool {
    def.reads_return_result.is_none()
        && def.modal.is_none()
        && (move_reads_incoming_set(&def.effect)
            || table_reads_incoming_set(&def.effect)
            || (!def.effect.publishes_direct_tracked_set()
                && def
                    .sub_ability
                    .as_deref()
                    .is_some_and(row_reads_incoming_set)))
}

fn bind_row_input(def: &mut AbilityDefinition, input: Option<TrackedSetId>) {
    if def.reads_return_result.is_some() || def.modal.is_some() {
        return;
    }
    // Older phase-delayed rows carried a sentinel without the creation flag.
    // A phase change supplies no object that could bind that missing input.
    let unbound_phase_move = matches!(def.effect.as_ref(),
        Effect::CreateDelayedTrigger {
            condition: crate::types::ability::DelayedTriggerCondition::AtNextPhase { .. }
                | crate::types::ability::DelayedTriggerCondition::AtNextPhaseForPlayer { .. },
            effect, uses_tracked_set: false,
        } if effect.effect.zone_move_tracked_set_id() == Some(TrackedSetId(0)));
    if move_reads_incoming_set(&def.effect) || unbound_phase_move {
        let input = if unbound_phase_move { None } else { input };
        let operand = match def.effect.as_mut() {
            Effect::CreateDelayedTrigger {
                effect,
                uses_tracked_set,
                ..
            } => {
                *uses_tracked_set = input.is_some();
                effect.effect.as_mut()
            }
            effect => effect,
        };
        // A legacy frame with no captured input must never acquire a later
        // resolution's population while it waits for the player.
        if let Effect::ChangeZone { target, .. } | Effect::ChangeZoneAll { target, .. } = operand {
            *target = input.map_or(TargetFilter::None, |id| TargetFilter::TrackedSet { id });
        }
    }
    if let Effect::RollDie { results, .. } = def.effect.as_mut() {
        for row in results {
            bind_row_input(&mut row.effect, input);
        }
    }
    if !def.effect.publishes_direct_tracked_set() {
        if let Some(next) = def.sub_ability.as_deref_mut() {
            bind_row_input(next, input);
        }
    }
}

/// CR 706.2: Draw one natural result from the game's seeded RNG — "the number
/// indicated on the top face of the die before any modifiers."
///
/// Touches ONLY the RNG and its draw receipt: it emits no `GameEvent::DieRolled` and does not
/// stamp `die_result_this_resolution`. Rolling is separated from emission and stamping
/// because a die's fate is not known when it is rolled: under a CR 706.6 ignore
/// replacement (Barbarian Class, Pixie Guide, Wyll) the caller must roll every
/// die, decide which are ignored from the NATURALS, and only THEN emit
/// `DieRolled` — carrying the post-modifier value — for the survivors. An
/// ignored roll "is considered to have never happened" (CR 706.6), so it must
/// never emit `DieRolled`; only the display-only `DieRollIgnored` mirror reaches
/// the event log. Rules-facing readers (`game/trigger_matchers.rs`,
/// `game/contraptions.rs`, and the CR 611.2d snapshot in
/// `game/effects/effect.rs`) exclude that mirror.
///
/// `sides == 0` names no die and no distribution. `rand`'s `random_range`
/// asserts on an empty range, so it would panic mid-resolution; callers are
/// expected to filter that case out first (`execute_roll` treats it as a
/// prevented roll). This mirrors the guard defensively so no future caller can
/// reach the panic — a natural of 1 is the smallest legal face and keeps the
/// return total.
pub(crate) fn roll_natural(state: &mut GameState, sides: u8) -> u8 {
    if sides == 0 {
        debug_assert!(false, "CR 706.1: a die roll must have at least one side");
        return 1;
    }
    state.draw_receipted(|rng| {
        // CR 706.2: a forced-outcome proof's natural replaces the sample, which still advances
        // the generator as an unforced roll would.
        let sampled = sample_natural(rng, sides);
        let natural = crate::game::period_confirm::forced_natural(sides).unwrap_or(sampled);
        (natural, DrawnResult::Die { sides, natural })
    })
}

/// CR 706.2: the natural result of one roll of a `sides`-sided die, drawn from `rng`.
pub(crate) fn sample_natural(rng: &mut GameRng, sides: u8) -> u8 {
    rng.draw(RandomDraw::Outcome).random_range(1..=sides)
}

/// CR 706.2: Apply a die roll's (optional) modifier to a natural result.
///
/// The result is clamped to a u8-representable non-negative integer so a large
/// subtract doesn't wrap; branches with `min`/`max` already in u8 simply won't
/// match when the actual result is 0.
///
/// CR 608.2c: the modifier resolves in the resolving ability's context, so a
/// later instruction can name what an earlier target-selection clause chose
/// (the ability's chosen targets). Suspension-resume paths have no ability in
/// scope and pass `None`, in which case the parked context feeds the
/// distinguished parked-targets channel — the local members plus the
/// chain-root/legality/pin context indexed reads need, frozen at park time.
fn apply_modifier(
    state: &mut GameState,
    natural: u8,
    modifier: Option<&DieRollModifier>,
    controller: PlayerId,
    source_id: ObjectId,
    ability: Option<&ResolvedAbility>,
    parked: crate::game::filter::ParkedTargets<'_>,
) -> u8 {
    let Some(m) = modifier else {
        return natural;
    };
    // Carry the sign as the saturating operation rather than negating the
    // resolved delta: `-resolve_quantity(..)` would panic in debug builds (and
    // wrap in release) when the quantity resolves to `i32::MIN`.
    let resolve = |state: &GameState, value: &crate::types::ability::QuantityExpr| match ability {
        Some(ability) => {
            crate::game::quantity::resolve_quantity_with_targets(state, value, ability)
        }
        None => crate::game::quantity::resolve_quantity_with_parked_targets(
            state, value, controller, source_id, parked,
        ),
    };
    let combined = match m {
        DieRollModifier::Add { value } => (natural as i32).saturating_add(resolve(state, value)),
        DieRollModifier::Subtract { value } => {
            (natural as i32).saturating_sub(resolve(state, value))
        }
    };
    combined.clamp(0, u8::MAX as i32) as u8
}

/// CR 706.1 + CR 614.1a: Outcome of routing a die-roll instruction through the
/// CR 614 replacement pipeline.
pub(crate) enum RollProposal {
    /// The instruction rolls this many dice, ignoring one roll per CR 706.6
    /// rule in `ignore_rules` (empty when no replacement applied).
    Execute {
        count: u32,
        ignore_rules: Vec<DieRollIgnoreRule>,
    },
    /// CR 614.6: a replacement prevented the roll entirely — it never happens.
    Prevented,
    /// CR 616.1: the affected player must order competing replacements first.
    Suspended,
}

/// CR 706.1 + CR 614.1a: Route a die-roll instruction through the CR 614
/// replacement pipeline before touching the RNG, mirroring
/// `flip_coin::flip_through_replacement` (CR 705.1).
///
/// CR 706.1 scopes the event to the whole INSTRUCTION ("how many of those dice
/// to roll"), not to each die, which is why "roll two six-sided dice" proposes a
/// single `RollDice { count: 2 }` and a "whenever you roll one or more dice"
/// ability still sees one batch.
pub(crate) fn propose_roll(
    state: &mut GameState,
    player_id: PlayerId,
    count: u32,
    sides: u8,
    events: &mut Vec<GameEvent>,
) -> RollProposal {
    let proposed = ProposedEvent::RollDice {
        player_id,
        count,
        sides,
        ignore_rules: Vec::new(),
        applied: HashSet::new(),
    };

    // CR 603.6d + CR 614.12a + CR 611.3b: an as-enters roll is proposed on the
    // board before its event; every other roll on the live board.
    let (result, viewed_choice) =
        match crate::game::pre_entry_view::PreEntryRulesView::of_pending_roll(state) {
            Some(view) => {
                let viewed = view.replace(
                    state,
                    |board, events| replacement::replace_event(board, proposed, events),
                    events,
                );
                (viewed.result, viewed.choice)
            }
            None => (replacement::replace_event(state, proposed, events), None),
        };
    match result {
        ReplacementResult::Execute(event) => proposal_from_modified_event(event, count),
        ReplacementResult::Prevented => RollProposal::Prevented,
        ReplacementResult::NeedsChoice(choice_player) => {
            // CR 616.1: two or more applicable replacements — the affected
            // player orders them before the roll happens.
            state.set_waiting_for(viewed_choice.unwrap_or_else(|| {
                replacement::replacement_choice_waiting_for(choice_player, state)
            }));
            RollProposal::Suspended
        }
    }
}

/// CR 614.1a: Read a fully-applied `RollDice` event back into a proposal.
///
/// Shared by the inline path (`propose_roll`) and the CR 616.1 resume path
/// (`resume_roll_dice_after_replacement`), so both interpret a modified event
/// identically — the resume path must not re-derive the count or drop the
/// accumulated ignore rules. `fallback_count` is the unmodified instruction
/// count, used only when the pipeline handed back a foreign event.
pub(crate) fn proposal_from_modified_event(
    event: ProposedEvent,
    fallback_count: u32,
) -> RollProposal {
    match event {
        ProposedEvent::RollDice {
            count,
            ignore_rules,
            ..
        } => {
            if count == 0 {
                // CR 614.6: a replacement reduced the instruction to no dice.
                RollProposal::Prevented
            } else {
                RollProposal::Execute {
                    count,
                    ignore_rules,
                }
            }
        }
        // A different event was substituted, or nothing matched cleanly — treat
        // as the unmodified instruction rather than guessing at a foreign event.
        _ => RollProposal::Execute {
            count: fallback_count,
            ignore_rules: Vec::new(),
        },
    }
}

/// CR 706: Roll a die and execute the matching result branch.
///
/// CR 706.1 + CR 614.1a: the instruction is first proposed to the replacement
/// pipeline, so "if you would roll one or more dice, instead roll that many dice
/// plus one and ignore the lowest roll" raises the count before the RNG runs.
///
/// CR 706.2: every natural roll is taken from a uniform 1..=sides distribution
/// using the game's seeded RNG. When a CR 706.6 ignore rule applies and more
/// than one roll is tied at the extreme, resolution suspends on
/// `WaitingFor::DieKeepChoice` so the roller can break the tie; otherwise the
/// ignore set is unambiguous and `resume_after_ignore` runs inline. Emission of
/// `GameEvent::DieRolled`, the modifier, the results table, and the aggregate
/// stamp all live in `resume_after_ignore` — the single authority — so an
/// ignored roll never reaches any of them.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_step(state, ability, events).map(|_| ())
}

pub(crate) fn resolve_step(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionProgress, EffectError> {
    let (count_expr, sides, results, modifier) = match &ability.effect {
        Effect::RollDie {
            count,
            sides,
            results,
            modifier,
        } => (count, *sides, results, modifier.as_ref()),
        _ => return Err(EffectError::MissingParam("RollDie".to_string())),
    };

    // CR 706.1: Resolve how many dice of this kind to roll, in the ability's
    // context; clamp at zero (a 0-count roll is a no-op). Each die is rolled
    // independently with the same sides/modifier/results table.
    let count = resolve_quantity_with_targets(state, count_expr, ability).max(0) as u32;

    // CR 706.1: an instruction to roll zero dice names no dice, so nothing is
    // proposed (`roll_dice_matcher` refuses a zero-count roll anyway) and the
    // RNG is untouched. CR 706.4: the text says how to use the results; with
    // no dice rolled the total of those results is 0 (Hydradoodle's ruling:
    // "you won't roll any dice as it enters and it will be a 0/0"). Unlike a
    // replacement-prevented roll (CR 614.6, which keeps `None`), the
    // instruction's result is a determined zero, so a later "equal to the
    // total of those results" reader cannot fall through to another channel.
    // CR 608.2c: that zero is published like every instruction result, so a
    // continuation drain keeps it.
    if count == 0 {
        publish_die_result(state, Some(0));
        // CR 706.1: no dice were rolled, so no individual result exists for a
        // "for each even result" reader. Defense in depth alongside the
        // resolution-start clear in `stack::resolve_top`: no printed reader
        // reads the ledger without a preceding completed roll in its own
        // resolution.
        state.die_results_this_resolution.clear();
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::RollDie,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(ResolutionProgress::Complete);
    }

    // Slot context must be captured while `ability` is still in scope — past
    // the proposal below, a CR 616.1 suspension drops it.
    let parked = crate::game::targeting::capture_parked_slot_context(state, ability);
    let mut results_table = results.clone();
    for row in &mut results_table {
        bind_row_input(&mut row.effect, state.chain_tracked_set_id);
    }
    let instruction = PendingDieRollInstruction {
        source_id: ability.source_id,
        controller: ability.controller,
        // CR 706.6: the roller is the player instructed to ignore, and so the
        // player who breaks a tie among equal lowest rolls.
        roller: ability.controller,
        // CR 109.5 + CR 706.2: the printed controller the inline modifier
        // reads — captured independently of the roller so a scoped seat
        // keeps reading "you" as the printed player after a suspension.
        quantity_controller: Some(ability.original_controller.unwrap_or(ability.controller)),
        // CR 109.5 + CR 706.2: the ability's scoped-player binding, captured
        // alongside the printed controller so a resumed ScopedPlayer member
        // read measures the same seat the inline path measured.
        scoped_player: ability.scoped_player,
        targets: ability.targets.clone(),
        results_table,
        modifier: modifier.cloned(),
        // CR 706.4 + CR 608.2: carry the pre-existing die context across the
        // action boundary a replacement-ordering or keep choice would introduce.
        die_result: state.die_result_this_resolution,
        // CR 608.2c + CR 400.7e + CR 616.1: bind the rolling resolution before
        // replacement ordering can suspend it, including an explicitly empty scope.
        trigger_context: Some(ResolvingTriggerContext::capture(state).unwrap_or_else(|| {
            ResolvingTriggerContext {
                event: None,
                events: Vec::new(),
                match_count: None,
                damage_total: None,
                die_result: None,
            }
        })),
        // CR 706.3a: an `Effect::RollDie` resolution finishes here, in
        // `execute_roll`.
        continuation: DieRollContinuation::Resolution,
        // CR 608.2h: propagate so a counter-gated "that many" nested in a
        // results-table branch still resolves against the live chain-root
        // target once that branch runs (see
        // `build_resolved_from_def_with_chain_root`'s doc).
        chain_root_targets: ability.context.chain_root_targets.clone(),
        // CR 608.2b + CR 400.7: capture the declared-slot legality stamp and
        // the announced pins aligned with the chain-root list, so a resumed
        // indexed read applies the same slot/legality/incarnation authority
        // the live path would.
        illegal_target_slots: crate::game::targeting::carrier_illegal_slots(state, ability),
        chain_root_target_pins: ability
            .context
            .chain_root_targets
            .iter()
            .map(|target| match target {
                TargetRef::Object(id) => ability.occurrence_pin_for(*id),
                TargetRef::Player(_) => None,
            })
            .collect(),
        // CR 608.2c + CR 608.2b + CR 400.7: capture the slot-base declared
        // entries, the base offset, and the node's own pins through the
        // single capture authority — first-match pin lookup would collapse
        // repeated IDs, and raw root indexing ignores modal/downstream
        // offsets. Resume prefers these over the legacy chain-root list.
        // This capture ran through the single capture authority above, so
        // even an empty list is authoritative on resume.
        declared_capture: Some((&parked).into()),
        local_target_pins: parked.local_pins,
        keyed_target_incarnations: parked.keyed_target_incarnations,
        declared_player: Some(parked.declared_player),
    };

    // CR 706.1 + CR 614.1a: route the instruction through the replacement
    // pipeline before touching the RNG.
    //
    // CR 616.1: park the instruction context BEFORE proposing. Two applicable
    // die-roll replacements (Barbarian Class + Pixie Guide) suspend the resolver
    // on a `ReplacementChoice`, at which point `ability` is gone — the parked
    // frame is the only thing that carries the results table, the modifier, and
    // the targets to the resume path.
    state.pending_die_roll_instruction = Some(Box::new(instruction));
    let proposal = propose_roll(state, ability.controller, count, sides, events);
    if matches!(proposal, RollProposal::Suspended) {
        return Ok(ResolutionProgress::Waiting);
    }
    let instruction = *state
        .pending_die_roll_instruction
        .take()
        .expect("the just-proposed die instruction remains parked until execution");

    execute_roll(state, instruction, sides, proposal, events, Some(ability))
}

/// Publish an instruction result, unlike context replay or rollback. The nested
/// option records explicit clears and same-value writes for continuation drains.
fn publish_die_result(state: &mut GameState, result: Option<i32>) {
    state.die_result_this_resolution = result;
    state.die_result_publication = Some(result);
}

/// CR 706.1 + CR 706.6: Carry out a die-roll instruction once its replacement
/// proposal is known.
///
/// The single authority shared by the inline path (`resolve`) and the CR 616.1
/// resume path (`resume_roll_dice_after_replacement`), so an ordering choice
/// cannot silently take a different route than an unreplaced roll takes.
///
/// Returns typed progress for a suspended proposal, ignore choice or results
/// branch, and `ResolutionProgress::Complete` after the instruction settles.
fn execute_roll(
    state: &mut GameState,
    instruction: PendingDieRollInstruction,
    sides: u8,
    proposal: RollProposal,
    events: &mut Vec<GameEvent>,
    ability: Option<&ResolvedAbility>,
) -> Result<ResolutionProgress, EffectError> {
    // CR 706.1: a die roll is defined by its kind ("roll a d20"); a zero-sided
    // die names no distribution, so there is nothing to roll. This is not a
    // rules case but a fail-safe: `sides` reaches here from the proposed event,
    // and two callers can hand over 0 — the foreign-substitution fallback in
    // `resume_roll_dice_after_replacement` (a substituted non-`RollDice` event
    // carries no die kind) and the count-only replacement definition's
    // `Effect::RollDie { sides: 0, .. }`, whose sides ride the event rather than
    // the definition. Without this
    // guard `roll_natural`'s `random_range(1..=0)` panics mid-resolution inside
    // `rand`. Route it through the same no-op path as a prevented roll so the
    // resolution unwinds cleanly instead of aborting the game.
    let proposal = match proposal {
        RollProposal::Execute { .. } if sides == 0 => RollProposal::Prevented,
        other => other,
    };
    let (count, ignore_rules) = match proposal {
        RollProposal::Execute {
            count,
            ignore_rules,
        } => (count, ignore_rules),
        RollProposal::Prevented => {
            // CR 614.6: the roll never happened — no dice, no branches. Clear
            // any stale die result so "equal to the result" reads nothing.
            publish_die_result(state, None);
            state.die_results_this_resolution.clear();
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::RollDie,
                source_id: instruction.source_id,
                subject: None,
            });
            return Ok(ResolutionProgress::Complete);
        }
        RollProposal::Suspended => return Ok(ResolutionProgress::Waiting),
    };

    // CR 706.2: roll every die first, collecting NATURAL results. Nothing is
    // emitted yet — under CR 706.6 an ignored roll must never have happened.
    let naturals: Vec<u8> = (0..count).map(|_| roll_natural(state, sides)).collect();

    // CR 706.6: the ignore set is computed over the NATURALS, before any
    // modifier — no effect may apply to a roll that is about to be ignored. ONE
    // roll is ignored per applied replacement (CR 706.6 applies once per
    // instructing effect), which is why this consumes the whole rule list rather
    // than a single rule.
    //
    // The outcome separates the rolls that are FORCED out from the tie the
    // roller breaks. Barbarian Class's own ruling for its multi-copy case ("you
    // roll that many additional dice and ignore that many of the lowest rolls")
    // is exactly this: with two copies over `[4, 7, 7]` the 4 is determined and
    // only the two 7s are a choice. Offering a flat union instead would let the
    // roller drop both 7s and keep the 4.
    let outcome = DieRollIgnoreRule::ignore_outcome_for_rules(&ignore_rules, &naturals);

    let PendingDieRollInstruction {
        source_id,
        controller,
        roller,
        targets,
        results_table,
        modifier,
        die_result,
        trigger_context,
        // CR 706.3a: `execute_roll` is the RESOLUTION continuation. The
        // roll-to-visit tag is dispatched on before this point
        // (`resume_roll_dice_after_replacement`), so anything arriving here owns
        // the results-table route by construction.
        continuation: _,
        chain_root_targets,
        illegal_target_slots,
        chain_root_target_pins,
        declared_capture,
        local_target_pins,
        keyed_target_incarnations,
        declared_player,
        quantity_controller,
        scoped_player,
    } = instruction;

    let pending = PendingDieRoll {
        source_id,
        controller,
        roller,
        targets,
        sides,
        results: naturals,
        ignore_rules,
        results_table,
        modifier,
        die_result,
        // CR 706.3a: a freshly rolled instruction starts its results-table loop
        // at the first die with an empty aggregate.
        next_index: 0,
        running_total: 0,
        rolled_any: false,
        rolled_results: Vec::new(),
        // CR 706.6: the determined part of the ignore set, held so the resume
        // path drops it alongside whatever the roller picks from the tie.
        forced_ignored: outcome.forced.clone(),
        chain_root_targets,
        trigger_context,
        illegal_target_slots,
        chain_root_target_pins,
        declared_capture,
        local_target_pins,
        keyed_target_incarnations,
        declared_player,
        quantity_controller,
        scoped_player,
        // CR 706.3a + CR 608.2c: capture the enclosing chain's tracked set so
        // every surviving die's branch and post-roll continuation reads it.
        chain_tracked_set_id: state.chain_tracked_set_id,
    };

    // CR 706.6: when the ignored set is fully determined the roller has no
    // decision — resolve with no prompt. This covers "nothing is ignored" (no
    // replacement in play), "a unique lowest per rule", and the stacked-Lowest
    // run whose N lowest rolls are distinct.
    if !outcome.needs_choice() {
        return resume_after_ignore(state, pending, outcome.forced, events, ability);
    }

    // CR 706.6, 2nd sentence: "if multiple results are tied for the lowest, the
    // player chooses one of those rolls to be ignored." Only the TIED rolls are
    // offered, and only for the picks the forced set did not already cover — a
    // forced roll is not the roller's to keep.
    let picks = outcome.picks_from_tied();
    debug_assert!(
        picks > 0 && outcome.tied.len() > picks,
        "CR 706.6: a prompt is only correct when the roller has a real choice",
    );
    let tied_rolls_are_equal = outcome
        .tied
        .windows(2)
        .all(|pair| pending.results[pair[0]] == pending.results[pair[1]]);
    if state.unasked_mana_tail.is_some() && tied_rolls_are_equal {
        // CR 706.6: the tied rolls are equal, so ignoring any of them leaves the same
        // results. No player is asked here, so the engine picks.
        let mut ignored = outcome.forced;
        ignored.extend(outcome.tied.into_iter().take(picks));
        return resume_after_ignore(state, pending, ignored, events, ability);
    }
    let waiting = WaitingFor::DieKeepChoice {
        player: pending.roller,
        results: pending.results.clone(),
        ignorable_indices: outcome.tied,
        ignore_count: picks,
    };
    state
        .install_direct_choice_frame(ResolutionFrame::DieRoll(Box::new(pending)), waiting)
        .map_err(|error| EffectError::InvalidParam(format!("die-roll keep park: {error}")))?;
    Ok(ResolutionProgress::Waiting)
}

/// CR 616.1 + CR 706.1: Finish a die-roll instruction whose competing
/// replacements the affected player has now ordered.
///
/// Reached from the replacement-choice resume in `engine_replacement` once the
/// pipeline has applied every chosen replacement to the proposed event. The
/// bound modified event is authoritative — its raised count and its ACCUMULATED
/// ignore rules are read straight off it, never re-derived — and the parked
/// instruction frame supplies the resolution context (`results_table`,
/// `modifier`, `targets`, `source_id`) that the event does not carry.
///
/// Mirrors `resume_search_found_after_replacement`: the resume arm delegates
/// back into the effect's own authority instead of re-implementing it.
pub(crate) fn resume_roll_dice_after_replacement(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionProgress, EffectError> {
    let Some(instruction) = state.pending_die_roll_instruction.take() else {
        // No parked instruction: nothing proposed this roll through a path that
        // owns a continuation. Both production origins (`Effect::RollDie` and
        // the CR 703.4g roll-to-visit) park before proposing, so this is only
        // reachable for a foreign/synthetic `RollDice` event.
        return Ok(ResolutionProgress::Complete);
    };
    let sides = match &event {
        ProposedEvent::RollDice { sides, .. } => *sides,
        // CR 706.1: the die kind rides the event. A foreign substituted event
        // carries none, and `proposal_from_modified_event` treats that case as
        // the unmodified instruction.
        _ => 0,
    };
    // CR 706.1: the instruction's own count is already folded into the modified
    // event; the fallback only matters for a foreign substituted event, where
    // the single unmodified die is the honest reading.
    let proposal = proposal_from_modified_event(event, 1);

    // CR 701.52a + CR 703.4g: the roll-to-visit turn-based action owns its own
    // completion — it has no results table, applies no modifier, and stamps no
    // resolution context (neither the aggregate nor the individual-results
    // ledger), so it must not be routed through `execute_roll`.
    // Dispatched BEFORE the resolution-context restore below: the turn-based
    // action is not a resolution, so `die_result_this_resolution` must stay
    // cleared for it (its parked `die_result` is `None` by construction, and
    // restoring nothing is what leaves no stale value behind).
    if instruction.continuation == DieRollContinuation::RollToVisitAttractions {
        crate::game::attractions::complete_roll_to_visit(
            state,
            instruction.roller,
            proposal,
            events,
        );
        return Ok(ResolutionProgress::Complete);
    }

    // CR 608.2c + CR 400.7e + CR 616.1: replay only the instruction's owned
    // resolution scope. Legacy absence must not acquire ambient authority.
    let entry_die = state.die_result_this_resolution;
    let entry_publication = state.die_result_publication;
    let trigger_snapshot = instruction
        .trigger_context
        .as_ref()
        .map(|context| crate::game::triggers::push_resolving_trigger_context(state, context));
    state.die_result_this_resolution = instruction.die_result;
    let result = execute_roll(state, *instruction, sides, proposal, events, None);
    let exit_die = if result.is_ok() {
        state.die_result_this_resolution
    } else {
        state.die_result_publication = entry_publication;
        entry_die
    };
    if let Some(snapshot) = trigger_snapshot {
        crate::game::triggers::restore_trigger_event_context(state, snapshot);
    }
    state.die_result_this_resolution = exit_die;
    result
}

/// CR 706.4 + CR 608.2c: the immediate parent resumes with the completed
/// aggregate, replacing the partial per-survivor value captured at suspension.
///
/// CR 605.3b + CR 608.2c: when the roll was a mana ability's last instruction and that
/// ability was used while something else resolves, the active continuation belongs to that
/// outer resolution. It has no part in this roll.
pub(crate) fn publish_completed_result_to_parent(state: &mut GameState) {
    if state.counter_cost_root_is_due() {
        return;
    }
    let result = state.die_result_this_resolution;
    if let Some(context) = state
        .active_ability_continuation_frame_mut()
        .and_then(|frame| frame.pending.trigger_context.as_mut())
    {
        context.die_result = result;
    }
}

/// CR 706.3a + CR 608.2c: whether the stack top is a die-roll frame re-parked
/// mid-loop, after a results-table branch suspended, whose remaining dice a
/// priority-time drain may resume. A frame still at its first die is a pending
/// CR 706.6 keep prompt, which stays parked for `GameAction::SelectDieRolls`,
/// the only thing that knows the roller's picks.
pub(crate) fn active_die_roll_is_resumable(state: &GameState) -> bool {
    matches!(
        state.resolution_stack.active_die_roll(),
        Some(pending) if pending.next_index > 0
    )
}

/// CR 706.3a + CR 608.2c: Continue a die-roll instruction whose results-table
/// branch suspended for its own interactive choice.
///
/// Reached from the priority-time frame drain once that branch's choice has
/// settled. Only a MID-LOOP re-park is resumable here: such a frame carries a
/// non-zero `next_index`, set by `resume_after_ignore` when it re-parked. A
/// frame parked for the CR 706.6 ignore prompt still sits at cursor zero and is
/// owned exclusively by `GameAction::SelectDieRolls`, so this leaves it alone.
///
/// The ignore set is NOT recomputed. It was settled over the naturals before any
/// die was emitted (CR 706.6), and a tie the roller broke by hand is not
/// recoverable from the rules alone — re-deriving it could drop a different tied
/// roll than the one already committed to. The re-parked frame carries the
/// resolved set verbatim in `forced_ignored`, and this reuses it.
///
/// Fresh coin-keep, pre-roll replacement-ordering, and post-roll die suspensions
/// retain their owning scope, including explicit emptiness; legacy missing scope
/// is not reconstructed. The continuation drain preserves only writer-published
/// results, including a survivor before its branch pauses, a completed aggregate,
/// or an explicit clear. Replay is not publication; errors restore both entry
/// scalar and publication authority.
pub(crate) fn drain_active_die_roll(state: &mut GameState, events: &mut Vec<GameEvent>) {
    if !active_die_roll_is_resumable(state) {
        return;
    }
    let Ok(Some(pending)) = state.take_active_die_roll_frame() else {
        return;
    };

    // CR 706.4 + CR 608.2c: restore the instruction context; a completed
    // aggregate stays live until the parent's later instructions consume it.
    let prev_die_result = state.die_result_this_resolution;
    let entry_publication = state.die_result_publication;
    let trigger_snapshot = pending
        .trigger_context
        .as_ref()
        .map(|context| crate::game::triggers::push_resolving_trigger_context(state, context));
    state.die_result_this_resolution = pending.die_result;
    let ignore_indices = pending.forced_ignored.clone();
    match resume_after_ignore(state, pending, ignore_indices, events, None) {
        // Re-suspended on yet another branch choice: the frame re-parked itself
        // with the cursor advanced, so leave the restored context in place for
        // that continuation to read.
        Ok(ResolutionProgress::Waiting) => {}
        Ok(ResolutionProgress::Complete) => {
            publish_completed_result_to_parent(state);
            super::drain_pending_continuation(state, events);
            super::resume_resolution_frames(state, events);
        }
        Ok(ResolutionProgress::Queued) => {
            super::drain_pending_continuation(state, events);
            super::resume_resolution_frames(state, events);
        }
        Err(_) => {
            state.die_result_this_resolution = prev_die_result;
            state.die_result_publication = entry_publication;
        }
    }
    let exit_die = state.die_result_this_resolution;
    if let Some(snapshot) = trigger_snapshot {
        crate::game::triggers::restore_trigger_event_context(state, snapshot);
    }
    state.die_result_this_resolution = exit_die;
}

/// CR 706.6 + CR 614.1a: Finish a die-roll instruction once the ignored rolls
/// are known.
///
/// This is the SINGLE authority for everything that happens to a die after it is
/// rolled: it emits `GameEvent::DieRolled` for the survivors only (carrying the
/// post-modifier value), applies the modifier, consults the results table, and
/// stamps `die_result_this_resolution`. `resolve` never duplicates any of it —
/// the no-prompt fast path calls straight into here.
///
/// `ignore_indices` names the rolls that "never happened" (CR 706.6): they emit
/// only a display mirror, receive no modifier, run no results branch, and
/// contribute nothing to the aggregate.
///
/// Returns the branch verdict when its full instruction remains pending,
/// and Complete when all survivors and their branches have settled; the
/// caller then drains the continuation back to Priority.
///
/// CR 706.3b + CR 400.7 + CR 113.7a: a results-table row is part of the ability
/// that rolled. The shared dice/coin policy transfers an activated carrier's
/// post-cost stamp or a matching triggered carrier's full source provenance;
/// missing or foreign authority leaves the branch unchanged.
pub(crate) fn resume_after_ignore(
    state: &mut GameState,
    pending: PendingDieRoll,
    ignore_indices: Vec<usize>,
    events: &mut Vec<GameEvent>,
    ability: Option<&ResolvedAbility>,
) -> Result<ResolutionProgress, EffectError> {
    let PendingDieRoll {
        source_id,
        controller,
        roller,
        targets,
        sides,
        results,
        ignore_rules,
        mut results_table,
        modifier,
        die_result,
        // CR 706.3a + CR 608.2c: where the per-die loop resumes, and the
        // aggregate accumulated so far. Non-zero only when a previous pass
        // suspended inside an interactive results branch.
        next_index,
        running_total,
        rolled_any: already_rolled_any,
        mut rolled_results,
        // The already-settled ignore set arrives as the `ignore_indices`
        // argument (the caller unions the roller's picks into it), so the
        // frame's own copy is only a carrier across the suspension.
        forced_ignored: _,
        chain_root_targets,
        trigger_context,
        illegal_target_slots,
        chain_root_target_pins,
        declared_capture,
        local_target_pins,
        keyed_target_incarnations,
        declared_player,
        quantity_controller,
        scoped_player,
        chain_tracked_set_id,
    } = pending;

    // CR 706.3a + CR 608.2c: On initial entry (`next_index == 0`), fall back to
    // the live `state.chain_tracked_set_id` for legacy v17 frames that did not
    // serialize the field; on subsequent re-entries after a paused branch
    // (`next_index > 0`), trust the captured `chain_tracked_set_id` so a
    // branch's own tracked-set rebind cannot bleed into later dice or siblings.
    let entry_tracked_set = if next_index == 0 {
        chain_tracked_set_id.or(state.chain_tracked_set_id)
    } else {
        chain_tracked_set_id
    };

    // CR 706.3b + CR 608.2c: bind every outstanding row to the frame's
    // captured input before a branch can suspend and park the table again.
    // The legacy fallback above restores chain state but cannot supply a
    // missing operand for a saved row.
    for row in &mut results_table {
        bind_row_input(&mut row.effect, chain_tracked_set_id);
    }

    // Clear any resolving keep choice so a re-suspension below is unambiguous
    // for `super::waits_for_resolution_choice`, mirroring `resume_after_keep`.
    if matches!(state.waiting_for, WaitingFor::DieKeepChoice { .. }) {
        state.set_waiting_for(WaitingFor::Priority { player: controller });
    }

    let mut total_actual = running_total;
    let mut rolled_any = already_rolled_any;

    // CR 614.1c + CR 614.12 + CR 113.6: this is the one seam that knows both which
    // roll this is and that its source has not entered: a card whose parked entry
    // is pending, or a token copy still being created (CR 111.1 + CR 707.2).
    let pre_entry_source =
        crate::game::engine_replacement::entrant_has_not_entered(state, source_id)
            .then_some(source_id);
    // CR 603.2 + CR 603.10 + CR 603.2c: this pass's stamped rolls, whose
    // observers are collected together, as rolled, at either exit below.
    let mut as_enters_rolls: Vec<GameEvent> = Vec::new();

    // CR 706.3a: resume at the first die that has not yet run its branch. A
    // fresh instruction starts at 0; a resume after an interactive branch starts
    // just past the die that suspended, so no branch runs twice and none is
    // skipped.
    for (index, natural) in results
        .iter()
        .copied()
        .enumerate()
        .skip(next_index.min(results.len()))
    {
        // CR 706.6: an ignored roll is considered never to have happened — no
        // modifier, no results branch, no aggregate contribution. It still
        // emits a DISPLAY-ONLY `DieRollIgnored` mirror (natural value) so the
        // UI can show what the lowest roll was; no rules consumer may read it.
        if ignore_indices.contains(&index) {
            events.push(GameEvent::DieRollIgnored {
                player_id: roller,
                sides,
                result: natural,
            });
            continue;
        }

        // CR 706.2: apply the modifier to produce this die's actual result.
        // CR 109.5: a resumed modifier reads the printed controller captured
        // at park — the same authority the inline path reads live — not the
        // acting seat. Pre-field frames keep the legacy acting read.
        let actual = apply_modifier(
            state,
            natural,
            modifier.as_ref(),
            quantity_controller.unwrap_or(controller),
            source_id,
            ability,
            crate::game::filter::ParkedTargets {
                local: &targets,
                local_pins: &local_target_pins,
                root: &chain_root_targets,
                illegal_slots: &illegal_target_slots,
                root_pins: &chain_root_target_pins,
                declared_capture: declared_capture.as_ref(),
                keyed_target_incarnations: &keyed_target_incarnations,
                declared_player,
                scoped_player,
            },
        );

        // CR 706.2 + CR 706.6: emit the authoritative die-roll event ONCE, with
        // the post-modifier value already resolved, and only for a surviving
        // roll. This single emission rule is what keeps the die-roll trigger
        // layer, `game/contraptions.rs`'s roll-difference scan, and
        // `game/effects/effect.rs`'s CR 611.2d snapshot all seeing survivors
        // only.
        let rolled = GameEvent::DieRolled {
            player_id: roller,
            sides,
            result: Some(actual),
            pre_entry_source,
        };
        // CR 603.2 + CR 113.6 + CR 614.1c: an entrant's own as-enters roll is part
        // of its entry, so it is held with that entry, and what it triggered is
        // placed with it by the settled release, not by whichever action made it.
        if pre_entry_source.is_some() {
            as_enters_rolls.push(rolled.clone());
        }
        events.push(rolled);
        // CR 706.4: record this survivor's individual result for "for each
        // even result" readers once the instruction completes.
        rolled_results.push(actual);

        let actual_amount = i32::from(actual);
        total_actual = total_actual.saturating_add(actual_amount);
        rolled_any = true;

        // CR 706.2 + CR 706.3a: The stored value is this die's actual result
        // while its results-table branch resolves.
        publish_die_result(state, Some(actual_amount));

        // CR 706.3a: Find the matching result branch and resolve its effect.
        // Each die consults the same table independently.
        if let Some(branch) = results_table
            .iter()
            .find(|b| actual >= b.min && actual <= b.max)
        {
            // CR 608.2c: Branch bodies are full `AbilityDefinition`s (player_scope,
            // sub_abilities, conditions, etc.). `ResolvedAbility::new` with only the
            // effect drops `player_scope`, so "each opponent loses N life" on a d20
            // table (Herald of Hadar) incorrectly hit the controller (#2026).
            // CR 706.3a + CR 608.2d: a row that owns a resolution zone choice
            // ("a land card from among those cards") picks from its own
            // population as it resolves; the roll's bound objects are not its
            // pick.
            let row_targets = if effect_owns_resolution_zone_choice(
                &branch.effect.effect,
                branch.effect.target_choice_timing,
            ) {
                Vec::new()
            } else {
                targets.clone()
            };
            let mut sub = build_resolved_from_def_with_targets_and_chain_root(
                &branch.effect,
                source_id,
                controller,
                row_targets,
                chain_root_targets.clone(),
            );
            // CR 706.3b + CR 400.7: the row is part of the ability that rolled, so
            // it acts for the object that ability captured.
            inherit_result_branch_source_identity(state, &mut sub);
            // CR 706.3a + CR 608.2c: the advanced die owner is installed before the branch, so a
            // branch that suspends leaves it beneath the branch's entire child stack.
            let resumed = PendingDieRoll {
                source_id,
                controller,
                roller,
                quantity_controller,
                scoped_player,
                targets: targets.clone(),
                sides,
                results: results.clone(),
                ignore_rules: ignore_rules.clone(),
                results_table: results_table.clone(),
                modifier: modifier.clone(),
                die_result,
                // Resume at the die AFTER the one whose branch runs now.
                next_index: index + 1,
                running_total: total_actual,
                rolled_any,
                rolled_results: rolled_results.clone(),
                // CR 706.6: carry the ALREADY-SETTLED ignore set forward
                // verbatim. It was decided over the naturals before any die
                // was emitted, and a tie the roller broke by hand is not
                // re-derivable from the rules — recomputing it on resume
                // could silently pick a different tied roll than the one the
                // roller committed to.
                forced_ignored: ignore_indices.clone(),
                chain_root_targets: chain_root_targets.clone(),
                trigger_context: trigger_context.clone(),
                illegal_target_slots: illegal_target_slots.clone(),
                chain_root_target_pins: chain_root_target_pins.clone(),
                declared_capture: declared_capture.clone(),
                local_target_pins: local_target_pins.clone(),
                keyed_target_incarnations: keyed_target_incarnations.clone(),
                declared_player,
                chain_tracked_set_id: entry_tracked_set,
            };
            state
                .resolve_and_apply_frame_transition(ResolvedFrameTransition::Push {
                    frame: ResolutionFrame::DieRoll(Box::new(resumed)),
                })
                .map_err(|error| {
                    EffectError::InvalidParam(format!("die-roll frame pre-install: {error}"))
                })?;
            // CR 706.3b + CR 608.2c: an independent row producer publishes
            // its own result for its continuation. Appending that result to
            // the entering set would change what later dice and siblings read.
            let publishes_row_result = sub.effect.publishes_direct_tracked_set()
                && super::next_sub_needs_tracked_set(&sub)
                && !super::node_consumes_tracked_set(&sub);
            state.chain_tracked_set_id = entry_tracked_set.filter(|_| !publishes_row_result);
            let progress =
                match super::with_iteration_return_result_occurrence(state, &sub, |state| {
                    resolve_ability_chain_step(state, &sub, events, 1)
                }) {
                    Ok(progress) => progress,
                    Err(error) => {
                        state.chain_tracked_set_id = entry_tracked_set;
                        // An erroring branch leaves no die owner behind it.
                        if matches!(
                            state.resolution_stack.last(),
                            Some(ResolutionFrame::DieRoll(_))
                        ) {
                            state.take_active_die_roll_frame().map_err(|pop| {
                                EffectError::InvalidParam(format!("die-roll frame pop: {pop}"))
                            })?;
                        }
                        return Err(error);
                    }
                };

            // CR 608.2c + CR 706.3a: a branch may itself have paused for a
            // player choice. The instruction is NOT finished — every die after
            // this one still owes its own branch, and CR 706.4's aggregate spans
            // all of them — so the pre-installed frame stays parked with the
            // cursor advanced past this die and the running aggregate carried.
            // The choice's own resume path re-enters here and continues the loop.
            if matches!(
                progress,
                ResolutionProgress::Queued | ResolutionProgress::Waiting
            ) {
                hold_as_enters_rolls(state, &mut as_enters_rolls);
                return Ok(progress);
            }
            state.take_active_die_roll_frame().map_err(|error| {
                EffectError::InvalidParam(format!("die-roll frame pop: {error}"))
            })?;
        }
    }

    if rolled_any {
        // CR 706.4 + CR 706.6: aggregate over SURVIVING dice only — an ignored
        // roll "never happened", so it contributes nothing to "equal to the
        // result(s)". For no-table rolls the outer sub_ability is resolved by
        // the caller after this function returns, so leave the aggregate
        // available: it must read all surviving dice, not just the last one.
        publish_die_result(state, Some(total_actual));
    } else {
        publish_die_result(state, None);
    }
    // CR 706.4 + CR 706.6: publish every surviving die's individual result
    // (empty when every roll was ignored) for "for each even result" and
    // "if you rolled 6 exactly seven times" readers later in this resolution.
    state.die_results_this_resolution = rolled_results;

    // CR 706.3b + CR 608.2c: restore the enclosing chain's tracked set on
    // completion so any post-roll sibling reads the pre-roll set rather than
    // whatever the last die's branch happened to bind or clear.
    state.chain_tracked_set_id = entry_tracked_set;

    hold_as_enters_rolls(state, &mut as_enters_rolls);
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::RollDie,
        source_id,
        subject: None,
    });

    Ok(ResolutionProgress::Complete)
}

/// CR 603.2 + CR 603.10 + CR 603.2c: hold this pass's as-enters rolls, with what
/// they triggered as they were rolled, beside their entry.
fn hold_as_enters_rolls(state: &mut GameState, as_enters_rolls: &mut Vec<GameEvent>) {
    if !as_enters_rolls.is_empty() {
        crate::game::engine_replacement::hold_as_enters_roll_occurrence(
            state,
            std::mem::take(as_enters_rolls),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0};
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, BounceSelection, DieResultBranch, QuantityExpr,
        TargetFilter,
    };
    use crate::types::game_state::{ParkedEntry, ParkedEntryState, StackEntry, StackEntryKind};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    /// An entrant on the battlefield, and its entry event.
    fn entrant_and_entry(state: &mut GameState) -> (ObjectId, GameEvent) {
        let entrant = crate::game::zones::create_object(
            state,
            CardId(900),
            PlayerId(0),
            "Entrant".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();
        crate::game::zones::record_and_emit_entry_from_no_zone(state, entrant, &mut events)
            .expect("entered");
        let entry = events
            .into_iter()
            .find(|event| matches!(event, GameEvent::ZoneChanged { .. }))
            .expect("entry event");
        (entrant, entry)
    }

    /// The `pre_entry_source` of each die `source` rolls, with two dice.
    fn stamps_of_two_dice(state: &mut GameState, source: ObjectId) -> Vec<Option<ObjectId>> {
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 2 },
                sides: 6,
                results: vec![],
                modifier: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(state, &ability, &mut events).expect("the roll resolves");
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DieRolled {
                    pre_entry_source, ..
                } => Some(*pre_entry_source),
                _ => None,
            })
            .collect()
    }

    /// CR 614.1c + CR 614.12 + CR 113.6: every die of an instruction its source
    /// makes before its entry happened names that source; any other roll names
    /// no one.
    #[test]
    fn a_pending_sources_dice_are_all_stamped() {
        let mut state = GameState::new_two_player(42);
        let (entrant, entry) = entrant_and_entry(&mut state);
        state.deferred_entry_events = vec![ParkedEntry::pending(entry, None)];
        assert_eq!(
            stamps_of_two_dice(&mut state, entrant),
            vec![Some(entrant), Some(entrant)]
        );

        let mut state = GameState::new_two_player(42);
        let (entrant, _) = entrant_and_entry(&mut state);
        assert_eq!(stamps_of_two_dice(&mut state, entrant), vec![None, None]);
    }

    /// CR 603.2: a completed entry happened, so its entrant's later roll is an
    /// ordinary roll, though the entry still waits for its collector. No printed
    /// route rolls in this window (no chain puts a permanent onto the battlefield
    /// and then rolls), so this row is direct.
    #[test]
    fn a_completed_sources_dice_are_not_stamped() {
        let mut state = GameState::new_two_player(42);
        let (entrant, entry) = entrant_and_entry(&mut state);
        state.deferred_entry_events = vec![ParkedEntry {
            event: entry,
            state: ParkedEntryState::Completed,
            entry_attack: None,
            held_triggers: Vec::new(),
        }];
        assert_eq!(stamps_of_two_dice(&mut state, entrant), vec![None, None]);
    }

    const GRANT_AN_ADVANTAGE: &str = "If you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.";

    /// A board for an as-enters roll by a token copy still being created, whose
    /// batch has already committed a Wyll, Blade of Frontiers token, and with
    /// `residents` (Barbarian Class, Pixie Guide) on P0's battlefield. The roll's
    /// instruction is parked, as `resolve_step` parks it before proposing.
    fn pre_entry_roll_board(residents: bool) -> GameState {
        let mut scenario = GameScenario::new();
        let co_entrant = scenario
            .add_creature_from_oracle(
                P0,
                "Wyll, Blade of Frontiers",
                1,
                1,
                &format!(
                    "{GRANT_AN_ADVANTAGE}\nWhenever you roll one or more dice, put a +1/+1 counter on Wyll."
                ),
            )
            .id();
        if residents {
            scenario.add_enchantment_from_oracle(P0, "Barbarian Class", GRANT_AN_ADVANTAGE);
            scenario.add_creature_from_oracle(
                P0,
                "Pixie Guide",
                1,
                3,
                &format!("Flying\nGrant an Advantage — {GRANT_AN_ADVANTAGE}"),
            );
        }
        let mut state = scenario.build().state().clone();
        crate::game::layers::flush_layers(&mut state);
        let roller = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        let token = crate::game::game_object::GameObject::new(
            roller,
            CardId(0),
            P0,
            "Hammer Jammer".to_string(),
            Zone::Battlefield,
        );
        state.liminal_entries.insert(
            roller,
            crate::types::game_state::LiminalEntry {
                required_attack: None,
                blocking_attacker: None,
                copy_settlement: None,
                object: crate::types::game_state::LiminalEntrant::Token(
                    crate::types::game_state::TokenProjection::materialize(token),
                ),
                name: "Hammer Jammer".to_string(),
                source_id: roller,
                controller: P0,
                enters_attacking: false,
                attack_destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                attach_to: None,
                sacrifice_at: None,
                remaining_count: 0,
                created_ids: vec![co_entrant],
                copy_resume: None,
                spec_resume: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enter_with_counters: Vec::new(),
                kind: crate::types::game_state::LiminalEntryKind::Token,
                replacement_applied: HashSet::new(),
            },
        );
        state.pending_die_roll_instruction = Some(Box::new(PendingDieRollInstruction {
            source_id: roller,
            controller: P0,
            roller: P0,
            targets: Vec::new(),
            results_table: Vec::new(),
            modifier: None,
            die_result: None,
            trigger_context: None,
            continuation: DieRollContinuation::Resolution,
            chain_root_targets: Vec::new(),
            illegal_target_slots: Vec::new(),
            chain_root_target_pins: Vec::new(),
            declared_capture: None,
            quantity_controller: None,
            scoped_player: None,
            local_target_pins: Vec::new(),
            keyed_target_incarnations: Vec::new(),
            declared_player: None,
        }));
        state
    }

    /// `state` with the fields a pre-entry proposal hands to the game put back
    /// as `before` had them.
    fn without_the_handover(state: &GameState, before: &GameState) -> GameState {
        let mut rest = state.clone();
        rest.pending_replacement = before.pending_replacement.clone();
        rest.replacement_auto_choice_tail = before.replacement_auto_choice_tail.clone();
        rest.loop_decision_tally = before.loop_decision_tally;
        rest.waiting_for = before.waiting_for.clone();
        rest.resolved_rules_journal = before.resolved_rules_journal.clone();
        rest.action_prompt_node = before.action_prompt_node;
        rest
    }

    /// The journal entries the proposal appended that carry a command: exactly its prompt write.
    fn assert_journals_only_its_prompt(state: &GameState, before: &GameState) {
        let commands: Vec<_> = state
            .resolved_rules_journal
            .entries()
            .iter()
            .skip(before.resolved_rules_journal.entries().len())
            .filter_map(|entry| entry.command.as_ref())
            .collect();
        assert!(
            matches!(
                commands.as_slice(),
                [crate::types::resolved_commands::ResolvedRulesCommand::PromptTransition(command)]
                    if command.transition
                        == crate::types::resolved_commands::ResolvedPromptTransition::Prompt {
                            expected_old: before.waiting_for.clone(),
                            resulting: state.waiting_for.clone(),
                        }
            ),
            "the proposal journals its prompt write and nothing else: {commands:?}"
        );
    }

    /// U-V2. CR 603.6d + CR 614.12 + CR 616.1: an as-enters roll is proposed on
    /// the pre-entry board, so a co-entrant's roll replacement does not apply, and
    /// the proposal writes nothing to the game but its typed handover: the pending
    /// record, the remembered-order tail, the loop-decision tally and the prompt.
    #[test]
    fn a_pre_entry_proposal_writes_only_its_handover() {
        // Inline: the co-entrant Wyll is the only replacement source, and it is
        // not on the pre-entry board.
        let mut state = pre_entry_roll_board(false);
        let before = state.clone();
        let mut events = Vec::new();
        let proposal = propose_roll(&mut state, P0, 1, 6, &mut events);
        assert!(
            matches!(
                proposal,
                RollProposal::Execute { count: 1, ref ignore_rules } if ignore_rules.is_empty()
            ),
            "the co-entrant's replacement does not apply"
        );
        assert!(state.pending_replacement.is_none());
        assert!(without_the_handover(&state, &before) == before);

        // Paused: the two residents' replacements are ordered; the co-entrant's
        // is not among them.
        let mut state = pre_entry_roll_board(true);
        let before = state.clone();
        let proposal = propose_roll(&mut state, P0, 1, 6, &mut events);
        assert!(matches!(proposal, RollProposal::Suspended));
        assert_journals_only_its_prompt(&state, &before);
        let WaitingFor::ReplacementChoice { candidates, .. } = &state.waiting_for else {
            panic!("expected the ordering prompt, got {:?}", state.waiting_for);
        };
        let mut names: Vec<&str> = candidates.iter().map(|c| c.source_name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["Barbarian Class", "Pixie Guide"]);
        assert_eq!(
            state
                .pending_replacement
                .as_ref()
                .map(|pending| pending.candidates.len()),
            Some(2),
            "the view's pending record is the game's"
        );
        assert!(without_the_handover(&state, &before) == before);

        // CR 104.4b + CR 733: no saved order can answer a die roll's prompt (its
        // replacements' branches can prompt, so the auto-choice key refuses them),
        // so the pipeline records no loop decision here; the handover of the tally
        // is tested on `PreEntryRulesView::replace` itself.
        assert!(crate::game::replacement::replacement_auto_choice_key(&state).is_none());
    }

    /// The stamp's wire: it round-trips, an older payload decodes to no stamp, and
    /// an unstamped event writes no key.
    #[test]
    fn the_stamp_serializes_only_when_present() {
        let roll = |pre_entry_source| GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 6,
            result: Some(3),
            pre_entry_source,
        };
        let stamped = roll(Some(ObjectId(7)));
        let mut wire = serde_json::to_value(&stamped).expect("serializes");
        assert_eq!(
            serde_json::from_value::<GameEvent>(wire.clone()).expect("decodes"),
            stamped
        );
        let data = wire["data"].as_object_mut().expect("the event's data");
        assert_eq!(data.remove("pre_entry_source"), Some(7.into()));
        assert_eq!(
            serde_json::from_value::<GameEvent>(wire).expect("decodes"),
            roll(None)
        );
        let unstamped = serde_json::to_value(roll(None)).expect("serializes");
        assert!(unstamped["data"].get("pre_entry_source").is_none());
    }

    #[test]
    fn roll_die_emits_event_and_resolves_branch() {
        let mut state = GameState::new_two_player(42);
        let branch = DieResultBranch {
            min: 1,
            max: 20,
            effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
            )),
        };
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![branch],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        // Add a card to draw
        crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            crate::types::zones::Zone::Library,
        );

        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());

        // Should have DieRolled event
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::DieRolled { sides: 20, .. })));
        // Branch covers 1-20, so it always matches — player drew a card
        assert_eq!(state.players[0].hand.len(), 1);
    }

    #[test]
    fn roll_die_no_matching_branch() {
        let mut state = GameState::new_two_player(42);
        // Branch only covers 21+ (impossible on d20), so no effect fires
        let branch = DieResultBranch {
            min: 21,
            max: 30,
            effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
            )),
        };
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![branch],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::DieRolled { .. })));
        assert_eq!(state.players[0].hand.len(), 0);
    }

    #[test]
    fn roll_die_without_branches() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 6,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        // Just emits the die rolled event with no branch resolution
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::DieRolled { sides: 6, .. })));
    }

    /// CR 706.2: "Roll a d20 and add the number of cards in your hand" — the
    /// modifier shifts the natural roll upward. We choose a generous branch
    /// covering 1..=40 so the test is RNG-deterministic regardless of seed.
    #[test]
    fn roll_die_add_modifier_shifts_result_upward() {
        let mut state = GameState::new_two_player(42);
        // Seed two cards into the controller's hand so the modifier resolves to 2.
        state.players[0]
            .hand
            .push_back(crate::types::identifiers::ObjectId(100));
        state.players[0]
            .hand
            .push_back(crate::types::identifiers::ObjectId(101));
        let branch = DieResultBranch {
            min: 1,
            max: 40,
            effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
            )),
        };
        // Add a card to draw.
        crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            crate::types::zones::Zone::Library,
        );
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![branch],
                modifier: Some(DieRollModifier::Add {
                    value: QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::HandSize {
                            player: crate::types::ability::PlayerScope::Controller,
                        },
                    },
                }),
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let result = events
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => *result,
                _ => None,
            })
            .expect("DieRolled event should be present");
        // Natural roll ∈ 1..=20, modifier = +2 (two cards in hand), so actual ∈ 3..=22.
        assert!(
            (3..=22).contains(&result),
            "actual result {result} should reflect +2 modifier"
        );
    }

    /// CR 706.2: "Roll a d20 and subtract the number of cards in your hand" —
    /// the modifier shifts the natural roll downward. With many cards in
    /// hand, the actual result can be 0 or below, which clamps to 0.
    #[test]
    fn roll_die_subtract_modifier_clamps_at_zero() {
        let mut state = GameState::new_two_player(42);
        // Twenty-five cards in hand → modifier resolves to 25; any d20 roll
        // produces actual ≤ 0, which clamps to 0.
        for i in 0..25 {
            state.players[0]
                .hand
                .push_back(crate::types::identifiers::ObjectId(200 + i));
        }
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: Some(DieRollModifier::Subtract {
                    value: QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::HandSize {
                            player: crate::types::ability::PlayerScope::Controller,
                        },
                    },
                }),
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let result = events
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => *result,
                _ => None,
            })
            .expect("DieRolled event should be present");
        assert_eq!(result, 0, "subtract modifier should clamp at 0");
    }

    /// CR 706.2: With a seeded RNG, rolling the same die twice from two
    /// identically-seeded states must produce the same natural result.
    /// This is foundational for replays and AI-search determinism.
    #[test]
    fn roll_die_with_seeded_rng_is_deterministic() {
        let mut state_a = GameState::new_two_player(7);
        let mut state_b = GameState::new_two_player(7);
        let ability = |state_seed: PlayerId| {
            ResolvedAbility::new(
                Effect::RollDie {
                    count: QuantityExpr::Fixed { value: 1 },
                    sides: 20,
                    results: vec![],
                    modifier: None,
                },
                vec![],
                ObjectId(1),
                state_seed,
            )
        };
        let mut ev_a = Vec::new();
        let mut ev_b = Vec::new();
        resolve(&mut state_a, &ability(PlayerId(0)), &mut ev_a).unwrap();
        resolve(&mut state_b, &ability(PlayerId(0)), &mut ev_b).unwrap();
        let r_a = ev_a
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => *result,
                _ => None,
            })
            .unwrap();
        let r_b = ev_b
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => *result,
                _ => None,
            })
            .unwrap();
        assert_eq!(r_a, r_b, "identically-seeded RNG must roll the same result");
    }

    /// CR 706.1: All sides in the supported set produce results in 1..=sides.
    /// This sweeps a representative slice of polyhedral dice to ensure the
    /// RNG range is correct for every die size used in Magic (d4, d6, d8,
    /// d10, d12, d20, d100).
    #[test]
    fn roll_die_produces_value_in_range_for_each_die_size() {
        for sides in [4_u8, 6, 8, 10, 12, 20, 100] {
            let mut state = GameState::new_two_player(sides as u64);
            let ability = ResolvedAbility::new(
                Effect::RollDie {
                    count: QuantityExpr::Fixed { value: 1 },
                    sides,
                    results: vec![],
                    modifier: None,
                },
                vec![],
                ObjectId(1),
                PlayerId(0),
            );
            // Roll fifty times per size; every roll must be in 1..=sides.
            for _ in 0..50 {
                let mut events = Vec::new();
                resolve(&mut state, &ability, &mut events).unwrap();
                let r = events
                    .iter()
                    .find_map(|e| match e {
                        GameEvent::DieRolled { result, .. } => *result,
                        _ => None,
                    })
                    .unwrap();
                assert!((1..=sides).contains(&r), "d{sides} result {r} out of range");
            }
        }
    }

    /// CR 706.2 + CR 608.2c: After a RollDie resolves, the actual result is
    /// stamped into `state.last_effect_amount` so a follow-up sub-ability with
    /// `AbilityCondition::PreviousEffectAmount` can gate on it. This is the
    /// channel that powers "If the result is 0 or less, discard your hand"
    /// (Deck of Many Things) and analogous result-conditional riders.
    #[test]
    fn roll_die_stamps_last_effect_amount_for_chain() {
        use crate::types::ability::{AbilityCondition, Comparator};
        let mut state = GameState::new_two_player(7);
        // No modifier: actual result == natural ∈ 1..=20, always > 0.
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        let result = events
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => result.map(i32::from),
                _ => None,
            })
            .expect("DieRolled event must be present");
        assert_eq!(
            state.last_effect_amount,
            Some(result),
            "last_effect_amount must mirror the actual rolled result so PreviousEffectAmount conditions can read it"
        );
        // And the AbilityCondition resolver consumes that channel correctly.
        let cond = AbilityCondition::PreviousEffectAmount {
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
            channel: crate::types::ability::DamageChannel::Total,
        };
        let dummy = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "probe".into(),
                description: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        assert!(
            crate::game::effects::evaluate_condition(&cond, &state, &dummy),
            "result {result} ≥ 1, so the PreviousEffectAmount(GE, 1) condition must hold"
        );
    }

    /// CR 706.2 (Deck of Many Things, end-to-end): "Roll a d20 and subtract
    /// the number of cards in your hand. If the result is 0 or less, discard
    /// your hand." With 25 cards in hand the modifier dominates any d20 →
    /// actual clamps to 0, so the conditional Discard sub-ability MUST fire.
    #[test]
    fn roll_die_conditional_subability_fires_when_result_le_zero() {
        use crate::types::ability::{
            AbilityCondition, Comparator, DieRollModifier, PlayerScope, QuantityRef, TargetFilter,
        };
        let mut state = GameState::new_two_player(42);
        // Seed 25 real hand objects so the modifier (-25) overpowers any
        // d20 natural roll and the Discard has cards to actually move.
        for i in 0..25 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(2000 + i as u64),
                PlayerId(0),
                format!("Card {i}"),
                crate::types::zones::Zone::Hand,
            );
        }
        let hand_before = state.players[0].hand.len();
        // Conditional Discard guarded by "result ≤ 0".
        let discard = ResolvedAbility::new(
            Effect::Discard {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::HandSize {
                        player: PlayerScope::Controller,
                    },
                },
                target: TargetFilter::Controller,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                unless_filter: None,
                filter: None,
                min_count: 0,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .condition(AbilityCondition::PreviousEffectAmount {
            comparator: Comparator::LE,
            rhs: QuantityExpr::Fixed { value: 0 },
            channel: crate::types::ability::DamageChannel::Total,
        });
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: Some(DieRollModifier::Subtract {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::Controller,
                        },
                    },
                }),
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .sub_ability(discard);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        // Roll clamped to 0; condition LE 0 holds; controller discards hand.
        assert_eq!(
            state.players[0].hand.len(),
            0,
            "result ≤ 0 should fire the guarded Discard, emptying the hand from {hand_before}"
        );
    }

    /// CR 706.2 (Deck of Many Things, end-to-end): "Roll a d20 and subtract
    /// the number of cards in your hand. If the result is 0 or less, discard
    /// your hand." With zero cards in hand the modifier is 0 → natural roll
    /// (≥ 1) wins → result ≥ 1, so the conditional Discard MUST NOT fire.
    #[test]
    fn roll_die_conditional_subability_skipped_when_result_positive() {
        use crate::types::ability::{
            AbilityCondition, AggregateFunction, Comparator, DieRollModifier, PlayerScope,
            QuantityRef, TargetFilter,
        };
        let mut state = GameState::new_two_player(7);
        // Seed two real hand objects; with 0 cards we'd test nothing — we want
        // visible objects that would have been discarded had the gate broken.
        for i in 0..2 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(3000 + i as u64),
                PlayerId(0),
                format!("Card {i}"),
                crate::types::zones::Zone::Hand,
            );
        }
        // Modifier reads opponent's hand size (which is 0) so the result
        // equals the natural d20 ≥ 1.
        let discard = ResolvedAbility::new(
            Effect::Discard {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::HandSize {
                        player: PlayerScope::Controller,
                    },
                },
                target: TargetFilter::Controller,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                unless_filter: None,
                filter: None,
                min_count: 0,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .condition(AbilityCondition::PreviousEffectAmount {
            comparator: Comparator::LE,
            rhs: QuantityExpr::Fixed { value: 0 },
            channel: crate::types::ability::DamageChannel::Total,
        });
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: Some(DieRollModifier::Subtract {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::Opponent {
                                aggregate: AggregateFunction::Sum,
                            },
                        },
                    },
                }),
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .sub_ability(discard);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        // Result ≥ 1, so the LE 0 gate fails and the Discard is skipped.
        assert_eq!(
            state.players[0].hand.len(),
            2,
            "result ≥ 1 must not fire the guarded Discard"
        );
    }

    /// CR 706.2: After a RollDie resolves, the actual result is stamped into
    /// `state.die_result_this_resolution` so an inline "equal to
    /// the result" sub_ability (no results table) reads the roll via
    /// `QuantityRef::EventContextAmount`. The stamped value must equal the
    /// `DieRolled` event's result.
    ///
    /// CR 706.2 + CR 706.4: unchanged across the CR 706.6 ignore work. With no
    /// die-roll replacement registered, `resolve` takes the no-prompt path into
    /// `resume_after_ignore`, which emits one `DieRolled` for the single
    /// survivor and stamps the survivors-only aggregate — one survivor, so the
    /// aggregate equals that die's actual result and the event still agrees
    /// with the stamp. This test now covers that path, not the old inline loop.
    #[test]
    fn roll_die_stamps_die_result_this_resolution() {
        let mut state = GameState::new_two_player(7);
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let result = events
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => *result,
                _ => None,
            })
            .expect("DieRolled event must be present");
        assert_eq!(
            state.die_result_this_resolution,
            Some(i32::from(result)),
            "die_result_this_resolution must mirror the actual rolled result"
        );
    }

    /// CR 706.4 (issue #1602, building-block guard): "roll a d20. You create a
    /// number of Treasure tokens equal to the result." With a
    /// triggering combat-damage event of 6 already set, the inline sub_ability
    /// whose count is `EventContextAmount` must consume the ROLL, not the 6.
    /// Modeled with a Draw sub_ability (count == EventContextAmount) so we can
    /// assert exactly `result` cards were drawn.
    #[test]
    fn roll_die_subability_reads_roll_not_trigger_event() {
        use crate::types::ability::{QuantityRef, TargetFilter, TargetRef};
        let mut state = GameState::new_two_player(7);
        // Seed enough library cards that any d20 result (≤ 20) can be drawn.
        for i in 0..20 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(4000 + i as u64),
                PlayerId(0),
                format!("Card {i}"),
                crate::types::zones::Zone::Library,
            );
        }
        // The triggering event carries amount 6 (combat damage). If the cascade
        // is wrong, the sub_ability would draw 6 instead of the rolled result.
        state.current_trigger_event = Some(GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(1)),
            amount: 6,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        });
        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .sub_ability(draw);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        let rolled = events
            .iter()
            .find_map(|e| match e {
                GameEvent::DieRolled { result, .. } => result.map(usize::from),
                _ => None,
            })
            .expect("DieRolled event must be present");
        assert!(
            (1..=20).contains(&rolled),
            "d20 result out of range: {rolled}"
        );
        assert_eq!(
            state.players[0].hand.len(),
            rolled,
            "sub_ability must draw cards equal to the rolled result ({rolled}), not the combat damage (6)"
        );
    }

    /// CR 706.4: For a no-table effect that rolls multiple dice, an inline
    /// `EventContextAmount` consumer reads the total of all die results, not
    /// the final die's result.
    #[test]
    fn roll_die_multi_count_subability_reads_total_results() {
        use crate::types::ability::{QuantityRef, TargetFilter, TargetRef};
        let mut state = GameState::new_two_player(7);
        for i in 0..12 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(6000 + i as u64),
                PlayerId(0),
                format!("Card {i}"),
                crate::types::zones::Zone::Library,
            );
        }
        state.current_trigger_event = Some(GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(1)),
            amount: 20,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        });
        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 2 },
                sides: 6,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .sub_ability(draw);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        let rolls: Vec<usize> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::DieRolled {
                    result: Some(result),
                    sides: 6,
                    ..
                } => Some(usize::from(*result)),
                _ => None,
            })
            .collect();
        assert_eq!(rolls.len(), 2, "count == 2 must emit two rolls");
        let total: usize = rolls.iter().sum();
        assert_eq!(
            state.die_result_this_resolution,
            Some(total as i32),
            "resolution context must retain the aggregate die result"
        );
        assert_eq!(
            state.players[0].hand.len(),
            total,
            "sub_ability must draw the total of {rolls:?}, not the last die or the triggering damage"
        );
    }

    /// CR 706.1: If the requested number of dice resolves to 0, no die is
    /// rolled. CR 706.4 leaves the use of the results to the ability's text, and
    /// the total of no results is 0 (Hydradoodle's ruling), so an inline
    /// `EventContextAmount` consumer reads 0 — never the stale die result.
    #[test]
    fn roll_die_count_zero_clears_stale_die_result() {
        use crate::types::ability::{QuantityRef, TargetFilter};
        let mut state = GameState::new_two_player(7);
        for i in 0..10 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(7000 + i as u64),
                PlayerId(0),
                format!("Card {i}"),
                crate::types::zones::Zone::Library,
            );
        }
        state.die_result_this_resolution = Some(9);
        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 0 },
                sides: 6,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
        .sub_ability(draw);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, GameEvent::DieRolled { .. })),
            "count 0 must not emit a die roll"
        );
        assert_eq!(state.die_result_this_resolution, Some(0));
        assert_eq!(
            state.players[0].hand.len(),
            0,
            "zero dice must not leak a stale die result into the sub_ability"
        );
    }

    /// Issue #2026 (Herald of Hadar): d20 table branches with `player_scope:
    /// Opponent` must drain opponents, not the activator.
    #[test]
    fn roll_die_result_branch_preserves_opponent_player_scope() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::PlayerFilter;
        use crate::types::format::FormatConfig;

        let branch_def = parse_effect_chain("each opponent loses 2 life", AbilityKind::Spell);
        assert_eq!(
            branch_def.player_scope,
            Some(PlayerFilter::Opponent),
            "parser must stamp Opponent scope on each-opponent lose life"
        );

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let branch = DieResultBranch {
            min: 1,
            max: 20,
            effect: Box::new(branch_def),
        };
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![branch],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].life, 20,
            "activator must not lose life from opponent-scoped branch"
        );
        assert_eq!(
            (state.players[1].life, state.players[2].life),
            (18, 18),
            "each opponent must lose 2 life"
        );
    }

    /// CR 706.1: "Roll two six-sided dice" rolls `count` independent dice,
    /// emitting one `DieRolled` event per die, each in 1..=sides.
    #[test]
    fn roll_die_count_two_emits_two_rolls() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 2 },
                sides: 6,
                results: vec![],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let rolls: Vec<u8> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::DieRolled {
                    result: Some(result),
                    sides: 6,
                    ..
                } => Some(*result),
                _ => None,
            })
            .collect();
        assert_eq!(rolls.len(), 2, "count == 2 must emit two DieRolled events");
        assert!(
            rolls.iter().all(|r| (1..=6).contains(r)),
            "every die result must be in 1..=6, got {rolls:?}"
        );
    }

    /// CR 706.6 display mirror: an ignored die emits `DieRollIgnored` carrying
    /// its NATURAL value, alongside the survivors' `DieRolled` events.
    /// Removing the mirror emission flips the ignored assertion; the survivor
    /// assertions pin that the mirror changes nothing else.
    #[test]
    fn ignored_rolls_emit_display_mirror_alongside_survivors() {
        let mut state = GameState::new_two_player(42);
        let pending = PendingDieRoll {
            source_id: ObjectId(1),
            controller: PlayerId(0),
            roller: PlayerId(0),
            quantity_controller: None,
            scoped_player: None,
            targets: vec![],
            sides: 20,
            results: vec![4, 17],
            ignore_rules: vec![],
            results_table: vec![],
            modifier: None,
            die_result: None,
            next_index: 0,
            running_total: 0,
            rolled_any: false,
            rolled_results: Vec::new(),
            forced_ignored: vec![],
            chain_root_targets: vec![],
            trigger_context: None,
            illegal_target_slots: vec![],
            chain_root_target_pins: vec![],
            // Hand-built without a capture: no declared context, so the
            // legacy path applies (no indexed reads run here either way).
            declared_capture: None,
            local_target_pins: vec![],
            keyed_target_incarnations: vec![],
            declared_player: None,
            chain_tracked_set_id: None,
        };
        let mut events = Vec::new();
        let waiting = resume_after_ignore(&mut state, pending, vec![0], &mut events, None).unwrap();
        assert_eq!(
            waiting,
            ResolutionProgress::Complete,
            "no branches means no suspension"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::DieRollIgnored {
                    player_id: PlayerId(0),
                    sides: 20,
                    result: 4
                }
            )),
            "the ignored lowest die must emit its natural value, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::DieRolled {
                    player_id: PlayerId(0),
                    sides: 20,
                    result: Some(17),
                    ..
                }
            )),
            "the surviving die must still emit DieRolled, got {events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::DieRolled { .. }))
                .count(),
            1,
            "exactly one survivor event, got {events:?}"
        );
    }

    /// CR 706.1: Each die independently consults the results table, so a
    /// count-2 roll resolves the matching branch twice. With a branch covering
    /// the entire 1..=6 face range and a Draw effect, the controller draws once
    /// per die — two cards total.
    #[test]
    fn roll_die_count_two_resolves_branch_per_die() {
        let mut state = GameState::new_two_player(42);
        let branch = DieResultBranch {
            min: 1,
            max: 6,
            effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
            )),
        };
        // Seed enough library cards for both draws.
        for i in 0..5 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(5000 + i as u64),
                PlayerId(0),
                format!("Card {i}"),
                crate::types::zones::Zone::Library,
            );
        }
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 2 },
                sides: 6,
                results: vec![branch],
                modifier: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        // Branch covers all faces, so it fires once per die — two draws.
        assert_eq!(
            state.players[0].hand.len(),
            2,
            "each of the two dice must resolve the 1..=6 branch, drawing one card per die"
        );
    }

    /// A d20 whose only row returns the roll's own source to its owner's hand, the
    /// shape of Loathsome Troll's "Return this card to your hand".
    fn self_return_roll(source: ObjectId) -> ResolvedAbility {
        let row = DieResultBranch {
            min: 1,
            max: 20,
            effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Bounce {
                    target: TargetFilter::SelfRef,
                    destination: None,
                    selection: BounceSelection::Targeted,
                },
            )),
        };
        ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![row],
                modifier: None,
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    /// Install the activated-ability stack entry for `source`'s roll as the entry
    /// being resolved, stamped with `incarnation`: the carrier a die-result branch
    /// reads.
    fn install_activated_carrier(state: &mut GameState, source: ObjectId, incarnation: u64) {
        let mut carrier = self_return_roll(source);
        carrier.set_source_incarnation_recursive(Some(incarnation));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(900),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(carrier),
            },
        });
    }

    /// CR 706.3b + CR 400.7 + CR 113.7a: a die-result row is part of the ability
    /// that rolled, so "return this card to your hand" in a row of an ACTIVATED
    /// ability acts for the object that activation captured. A card exiled and
    /// returned to the graveyard in response is a new object and is not returned.
    ///
    /// The blink happens BEFORE the carrier is installed: moving the source while
    /// the carrier is installed would record a CR 400.7j relatch and make the stale
    /// frame current, so the relatch reach-guard is part of the row.
    ///
    /// Reverting the stamp turns the first row red: the unstamped branch frame
    /// binds the new object and returns it.
    #[test]
    fn a_blinked_graveyard_source_is_not_bound_by_its_die_branch() {
        use crate::game::zones;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        // Where the source ends up when its roll's branch resolves.
        let run = |blink: bool, stamp_with_live_incarnation: bool| -> Zone {
            let mut state = GameState::new_two_player(42);
            let source = zones::create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Probe Troll".to_string(),
                Zone::Graveyard,
            );
            let captured = state.objects[&source].incarnation;
            if blink {
                let mut events = Vec::new();
                zones::move_to_zone(&mut state, source, Zone::Exile, &mut events);
                zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
                assert_ne!(
                    state.objects[&source].incarnation, captured,
                    "reach-guard: the blinked card is a new object"
                );
            }
            let stamp = if stamp_with_live_incarnation {
                state.objects[&source].incarnation
            } else {
                captured
            };
            install_activated_carrier(&mut state, source, stamp);
            assert!(
                state.resolution_source_relatch.is_none(),
                "reach-guard: the blink recorded no relatch that would make the stale frame current"
            );

            let mut events = Vec::new();
            resolve(&mut state, &self_return_roll(source), &mut events).unwrap();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, GameEvent::DieRolled { sides: 20, .. })),
                "reach-guard: the die rolled"
            );
            state.objects[&source].zone
        };

        assert_eq!(
            run(true, false),
            Zone::Graveyard,
            "the blinked card is a new object and is not returned"
        );
        assert_eq!(
            run(false, false),
            Zone::Hand,
            "paired control: without a blink the captured object is returned"
        );
        assert_eq!(
            run(true, true),
            Zone::Hand,
            "paired control: a carrier stamped with the current incarnation returns the card"
        );
    }
}

#[cfg(test)]
mod preroll_tests {
    use super::*;
    use crate::game::{
        scenario::{GameScenario, P0},
        zones,
    };
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, DieResultBranch, QuantityExpr, QuantityRef, TargetFilter,
    };
    use crate::types::game_state::{GameRng, PersistedGameState, StackEntry, StackEntryKind};
    use crate::types::zones::{EtbTapState, Zone};

    fn empty() -> ResolvingTriggerContext {
        ResolvingTriggerContext {
            event: None,
            events: vec![],
            match_count: None,
            damage_total: None,
            die_result: None,
        }
    }

    fn install(state: &mut GameState, context: &ResolvingTriggerContext) {
        state.current_trigger_event = context.event.clone();
        state.current_trigger_events = context.events.clone();
        state.current_trigger_match_count = context.match_count;
        state.die_result_this_resolution = context.die_result;
    }

    fn assert_scope(state: &GameState, context: &ResolvingTriggerContext) {
        assert_eq!(state.current_trigger_event, context.event);
        assert_eq!(state.current_trigger_events, context.events);
        assert_eq!(state.current_trigger_match_count, context.match_count);
    }

    fn gain(value: i32) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value },
                player: TargetFilter::Controller,
            },
        )
    }

    fn move_between(origin: Zone, destination: Zone) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(origin),
                destination,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )
    }

    fn successor() -> AbilityDefinition {
        let mut branch = move_between(Zone::Graveyard, Zone::Battlefield);
        branch.sub_ability = Some(Box::new(move_between(Zone::Battlefield, Zone::Hand)));
        branch
    }

    // Typed ownership fixtures supplement the public Murder producer regressions.
    // Both actual replacement clauses run through resolve_step and continue_replacement.
    fn fixture(
        branch: AbilityDefinition,
        sides: u8,
    ) -> (
        GameState,
        ObjectId,
        ResolvingTriggerContext,
        ResolvingTriggerContext,
    ) {
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Scope owner", 2, 2).id();
        scenario.with_cards_in_hand(P0, &["Discard", "Spare"]);
        scenario.add_enchantment_from_oracle(P0, "Barbarian Class", "If you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.");
        scenario.add_creature_from_oracle(P0, "Pixie Guide", 1, 3, "Flying\nGrant an Advantage — If you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.");
        let mut state = scenario.build().state().clone();
        let mut events = vec![];
        zones::move_to_zone(&mut state, source, Zone::Exile, &mut events);
        let foreign = events
            .iter()
            .find(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == source))
            .unwrap()
            .clone();
        zones::move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
        let provenance = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        events.clear();
        zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        let departure = events
            .iter()
            .find(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == source))
            .unwrap()
            .clone();
        let owned = ResolvingTriggerContext {
            event: Some(departure.clone()),
            events: vec![departure],
            match_count: Some(3),
            damage_total: None,
            die_result: None,
        };
        let ambient = ResolvingTriggerContext {
            event: Some(foreign.clone()),
            events: vec![foreign],
            match_count: Some(41),
            damage_total: None,
            die_result: Some(79),
        };
        let mut carrier = ResolvedAbility::new(Effect::NoOp, vec![], source, P0);
        carrier.set_trigger_source_recursive(provenance);
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(900),
            source_id: source,
            controller: P0,
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(carrier),
                condition: None,
                trigger_event: owned.event.clone(),
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state.resolving_trigger_firing = Some(crate::types::identifiers::TriggerFiring::Ordinary);
        install(&mut state, &owned);
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides,
                modifier: None,
                results: vec![DieResultBranch {
                    min: 1,
                    max: sides,
                    effect: Box::new(branch),
                }],
            },
            vec![],
            source,
            P0,
        );
        assert_eq!(
            resolve_step(&mut state, &ability, &mut vec![]).unwrap(),
            ResolutionProgress::Waiting
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice {
                candidate_count: 2,
                ..
            }
        ));
        assert_eq!(
            state
                .pending_die_roll_instruction
                .as_ref()
                .unwrap()
                .trigger_context,
            Some(owned.clone())
        );
        let seed = (0..100_000)
            .find(|&seed| {
                let mut rng = GameRng::seed_from_u64(seed);
                [1, 2, 3]
                    .into_iter()
                    .all(|n| rng.draw(RandomDraw::Outcome).random_range(1..=sides) == n.min(sides))
            })
            .unwrap();
        state.rng_seed = seed;
        state.rng = GameRng::seed_from_u64(seed);
        (state, source, owned, ambient)
    }

    fn modified(state: &mut GameState) -> ProposedEvent {
        let ReplacementResult::Execute(event @ ProposedEvent::RollDice { .. }) =
            replacement::continue_replacement(state, 1, &mut vec![])
        else {
            panic!("both real replacements must finish as RollDice");
        };
        state.waiting_for = WaitingFor::Priority { player: P0 };
        event
    }

    fn consume_caller_count(state: &mut GameState, source: ObjectId) {
        state.die_result_this_resolution = None;
        let before = state.players[0].life;
        let consumer = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        super::super::resolve_ability_chain(state, &consumer, &mut vec![], 0).unwrap();
        assert_eq!(state.players[0].life, before + 41);
    }

    #[test]
    fn preroll_owned_empty_nonempty_and_legacy_scopes() {
        for mode in ["own", "empty", "foreign", "legacy"] {
            for restore in 0..4 {
                let (mut state, source, owned, foreign) = fixture(successor(), 3);
                let context = match mode {
                    "own" => Some(owned.clone()),
                    "empty" => Some(empty()),
                    "foreign" => Some(foreign.clone()),
                    "legacy" => None,
                    _ => unreachable!(),
                };
                state
                    .pending_die_roll_instruction
                    .as_mut()
                    .unwrap()
                    .trigger_context = context.clone();
                state.capture_rng_word_pos();
                state = match restore {
                    0 => state,
                    1 => serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap(),
                    2 => serde_json::from_value::<PersistedGameState>(
                        serde_json::to_value(PersistedGameState::capture(state)).unwrap(),
                    )
                    .unwrap()
                    .into_game_state()
                    .unwrap(),
                    3 => serde_json::from_value::<PersistedGameState>(
                        serde_json::to_value(state).unwrap(),
                    )
                    .unwrap()
                    .into_game_state()
                    .unwrap(),
                    _ => unreachable!(),
                };
                state.rehydrate_rng();
                assert_eq!(
                    state
                        .pending_die_roll_instruction
                        .as_ref()
                        .unwrap()
                        .trigger_context,
                    context
                );
                let mut caller = if mode == "own" { foreign } else { owned };
                caller.match_count = Some(41);
                caller.die_result = Some(79);
                let event = modified(&mut state);
                install(&mut state, &caller);
                assert!(state.current_trigger_event.is_some());
                assert!(!state.current_trigger_events.is_empty());
                let mut events = vec![];
                assert_eq!(
                    resume_roll_dice_after_replacement(&mut state, event, &mut events).unwrap(),
                    ResolutionProgress::Complete
                );
                assert_scope(&state, &caller);
                assert_eq!(state.die_result_this_resolution, Some(3));
                // CR 400.7e + CR 400.7j: only the owned departure (or legacy
                // no-push ambient departure) authorizes the effect's second move.
                let destinations: Vec<_> = events
                    .iter()
                    .filter_map(|e| match e {
                        GameEvent::ZoneChanged { object_id, to, .. } if *object_id == source => {
                            Some(*to)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    destinations,
                    if matches!(mode, "own" | "legacy") {
                        vec![Zone::Battlefield, Zone::Hand]
                    } else {
                        vec![Zone::Battlefield]
                    },
                    "{mode}, restore={restore}"
                );
                consume_caller_count(&mut state, source);
            }
        }
    }

    #[test]
    fn preroll_legacy_missing_scope_is_not_recaptured() {
        let (mut state, source, owned, foreign) = fixture(successor(), 1);
        state
            .pending_die_roll_instruction
            .as_mut()
            .unwrap()
            .trigger_context = None;
        let event = modified(&mut state);
        install(&mut state, &owned);
        assert_eq!(
            resume_roll_dice_after_replacement(&mut state, event, &mut vec![]).unwrap(),
            ResolutionProgress::Waiting
        );
        let pending = state.take_active_die_roll_frame().unwrap().unwrap();
        assert!(pending.trigger_context.is_none());
        install(&mut state, &foreign);
        let mut events = vec![];
        assert_eq!(
            resume_after_ignore(&mut state, pending, vec![0, 1], &mut events, None).unwrap(),
            ResolutionProgress::Complete
        );
        assert_eq!(state.objects[&source].zone, Zone::Battlefield);
        assert!(events.iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == source)));
    }

    #[test]
    fn preroll_errors_restore_all_caller_channels() {
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(|| {
                for mode in ["own", "empty", "legacy"] {
                    for links in [2, 22] {
                        for entry_publication in [None, Some(None), Some(Some(83))] {
                            let mut branch = gain(1);
                            for _ in 0..links {
                                let mut parent = gain(1);
                                parent.sub_ability = Some(Box::new(branch));
                                branch = parent;
                            }
                            let (mut state, source, owned, caller) = fixture(branch, 3);
                            state
                                .pending_die_roll_instruction
                                .as_mut()
                                .unwrap()
                                .trigger_context = match mode {
                                "own" => Some(owned),
                                "empty" => Some(empty()),
                                "legacy" => None,
                                _ => unreachable!(),
                            };
                            let event = modified(&mut state);
                            install(&mut state, &caller);
                            state.die_result_publication = entry_publication;
                            let before = state.players[0].life;
                            let mut events = vec![];
                            let result =
                                resume_roll_dice_after_replacement(&mut state, event, &mut events);
                            if links == 22 {
                                assert_eq!(result, Err(EffectError::ChainTooDeep));
                                assert!(state.players[0].life > before);
                                assert_eq!(state.die_result_this_resolution, Some(79));
                                assert_eq!(state.die_result_publication, entry_publication);
                                assert!(events.iter().any(|event| matches!(
                                    event,
                                    GameEvent::DieRolled {
                                        result: Some(_),
                                        ..
                                    }
                                )));
                                assert!(!events.iter().any(|e| matches!(
                                    e,
                                    GameEvent::EffectResolved {
                                        kind: EffectKind::RollDie,
                                        ..
                                    }
                                )));
                            } else {
                                assert_eq!(result.unwrap(), ResolutionProgress::Complete);
                                assert_eq!(state.players[0].life, before + 3);
                                assert_eq!(state.die_result_this_resolution, Some(3));
                                assert_eq!(state.die_result_publication, Some(Some(3)));
                            }
                            assert_scope(&state, &caller);
                            consume_caller_count(&mut state, source);
                        }
                    }
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn preroll_fresh_empty_capture_excludes_later_departure() {
        let (mut state, source, owned, _) = fixture(successor(), 3);
        let instruction = state.pending_die_roll_instruction.take().unwrap();
        state.pending_replacement = None;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        install(&mut state, &empty());
        let ability = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 3,
                modifier: None,
                results: instruction.results_table,
            },
            vec![],
            source,
            P0,
        );
        assert_eq!(
            resolve_step(&mut state, &ability, &mut vec![]).unwrap(),
            ResolutionProgress::Waiting
        );
        assert_eq!(
            state
                .pending_die_roll_instruction
                .as_ref()
                .unwrap()
                .trigger_context,
            Some(empty())
        );
        let event = modified(&mut state);
        install(&mut state, &owned);
        let mut events = vec![];
        resume_roll_dice_after_replacement(&mut state, event, &mut events).unwrap();
        assert_eq!(state.objects[&source].zone, Zone::Battlefield);
        assert!(events.iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == source)));
        assert_scope(&state, &owned);
    }

    #[test]
    fn preroll_success_publishes_waiting_complete_and_empty_outputs() {
        for mode in ["complete", "waiting", "prevented", "zero-sided"] {
            let branch = if mode == "waiting" {
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::DiscardCard {
                        count: 1,
                        target: TargetFilter::Controller,
                    },
                )
            } else {
                gain(1)
            };
            let (mut state, _, _, caller) = fixture(branch, 3);
            let mut event = modified(&mut state);
            if let ProposedEvent::RollDice { count, sides, .. } = &mut event {
                if mode == "prevented" {
                    *count = 0;
                }
                if mode == "zero-sided" {
                    *sides = 0;
                }
            }
            install(&mut state, &caller);
            let result =
                resume_roll_dice_after_replacement(&mut state, event, &mut vec![]).unwrap();
            assert_scope(&state, &caller);
            assert_eq!(
                result,
                if mode == "waiting" {
                    ResolutionProgress::Waiting
                } else {
                    ResolutionProgress::Complete
                }
            );
            assert_eq!(
                state.die_result_this_resolution,
                if matches!(mode, "complete" | "waiting") {
                    Some(3)
                } else {
                    None
                }
            );
            if mode == "waiting" {
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::DiscardChoice { .. }
                ));
            }
        }
    }

    #[test]
    fn preroll_visit_does_not_replay_resolution_scope() {
        use crate::game::scenario::GameRunner;
        use crate::types::actions::GameAction;
        for restore in 0..4 {
            for hostile in [false, true] {
                let (fixture_state, _, owned, caller) = fixture(gain(1000), 3);
                let mut state = fixture_state;
                state.pending_die_roll_instruction = None;
                state.pending_replacement = None;
                state.resolving_stack_entry = None;
                state.resolving_trigger_firing = None;
                state.waiting_for = WaitingFor::Priority { player: P0 };
                install(&mut state, &empty());
                let id = zones::create_object(
                    &mut state,
                    crate::types::identifiers::CardId(901),
                    P0,
                    "All lights".to_string(),
                    Zone::Battlefield,
                );
                {
                    let object = state.objects.get_mut(&id).unwrap();
                    object
                        .card_types
                        .core_types
                        .push(crate::types::card_type::CoreType::Artifact);
                    object.card_types.subtypes.push("Attraction".to_string());
                    object.attraction_lights = vec![1, 2, 3, 4, 5, 6];
                    for trigger in crate::parser::oracle::parse_oracle_text(
                        "Visit — Draw a card.",
                        "All lights",
                        &[],
                        &[],
                        &["Attraction".to_string()],
                    )
                    .triggers
                    {
                        object.push_printed_trigger(trigger);
                    }
                }
                crate::game::trigger_index::reindex_object_triggers(&mut state, id);
                let mut events = vec![];
                let roll_pause = crate::game::attractions::roll_to_visit_attractions(
                    &mut state,
                    P0,
                    &mut events,
                );
                assert!(matches!(
                    &roll_pause,
                    Some(WaitingFor::ReplacementChoice {
                        candidate_count: 2,
                        ..
                    })
                ));
                assert_eq!(roll_pause.as_ref(), Some(&state.waiting_for));
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::ReplacementChoice {
                        candidate_count: 2,
                        ..
                    }
                ));
                assert!(state
                    .pending_die_roll_instruction
                    .as_ref()
                    .unwrap()
                    .trigger_context
                    .is_none());
                assert!(!events
                    .iter()
                    .any(|e| matches!(e, GameEvent::DieRolled { .. })));
                state.capture_rng_word_pos();
                state = match restore {
                    0 => state,
                    1 => serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap(),
                    2 => serde_json::from_value::<PersistedGameState>(
                        serde_json::to_value(PersistedGameState::capture(state)).unwrap(),
                    )
                    .unwrap()
                    .into_game_state()
                    .unwrap(),
                    3 => serde_json::from_value::<PersistedGameState>(
                        serde_json::to_value(state).unwrap(),
                    )
                    .unwrap()
                    .into_game_state()
                    .unwrap(),
                    _ => unreachable!(),
                };
                state.rehydrate_rng();
                let before = state.players[0].life;
                if hostile {
                    let instruction = state.pending_die_roll_instruction.as_mut().unwrap();
                    instruction.trigger_context = Some(owned);
                    instruction.die_result = Some(123);
                    instruction.results_table = vec![DieResultBranch {
                        min: 1,
                        max: 6,
                        effect: Box::new(gain(1000)),
                    }];
                    let event = modified(&mut state);
                    install(&mut state, &caller);
                    let die = state.die_result_this_resolution;
                    resume_roll_dice_after_replacement(&mut state, event, &mut events).unwrap();
                    assert_scope(&state, &caller);
                    assert_eq!(state.die_result_this_resolution, die);
                } else {
                    let mut runner = GameRunner::from_state(state);
                    events.extend(
                        runner
                            .act(GameAction::ChooseReplacement { index: 1 })
                            .unwrap()
                            .events,
                    );
                    state = runner.state().clone();
                    assert_eq!(state.die_result_this_resolution, None);
                    assert!(
                        !state.stack.is_empty(),
                        "the actual visit trigger is queued"
                    );
                }
                assert!(events.iter().any(|e| matches!(e, GameEvent::AttractionVisited { attraction_id, .. } if *attraction_id == id)));
                assert!(state.pending_die_roll_instruction.is_none());
                assert_eq!(state.players[0].life, before);
            }
        }
    }

    /// CR 706.3a + CR 706.3b + CR 608.2c: Multi-die results-table resolution
    /// preserves the pre-roll `entry_tracked_set` across every surviving die
    /// (even when die 1's branch rebinds `state.chain_tracked_set_id`), and
    /// restores `entry_tracked_set` both on synchronous loop completion and on
    /// post-pause `drain_active_die_roll` when `next_index == results.len()`.
    #[test]
    fn multi_die_and_post_pause_drain_preserve_entry_tracked_set() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, CardSelectionMode, DieResultBranch, Effect,
            LibraryInstructionActor, LibraryShuffleMode, TargetFilter, ZoneChoiceCandidateSource,
            ZoneChoiceChooser, ZoneChoiceGatherRole, ZoneOwner,
        };
        use crate::types::identifiers::{CardId, TrackedSetId};
        use crate::types::zones::{EtbTapState, Zone};

        // Part A: Two synchronous dice. Pre-roll tracked set has 3 objects in
        // P0's library. Die 1 runs `ChooseFromZone` with `Opens` over P0's
        // empty graveyard, which synchronously calls
        // `publish_fresh_tracked_set(state, vec![])` — rebinding
        // `state.chain_tracked_set_id` to a brand-new 0-element set.
        // Die 2 runs `ChangeZoneAll { origin: Library, destination: Hand,
        // target: TrackedSet(0) }`, which resolves the sentinel through
        // `state.chain_tracked_set_id`. Because `resume_after_ignore` restores
        // `entry_tracked_set` before each die, die 2 moves all 3 pre-roll
        // objects to hand (not die 1's 0-element set), AND post-loop
        // `state.chain_tracked_set_id` equals `Some(entry_set)`.
        let mut state = GameState::new_two_player(11);
        let obj1 = crate::game::zones::create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Set Card 1".into(),
            Zone::Library,
        );
        let obj2 = crate::game::zones::create_object(
            &mut state,
            CardId(102),
            PlayerId(0),
            "Set Card 2".into(),
            Zone::Library,
        );
        let obj3 = crate::game::zones::create_object(
            &mut state,
            CardId(103),
            PlayerId(0),
            "Set Card 3".into(),
            Zone::Library,
        );
        let entry_set = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state
            .tracked_object_sets
            .insert(entry_set, vec![obj1, obj2, obj3]);
        state.chain_tracked_set_id = Some(entry_set);

        let rebind_branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Graveyard,
                additional_zones: vec![],
                zone_owner: ZoneOwner::Controller,
                filter: Some(TargetFilter::Any),
                chooser: ZoneChoiceChooser::Controller,
                candidate_source: ZoneChoiceCandidateSource::Direct,
                reciprocal_role: None,
                gather_role: Some(ZoneChoiceGatherRole::Opens),
                up_to: false,
                selection: CardSelectionMode::Random,
                constraint: None,
            },
        );
        let read_entry_branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZoneAll {
                actor: LibraryInstructionActor::default(),
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: LibraryShuffleMode::default(),
                random_order: false,
                host_restriction: None,
            },
        );

        let pending = PendingDieRoll {
            source_id: ObjectId(50),
            controller: PlayerId(0),
            roller: PlayerId(0),
            quantity_controller: None,
            scoped_player: None,
            targets: vec![],
            sides: 20,
            results: vec![5, 15],
            ignore_rules: vec![],
            results_table: vec![
                DieResultBranch {
                    min: 1,
                    max: 10,
                    effect: Box::new(rebind_branch),
                },
                DieResultBranch {
                    min: 11,
                    max: 20,
                    effect: Box::new(read_entry_branch),
                },
            ],
            modifier: None,
            die_result: None,
            next_index: 0,
            running_total: 0,
            rolled_any: false,
            rolled_results: Vec::new(),
            forced_ignored: vec![],
            chain_root_targets: vec![],
            trigger_context: None,
            illegal_target_slots: vec![],
            chain_root_target_pins: vec![],
            declared_capture: None,
            local_target_pins: vec![],
            keyed_target_incarnations: vec![],
            declared_player: None,
            chain_tracked_set_id: Some(entry_set),
        };
        let mut events = Vec::new();
        let progress = resume_after_ignore(&mut state, pending, vec![], &mut events, None)
            .expect("multi-die resume succeeds");
        assert_eq!(progress, ResolutionProgress::Complete);
        // Die 1 rebound `chain_tracked_set_id` to a fresh 0-element set; die 2
        // resolved `TrackedSet(0)` against the restored 3-element `entry_set`
        // and moved all 3 library cards to hand.
        for obj in [obj1, obj2, obj3] {
            assert_eq!(
                state.objects[&obj].zone,
                Zone::Hand,
                "die 2 must move {obj:?} from the restored entry_set to Hand after die 1's fresh rebind"
            );
        }
        assert_eq!(
            state.chain_tracked_set_id,
            Some(entry_set),
            "post-loop state must restore entry_tracked_set"
        );

        // Part B: Paused final-die drain (`next_index == results.len()`) via
        // `drain_active_die_roll`: even if the suspended branch rebound
        // `state.chain_tracked_set_id` to a different id before completing,
        // draining the parked `PendingDieRoll` restores `entry_set`.
        let foreign_set = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state.tracked_object_sets.insert(foreign_set, vec![obj1]);
        state.chain_tracked_set_id = Some(foreign_set);
        state.push_die_roll_frame(PendingDieRoll {
            source_id: ObjectId(50),
            controller: PlayerId(0),
            roller: PlayerId(0),
            quantity_controller: None,
            scoped_player: None,
            targets: vec![],
            sides: 20,
            results: vec![5],
            ignore_rules: vec![],
            results_table: vec![],
            modifier: None,
            die_result: None,
            next_index: 1,
            running_total: 5,
            rolled_any: true,
            rolled_results: vec![5],
            forced_ignored: vec![],
            chain_root_targets: vec![],
            trigger_context: None,
            illegal_target_slots: vec![],
            chain_root_target_pins: vec![],
            declared_capture: None,
            local_target_pins: vec![],
            keyed_target_incarnations: vec![],
            declared_player: None,
            chain_tracked_set_id: Some(entry_set),
        });
        drain_active_die_roll(&mut state, &mut events);
        assert_eq!(
            state.chain_tracked_set_id,
            Some(entry_set),
            "drain_active_die_roll with next_index == results.len() must restore entry_tracked_set"
        );
    }
}
