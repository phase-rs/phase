use std::collections::HashSet;
use std::ops::ControlFlow;

use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::replacement::{self, ReplacementResult};
use crate::game::static_abilities::prohibition_scope_matches_player;
use crate::types::ability::{
    AbilityDefinition, Effect, EffectError, EffectKind, QuantityExpr, ResolvedAbility, TargetFilter,
};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::format::ZoneScope;
use crate::types::game_state::{
    DrawDealer, DrawDealerSeat, DrawDealerStage, DrawSequenceFrameId, DrawSequenceOrigin,
    GameState, PendingDrawDelivery, SharedDrawCountRules,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::proposed_event::{AppliedReplacementKey, DrawEventStage, ProposedEvent};
use crate::types::statics::StaticMode;
#[cfg(test)]
use crate::types::zones::Zone;

/// CR 121.1 + CR 704.5b + CR 614.6: would drawing a card actually put a card into
/// `player_id`'s hand right now, emitting a `GameEvent::CardDrawn`? False when:
/// - a `CantDraw` static applies or a `PerTurnDrawLimit` is exhausted (no draw
///   permitted); or
/// - the library is empty — an empty-library draw only records an attempted
///   draw (CR 704.5b) and delivers no card; or
/// - the replacement pipeline removes the draw before it happens (CR 614.6) —
///   prevented, substituted with a non-Draw chain, or rescaled to zero.
///
/// In each case the draw fires no "whenever you draw" trigger. Every leg delegates
/// to the authority that owns it rather than re-deriving it: `allowed_draw_count`
/// for draw restrictions, `select_cards_to_draw` for library delivery, and
/// `replacement::proposed_draw_survives_replacement` — which shares its
/// applicability and substitution classifiers with the live pipeline — for the
/// replacement leg. The one-card draw is modeled as the same two
/// `ProposedEvent::Draw` events the draw sequence proposes — the instruction,
/// then its individual draw (CR 121.2a) — so the preflight and the resolver ask
/// the identical questions.
///
/// The single engine authority an AI draw-payoff preflight consults so it never
/// credits a no-op draw.
pub fn can_draw_at_least_one(state: &GameState, player_id: crate::types::player::PlayerId) -> bool {
    let allowed = allowed_draw_count(state, player_id, 1);
    if select_cards_to_draw(state, player_id, allowed as usize).is_empty() {
        return false;
    }
    // CR 121.2 + CR 121.2a: the one-card instruction the payoff would ride on and
    // its individual draw — the same events `start_draw_sequence` proposes, which
    // proposes the instruction only when a replacement could apply to it.
    let survives = |stage| {
        replacement::proposed_draw_survives_replacement(
            state,
            &ProposedEvent::Draw {
                player_id,
                count: 1,
                stage,
                applied: HashSet::new(),
            },
        )
    };
    (!replacement::draw_instruction_may_be_replaced(state) || survives(DrawEventStage::Instruction))
        && survives(DrawEventStage::Individual)
}

/// Exact delivery fact for one fully specified draw instruction.
///
/// This is deliberately a tactical, engine-internal result rather than state
/// carried over the wire: library contents, draw restrictions, replacement
/// candidates, and any continuation choice are all facts of the supplied state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawDeliveryPreview {
    /// The cloned instruction retired normally and its draw-sequence frame
    /// recorded this many actual Library-to-Hand deliveries.
    Exact { delivered: u32 },
    /// The instruction parked at a player-owned decision, including a choice
    /// raised by a mandatory replacement's continuation.
    Unknown,
}

/// Preview the exact delivery count of one draw instruction without mutating
/// the supplied game state.
///
/// CR 121.2 + CR 121.2b: a multi-card instruction is a sequence of individual
/// draws and may partially complete, so the completed frame's accumulated
/// delivery—not the requested count—is the only exact result.
///
/// CR 121.6b + CR 614.11a: replacement work must finish before the sequence
/// resumes. A replacement continuation may therefore park on an ordinary
/// prompt (for example `SearchChoice`) even when the replacement itself was
/// mandatory; that remains `Unknown` rather than an assumed zero delivery.
///
/// CR 614.6: a fully settled prevention or non-draw substitution is instead
/// `Exact { delivered: 0 }`. CR 614.11 requires reaching replacement processing
/// even with an empty library, so this function must not short-circuit on
/// library size. CR 616.1 likewise makes competing-replacement ordering
/// `Unknown`, never an engine-selected branch.
pub fn preview_draw_delivery(
    state: &GameState,
    player: crate::types::player::PlayerId,
    requested: u32,
) -> DrawDeliveryPreview {
    let mut preview_state = state.clone();
    let mut events = Vec::new();

    match start_draw_sequence_with_origin_outcome(
        &mut preview_state,
        player,
        requested,
        HashSet::new(),
        DrawSequenceOrigin::Plain,
        None,
        &mut events,
    ) {
        DrawSequenceOutcome::Completed { delivered, .. }
            if matches!(
                preview_state.waiting_for,
                crate::types::game_state::WaitingFor::Priority { .. }
            ) =>
        {
            DrawDeliveryPreview::Exact { delivered }
        }
        DrawSequenceOutcome::Completed { .. } | DrawSequenceOutcome::Parked(_) => {
            DrawDeliveryPreview::Unknown
        }
    }
}

/// Private completion carrier for the draw-sequence owner. Live callers retain
/// the historical [`ReplacementResult`] API; the preview alone needs the
/// instruction-owned accumulated count before the completed frame is retired.
enum DrawSequenceOutcome {
    Completed {
        result: ReplacementResult,
        delivered: u32,
    },
    Parked(ReplacementResult),
}

impl DrawSequenceOutcome {
    fn into_replacement_result(self) -> ReplacementResult {
        match self {
            Self::Completed { result, .. } | Self::Parked(result) => result,
        }
    }
}

pub(crate) fn allowed_draw_count(
    state: &GameState,
    player_id: crate::types::player::PlayerId,
    count: u32,
) -> u32 {
    let Some(player) = state.players.iter().find(|p| p.id == player_id) else {
        return 0;
    };
    // CR 800.4a: a player who has left the game is no longer a player in it and
    // draws nothing; a draw still owed to them is an event that can't happen
    // (CR 614.17c), like one a can't-draw effect forbids.
    if player.is_eliminated {
        return 0;
    }

    let mut allowed = count;
    // CR 702.26b + CR 604.1: `battlefield_active_statics` owns the phased-out /
    // command-zone / condition gate.
    for (source_obj, def) in crate::game::functioning_abilities::battlefield_active_statics(state) {
        let source_id = source_obj.id;

        {
            match def.mode {
                StaticMode::CantDraw { ref who }
                    if prohibition_scope_matches_player(who, player_id, source_id, state) =>
                {
                    return 0;
                }
                StaticMode::PerTurnDrawLimit { ref who, max }
                    if prohibition_scope_matches_player(who, player_id, source_id, state) =>
                {
                    let remaining = max.saturating_sub(player.cards_drawn_this_turn);
                    allowed = allowed.min(remaining);
                }
                _ => {}
            }
        }
    }

    allowed
}

/// CR 121.2b + CR 121.3 + CR 121.3a + CR 608.2d: whether an effect that offers
/// `player_id` the choice to draw `count` cards can be chosen right now.
///
/// CR 121.2b: "if an effect offers the player a choice to draw multiple cards,
/// the affected player can't choose to do so" while a per-turn limit leaves
/// fewer draws than the offer. The comparison is against the resolved `count`,
/// not one card, so a three-card offer with one draw left is already prohibited.
///
/// CR 121.3 + CR 121.3a leave two cases outside that prohibition: an empty
/// library, and a draw the replacement pipeline would remove. Only the draw
/// allowance is consulted here, so both choices stay available.
pub(crate) fn draw_choice_is_infeasible(
    state: &GameState,
    player_id: crate::types::player::PlayerId,
    count: u32,
) -> bool {
    allowed_draw_count(state, player_id, count) < count
}

/// CR 121.1 + CR 613.11: True when an active `DrawFromBottom` static redirects
/// `player_id`'s draws to the bottom of their library. Mirrors the
/// `battlefield_active_statics` scan in [`allowed_draw_count`].
pub(crate) fn draws_from_bottom(
    state: &GameState,
    player_id: crate::types::player::PlayerId,
) -> bool {
    // CR 702.26b + CR 604.1: `battlefield_active_statics` owns the phased-out /
    // command-zone / condition gate.
    for (source_obj, def) in crate::game::functioning_abilities::battlefield_active_statics(state) {
        if let StaticMode::DrawFromBottom { ref who } = def.mode {
            if prohibition_scope_matches_player(who, player_id, source_obj.id, state) {
                return true;
            }
        }
    }
    false
}

/// CR 121.1 + CR 121.2 + CR 613.11: SINGLE AUTHORITY for which library cards a
/// draw pulls. Every draw-delivery path (spell/ability resolution, the
/// turn-based draw step, connive, gift) MUST call this for card selection so a
/// `DrawFromBottom` static is honored uniformly.
///
/// Returns up to `count` object ids, pulled from the BOTTOM (CR 121.2: cards are
/// drawn one at a time, each taking the then-current bottommost card →
/// `.rev().take(n)`) when an active `DrawFromBottom` matches the player,
/// otherwise from the TOP (CR 121.1, `library[0]`). Partial draws
/// (`count > library.len()`) return all available ids; an empty library returns
/// an empty vec — empty-library SBA handling (CR 704.5b) stays at the call site.
pub(crate) fn select_cards_to_draw(
    state: &GameState,
    player_id: crate::types::player::PlayerId,
    count: usize,
) -> Vec<crate::types::identifiers::ObjectId> {
    if !state.players.iter().any(|p| p.id == player_id) {
        return Vec::new();
    }
    // CR 121.1 + CR 400.1: the drawing player's library, which is the shared
    // pile in a shared-library format.
    let library = state.library_of(player_id);
    if draws_from_bottom(state, player_id) {
        library.iter().rev().take(count).copied().collect()
    } else {
        library.iter().take(count).copied().collect()
    }
}

/// CR 121.1: Draw a card — put the top card of library into hand.
///
/// CR 601.2c + CR 115.1: When the parsed `Effect::Draw { target }` is a
/// player-target filter (e.g. `TargetFilter::Player` from "Target player draws
/// a card"), the drawing player is whichever `TargetRef::Player` was chosen
/// during spell announcement. `ResolvedAbility::target_player()` extracts
/// that choice and falls back to `ability.controller` when the target is a
/// context-ref (Controller, SelfRef, etc.) — preserving the historical
/// "controller draws" behavior for plain "draw a card" / "you draw" patterns.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 608.2d: "Draw up to N" is encoded as `count: UpTo { max }`, and the
    // magnitude is a choice the DRAWING player announces while the effect is
    // applied — not a value the game state determines. `peel_up_to` splits the
    // wrapper into its upper-bound expression and the may-draw-fewer flag so
    // the prompt below can honour it.
    //
    // The generic resolver cannot do this: `game/quantity.rs` folds
    // `UpTo { max } => recurse(max)`, which ANSWERS the choice as the upper
    // bound. Before this guard existed, `resolve` read the count through that
    // transparent path and Arcane Denial's "Its controller may draw up to two
    // cards" always drew exactly two, with both 0 and 1 unreachable (#8543).
    if let Effect::Draw { count, target } = &ability.effect {
        let (max_expr, up_to) = count.peel_up_to();
        if up_to {
            // CR 107.1b: a calculation yielding a negative number uses zero.
            let max = resolve_quantity_with_targets(state, max_expr, ability).max(0) as u32;
            // A zero upper bound has exactly one legal answer, so it needs no
            // round-trip; it falls through to the mandatory path below and
            // resolves as a zero-count draw.
            if max > 0 {
                let Some(drawing_player) =
                    super::resolve_player_for_context_ref(state, ability, target)
                else {
                    // CR 608.2b + CR 608.2c: a missing player draws nothing, the zero result a zero-card draw hands on.
                    state.last_effect_count = Some(0);
                    return Ok(());
                };
                // CR 121.3: "if an effect says that a player can't draw cards
                // and another effect offers that player the choice to draw a
                // card, that player can't choose to do so." CR 121.3a extends
                // that to a chooser who is not the drawer and keys the test on
                // the DRAWER — which is why `drawing_player`, not
                // `ability.controller`, is the subject here (Arcane Denial's
                // exact shape).
                //
                // GATE, DO NOT CLAMP. The test is `== 0`, not
                // `0..=allowed_draw_count(..)`. CR 121.3 withholds the choice
                // only when an effect says the player can't draw cards *at all*;
                // a `PerTurnDrawLimit` with draws still remaining says no such
                // thing, so "up to two" under a one-per-turn limit must still
                // offer 2 and then deliver 1. CR 101.2's "can't" precedence is
                // applied per individual draw downstream by
                // `apply_draw_after_replacement`, which calls
                // `allowed_draw_count` itself; clamping the ANNOUNCEMENT here
                // would apply the same restriction twice, at the wrong layer.
                //
                // With `max > 0`, `min(max, remaining) == 0` holds exactly when
                // `remaining == 0`, so the `max` argument is not load-bearing to
                // the gate — this asks "may this player draw at all right now".
                //
                // NOT `can_draw_at_least_one`, which looks like the helper for
                // this and is not: it also answers false for an empty library
                // and for a replacement-removed draw, and CR 121.3's FIRST
                // sentence requires the choice to stay open in both of those
                // cases. Using it here would silently reintroduce the
                // library-size clamp this menu must never have.
                if allowed_draw_count(state, drawing_player, max) > 0 {
                    prompt_up_to_draw_count(state, ability, target, drawing_player, max);
                    return Ok(());
                }
                // Falls through to the mandatory path, exactly as a printed
                // `Draw { Fixed(max) }` under the same prohibition does: the
                // draw sequence runs, `apply_draw_after_replacement` clamps
                // every unit to zero, and `EffectResolved { kind: Draw }` still
                // fires. No CR 704.5b exposure — `attempted_empty_library` is
                // gated on `allowed_count > 0`, so a forbidden draw records no
                // empty-library attempt.
            }
        }
    }

    let (num_cards, drawing_player) = match &ability.effect {
        // CR 107.1b: Resolve with full ability context so `QuantityRef::Variable { "X" }`
        // finds the caster-chosen X on the ability.
        // CR 601.2c: For `target: TargetFilter::Player`, the drawing player was
        // chosen during spell announcement and is in `ability.targets` —
        // `target_player()` reads it back, falling back to controller for
        // context-ref filters that don't surface a target slot.
        // CR 608.2d: any `UpTo` count that reaches here is either the
        // already-answered `Fixed` branch the prompt above installed, or an
        // `UpTo` whose maximum resolved to 0. Both are mandatory counts, so
        // reading them through the transparent generic resolver is correct.
        Effect::Draw { count, target } => (
            // CR 107.1b: a calculation yielding a negative number uses zero
            // instead. Clamp before the `as u32` cast — an unclamped negative
            // (e.g. Mr. Foxglove when the defender's hand is smaller than the
            // controller's) would wrap to ~4 billion and draw the whole library.
            resolve_quantity_with_targets(state, count, ability).max(0) as u32,
            // CR 121.1 + CR 615.5 + CR 609.7: context-ref target filters
            // (PostReplacementSourceController, ParentTargetController, etc.)
            // resolve via state slots — falling straight to `ability.controller`
            // would draw cards for the wrong player on prevention follow-ups
            // like Swans of Bryn Argoll.
            super::resolve_player_for_context_ref(state, ability, target),
        ),
        _ => (1, Some(ability.controller)),
    };
    // CR 608.2b: a declared player whose target was illegal draws nothing.
    let Some(drawing_player) = drawing_player else {
        // CR 608.2b + CR 608.2c: as above.
        state.last_effect_count = Some(0);
        return Ok(());
    };

    // CR 121.2: Route through the draw-sequence stack so a multi-card draw
    // (num_cards > 1) performs that many individual card draws, each offered
    // replacement independently, instead of the whole count being replaced or
    // drawn as one atomic batch.
    // CR 608.2c: a draw directly followed by a "… this way" head naming an
    // earlier instruction holds that instruction's ledger on its frame, so a
    // replacement of one of its draws cannot leave its own result for the head.
    let this_way_antecedent_ledger = super::keeps_this_way_ledger_for_following_head(ability, &[])
        .then(|| state.last_zone_changed_ids.clone());
    match start_draw_sequence_with_replacement_applied(
        state,
        drawing_player,
        num_cards,
        ability.replacement_applied.clone(),
        this_way_antecedent_ledger,
        events,
    ) {
        ReplacementResult::Execute(_) | ReplacementResult::Prevented => {}
        ReplacementResult::NeedsChoice(_) => return Ok(()),
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2d: open the resolution-time count choice for an "up to N" draw.
///
/// Offers every legal answer (0..=`max`) as a branch of the existing
/// `WaitingFor::ChooseOneOfBranch` round-trip. This is the same shape
/// `stickers::prompt_count_choice` uses — the other resolver whose `up_to` is a
/// pure magnitude with nothing to select. (The object-selecting `up_to`
/// resolvers, `sacrifice` and `search_library`, derive their count from the
/// chosen objects instead and so need a different prompt.)
///
/// Callers must have already cleared the CR 121.3 gate (`allowed_draw_count > 0`
/// for `drawing_player`): this builds the menu unconditionally and does not
/// re-check whether the choice may be offered at all.
///
/// Three properties CR 608.2d requires of the offer:
///
/// * **Not clamped to library size.** CR 121.3: "If there are no cards in a
///   player's library and an effect offers that player the choice to draw a
///   card, that player can choose to do so." CR 608.2d carries the same
///   exemption from its own "can't choose an option that's illegal or
///   impossible" restriction. Choosing more cards than the library holds is a
///   legal announcement; the shortfall is settled later by CR 704.5b (a player
///   who attempted to draw from an empty library loses at the next state-based
///   check), not by narrowing this menu.
/// * **Choosing 0 resolves.** The `Fixed { value: 0 }` branch re-enters
///   `resolve`, runs a zero-count draw sequence, and emits
///   `EffectResolved { kind: Draw }`. An ability that never resolved emits no
///   such event, so "drew nothing by choice" stays distinguishable from "did
///   not happen".
/// * **The chooser is the drawing player, not the ability's controller.** For
///   Arcane Denial ("Its controller may draw up to two cards") the countered
///   spell's controller decides. Passing that player as the sole chooser also
///   keeps the branch's own player resolution consistent: whichever rung of
///   `resolve_player_for_context_ref` the filter takes,
///   `choose_one_of::resolve_branch` has already seeded the branch's scoped
///   player and appended `TargetRef::Player(chooser)` to the inherited parent
///   targets, so every rung converges on this same player.
fn prompt_up_to_draw_count(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
    drawing_player: crate::types::player::PlayerId,
    max: u32,
) {
    let branches = (0..=max)
        .map(|amount| {
            let mut branch = AbilityDefinition::new(
                // Preserve the parent's ability kind so a delayed-trigger draw
                // (Arcane Denial) stays a triggered ability in the branch.
                ability.kind,
                Effect::Draw {
                    // The branch IS the announced answer, so it carries a plain
                    // count — re-entering `resolve` with it cannot re-prompt.
                    count: QuantityExpr::Fixed {
                        value: amount as i32,
                    },
                    target: target.clone(),
                },
            );
            branch.description = Some(match amount {
                0 => "Draw no cards".to_string(),
                1 => "Draw 1 card".to_string(),
                n => format!("Draw {n} cards"),
            });
            branch
        })
        .collect();

    super::choose_one_of::prompt_next(
        state,
        super::choose_one_of::PromptRequest {
            controller: ability.controller,
            source_id: ability.source_id,
            branches,
            parent_occurrences: crate::types::game_state::ParentTargetOccurrences::of(ability),
            context: ability.context.clone(),
            // CR 608.2c: the trailing instructions of this chain ("…, then
            // discard a card") are parked by `resolve_ability_chain`'s generic
            // pause path, which already lists `WaitingFor::ChooseOneOfBranch` in
            // `waits_for_resolution_choice`. Handing them over here as well
            // would run the tail twice.
            continuation: None,
            // CR 608.2 (run boon-blockers-20261010): synthetic draw-amount
            // branches carry no trigger-event context — None is a no-op.
            trigger_context: None,
            // CR 614.5 + CR 616.1f: a replacement effect "gets only one
            // opportunity to affect an event". Carry the already-applied keys
            // into the branch so the answered draw cannot re-invoke a
            // replacement this instruction has already consumed.
            replacement_applied: ability.replacement_applied.clone(),
            players: vec![drawing_player],
        },
    );
}

/// CR 121.2: Begin one draw instruction — "if a player is instructed to draw
/// multiple cards, that player performs that many individual card draws."
///
/// Pushes a [`DrawSequenceFrame`] and immediately drives it. The frame is the
/// durable record of the instruction: it survives a pause (a per-unit replacement
/// choice) so the remaining individual draws resume against exactly this
/// instruction and not some other draw that started in the meantime.
pub(crate) fn start_draw_sequence(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> replacement::ReplacementResult {
    start_draw_sequence_with_origin(
        state,
        player,
        count,
        HashSet::new(),
        DrawSequenceOrigin::Plain,
        events,
    )
}

/// CR 614.5 + CR 121.2: Begin a draw instruction with replacements that have
/// already applied to its originating event. A replacement's continuation can
/// itself instruct a player to draw; every individual draw in that instruction
/// must retain the originating event's applied set so the same replacement is
/// not offered again after a pause or a multi-card sequence.
fn start_draw_sequence_with_replacement_applied(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    count: u32,
    applied: HashSet<AppliedReplacementKey>,
    this_way_antecedent_ledger: Option<Vec<ObjectId>>,
    events: &mut Vec<GameEvent>,
) -> replacement::ReplacementResult {
    start_draw_sequence_with_origin_outcome(
        state,
        player,
        count,
        applied,
        DrawSequenceOrigin::Plain,
        this_way_antecedent_ledger,
        events,
    )
    .into_replacement_result()
}

/// CR 121.2 + CR 121.6b: Begin a draw instruction with its completion origin.
/// The origin is retained across any per-unit replacement choice so the frame's
/// completion runs the correct post-draw tail after the final unit settles.
pub(crate) fn start_draw_sequence_with_origin(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    count: u32,
    applied: HashSet<AppliedReplacementKey>,
    origin: DrawSequenceOrigin,
    events: &mut Vec<GameEvent>,
) -> replacement::ReplacementResult {
    start_draw_sequence_with_origin_outcome(state, player, count, applied, origin, None, events)
        .into_replacement_result()
}

fn start_draw_sequence_with_origin_outcome(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    count: u32,
    applied: HashSet<AppliedReplacementKey>,
    origin: DrawSequenceOrigin,
    this_way_antecedent_ledger: Option<Vec<ObjectId>>,
    events: &mut Vec<GameEvent>,
) -> DrawSequenceOutcome {
    let Some(frame_id) =
        state.try_push_draw_sequence_with_origin(player, 0, applied.clone(), origin)
    else {
        return DrawSequenceOutcome::Parked(ReplacementResult::Prevented);
    };
    if this_way_antecedent_ledger.is_some() {
        state
            .draw_sequence_frame_mut(frame_id)
            .expect("a newly pushed draw instruction is live")
            .this_way_antecedent_ledger = this_way_antecedent_ledger;
    }
    if let ControlFlow::Break(parked) =
        consult_draw_instruction(state, frame_id, player, count, applied, events)
    {
        return parked;
    }
    resume_draw_sequence_outcome(state, frame_id, events)
}

/// CR 121.2a: a replacement that refers to the number of cards drawn modifies
/// the instruction "before considering any of the individual card draws", so the
/// whole instruction is proposed once, before any unit, inside the already-pushed
/// `frame_id` (the frame owes nothing until the consult settles its count via
/// `settle_draw_instruction`). A substitute's continuation then drains under this
/// frame (CR 616.1g) and a choice parks on it. When no replacement could apply to
/// the instruction the consult is skipped and the frame owes the full count.
///
/// `Break` carries the parked outcome: a choice, or a prompt its continuation
/// raised, resumes this frame.
fn consult_draw_instruction(
    state: &mut GameState,
    frame_id: DrawSequenceFrameId,
    player: crate::types::player::PlayerId,
    count: u32,
    applied: HashSet<AppliedReplacementKey>,
    events: &mut Vec<GameEvent>,
) -> ControlFlow<DrawSequenceOutcome> {
    if count == 0 || !replacement::draw_instruction_may_be_replaced(state) {
        let frame = state
            .active_draw_sequence_if(frame_id)
            .expect("a draw instruction is consulted on its own active frame");
        frame.remaining = count;
        frame.applied = applied;
        return ControlFlow::Continue(());
    }
    let (result, substitute_prompt) = draw_through_replacement_with_applied(
        state,
        player,
        count,
        DrawEventStage::Instruction,
        applied,
        events,
        |state, event, _events| settle_draw_instruction(state, event),
    );
    // CR 614.11a + CR 121.6b: a replacing action that asks for a choice is
    // completed before the sequence resumes.
    let resumable = !matches!(result, ReplacementResult::NeedsChoice(_))
        && substitute_prompt.is_none()
        && state
            .active_draw_sequence()
            .is_some_and(|frame| frame.frame_id == frame_id);
    if resumable {
        return ControlFlow::Continue(());
    }
    ControlFlow::Break(DrawSequenceOutcome::Parked(ReplacementResult::NeedsChoice(
        state
            .waiting_for
            .acting_player()
            .unwrap_or(state.active_player),
    )))
}

/// CR 121.2a + CR 614.5: Settle a replaced draw instruction into its active
/// frame. The surviving count becomes the individual draws still owed, and the
/// replacements already applied to the instruction ride on every one of them.
/// Nothing is delivered here: each owed unit is proposed as its own individual
/// draw when the frame resumes (CR 121.2).
pub(crate) fn settle_draw_instruction(state: &mut GameState, event: ProposedEvent) {
    let ProposedEvent::Draw {
        player_id,
        count,
        stage: DrawEventStage::Instruction,
        applied,
    } = event
    else {
        debug_assert!(
            false,
            "settle_draw_instruction called without a draw instruction"
        );
        return;
    };
    match state.active_draw_sequence_mut() {
        Some(frame) if frame.player == player_id => {
            frame.remaining = count;
            frame.applied = applied;
        }
        _ => debug_assert!(
            false,
            "a draw instruction settles into its own active frame"
        ),
    }
}

/// CR 121.6b: The single post-pause driver for a draw instruction — "if an effect
/// replaces a draw within a sequence of card draws, the replacement effect is
/// completed before resuming the sequence."
///
/// Drives `frame_id`'s remaining individual draws to completion. On a pause the
/// frame stays on the stack with its cursor already advanced past the in-flight
/// unit, so the resume that follows the player's choice picks up exactly where it
/// left off; the paused unit is settled by the choice itself, not replayed here.
///
/// CR 608.2c: on completion the frame's running total is committed to
/// `state.last_effect_count` exactly once — the value a later "that many" clause
/// on the same card reads ("Draw two cards, then discard that many"), which must
/// be the true total across the WHOLE instruction rather than the last unit's
/// count. A unit whose draw was replaced by something else (Dredge) contributes
/// 0; one doubled by a count modifier (Teferi's Ageless Insight) contributes its
/// post-replacement count.
///
/// The terminal `Execute(ProposedEvent::Draw { count: 0, .. })` is a completion
/// sentinel, reusing the engine's existing zero-count draw shape (already produced
/// by `Effect::Draw { count: 0 }`), not a new event shape.
///
/// `frame_id` must be the active frame. It cannot be an outer frame with a nested
/// instruction still above it (CR 616.1g) — that resume must wait for the inner
/// instruction to complete.
pub(crate) fn resume_draw_sequence(
    state: &mut GameState,
    frame_id: crate::types::game_state::DrawSequenceFrameId,
    events: &mut Vec<GameEvent>,
) -> replacement::ReplacementResult {
    resume_draw_sequence_outcome(state, frame_id, events).into_replacement_result()
}

fn credit_completed_draw_child_result(
    state: &mut GameState,
    frame: &crate::types::game_state::DrawSequenceFrame,
) -> bool {
    let Some(owner_id) = frame.delivery_owner else {
        return true;
    };
    let Some(owner) = state.draw_sequence_frame_mut(owner_id) else {
        return false;
    };
    if owner.player != frame.player {
        return false;
    }
    owner.accumulated += frame.accumulated;
    true
}

fn resume_draw_sequence_outcome(
    state: &mut GameState,
    frame_id: crate::types::game_state::DrawSequenceFrameId,
    events: &mut Vec<GameEvent>,
) -> DrawSequenceOutcome {
    loop {
        let pending_delivery = state
            .active_draw_sequence_if(frame_id)
            .and_then(|frame| frame.pending_delivery.take());
        if let Some(pending_delivery) = pending_delivery {
            let Some(delivered) =
                resume_pending_draw_delivery(state, Some(frame_id), pending_delivery, events)
            else {
                return DrawSequenceOutcome::Parked(ReplacementResult::NeedsChoice(
                    state
                        .waiting_for
                        .acting_player()
                        .unwrap_or(state.active_player),
                ));
            };
            let Some(frame) = state.active_draw_sequence_if(frame_id) else {
                return DrawSequenceOutcome::Parked(ReplacementResult::NeedsChoice(
                    state
                        .waiting_for
                        .acting_player()
                        .unwrap_or(state.active_player),
                ));
            };
            frame.accumulated += delivered;
        }

        // Take the next owed unit off the cursor BEFORE attempting it, so a park
        // mid-attempt leaves the frame recording the units AFTER this one. The
        // in-flight unit is settled by the replacement choice that parked it.
        let Some(frame) = state.active_draw_sequence_if(frame_id) else {
            debug_assert!(
                false,
                "resume_draw_sequence({frame_id:?}) is not the active draw frame — a nested \
                 instruction is still above it, or the frame was already popped"
            );
            return DrawSequenceOutcome::Parked(ReplacementResult::Prevented);
        };
        if let Some(next) = frame.settling_seat() {
            if let ControlFlow::Break(parked) = settle_dealer_seat(state, frame_id, next, events) {
                return parked;
            }
            continue;
        }
        if frame.remaining == 0 {
            break;
        }
        frame.remaining -= 1;
        let (player, applied) = frame.begin_next_unit();

        let mut unit_drawn: u32 = 0;
        let (result, substitute_prompt) = draw_through_replacement_with_applied(
            state,
            player,
            1,
            DrawEventStage::Individual,
            applied,
            events,
            |state, event, events| {
                unit_drawn = apply_draw_after_replacement(state, event, events);
            },
        );
        match result {
            ReplacementResult::Execute(_) | ReplacementResult::Prevented => {
                if state.active_draw_sequence().is_some_and(|frame| {
                    frame.frame_id == frame_id && frame.pending_delivery.is_some()
                }) {
                    return DrawSequenceOutcome::Parked(ReplacementResult::NeedsChoice(
                        state
                            .waiting_for
                            .acting_player()
                            .unwrap_or(state.active_player),
                    ));
                }
                // The unit's delivery may itself have pushed a nested instruction.
                // Credit this exact frame by identity, but never resume it while
                // the nested frame remains active.
                if let Some(frame) = state.draw_sequence_frame_mut(frame_id) {
                    frame.accumulated += unit_drawn;
                }
                // CR 614.11a + CR 121.6b: when the action replacing this draw
                // asks a player to choose ("each player returns a permanent they
                // control … instead"), the whole replacement is completed before
                // the sequence resumes. The frame stays parked with its cursor
                // past this unit; the priority-time frame drain resumes it once
                // the replacement has finished.
                if state
                    .active_draw_sequence()
                    .is_none_or(|frame| frame.frame_id != frame_id)
                    || substitute_prompt.is_some()
                {
                    return DrawSequenceOutcome::Parked(ReplacementResult::NeedsChoice(
                        state
                            .waiting_for
                            .acting_player()
                            .unwrap_or(state.active_player),
                    ));
                }
            }
            // The frame stays parked on the stack; the choice resumes it.
            ReplacementResult::NeedsChoice(waiting_player) => {
                return DrawSequenceOutcome::Parked(ReplacementResult::NeedsChoice(waiting_player));
            }
        }
    }

    let Some(mut frame) = state.pop_active_draw_sequence(frame_id) else {
        debug_assert!(false, "draw frame {frame_id:?} vanished before completion");
        return DrawSequenceOutcome::Parked(ReplacementResult::Prevented);
    };
    // CR 608.2c + CR 121.6b + CR 614.11a: every replacement of this
    // instruction's draws has completed, including any action that ran as its
    // own chain and published its own ledger; restore the earlier instruction's
    // ledger for the "… this way" head that follows this draw.
    if let Some(ledger) = frame.this_way_antecedent_ledger.take() {
        state.last_zone_changed_ids = ledger;
    }
    if !credit_completed_draw_child_result(state, &frame) {
        return DrawSequenceOutcome::Parked(ReplacementResult::Prevented);
    }
    let seat_deliveries = frame.dealer_deliveries();
    let delivered_total = seat_deliveries.as_ref().map_or(frame.accumulated, |seats| {
        seats.iter().map(|&(_, delivered)| delivered).sum()
    });
    state.last_effect_count = Some(delivered_total as i32);
    if let Some(seats) = &seat_deliveries {
        // CR 608.2c: a seat that drew nothing drew zero this way, so every seat of
        // the instruction is in the table.
        super::install_previous_effect_counts_by_player(
            state,
            Some(
                seats
                    .iter()
                    .map(|&(player, delivered)| (player, delivered as i32))
                    .collect(),
            ),
            false,
        );
    }
    // Record the drawing player exactly once per
    // settled draw INSTRUCTION — the emission granularity is the whole draw, not
    // the per-card unit that `apply_draw_after_replacement` settles. `frame.player`
    // is the concrete drawer, so during a `player_scope: Opponent` fan-out (Cut a
    // Deal) each scoped opponent's own instruction records that opponent, without
    // relying on `ability.controller` rebinding. Gated on `frame.accumulated > 0`
    // so an instruction that delivered no card (empty library, or every unit
    // replaced away) records nothing because that player did not draw. The generic
    // post-effect scan in `effects/mod.rs` folds this
    // event into `player_actions_this_way` (a set — dedups the drawer for a
    // multi-card draw). This completion site records `player_actions_this_turn`
    // once per emitted instruction event, so `PlayerActionsThisTurn { Draw }`
    // counts completed instructions rather than cards.
    let drawers = seat_deliveries.unwrap_or_else(|| vec![(frame.player, frame.accumulated)]);
    for (player, delivered) in drawers {
        if delivered > 0 {
            events.push(GameEvent::PlayerPerformedAction {
                player_id: player,
                action: PlayerActionKind::Draw,
                look_count: None,
                scry_bottom_count: None,
                scry_top_count: None,
            });
            super::record_player_action_this_turn(state, player, PlayerActionKind::Draw);
        }
    }
    match frame.origin {
        DrawSequenceOrigin::Plain => {
            // Intentionally no `EffectResolved { Draw }`: no trigger matcher consumes
            // `EffectKind::Draw` today, so wiring that event is out of scope here.
        }
        DrawSequenceOrigin::ConniveTail { conniver, count } => {
            super::connive::apply_connive_tail(state, *conniver, count, events);
        }
        DrawSequenceOrigin::ScryCompletion { source_id } => {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Scry,
                source_id,
                subject: None,
            });
        }
    }

    // CR 608.2c + CR 121.6b: A `Draw` with a chained follow-up leaves that
    // follow-up in the normal pending-continuation slot. Keep this paused drain
    // resident until that chain runs: its `PostReplacementSourceController` read
    // still needs the prevented-event context. A draw without a parked follow-up
    // is the terminal action of this dispatch and can retire the exact top entry now.
    // Nested replacement dispatches retain their own stack entries, so this
    // never pops an outer paused event context.
    if state.active_ability_continuation().is_none() {
        let completed = state
            .take_completed_multi_draw_frame()
            .expect("completed multi-draw frame must remain top-owned");
        // The promoted continuation is now the paused drain's direct child;
        // it must read the resident event context before its own completion
        // retires that drain.
        if completed.is_some() && state.active_ability_continuation().is_none() {
            state.finish_active_paused_post_replacement_dispatch();
        }
    }

    DrawSequenceOutcome::Completed {
        result: ReplacementResult::Execute(ProposedEvent::Draw {
            player_id: frame.player,
            count: 0,
            stage: DrawEventStage::Instruction,
            applied: HashSet::new(),
        }),
        delivered: delivered_total,
    }
}

/// How a simultaneous draw instruction started.
pub(crate) enum SimultaneousDraw {
    /// Every seat settled and drew; the per-seat table is published.
    Completed,
    /// A replacement prompt parked the frame; its answer resumes it.
    Parked,
}

/// CR 121.2 + CR 121.2c as modified by the format's `DealOrder`: the dealer's
/// seats when `seats` (one bound `Draw` per player, in dealing order) make
/// several players draw at once from a shared library, else `None` and the caller
/// keeps the sequential per-player fan-out. The gate and the per-seat count are
/// one pass so they cannot disagree.
pub(crate) fn plan_simultaneous_draw(
    state: &GameState,
    seats: &[(crate::types::player::PlayerId, ResolvedAbility)],
) -> Option<Vec<DrawDealerSeat>> {
    if state.format_config.format.shared_zones().library != ZoneScope::Shared {
        return None;
    }
    plan_coordinated_draw(state, seats)
}

/// CR 121.2a + CR 608.2e: Settle all drawers' counts before the first card
/// moves. The dealer reads the appropriate library for each scheduled draw.
pub(super) fn plan_coordinated_draw(
    state: &GameState,
    seats: &[(crate::types::player::PlayerId, ResolvedAbility)],
) -> Option<Vec<DrawDealerSeat>> {
    if seats.len() < 2
        || state
            .active_draw_sequence()
            .is_some_and(|frame| frame.capture_next_child_delivery)
    {
        return None;
    }
    seats
        .iter()
        .map(|(player, ability)| {
            let Effect::Draw { count, target } = &ability.effect else {
                return None;
            };
            // The dealing order is anchored on the active player; an override
            // keeps the sequential fan-out, as does an "up to" count (the drawer's
            // announced choice, a prompt the dealer does not own).
            if ability.starting_with.is_some()
                || count.peel_up_to().1
                || !super::scoped_library_search::has_no_resolution_riders(ability)
                || super::resolve_player_for_context_ref(state, ability, target) != Some(*player)
            {
                return None;
            }
            Some(DrawDealerSeat {
                player: *player,
                // CR 121.2a: every seat's count settles before any card moves.
                count: resolve_quantity_with_targets(state, count, ability).max(0) as u32,
                applied: ability.replacement_applied.clone(),
                accumulated: 0,
            })
        })
        .collect()
}

// A paused fan-out publishes individual draws. Keep whole-clause consumers synchronous.
fn tail_reads_draw_result(state: &GameState, tail: &ResolvedAbility) -> bool {
    use crate::types::ability::{
        filter_grammar_any, player_filter_grammar_any, quantity_expr_grammar_any, AbilityCondition,
        FilterGrammarNode, PlayerFilter, QuantityRef, RepeatContinuation,
    };
    // CR 608.2c: drawn cards join a set without a cause. A reader that names a
    // cause, or one that follows an already published set, means that set.
    let draws_supply_set = state.chain_tracked_set_id.is_none();
    let reads_set = |qty: &QuantityRef| {
        draws_supply_set && super::quantity_reads_tracked_population(qty, |cause| cause.is_none())
    };
    let reads_filter = |item: FilterGrammarNode<'_>| {
        matches!(
            item,
            FilterGrammarNode::Player(PlayerFilter::PerformedActionThisWay {
                action: PlayerActionKind::Draw,
                ..
            })
        ) || (draws_supply_set && super::filter_node_reads_set(item, |cause| cause.is_none()))
    };
    let reads = |expr: &QuantityExpr| {
        expr.any_ref(&mut |qty| {
            matches!(
                qty,
                QuantityRef::EventContextAmount | QuantityRef::PreviousEffectAmount { .. }
            ) || reads_set(qty)
        }) || quantity_expr_grammar_any(expr, &reads_filter)
    };
    let gate_reads = |gate: &AbilityCondition| {
        matches!(gate, AbilityCondition::PreviousEffectAmount { .. })
            || gate.any_quantity_expr(&reads)
            || gate.any_filter_grammar(&reads_filter)
    };
    let filter_reads = |filter: &TargetFilter| filter_grammar_any(filter, &reads_filter);
    (draws_supply_set && super::implicitly_consumes_tracked_set(tail))
        || super::effect_reads_inputs(&tail.effect, reads, filter_reads, filter_reads)
        || tail
            .player_scope
            .as_ref()
            .is_some_and(|scope| player_filter_grammar_any(scope, &reads_filter))
        || tail.repeat_for.as_ref().is_some_and(reads)
        || tail.condition.as_ref().is_some_and(gate_reads)
        || matches!(&tail.repeat_until, Some(RepeatContinuation::WhileCondition { condition, .. }) if gate_reads(condition))
        || tail
            .child_links()
            .any(|(_, child)| tail_reads_draw_result(state, child))
}

/// CR 121.2d + CR 608.2h: settle counts before the first draw. Only
/// positive counts participate in a team's order decision.
pub(super) fn plan_team_draws(
    state: &GameState,
    template: &ResolvedAbility,
    tail: Option<&ResolvedAbility>,
    players: &mut Vec<PlayerId>,
    groups: &mut Vec<Vec<PlayerId>>,
) -> Vec<DrawDealerSeat> {
    if !matches!(template.effect, Effect::Draw { .. }) || template.sub_ability.is_some() {
        return Vec::new();
    }
    // The incoming link belongs to the preceding instruction.
    let view = super::standalone_view(template);
    let seats: Vec<_> = players
        .iter()
        .map(|&p| (p, super::bind_scoped_seat(&view, template.controller, p)))
        .collect();
    let Some(draws) = plan_coordinated_draw(state, &seats) else {
        return Vec::new();
    };
    let unordered = |draws| match state.shared_draw_count_rules {
        SharedDrawCountRules::SettledFirst => draws,
        SharedDrawCountRules::ReadAsEachPlayerDraws => Vec::new(),
    };
    if !state.format_config.topology().has_shared_team_turns()
        || tail.is_some_and(|tail| tail_reads_draw_result(state, tail))
    {
        return unordered(draws);
    }
    let draws_cards = |p: &PlayerId| draws.iter().any(|d| d.player == *p && d.count > 0);
    let mut teams = crate::game::topology::apnap_choice_groups_from(state, state.active_player);
    for team in &mut teams {
        team.retain(|p| players.contains(p));
        team.sort_by_key(|p| !draws_cards(p));
    }
    if !teams
        .iter()
        .any(|team| team.iter().filter(|p| draws_cards(p)).count() > 1)
    {
        return unordered(draws);
    }
    *players = teams.iter().flatten().copied().collect();
    for team in &mut teams {
        team.retain(draws_cards);
    }
    *groups = teams;
    draws
}

/// CR 121.2 + CR 121.2a: begin one simultaneous draw instruction over `seats`
/// (from [`plan_simultaneous_draw`]). The dealer never yields by itself; it
/// returns only on completion or where the replacement pipeline parks.
pub(crate) fn start_simultaneous_draw(
    state: &mut GameState,
    seats: Vec<DrawDealerSeat>,
    events: &mut Vec<GameEvent>,
) -> SimultaneousDraw {
    let first = seats.first().expect("a dealer has seats").clone();
    let frame_id = state.push_draw_sequence_with_origin(
        first.player,
        0,
        first.applied.clone(),
        DrawSequenceOrigin::Plain,
    );
    state
        .active_draw_sequence_if(frame_id)
        .expect("the pushed frame is active")
        .dealer = Some(DrawDealer {
        stage: DrawDealerStage::Settling { next: 0 },
        seats,
    });
    if consult_draw_instruction(
        state,
        frame_id,
        first.player,
        first.count,
        first.applied,
        events,
    )
    .is_break()
    {
        return SimultaneousDraw::Parked;
    }
    match resume_draw_sequence_outcome(state, frame_id, events) {
        DrawSequenceOutcome::Completed { .. } => SimultaneousDraw::Completed,
        DrawSequenceOutcome::Parked(_) => SimultaneousDraw::Parked,
    }
}

/// CR 121.2a: seat `next`'s instruction has settled into the frame (its consult
/// completed, so `frame.remaining` is the settled count). Record it, then either
/// consult the following seat's instruction or, after the last seat, build the
/// deal schedule. `Break` is a parked consult.
fn settle_dealer_seat(
    state: &mut GameState,
    frame_id: DrawSequenceFrameId,
    next: usize,
    events: &mut Vec<GameEvent>,
) -> ControlFlow<DrawSequenceOutcome> {
    let frame = state
        .active_draw_sequence_if(frame_id)
        .expect("the settling frame is active");
    let (settled_count, settled_applied) = (frame.remaining, frame.applied.clone());
    frame.remaining = 0;
    let dealer = frame
        .dealer
        .as_mut()
        .expect("a settling frame has a dealer");
    dealer.seats[next].count = settled_count;
    dealer.seats[next].applied = settled_applied;
    if let Some(following) = dealer.seats.get(next + 1) {
        let (player, count, applied) =
            (following.player, following.count, following.applied.clone());
        dealer.stage = DrawDealerStage::Settling { next: next + 1 };
        frame.player = player;
        frame.applied = applied.clone();
        return consult_draw_instruction(state, frame_id, player, count, applied, events);
    }
    // CR 121.2c as modified by the format's `DealOrder`: `deal_sequence` owns the
    // order, starting with the active player.
    let settled: Vec<_> = dealer
        .seats
        .iter()
        .map(|seat| (seat.player, seat.count as usize))
        .collect();
    let schedule = crate::game::mulligan::deal_sequence(state, &settled);
    let frame = state
        .active_draw_sequence_if(frame_id)
        .expect("the settling frame is active");
    frame.remaining = u32::try_from(schedule.len()).expect("a deal schedule fits in u32");
    frame
        .dealer
        .as_mut()
        .expect("a settling frame has a dealer")
        .stage = DrawDealerStage::Dealing { schedule };
    ControlFlow::Continue(())
}

/// CR 614.5: Propose a draw while preserving replacements already applied to
/// the instruction that produced it. The public wrapper starts a fresh draw;
/// draw sequences use this authority to resume replacement continuations.
/// `stage` is which of the two draw proposals this is (CR 121.2a): the whole
/// instruction, or one of its individual draws.
///
/// Alongside the replacement result it returns the prompt a substitute left
/// open (`Some` when the replacing action itself asks a player to choose, e.g.
/// "each player returns a permanent they control … instead").
fn draw_through_replacement_with_applied(
    state: &mut GameState,
    player_id: crate::types::player::PlayerId,
    count: u32,
    stage: DrawEventStage,
    applied: HashSet<AppliedReplacementKey>,
    events: &mut Vec<GameEvent>,
    apply_executed: impl FnOnce(&mut GameState, ProposedEvent, &mut Vec<GameEvent>),
) -> (
    replacement::ReplacementResult,
    Option<crate::types::game_state::WaitingFor>,
) {
    let proposed = ProposedEvent::Draw {
        player_id,
        count,
        stage,
        applied,
    };
    let result = replacement::replace_event(state, proposed, events);
    let mut substitute_prompt = None;
    match &result {
        ReplacementResult::Execute(event) => {
            apply_executed(state, event.clone(), events);
            if state.has_post_replacement_drain() {
                substitute_prompt =
                    crate::game::engine_replacement::apply_pending_post_replacement_effect(
                        state, None, None, None, events,
                    );
            }
        }
        ReplacementResult::Prevented => {}
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                *player, state,
            ));
        }
    }
    (result, substitute_prompt)
}

/// CR 121.1: Apply a post-replacement `ProposedEvent::Draw` to the game state.
///
/// Extracted from `resolve`'s Execute arm so the same logic can be invoked by
/// `handle_replacement_choice` when a player accepts a draw-replacement choice.
/// Caller is responsible for emitting `EffectResolved`.
///
/// Returns the number of cards actually delivered by this call. CR 608.2c: this
/// function does NOT write `state.last_effect_count` itself — the draw sequence
/// accumulates the returned counts across every unit of the instruction into its
/// [`DrawSequenceFrame`] and commits the TRUE total once, when the whole
/// instruction completes, so a chained "discard that many" reads the real total
/// rather than just the last unit's count ("later text on the card may modify the
/// meaning of earlier text"). Callers outside the sequence driver that invoke this
/// directly for a single, non-sequenced event (the two unit tests below,
/// `scry.rs`'s delegation arm, `handle_replacement_choice`'s resume path) may
/// ignore the return value — Rust does not require consuming it.
pub fn apply_draw_after_replacement(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> u32 {
    let ProposedEvent::Draw {
        player_id,
        count,
        stage,
        applied,
    } = event
    else {
        debug_assert!(
            false,
            "apply_draw_after_replacement called with non-Draw ProposedEvent"
        );
        return 0;
    };
    // CR 121.2: an instruction is settled into its frame and drawn one
    // individual draw at a time, never delivered here as one batch.
    debug_assert_eq!(
        stage,
        DrawEventStage::Individual,
        "apply_draw_after_replacement called with a draw instruction"
    );

    let allowed_count = allowed_draw_count(state, player_id, count);
    // CR 121.1 + CR 613.11: card selection routes through the single
    // `select_cards_to_draw` authority so a `DrawFromBottom` static is honored.
    let cards_to_draw = select_cards_to_draw(state, player_id, allowed_count as usize);

    // CR 704.5b: If library has fewer cards than requested, the ledger edit for
    // this settled draw owns the player's empty-library fact. CR 121.4: partial
    // draws are legal — draw what's available.
    let attempted_empty_library = allowed_count > 0 && cards_to_draw.len() < allowed_count as usize;
    let mut pending_delivery = PendingDrawDelivery {
        player: player_id,
        current: ObjectId(0),
        current_settled: false,
        remaining: cards_to_draw,
        applied,
        attempted_empty_library,
    };
    let Some(current) = pending_delivery.remaining.first().copied() else {
        if pending_delivery.attempted_empty_library {
            crate::game::ledger::resolve_and_apply_cards_drawn(state, player_id, None, true)
                .expect("empty-library draw bookkeeping must have a live player and journal cause");
        }
        return 0;
    };
    pending_delivery.current = current;
    pending_delivery.remaining.remove(0);
    resume_pending_draw_delivery(
        state,
        current_draw_frame_id(state),
        pending_delivery,
        events,
    )
    .unwrap_or(0)
}

fn current_draw_frame_id(
    state: &GameState,
) -> Option<crate::types::game_state::DrawSequenceFrameId> {
    state.active_draw_sequence().map(|frame| frame.frame_id)
}

/// Deliver the selected suffix of one individual draw.
///
/// A `Moved` choice parks the exact current card and its still-unattempted
/// suffix in the active draw frame. The replacement-choice reducer returns to
/// [`resume_draw_sequence`] after it delivers that current zone change, at
/// which point this function performs the ledger edit and continues normally.
fn resume_pending_draw_delivery(
    state: &mut GameState,
    frame_id: Option<crate::types::game_state::DrawSequenceFrameId>,
    mut pending: PendingDrawDelivery,
    events: &mut Vec<GameEvent>,
) -> Option<u32> {
    let mut delivered = 0;
    loop {
        if !pending.current_settled {
            match crate::game::zone_pipeline::move_object(
                state,
                crate::game::zone_pipeline::ZoneMoveRequest::draw(
                    pending.current,
                    pending.player,
                    pending.applied.clone(),
                ),
                events,
            ) {
                crate::game::zone_pipeline::ZoneMoveResult::Done => {
                    pending.current_settled = true;
                }
                crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
                | crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                    let Some(frame_id) = frame_id else {
                        debug_assert!(
                            false,
                            "a draw delivery choice requires an active draw frame"
                        );
                        return None;
                    };
                    pending.current_settled = true;
                    state
                        .draw_sequence_frame_mut(frame_id)
                        .expect("the parked draw delivery's frame must remain live")
                        .pending_delivery = Some(pending);
                    return None;
                }
            }
        }
        if state
            .objects
            .get(&pending.current)
            .is_some_and(|object| object.zone != crate::types::zones::Zone::Library)
        {
            record_drawn_card(
                state,
                pending.player,
                pending.current,
                &mut pending.attempted_empty_library,
                events,
            );
            delivered += 1;
        }

        let Some(next) = pending.remaining.first().copied() else {
            if pending.attempted_empty_library {
                crate::game::ledger::resolve_and_apply_cards_drawn(
                    state,
                    pending.player,
                    None,
                    true,
                )
                .expect("empty-library draw bookkeeping must have a live player and journal cause");
            }
            return Some(delivered);
        };
        pending.current = next;
        pending.remaining.remove(0);
        pending.current_settled = false;
    }
}

/// Record one settled card draw after its Library → Hand delivery reaches a
/// terminal result.
fn record_drawn_card(
    state: &mut GameState,
    player_id: crate::types::player::PlayerId,
    obj_id: crate::types::identifiers::ObjectId,
    attempted_empty_library: &mut bool,
    events: &mut Vec<GameEvent>,
) {
    let drawn_object = crate::types::identifiers::ObjectIncarnationRef::from_object(
        state
            .objects
            .get(&obj_id)
            .expect("settled draw object remains live for its ledger edit"),
    );
    let established_first_draw = crate::game::ledger::resolve_and_apply_cards_drawn(
        state,
        player_id,
        Some(drawn_object),
        std::mem::take(attempted_empty_library),
    )
    .expect("settled draw bookkeeping must have a live player and journal cause");
    let player = state
        .players
        .iter()
        .find(|player| player.id == player_id)
        .expect("settled draw player remains live after its ledger edit");
    let (nth_in_turn, nth_in_step) = (player.cards_drawn_this_turn, player.cards_drawn_this_step);
    events.push(GameEvent::CardDrawn {
        player_id,
        object_id: obj_id,
        nth_in_turn,
        nth_in_step,
    });
    if established_first_draw {
        enqueue_miracle_offer_for_first_draw(state, player_id, obj_id);
    }
}

/// CR 702.94a + CR 603.11: Continuation-only first-draw hook. The ledger edit
/// has already recorded `object_id` as this player's first card drawn this
/// turn; this function only enqueues the deferred miracle offer.
fn enqueue_miracle_offer_for_first_draw(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    object_id: crate::types::identifiers::ObjectId,
) {
    debug_assert_eq!(
        state.first_card_drawn_this_turn.get(&player),
        Some(&object_id),
        "first-draw continuation must follow the matching ledger edit"
    );
    let Some(obj) = state.objects.get(&object_id) else {
        return;
    };
    if obj.owner != player {
        return;
    }
    // CR 702.94a: Static ability functions from hand — check the drawn object's
    // effective keywords (printed + continuous grants like Molecule Man's hand
    // miracle). `effective_off_zone_keyword` is the object-scoped single-instance
    // authority for non-battlefield zones; if layers remove miracle before draw
    // resolution the offer simply never queues.
    let miracle_cost = crate::game::off_zone_characteristics::effective_off_zone_keyword(
        state,
        object_id,
        crate::types::keywords::KeywordKind::Miracle,
    )
    .and_then(|k| match k {
        crate::types::keywords::Keyword::Miracle(cost) => Some(cost),
        _ => None,
    });
    let Some(cost) = miracle_cost else {
        return;
    };
    // CR 601.2f + CR 118.9c: concretize the granted miracle cost against the
    // card's own mana cost at offer-enqueue time (Aminatou's `SelfManaCostReduced
    // { 4 }` → MV−4). The offer stores a concrete `ManaCost::Cost`, so the cast
    // substitution and payment paths never see an unresolved placeholder.
    let cost = crate::game::keywords::resolve_keyword_mana_cost(state, object_id, &cost);
    state
        .pending_miracle_offers
        .push(crate::types::game_state::MiracleOffer {
            player,
            object_id,
            cost,
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, DrawReplacementScope, QuantityExpr, ReplacementDefinition,
        StaticDefinition, SubAbilityLink, TargetFilter,
    };
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::ProhibitionScope;

    fn make_ability(num_cards: u32) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed {
                    value: num_cards as i32,
                },
                target: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    #[test]
    fn draw_moves_top_card_to_hand() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card A".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let ability = make_ability(1);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[0].hand.contains(&card_id));
        assert!(!state.players[0].library.contains(&card_id));
    }

    #[test]
    fn draw_multiple_cards() {
        let mut state = GameState::new_two_player(42);
        let c1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let c2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let ability = make_ability(2);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[0].hand.contains(&c1));
        assert!(state.players[0].hand.contains(&c2));
    }

    #[test]
    fn mismatched_child_cannot_consume_pending_delivery_owner() {
        let mut state = GameState::new_two_player(43);
        let owner = state.push_draw_sequence_with_origin(
            PlayerId(0),
            1,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        state
            .active_draw_sequence_mut()
            .expect("owner frame is active")
            .capture_next_child_delivery = true;

        let child = state.try_push_draw_sequence_with_origin(
            PlayerId(1),
            1,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        assert_eq!(child, None);
        assert_eq!(
            state.active_draw_sequence().map(|frame| frame.frame_id),
            Some(owner)
        );
        assert!(
            !state
                .active_draw_sequence()
                .unwrap()
                .capture_next_child_delivery
        );
        assert!(state
            .active_multi_draw_frame()
            .unwrap()
            .draw_sequences
            .validate()
            .is_ok());
    }

    #[test]
    fn cross_player_child_result_is_not_credited_to_parent() {
        let mut state = GameState::new_two_player(44);
        let owner = state.push_draw_sequence_with_origin(
            PlayerId(0),
            1,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        let child = state.push_draw_sequence_with_origin(
            PlayerId(1),
            1,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        let child_frame = state
            .draw_sequence_frame_mut(child)
            .expect("child frame is live");
        child_frame.delivery_owner = Some(owner);
        child_frame.accumulated = 1;
        let completed = state
            .pop_active_draw_sequence(child)
            .expect("the child frame completes");

        assert!(!credit_completed_draw_child_result(&mut state, &completed));
        assert_eq!(
            state
                .draw_sequence_frame_mut(owner)
                .map(|frame| frame.accumulated),
            Some(0)
        );
    }

    #[test]
    fn draw_emits_card_drawn_and_effect_resolved() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        resolve(&mut state, &make_ability(1), &mut events).unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::CardDrawn { .. })));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::Draw,
                ..
            }
        )));
    }

    #[test]
    fn draw_from_empty_library_sets_flag() {
        let mut state = GameState::new_two_player(42);
        // Library is empty — drawing should set the flag
        let mut events = Vec::new();

        let ability = make_ability(1);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.players[0].drew_from_empty_library,
            "Drawing from empty library should set flag"
        );
    }

    #[test]
    fn partial_draw_sets_flag() {
        let mut state = GameState::new_two_player(42);
        // Library has 1 card, but we draw 3 — partial draw, flag should be set
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let ability = make_ability(3);
        resolve(&mut state, &ability, &mut events).unwrap();

        // Should have drawn the 1 card available
        assert_eq!(state.players[0].hand.len(), 1);
        // But flag should be set because library couldn't fulfill the full draw
        assert!(
            state.players[0].drew_from_empty_library,
            "Partial draw should set flag"
        );
    }

    #[test]
    fn normal_draw_does_not_set_flag() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let ability = make_ability(1);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.players[0].drew_from_empty_library,
            "Normal draw should not set flag"
        );
    }

    #[test]
    fn teferi_ageless_insight_preserves_sub_ability_discard() {
        // Regression test for issue #1964: Teferi's Ageless Insight replacement
        // ("draw two cards instead") should not remove the discard sub_ability from
        // Temmet, Naktamun's Will's attack trigger ("draw a card, then discard a card").
        let mut state = GameState::new_two_player(42);

        let teferi = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Teferi's Ageless Insight".to_string(),
            Zone::Battlefield,
        );
        let teferi_obj = state.objects.get_mut(&teferi).unwrap();
        // CR 121.6b: Teferi's antecedent is SINGULAR — "if you would draw a card …
        // draw two cards instead" — so it replaces one individual draw, and is
        // `IndividualDraw` despite being a doubler colloquially. This matches what
        // the real card carries in the corpus; a hand-built fixture that disagreed
        // with its own card would be testing a shape that does not exist.
        teferi_obj.replacement_definitions =
            vec![ReplacementDefinition::new(ReplacementEvent::Draw)
                .draw_scope(crate::types::ability::DrawReplacementScope::IndividualDraw)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 2 },
                        target: TargetFilter::Controller,
                    },
                ))]
            .into();

        for card_id in 2..=4 {
            create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Card {card_id}"),
                Zone::Library,
            );
        }

        let mut resolved = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        resolved.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
                filter: None,
                selection: crate::types::ability::CardSelectionMode::Random,
                unless_filter: None,
                min_count: 0,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )));
        if let Some(ref mut sub) = resolved.sub_ability {
            sub.sub_link = SubAbilityLink::ContinuationStep;
        }

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();

        assert_eq!(
            state.players[0].hand.len(),
            1,
            "Should draw 2 then discard 1"
        );
        assert_eq!(state.players[0].graveyard.len(), 1, "Should discard 1 card");
    }

    #[test]
    fn cant_draw_blocks_all_draws_for_affected_player() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Omen Machine".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantDraw {
                who: ProhibitionScope::AllPlayers,
            }));

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(1), &mut events).unwrap();

        assert!(state.players[0].hand.is_empty());
        assert_eq!(state.players[0].library.len(), 1);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })));
    }

    #[test]
    fn cant_draw_opponents_only_does_not_block_controller() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Narset".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantDraw {
                who: ProhibitionScope::Opponents,
            }));

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(1), &mut events).unwrap();

        assert_eq!(state.players[0].hand.len(), 1);
    }

    #[test]
    fn per_turn_draw_limit_allows_partial_multi_card_draw() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Library,
        );
        let source_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Spirit of the Labyrinth".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::PerTurnDrawLimit {
                who: ProhibitionScope::AllPlayers,
                max: 1,
            }));

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(2), &mut events).unwrap();

        assert_eq!(state.players[0].hand.len(), 1);
        assert_eq!(state.players[0].cards_drawn_this_turn, 1);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardDrawn { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn per_turn_draw_limit_ignores_unaffected_player() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Narset".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::PerTurnDrawLimit {
                who: ProhibitionScope::Opponents,
                max: 1,
            }));

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(1), &mut events).unwrap();

        assert_eq!(state.players[0].hand.len(), 1);
        assert_eq!(state.players[0].cards_drawn_this_turn, 1);
    }

    /// CR 121.2b + CR 121.3a: the resolved count is what the allowance must
    /// cover, so a three-card choice is prohibited with one draw left while a
    /// one-card choice remains available.
    /// Synthetic board: the fixture models no printed card — `Narset, Parter
    /// of Veils` is a planeswalker, so the object name is only a source label.
    #[test]
    fn draw_choice_is_infeasible_compares_the_resolved_count_with_the_allowance() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Synthetic draw-limit source (max 1, opponents)".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::PerTurnDrawLimit {
                who: ProhibitionScope::Opponents,
                max: 1,
            }));

        state.players[0].cards_drawn_this_turn = 1;
        assert!(draw_choice_is_infeasible(&state, PlayerId(0), 1));
        assert!(draw_choice_is_infeasible(&state, PlayerId(0), 3));

        state.players[0].cards_drawn_this_turn = 0;
        assert!(!draw_choice_is_infeasible(&state, PlayerId(0), 1));
        assert!(draw_choice_is_infeasible(&state, PlayerId(0), 3));
    }

    /// CR 121.2b: an allowance that still covers the whole offer keeps the
    /// choice available. The max-3 draw-limit source has no printed equivalent;
    /// the printed-card rows are the Combustible Gearhulk (Narset) / Tell Me
    /// What You See integration tests.
    #[test]
    fn draw_choice_is_feasible_when_the_allowance_covers_the_count() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Synthetic draw-limit source (max 3)".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::PerTurnDrawLimit {
                who: ProhibitionScope::Opponents,
                max: 3,
            }));

        assert!(!draw_choice_is_infeasible(&state, PlayerId(0), 3));
        state.players[0].cards_drawn_this_turn = 1;
        assert!(!draw_choice_is_infeasible(&state, PlayerId(0), 2));
        assert!(draw_choice_is_infeasible(&state, PlayerId(0), 3));
    }

    /// CR 121.3 + CR 121.3a: a `CantDraw` effect prohibits the choice, while an
    /// empty library and a replaced draw leave it available. The CantDraw leg's
    /// object is a synthetic source carrying only the static that Omen Machine's
    /// and Maralen of the Mornsong's first line shares ("Players can't draw
    /// cards."); it is not either card. The printed-card rows are the
    /// Combustible Gearhulk (Narset) / Tell Me What You See integration tests.
    #[test]
    fn draw_choice_is_infeasible_only_for_a_draw_prohibition() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Synthetic draw prohibition source".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantDraw {
                who: ProhibitionScope::AllPlayers,
            }));
        assert!(draw_choice_is_infeasible(&state, PlayerId(0), 1));

        let empty = GameState::new_two_player(42);
        assert!(!can_draw_at_least_one(&empty, PlayerId(0)));
        assert!(!draw_choice_is_infeasible(&empty, PlayerId(0), 1));

        let mut replaced = GameState::new_two_player(42);
        create_object(
            &mut replaced,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Library,
        );
        let source_id = create_object(
            &mut replaced,
            CardId(2),
            PlayerId(0),
            "Synthetic draw-replacement source".to_string(),
            Zone::Battlefield,
        );
        replaced
            .objects
            .get_mut(&source_id)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Draw)
            .draw_scope(DrawReplacementScope::IndividualDraw)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Mill {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                    destination: Zone::Graveyard,
                    position: crate::types::ability::LibraryPosition::Top,
                },
            ))]
        .into();
        assert!(!can_draw_at_least_one(&replaced, PlayerId(0)));
        assert!(!draw_choice_is_infeasible(&replaced, PlayerId(0), 1));
    }

    /// CR 702.94a + CR 603.11: First card drawn per turn is recorded so the
    /// miracle reveal prompt can gate eligibility. Subsequent draws do NOT
    /// overwrite the recorded ObjectId.
    #[test]
    fn first_card_drawn_this_turn_records_only_the_first() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First".to_string(),
            Zone::Library,
        );
        let _second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second".to_string(),
            Zone::Library,
        );

        // Pre-condition: no first-draw recorded yet.
        assert!(!state.first_card_drawn_this_turn.contains_key(&PlayerId(0)));

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(2), &mut events).unwrap();

        // Post-condition: only the first drawn object is recorded.
        assert_eq!(
            state.first_card_drawn_this_turn.get(&PlayerId(0)),
            Some(&first),
            "first_card_drawn_this_turn should record the first drawn ObjectId and not overwrite",
        );
    }

    /// CR 702.94a: A second resolve() call in the same turn does NOT update
    /// the recorded first-drawn ObjectId — the entry is set on the very first
    /// draw of the turn and stable until the turn reset clears it.
    #[test]
    fn first_card_drawn_this_turn_stable_across_draw_calls() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First".to_string(),
            Zone::Library,
        );
        let _second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(1), &mut events).unwrap();
        resolve(&mut state, &make_ability(1), &mut events).unwrap();

        assert_eq!(
            state.first_card_drawn_this_turn.get(&PlayerId(0)),
            Some(&first),
            "second draw this turn must not overwrite the first-draw entry",
        );
    }

    /// CR 702.94a + CR 603.11: A card with Miracle drawn as the first card of
    /// the turn queues a `MiracleOffer` with the keyword's mana cost. A second
    /// draw of another miracle card in the same resolution does NOT queue a
    /// second offer (CR 702.94a only honors the first-drawn card).
    #[test]
    fn miracle_first_draw_queues_offer() {
        use crate::types::mana::{ManaCost, ManaCostShard};
        let mut state = GameState::new_two_player(42);
        // Put two miracle-tagged cards on the library top.
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "MiracleOne".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "MiracleTwo".to_string(),
            Zone::Library,
        );
        // Attach Keyword::Miracle({W}) to each.
        for obj_id in [first, second] {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords
                .push(crate::types::keywords::Keyword::Miracle(ManaCost::Cost {
                    shards: vec![ManaCostShard::White],
                    generic: 0,
                }));
            obj.base_keywords = obj.keywords.clone();
        }

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(2), &mut events).unwrap();

        // Only the first drawn card queues a miracle offer.
        assert_eq!(
            state.pending_miracle_offers.len(),
            1,
            "only the first drawn card should queue a miracle offer"
        );
        let offer = &state.pending_miracle_offers[0];
        assert_eq!(offer.player, PlayerId(0));
        assert_eq!(offer.object_id, first);
    }

    /// CR 702.94a: Miracle granted by a continuous hand static (Molecule Man)
    /// must queue an offer even when the drawn card has no printed miracle.
    #[test]
    fn miracle_granted_by_hand_static_queues_offer_on_first_draw() {
        use crate::game::layers::evaluate_layers;
        use crate::types::ability::{ContinuousModification, StaticDefinition};
        use crate::types::ability::{FilterProp, TargetFilter, TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;
        use crate::types::keywords::Keyword;
        use crate::types::mana::ManaCost;
        use crate::types::statics::StaticMode;
        use std::sync::Arc;

        let mut state = GameState::new_two_player(42);
        let grant_static = StaticDefinition::new(StaticMode::Continuous)
            .affected(TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Non(Box::new(TypeFilter::Land)))
                    .controller(crate::types::ability::ControllerRef::You)
                    .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
            ))
            .modifications(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Miracle(ManaCost::NoCost),
            }]);

        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Molecule Man".to_string(),
            Zone::Battlefield,
        );
        {
            let src = state.objects.get_mut(&source).unwrap();
            src.card_types.core_types.push(CoreType::Creature);
            src.base_card_types = src.card_types.clone();
            src.static_definitions.push(grant_static.clone());
            src.base_static_definitions = Arc::new(vec![grant_static]);
        }

        let drawn = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Nonland Spell".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&drawn).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.base_card_types = obj.card_types.clone();
        }

        evaluate_layers(&mut state);

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(1), &mut events).unwrap();

        assert_eq!(state.pending_miracle_offers.len(), 1);
        assert_eq!(state.pending_miracle_offers[0].object_id, drawn);
        assert!(state.pending_miracle_offers[0]
            .cost
            .is_without_paying_mana());
    }

    /// CR 702.94a: A card without Miracle as the first-drawn card does NOT
    /// queue an offer, even if later drawn cards have Miracle.
    #[test]
    fn miracle_non_first_draw_does_not_queue_offer() {
        use crate::types::mana::{ManaCost, ManaCostShard};
        let mut state = GameState::new_two_player(42);
        // First card: no miracle. Second card: miracle.
        let _first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mundane".to_string(),
            Zone::Library,
        );
        let miracle_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "MiracleCard".to_string(),
            Zone::Library,
        );
        let obj = state.objects.get_mut(&miracle_card).unwrap();
        obj.keywords
            .push(crate::types::keywords::Keyword::Miracle(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            }));
        obj.base_keywords = obj.keywords.clone();

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(2), &mut events).unwrap();

        assert!(
            state.pending_miracle_offers.is_empty(),
            "non-first-drawn miracle card must not queue an offer"
        );
    }

    /// Seed a player's library in deterministic top→bottom order. `create_object`
    /// appends (push_back), and `library[0]` is the top, so the first name is the
    /// top card and the last name is the bottom card.
    fn seed_library(state: &mut GameState, player: PlayerId, names: &[&str]) -> Vec<ObjectId> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                create_object(
                    state,
                    CardId(1000 + i as u64),
                    player,
                    name.to_string(),
                    Zone::Library,
                )
            })
            .collect()
    }

    fn push_draw_from_bottom(state: &mut GameState, controller: PlayerId, who: ProhibitionScope) {
        let source = create_object(
            state,
            CardId(9000),
            controller,
            "River Song".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::DrawFromBottom { who }));
    }

    /// CR 121.1: with no `DrawFromBottom` static, `select_cards_to_draw` pulls
    /// from the TOP (`library[0]`) in order; `count > len` returns all available.
    #[test]
    fn select_pulls_from_top_without_static() {
        let mut state = GameState::new_two_player(42);
        let lib = seed_library(&mut state, PlayerId(0), &["top", "mid", "bottom"]);

        assert!(!draws_from_bottom(&state, PlayerId(0)));
        assert_eq!(select_cards_to_draw(&state, PlayerId(0), 1), vec![lib[0]]);
        assert_eq!(
            select_cards_to_draw(&state, PlayerId(0), 2),
            vec![lib[0], lib[1]]
        );
        // count > len → all available, no panic.
        assert_eq!(select_cards_to_draw(&state, PlayerId(0), 99), lib);
    }

    /// CR 121.1 + CR 121.2: with a controller-scoped `DrawFromBottom` static,
    /// selection pulls from the BOTTOM one at a time (bottommost first, then
    /// next-from-bottom). Empty library returns an empty vec.
    #[test]
    fn select_pulls_from_bottom_with_controller_static() {
        let mut state = GameState::new_two_player(42);
        let lib = seed_library(&mut state, PlayerId(0), &["top", "mid", "bottom"]);
        push_draw_from_bottom(&mut state, PlayerId(0), ProhibitionScope::Controller);

        assert!(draws_from_bottom(&state, PlayerId(0)));
        // lib = [top, mid, bottom]; bottom is the last element.
        assert_eq!(select_cards_to_draw(&state, PlayerId(0), 1), vec![lib[2]]);
        assert_eq!(
            select_cards_to_draw(&state, PlayerId(0), 2),
            vec![lib[2], lib[1]]
        );

        state.players[0].library.clear();
        assert!(select_cards_to_draw(&state, PlayerId(0), 1).is_empty());
    }

    /// CR 613.11: `DrawFromBottom { Opponents }` redirects an opponent's draws
    /// but NOT the source-controller's — scope correctness across both players.
    #[test]
    fn select_scope_opponents_only() {
        let mut state = GameState::new_two_player(42);
        let p0_lib = seed_library(&mut state, PlayerId(0), &["p0top", "p0bottom"]);
        let p1_lib = seed_library(&mut state, PlayerId(1), &["p1top", "p1bottom"]);
        // Source controlled by P0, scoping its OPPONENTS (P1).
        push_draw_from_bottom(&mut state, PlayerId(0), ProhibitionScope::Opponents);

        // P1 (the opponent) draws from the bottom.
        assert!(draws_from_bottom(&state, PlayerId(1)));
        assert_eq!(
            select_cards_to_draw(&state, PlayerId(1), 1),
            vec![p1_lib[1]]
        );
        // P0 (the controller) is unaffected — top.
        assert!(!draws_from_bottom(&state, PlayerId(0)));
        assert_eq!(
            select_cards_to_draw(&state, PlayerId(0), 1),
            vec![p0_lib[0]]
        );
    }

    /// CR 121.1 + CR 121.2 + CR 613.11: the spell/ability draw path
    /// (`apply_draw_after_replacement`) honors `DrawFromBottom` — a draw-2 pulls
    /// the bottommost then next-from-bottom, leaving the top card in the library.
    #[test]
    fn spell_draw_pulls_bottom_under_static() {
        let mut state = GameState::new_two_player(42);
        let lib = seed_library(&mut state, PlayerId(0), &["top", "mid", "bottom"]);
        push_draw_from_bottom(&mut state, PlayerId(0), ProhibitionScope::Controller);

        let mut events = Vec::new();
        resolve(&mut state, &make_ability(2), &mut events).unwrap();

        assert!(
            state.players[0].hand.contains(&lib[2]),
            "bottom card must be drawn first"
        );
        assert!(
            state.players[0].hand.contains(&lib[1]),
            "next-from-bottom must be drawn second"
        );
        assert!(
            state.players[0].library.contains(&lib[0]),
            "top card must remain in the library"
        );
    }

    fn seat_ability(player: PlayerId, count: i32) -> (PlayerId, ResolvedAbility) {
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: count },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            player,
        );
        ability.set_scoped_player_recursive(player);
        (player, ability)
    }

    fn dandan_state() -> GameState {
        GameState::new(crate::types::format::FormatConfig::dandan(), 2, 42)
    }

    fn two_seats() -> Vec<(PlayerId, ResolvedAbility)> {
        vec![seat_ability(PlayerId(0), 3), seat_ability(PlayerId(1), 2)]
    }

    #[test]
    fn plan_simultaneous_draw_reads_each_seats_count_over_a_shared_library() {
        let plan = plan_simultaneous_draw(&dandan_state(), &two_seats()).expect("a bare draw");
        let counts: Vec<_> = plan.iter().map(|seat| (seat.player, seat.count)).collect();
        assert_eq!(counts, [(PlayerId(0), 3), (PlayerId(1), 2)]);
    }

    #[test]
    fn plan_simultaneous_draw_refuses_everything_the_dealer_does_not_own() {
        let state = dandan_state();
        assert!(
            plan_simultaneous_draw(&state, &two_seats()).is_some(),
            "reach: the unmodified seats are planned"
        );
        assert!(
            plan_simultaneous_draw(&state, &two_seats()[..1]).is_none(),
            "a single seat"
        );
        assert!(
            plan_simultaneous_draw(&GameState::new_two_player(42), &two_seats()).is_none(),
            "separate libraries"
        );
        type Mutation = fn(&mut ResolvedAbility);
        let refused: [(&str, Mutation); 6] = [
            ("up to", |ability| {
                ability.effect = Effect::Draw {
                    count: QuantityExpr::UpTo {
                        max: Box::new(QuantityExpr::Fixed { value: 2 }),
                    },
                    target: TargetFilter::Controller,
                };
            }),
            ("local sub_ability", |ability| {
                ability.sub_ability = Some(Box::new(make_ability(1)));
            }),
            ("non-draw head", |ability| {
                ability.effect = Effect::Mill {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                    destination: Zone::Graveyard,
                    position: crate::types::ability::LibraryPosition::Top,
                };
            }),
            ("another drawer", |ability| {
                ability.effect = Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Player,
                };
                ability.targets = vec![crate::types::ability::TargetRef::Player(PlayerId(1))];
            }),
            ("starting_with override", |ability| {
                ability.starting_with = Some(crate::types::ability::ControllerRef::You.into());
            }),
            ("applied replacement", |ability| {
                ability
                    .replacement_applied
                    .insert(AppliedReplacementKey::Floating { index: 0 });
            }),
        ];
        for (label, mutate) in refused {
            let mut seats = two_seats();
            mutate(&mut seats[0].1);
            assert!(
                plan_simultaneous_draw(&state, &seats).is_none(),
                "{label} keeps the sequential fan-out"
            );
        }
    }
}

/// CR 121.1 + CR 614.5: tranche-4 draw-pipeline migration coverage. These drive
/// the REAL draw pipeline (`resolve` / `apply_draw_after_replacement` →
/// `zone_pipeline::move_object`), not hand-constructed expected state.
/// `draw_consult_runs_for_unseeded_moved_redirect` is the migration tripwire — it
/// installs an always-matching `Moved` redirect with an EMPTY seed and asserts the
/// drawn card is redirected to the graveyard, which fails under the old raw
/// `zones::move_to_zone` bypass (no consult) and under any regression that makes
/// `ZoneChangeCause::Draw` exempt. The dedup test then pins that a def already
/// applied at the Draw level is suppressed at the Moved level (CR 614.5), and the
/// graveyard-gated test pins the destination gate (CR 614.6).
#[cfg(test)]
mod tranche4_draw_pipeline_tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::scenario::{GameScenario, P0};
    use crate::parser::oracle_replacement::parse_replacement_line;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, QuantityExpr, ReplacementDefinition, ReplacementMode,
        TargetFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::identifiers::ObjectId;
    use crate::types::proposed_event::ReplacementId;
    use crate::types::replacements::ReplacementEvent;

    fn draw_one_ability() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            P0,
        )
    }

    /// The audit's NEGATIVE case, end-to-end: a REAL parsed "If a card would be
    /// put into a graveyard from anywhere, exile it instead" (Leyline of the
    /// Void / Rest in Peace class) `Moved` def is `destination_zone:
    /// Graveyard`-gated, so it must NOT fire on a draw (a Library → Hand move).
    /// The drawn card lands in HAND untouched. This pins that routing the draw
    /// through `move_object`'s inner `Moved` consult does not let a
    /// graveyard-scoped redirect leak onto the draw delivery (CR 614.6
    /// destination-zone gate).
    #[test]
    fn draw_with_parsed_graveyard_exile_def_on_board_still_lands_in_hand() {
        let mut sc = GameScenario::new();
        let rip = sc.add_creature(P0, "Rest in Peace", 0, 0).id();
        let drawn = sc.add_card_to_library_top(P0, "Mountain");
        let mut state = sc.state;

        // Install the REAL parsed graveyard-exile redirect (destination_zone:
        // Graveyard) on a battlefield permanent.
        let def = parse_replacement_line(
            "If a card would be put into a graveyard from anywhere, exile it instead.",
            "Rest in Peace",
        )
        .expect("graveyard-exile replacement line must parse");
        assert_eq!(def.event, ReplacementEvent::Moved);
        assert_eq!(
            def.destination_zone,
            Some(Zone::Graveyard),
            "the graveyard-exile redirect must be destination-gated to Graveyard"
        );
        state
            .objects
            .get_mut(&rip)
            .unwrap()
            .replacement_definitions
            .push(def);

        let mut events = Vec::new();
        resolve(&mut state, &draw_one_ability(), &mut events).unwrap();

        // Discriminating assertion: the drawn card is in HAND, not Exile. If the
        // migration mis-routed the destination gate, the card would be exiled.
        assert_eq!(
            state.objects[&drawn].zone,
            Zone::Hand,
            "CR 614.6: a Graveyard-destination redirect must not fire on a \
             Library → Hand draw — the drawn card lands in hand"
        );
        assert!(state.players[0].hand.contains(&drawn));
        assert!(
            events.iter().any(
                |e| matches!(e, GameEvent::CardDrawn { object_id, .. } if *object_id == drawn)
            ),
            "the migrated draw must still emit CardDrawn for the delivered card"
        );
    }

    /// CR 614.6 dedup guard (the heart of this tranche), discriminating: a
    /// destination-unconstrained `valid_card: None` `Moved` def that ALSO fired
    /// at the `ReplacementEvent::Draw` level must NOT fire again at the inner
    /// `Moved` delivery level. No parsed card produces a to-Hand `Moved` redirect
    /// today (audit), so this installs a synthetic always-matching `Moved` def
    /// and drives `apply_draw_after_replacement` with the def's `ReplacementId`
    /// pre-seeded into the Draw event's `applied` set. The seed is synthetic /
    /// forward-looking — a real Draw pass only deposits `ReplacementEvent::Draw`
    /// rids, and a `Moved` def's rid can never appear there (the registry
    /// dispatches by event), so this models the future case the guard is armor
    /// against rather than a production-reachable state. The guard threads that
    /// set into the
    /// per-card `ZoneMoveRequest::draw`, which seeds the inner consult's
    /// `applied`; the matcher's `already_applied(&rid)` skip then prevents the
    /// second application. The redirect would have sent the card to the graveyard
    /// — so the discriminating assertion is that the card lands in HAND (guard
    /// held), not Graveyard (guard absent → double-apply).
    #[test]
    fn dedup_guard_blocks_moved_def_already_applied_at_draw_level() {
        let mut sc = GameScenario::new();
        let source = sc.add_creature(P0, "Dedup Source", 0, 0).id();
        let drawn = sc.add_card_to_library_top(P0, "Mountain");
        let mut state = sc.state;

        // A synthetic destination-unconstrained `Moved` redirect (Library/Hand →
        // Graveyard) on a battlefield permanent. `valid_card: None` matches every
        // card, including the drawn one; no `destination_zone` gate, so it WOULD
        // match the Library → Hand draw if not deduped.
        let redirect = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Graveyard,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        );
        let def = crate::types::ability::ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(redirect)
            .description("synthetic always-match Moved".to_string());
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(def);
        // The def's ReplacementId is index 0 on `source`.
        let rid = ReplacementId { source, index: 0 };

        // Drive the apply path with the rid PRE-SEEDED into the Draw event's
        // applied set — modelling a def that already fired at the Draw level.
        let mut applied = std::collections::HashSet::new();
        applied.insert(crate::types::proposed_event::AppliedReplacementKey::object(
            rid.source, rid.index,
        ));
        let mut events = Vec::new();
        apply_draw_after_replacement(
            &mut state,
            ProposedEvent::Draw {
                player_id: P0,
                count: 1,
                stage: DrawEventStage::Individual,
                applied,
            },
            &mut events,
        );

        // Discriminating: guard held → card in HAND. Revert the seed-threading
        // and the redirect double-applies, sending it to the graveyard.
        assert_eq!(
            state.objects[&drawn].zone,
            Zone::Hand,
            "CR 614.6: a Moved def already applied at the Draw level must not \
             re-fire at the inner Moved delivery — the drawn card stays in hand"
        );
        assert!(state.players[0].graveyard.is_empty());
    }

    /// MIGRATION TRIPWIRE (positive discriminator): the SAME synthetic
    /// always-match `Moved` redirect, but with an EMPTY seed (nothing applied
    /// upstream), MUST be consulted by the migrated draw and redirect the drawn
    /// card to the graveyard. This is the assertion the dedup test cannot make:
    /// it fails under the old raw `zones::move_to_zone` bypass (no consult → card
    /// stays in hand) and under any regression that marks `ZoneChangeCause::Draw`
    /// exempt (consult skipped → card stays in hand). A single mandatory candidate,
    /// so `pipeline_loop` returns `Execute` with no CR 616.1 choice. CR 121.1:
    /// drawing is a replaceable Library → Hand zone change.
    #[test]
    fn draw_consult_runs_for_unseeded_moved_redirect() {
        let mut sc = GameScenario::new();
        let source = sc.add_creature(P0, "Redirect Source", 0, 0).id();
        let drawn = sc.add_card_to_library_top(P0, "Mountain");
        let mut state = sc.state;

        let redirect = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Graveyard,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        );
        let def = crate::types::ability::ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(redirect)
            .description("synthetic always-match Moved".to_string());
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(def);

        // EMPTY seed: nothing applied upstream, so the inner consult MUST fire on
        // the Library → Hand draw and redirect the card.
        let mut events = Vec::new();
        apply_draw_after_replacement(
            &mut state,
            ProposedEvent::Draw {
                player_id: P0,
                count: 1,
                stage: DrawEventStage::Individual,
                applied: std::collections::HashSet::new(),
            },
            &mut events,
        );

        assert_eq!(
            state.objects[&drawn].zone,
            Zone::Graveyard,
            "CR 121.1: a draw routed through the pipeline must consult Moved defs — \
             an always-match redirect sends the drawn card to the graveyard. Hand \
             here means the consult did not run (raw-bypass or exempt-Draw regression)."
        );
        assert!(state.players[0].graveyard.contains(&drawn));
    }

    /// A per-card Moved replacement choice parks the selected card before its
    /// bookkeeping. Its delivery must settle before the driver records
    /// `CardDrawn` or resumes the instruction.
    #[test]
    fn draw_bookkeeping_waits_for_a_parked_moved_replacement_choice() {
        let mut sc = GameScenario::new();
        let source = sc.add_creature(P0, "Optional draw redirect", 0, 0).id();
        let drawn = sc.add_card_to_library_top(P0, "Mountain");
        let mut state = sc.state;
        state
            .objects
            .get_mut(&source)
            .expect("replacement source remains on the battlefield")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Optional { decline: None })
                    .valid_card(TargetFilter::Any)
                    .description("May replace a drawn card's move.".to_string()),
            );

        let mut events = Vec::new();
        resolve(&mut state, &draw_one_ability(), &mut events)
            .expect("the draw parks on the optional Moved replacement");
        let crate::types::game_state::WaitingFor::ReplacementChoice { player, .. } =
            state.waiting_for.clone()
        else {
            panic!("the inner Library → Hand move must park on a replacement choice");
        };
        assert_eq!(state.objects[&drawn].zone, Zone::Library);
        assert_eq!(state.players[0].cards_drawn_this_turn, 0);
        assert!(
            !events.iter().any(
                |event| matches!(event, GameEvent::CardDrawn { object_id, .. } if *object_id == drawn)
            ),
            "the parked card must not be recorded as drawn while it remains in the library"
        );

        state.priority_player = player;
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("declining the optional redirect settles the original draw");

        assert_eq!(state.objects[&drawn].zone, Zone::Hand);
        assert_eq!(state.players[0].cards_drawn_this_turn, 1);
    }
}

/// CR 121.1 + CR 608.2c + CR 109.5: The `PlayerPerformedAction { Draw }` ledger
/// emission fires once per settled draw INSTRUCTION, at draw-sequence completion
/// (`resume_draw_sequence_outcome`). These tests drive the REAL production driver
/// (`start_draw_sequence`), which internally delivers a multi-card draw
/// unit-by-unit (count = 1 per card) — the exact shape production uses — and
/// assert the emission granularity is per instruction, not per card. A direct
/// `apply_draw_after_replacement` call with `count: 2` is deliberately NOT used:
/// production never settles a multi-card draw in a single such call, so it would
/// exercise a shape the engine doesn't drive.
#[cfg(test)]
mod draw_this_way_ledger_tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0};

    fn drew_action_events(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::PlayerPerformedAction {
                        action: PlayerActionKind::Draw,
                        ..
                    }
                )
            })
            .count()
    }

    fn card_drawn_events(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::CardDrawn { .. }))
            .count()
    }

    /// CR 121.1 + CR 608.2c: A TWO-card draw driven by the production sequence
    /// (`start_draw_sequence(.., 2, ..)`) delivers two cards (two `CardDrawn`
    /// events) but records the drawing player with exactly ONE
    /// `PlayerPerformedAction { Draw }` — the emission is per settled draw
    /// instruction, not per card. Revert-failing anchor: moving the emit back
    /// into the per-unit `apply_draw_after_replacement` makes `drew_action_events`
    /// == 2 (one per card) and fails the final assertion. This is the emission
    /// side of ruling #2 ("if an opponent drew more than one card this way … you
    /// still draw only one card for that player"); the `player_actions_this_way`
    /// `HashSet` is the second line of defence, validated end-to-end in the
    /// `cut_a_deal_draw_this_way_count` integration suite.
    #[test]
    fn multi_card_instruction_records_player_once_via_sequence() {
        let mut sc = GameScenario::new();
        sc.add_card_to_library_top(P0, "Island");
        sc.add_card_to_library_top(P0, "Mountain");
        let mut state = sc.state;

        let mut events = Vec::new();
        start_draw_sequence(&mut state, P0, 2, &mut events);

        assert_eq!(
            card_drawn_events(&events),
            2,
            "the two-card instruction must deliver two cards (per-card CardDrawn)"
        );
        assert_eq!(
            drew_action_events(&events),
            1,
            "but the draw-action ledger event must fire exactly once per instruction, \
             not once per card (CR 608.2c ruling #2)"
        );
    }

    /// CR 121.1: A draw instruction that delivers no card (empty library — no top
    /// card enters the hand, so no draw occurs) emits no
    /// `PlayerPerformedAction { Draw }`, so a player who doesn't draw is never
    /// counted (CR 608.2c ruling #1). This is the `frame.accumulated > 0` gate.
    #[test]
    fn empty_library_instruction_records_nothing_via_sequence() {
        let sc = GameScenario::new();
        let mut state = sc.state;

        let mut events = Vec::new();
        start_draw_sequence(&mut state, P0, 1, &mut events);

        assert_eq!(
            card_drawn_events(&events),
            0,
            "empty library delivers no card"
        );
        assert_eq!(
            drew_action_events(&events),
            0,
            "a draw that delivers nothing must not record the player (CR 608.2c ruling #1)"
        );
    }

    /// CR 121.1: Baseline — a normal one-card draw instruction records the drawing
    /// player once, so ordinary draws still populate the ledger.
    #[test]
    fn single_card_instruction_records_player_once_via_sequence() {
        let mut sc = GameScenario::new();
        sc.add_card_to_library_top(P0, "Plains");
        let mut state = sc.state;

        let mut events = Vec::new();
        start_draw_sequence(&mut state, P0, 1, &mut events);

        assert_eq!(card_drawn_events(&events), 1);
        assert_eq!(drew_action_events(&events), 1);
    }
}
