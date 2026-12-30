use std::cmp::Ordering;
use std::collections::HashSet;

use crate::game::arithmetic;
use crate::game::engine::EngineError;
use crate::game::game_record::DamageNoteDealer;
use crate::game::quantity::resolve_amount_with_targets;
use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{
    Effect, EffectError, EffectKind, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::{DamageResultSource, GameEvent, LifeChangePosition, LifeTotalReading};
use crate::types::game_state::{
    GameState, IngressLifeWindow, PendingEffectResolutionEvent, PendingEffectResolved,
    PendingLifeTotalAssignment, ResidentDrainPolicy, StagedLifeGainSubstitute, StagedLifeGains,
    UnrepresentablePolicy, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::resolved_commands::{ResolvedPlayerEdit, ResolvedPlayerEditReplayInvariantError};

/// Why a replacement-routed life change could not complete synchronously.
///
/// Typed so phase-transition owners can distinguish the replacement-ordering
/// round trip from a substitute effect that has already begun resolving and
/// paused on its own interactive continuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplacementDeferred {
    /// CR 616.1: paused on the ordering choice BEFORE anything was applied.
    /// The pipeline reports the real amount when the choice resumes.
    ReplacementChoice,
    /// CR 614.6: the root event already finished for `applied`; what paused is
    /// the substitute effect that must resolve before the original resolution
    /// may continue.
    ///
    /// Carrying the amount is load-bearing, not decorative: a caller that needs
    /// to narrate WHY the life changed (the empty-pool drain's mana burn) learns
    /// the true figure here and nowhere else. Dropping it forced that caller to
    /// park provenance and hope a later resume would hand the number back — and
    /// the resume that completes a substitute is not the one that applied the
    /// root, so the number never came.
    SubstitutionContinuation { applied: u32 },
}

/// A player-counter or energy change (on its own, or reached through a life
/// change's substitute or continuation) whose final result the engine cannot
/// represent: the final amount does not fit an `i32` delta, or the counter
/// total or energy total would overflow. Nothing was mutated. A life change is
/// never unrepresentable: its total and per-turn gained/lost counters saturate
/// at their limits.
///
/// Representability is an engine limit, not a game rule: how the change is
/// then treated is chosen by the caller's [`UnrepresentablePolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifeChangeUnrepresentable {
    pub player: PlayerId,
}

impl LifeChangeUnrepresentable {
    /// The single place the compatibility skip policy logs a discarded change.
    fn log_discarded(self, site: &'static str) {
        tracing::warn!(
            player = self.player.0,
            site,
            "engine-unrepresentable player-resource change skipped by compatibility policy"
        );
    }
}

impl From<LifeChangeUnrepresentable> for EngineError {
    /// The typed carrier survives to the action boundary, which recognizes the
    /// failure and restores its snapshot. Clients see only the stable
    /// `InvalidAction` rejection code, never the diagnostic payload.
    fn from(unrepresentable: LifeChangeUnrepresentable) -> Self {
        EngineError::LifeChangeUnrepresentable {
            player: unrepresentable.player,
        }
    }
}

/// Why an action-ingress life change did not complete synchronously.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifeChangeError {
    /// The replacement/substitution pipeline paused for player input.
    Deferred(ReplacementDeferred),
    /// The final result is not representable; the ingress caller rejects.
    Unrepresentable(LifeChangeUnrepresentable),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubstitutionDrainOutcome {
    Completed,
    Deferred,
}

/// Final settle step of a life event: applies the (possibly replaced) event and
/// reports the amount actually changed. The error widens to [`LifeChangeError`]
/// (not just [`LifeChangeUnrepresentable`]) because the Horde no-life-total
/// redirect substitutes a full mill resolution for the bare life mutation, and
/// that mill can pause on its own replacement choice (CR 616.1) — which the
/// settle must surface as [`LifeChangeError::Deferred`], never swallow.
type LifeSettleFn = fn(
    &mut GameState,
    ProposedEvent,
    UnrepresentablePolicy,
    &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError>;

/// Runs `body` with a fresh action-ingress window open and returns its result
/// together with the window as it stood at close. Any player-counter or energy
/// settlement inside `body` that proves unrepresentable (a life change
/// saturates instead) is recorded in the window instead
/// of being skipped, so the ingress caller can reject the action. Windows nest:
/// the prior window is restored untouched on close, so an inner window reports
/// only to its own caller.
pub(crate) fn within_ingress_life_window<T>(
    state: &mut GameState,
    body: impl FnOnce(&mut GameState) -> T,
) -> (T, IngressLifeWindow) {
    let prior = state
        .ingress_life_window
        .replace(IngressLifeWindow::default());
    let result = body(state);
    let window = std::mem::replace(&mut state.ingress_life_window, prior).unwrap_or_default();
    (result, window)
}

/// The action-ingress rule for any player-resource change (life, a player
/// counter, or energy): runs `body` under `UnrepresentablePolicy::Reject`
/// inside a fresh ingress window. The body's own unrepresentable error is
/// reported first; otherwise a failure recorded in the window (a nested
/// ordinary settlement) outranks the body's result, because the whole
/// action is rejected and rolled back by the boundary. A park made inside
/// the window is stamped `Reject`, so its resume is held to the same rule.
/// An engine numeric limit, not a CR 101.3 impossibility.
pub(crate) fn within_rejecting_ingress_window<T>(
    state: &mut GameState,
    body: impl FnOnce(&mut GameState, UnrepresentablePolicy) -> Result<T, LifeChangeUnrepresentable>,
) -> Result<T, LifeChangeUnrepresentable> {
    let (result, window) =
        within_ingress_life_window(state, |state| body(state, UnrepresentablePolicy::Reject));
    match (result, window.failed_player) {
        (Err(own), _) => Err(own),
        (Ok(_), Some(player)) => Err(LifeChangeUnrepresentable { player }),
        (Ok(value), None) => Ok(value),
    }
}

/// CR 119.3: Gain life — adjust the player's life total.
pub fn resolve_gain(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (amount, player_filter) = match &ability.effect {
        Effect::GainLife { amount, player } => (amount, player),
        _ => return Err(EffectError::MissingParam("GainLife amount".to_string())),
    };

    // CR 119.3: Who gains the life. `resolve_life_loss_target` is the single
    // authority for player resolution from a TargetFilter — context-refs
    // (Controller, ParentTargetController) resolve via state slots; explicit
    // Player targets come from `ability.targets`.
    // CR 608.2b: a declared player whose target was illegal gains nothing.
    let Some(player_id) = resolve_life_loss_target(state, ability, Some(player_filter)) else {
        return Ok(());
    };

    // CR 119.7: "If an effect says that a player can't gain life ... a replacement
    // effect that would replace a life gain event affecting that player won't do
    // anything." Short-circuit BEFORE the replacement pipeline.
    if crate::game::static_abilities::player_has_cant_gain_life(state, player_id) {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 119.3 + CR 107.1b: the amount gained (a power/toughness Sum is exact;
    // see resolve_amount_with_targets); a negative total gains nothing.
    let final_amount = resolve_amount_with_targets(state, amount, ability);

    if final_amount == 0 {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let proposed = ProposedEvent::LifeGain {
        player_id,
        amount: final_amount,
        applied: HashSet::new(),
        damage_source: DamageResultSource::default(),
    };

    // CR 614.1a: Route life gain through replacement pipeline.
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            apply_life_gain_after_replacement(state, event, events);
        }
        ReplacementResult::Prevented => {
            // CR 614.1a + CR 614.6 — Issue #317: Cross-event-type
            // substitution ("If you would gain life, draw that many cards
            // instead" — Lich). The applier returned `Prevented` and stashed
            // the substitute effect (e.g., Draw) as a post-replacement
            // continuation. Drain it now so the replacement actually
            // runs in the same resolution step.
            if matches!(
                drain_substitution_continuation(state, events),
                SubstitutionDrainOutcome::Deferred
            ) {
                return Ok(());
            }
        }
        ReplacementResult::NeedsChoice(player) => {
            // CR 616.1: two or more applicable life-gain replacements — the affected
            // player chooses which applies first. Unlike every other arm here, this
            // one returns WITHOUT pushing `EffectResolved`: the prompt owns the rest
            // of the resolution.
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// The proposed `LifeGain` event for an entry, or `None` when the change is
/// vacuous or suppressed before the replacement pipeline. `damage_source` names
/// the source whose damage the gain is the lifelink result of (CR 120.3f +
/// CR 702.15b); every gain that is not damage-caused passes the default.
pub(crate) fn proposed_life_gain(
    state: &GameState,
    player_id: PlayerId,
    amount: u32,
    damage_source: DamageResultSource,
) -> Option<ProposedEvent> {
    if amount == 0 {
        return None;
    }
    // CR 119.7: Short-circuit BEFORE the replacement pipeline — "can't gain life"
    // suppresses the life gain event entirely (and any replacements that would
    // otherwise modify it).
    if crate::game::static_abilities::player_has_cant_gain_life(state, player_id) {
        return None;
    }
    Some(ProposedEvent::LifeGain {
        player_id,
        amount,
        applied: HashSet::new(),
        damage_source,
    })
}

/// CR 616.1: can this gain's replacement pipeline open a choice? CR 614.6 +
/// CR 616.2: also check whether a substitute's action opens a choice on this
/// board using the read-only replacement candidate scan.
/// A zero or prohibited gain (CR 119.7) never reaches the pipeline.
pub(crate) fn life_gain_may_prompt(state: &GameState, player_id: PlayerId, amount: u32) -> bool {
    let Some(event) = proposed_life_gain(state, player_id, amount, DamageResultSource::default())
    else {
        return false;
    };
    let causes = replacement::proposed_event_prompt_cause(
        state,
        &event,
        replacement::replacement_registry(),
    );
    causes.may_open_player_choice()
        || causes.contains(replacement::ReplacementPromptCause::LifeGainSubstituteMayPrompt)
}

/// CR 616.1: can the life-loss event itself open a replacement choice?
/// CR 119.8: a player who can't lose life never reaches the pipeline.
pub(crate) fn life_loss_may_prompt(state: &GameState, player_id: PlayerId, amount: u32) -> bool {
    proposed_life_loss(state, player_id, amount)
        .is_some_and(|event| proposed_event_may_prompt(state, &event))
}

fn proposed_event_may_prompt(state: &GameState, event: &ProposedEvent) -> bool {
    replacement::proposed_event_prompt_cause(state, event, replacement::replacement_registry())
        .may_open_player_choice()
}

/// The proposed `LifeLoss` event for an entry, or `None` when the change is
/// vacuous or suppressed before the replacement pipeline.
pub(crate) fn proposed_life_loss(
    state: &GameState,
    player_id: PlayerId,
    amount: u32,
) -> Option<ProposedEvent> {
    if amount == 0 {
        return None;
    }
    // CR 119.8: A player who can't lose life is unaffected. Short-circuit
    // before the replacement pipeline.
    if crate::game::static_abilities::player_has_cant_lose_life(state, player_id) {
        return None;
    }
    Some(ProposedEvent::LifeLoss {
        player_id,
        amount,
        applied: HashSet::new(),
        damage_source: Default::default(),
    })
}

/// Collapses an ordinary-policy core result to the ordinary entries' contract.
/// `IgnoreImpossible` never returns `Unrepresentable` from settlement: with an
/// ingress window it records failure for the public boundary, and without one
/// it uses the logged compatibility skip. This remains a defensive arm.
fn ordinary_life_outcome(result: Result<u32, LifeChangeError>) -> Result<u32, ReplacementDeferred> {
    match result {
        Ok(applied) => Ok(applied),
        Err(LifeChangeError::Deferred(deferred)) => Err(deferred),
        Err(LifeChangeError::Unrepresentable(unrepresentable)) => {
            debug_assert!(
                false,
                "IgnoreImpossible settlement records ingress failure or skips without returning an error"
            );
            unrepresentable.log_discarded("ordinary life entry");
            Ok(0)
        }
    }
}

/// Runs an ingress life change under an open ingress window. A failure
/// recorded anywhere inside the window (a substitute's or continuation's
/// ordinary entry) outranks a deferral, because the whole action is rejected
/// and rolled back by the boundary. The window, policy and fold are the shared
/// `within_rejecting_ingress_window`; a deferral rides through it as a success
/// value.
fn run_ingress_life_change(
    state: &mut GameState,
    proposed: ProposedEvent,
    settle: LifeSettleFn,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    let outcome = within_rejecting_ingress_window(state, |state, policy| {
        match apply_life_change_core(state, proposed, settle, policy, events) {
            Ok(applied) => Ok(Ok(applied)),
            Err(LifeChangeError::Deferred(deferred)) => Ok(Err(deferred)),
            Err(LifeChangeError::Unrepresentable(unrepresentable)) => Err(unrepresentable),
        }
    });
    match outcome {
        Ok(Ok(applied)) => Ok(applied),
        Ok(Err(deferred)) => Err(LifeChangeError::Deferred(deferred)),
        Err(unrepresentable) => Err(LifeChangeError::Unrepresentable(unrepresentable)),
    }
}

/// The shared life-change core behind both policies: route `proposed` through
/// the replacement pipeline and settle the result. The policy is chosen by the
/// entry that calls this, never decided here.
///
/// Under `Reject` an unrepresentable final edit returns `Err` BEFORE the
/// stashed post-replacement continuation drains (nothing settles; the action
/// boundary discards the stash with everything else). Under `IgnoreImpossible`
/// the settle step skips only the change the engine's numeric capacity cannot
/// represent and the continuation drains exactly as it does for an applied
/// change. That skip is an engine limit and a compatibility fallback for
/// ordinary resolution outside a public action boundary (and for legacy
/// serialized `PendingReplacement` policy payloads), NOT a CR 101.3
/// impossibility: public boundaries reject the action and restore their entry
/// state instead.
fn apply_life_change_core(
    state: &mut GameState,
    proposed: ProposedEvent,
    settle: impl FnOnce(
        &mut GameState,
        ProposedEvent,
        UnrepresentablePolicy,
        &mut Vec<GameEvent>,
    ) -> Result<u32, LifeChangeError>,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            let applied = settle(state, event, policy, events)?;
            // CR 614.6 + CR 704.3: Drain any mandatory-post-effect continuation
            // (cross-event substitutes such as Lich; same-event work beyond the
            // applier's amount substitution) inside this resolution step so
            // SBAs and priority never fall between the (possibly substituted)
            // life change and its substitute. Mirrors the drain pattern in
            // `effects/draw.rs::draw_through_replacement`. The `Prevented` arm
            // below already drains via `drain_substitution_continuation`.
            match drain_substitution_continuation(state, events) {
                SubstitutionDrainOutcome::Completed => Ok(applied),
                SubstitutionDrainOutcome::Deferred => {
                    // The root change is FINAL at this point — `applied` is what
                    // the player actually received or paid. Only the substitute
                    // is unfinished.
                    Err(LifeChangeError::Deferred(
                        ReplacementDeferred::SubstitutionContinuation { applied },
                    ))
                }
            }
        }
        ReplacementResult::Prevented => {
            // CR 614.1a + CR 614.6 — Issue #317: Drain substitute effect
            // stashed by cross-event-type replacement (Lich-class).
            match drain_substitution_continuation(state, events) {
                SubstitutionDrainOutcome::Completed => Ok(0),
                SubstitutionDrainOutcome::Deferred => {
                    // Fully prevented: the root changed nothing, whatever the
                    // substitute goes on to do.
                    Err(LifeChangeError::Deferred(
                        ReplacementDeferred::SubstitutionContinuation { applied: 0 },
                    ))
                }
            }
        }
        ReplacementResult::NeedsChoice(player) => {
            // CR 616.1: Multiple competing replacements — player must choose.
            debug_assert!(
                state.ingress_life_window.is_none() || state.pending_replacement.is_some(),
                "an ingress life change that parks must leave its stamped record pending"
            );
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            Err(LifeChangeError::Deferred(
                ReplacementDeferred::ReplacementChoice,
            ))
        }
    }
}

/// Apply life gain, running through the replacement pipeline.
/// Returns the actual amount of life gained (may differ due to replacements like Leyline of Hope).
/// Returns `Err(ReplacementDeferred)` when multiple replacement effects compete and
/// the player must choose which applies first (CR 616.1).
///
/// The gain itself always applies: the life total stops at its `i32` limit. A
/// player-counter or energy settlement it reaches through a substitute or
/// continuation that the engine cannot represent is not a CR 101.3
/// impossibility. With an open ingress window, the owning public action rejects
/// and restores its entry state; outside one, ordinary resolution and legacy
/// parked records retain the compatibility behavior of logging and skipping the
/// change. Direct action-ingress callers use [`try_apply_life_gain`] to reject
/// it explicitly.
pub fn apply_life_gain(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    apply_life_gain_naming(
        state,
        player_id,
        amount,
        DamageResultSource::default(),
        events,
    )
}

/// CR 120.3f + CR 702.15b: Damage dealt by a source with lifelink causes that
/// source's controller to gain that much life. The gain sibling of
/// [`apply_damage_life_loss`] and the one authority that names the damage's
/// source on a lifelink gain, so the settled `LifeChanged` says which hit it is
/// the result of, a parked gain included. The amount is the damage dealt
/// (CR 120.3f), never a replaced loss.
pub fn apply_damage_lifelink_gain(
    state: &mut GameState,
    controller: PlayerId,
    source_id: ObjectId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    apply_life_gain_naming(
        state,
        controller,
        amount,
        DamageResultSource(Some(source_id)),
        events,
    )
}

fn apply_life_gain_naming(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    damage_source: DamageResultSource,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    let Some(proposed) = proposed_life_gain(state, player_id, amount, damage_source) else {
        return Ok(0);
    };
    ordinary_life_outcome(apply_life_change_core(
        state,
        proposed,
        settle_life_gain,
        UnrepresentablePolicy::IgnoreImpossible,
        events,
    ))
}

/// What staging one life gain produced (see [`stage_life_gain`]).
///
/// `Final` carries the event inline: every caller matches the result
/// immediately, so boxing it would add an allocation per staged gain without
/// saving retained state.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum StagedLifeGain {
    /// The final post-replacement `ProposedEvent::LifeGain`, NOT yet applied:
    /// the caller settles it later through [`apply_life_gain_after_replacement`].
    Final(ProposedEvent),
    /// No gain is owed and no post-replacement action ran.
    Suppressed,
    /// A post-replacement action ran inline; nothing is left to settle.
    SettledInline,
}

/// CR 101.4 + CR 616.1: run one life gain's replacement pipeline WITHOUT
/// writing the board, for a caller that settles several simultaneous gains
/// together once every choice of the batch has been made. Every gain staged
/// before the first settle reads the same board, so each one's replacement
/// applicability (a "while you have N or less life" condition) is the
/// pre-batch state, as CR 101.4 requires ("the actions happen
/// simultaneously" once all choices are made).
///
/// The sibling of [`apply_life_gain`] (whose body is unchanged): the arms are
/// the same except that a plain `Execute` returns the final event instead of
/// settling it. Two arms cannot be deferred and finish inline exactly as
/// [`apply_life_gain`] does: a fully replaced gain (`Prevented`) and an
/// `Execute` with a resident post-replacement continuation.
/// CR 614.6 + CR 704.3: the substitute must run in the same step as the root change, and its
/// continuation stash holds one drain at a time. A CR 616.1 choice parks
/// exactly as in [`apply_life_gain`]: nothing applied, `state.pending_replacement`
/// owns the event and `Err(ReplacementChoice)` is returned.
pub(crate) fn stage_life_gain(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    damage_source: DamageResultSource,
    events: &mut Vec<GameEvent>,
) -> Result<StagedLifeGain, ReplacementDeferred> {
    let Some(proposed) = proposed_life_gain(state, player_id, amount, damage_source) else {
        return Ok(StagedLifeGain::Suppressed);
    };
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) if !state.has_post_replacement_drain() => {
            Ok(StagedLifeGain::Final(event))
        }
        ReplacementResult::Execute(event) => {
            let applied = apply_life_gain_after_replacement(state, event, events);
            match drain_substitution_continuation(state, events) {
                SubstitutionDrainOutcome::Completed => Ok(StagedLifeGain::SettledInline),
                SubstitutionDrainOutcome::Deferred => {
                    Err(ReplacementDeferred::SubstitutionContinuation { applied })
                }
            }
        }
        ReplacementResult::Prevented if !state.has_post_replacement_drain() => {
            Ok(StagedLifeGain::Suppressed)
        }
        // CR 614.1a + CR 614.6: a cross-event substitute (Lich class).
        ReplacementResult::Prevented => match drain_substitution_continuation(state, events) {
            SubstitutionDrainOutcome::Completed => Ok(StagedLifeGain::SettledInline),
            SubstitutionDrainOutcome::Deferred => {
                Err(ReplacementDeferred::SubstitutionContinuation { applied: 0 })
            }
        },
        // CR 616.1: competing replacements, the affected player chooses.
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            Err(ReplacementDeferred::ReplacementChoice)
        }
    }
}

/// Action-ingress life gain: like [`apply_life_gain`], except that a
/// player-counter or energy settlement the engine cannot represent, reached
/// through a substitute or continuation, is reported as
/// [`LifeChangeError::Unrepresentable`] so the caller rejects the action and
/// the action boundary restores its snapshot. The gain itself saturates and
/// never fails. Opens the ingress window for the whole call, so a record
/// parked here is stamped for rejection on resume.
pub fn try_apply_life_gain(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    let Some(proposed) =
        proposed_life_gain(state, player_id, amount, DamageResultSource::default())
    else {
        return Ok(0);
    };
    run_ingress_life_change(state, proposed, settle_life_gain, events)
}

/// Where staging a batch of simultaneous life gains stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagedLifeGainOutcome {
    /// Every recipient's gain has been through the replacement pipeline and is
    /// staged, ready for [`settle_staged_life_gains`].
    Staged,
    /// A recipient's gain paused (a CR 616.1 replacement choice, or a
    /// substitute's continuation). `state.waiting_for` owns the prompt and
    /// `paused_on` names the recipient whose choice is pending, if any.
    Deferred,
}

/// CR 101.4 + CR 119.3: the recipients of one simultaneous life gain in APNAP
/// order. Players outside `recipients` are dropped; players the active player's
/// turn order does not reach (eliminated seats) are kept last in their given order.
pub fn order_life_gain_recipients(state: &GameState, recipients: &[PlayerId]) -> Vec<PlayerId> {
    let mut ordered: Vec<PlayerId> = crate::game::players::apnap_order(state)
        .into_iter()
        .filter(|player| recipients.contains(player))
        .collect();
    let unreached: Vec<PlayerId> = recipients
        .iter()
        .copied()
        .filter(|player| !ordered.contains(player))
        .collect();
    ordered.extend(unreached);
    ordered
}

/// CR 101.4 + CR 119.3 + CR 616.1: stage a simultaneous life gain of `amount` for
/// every player in `recipients` (already in APNAP order) by running each gain
/// through the replacement pipeline WITHOUT applying it. A replacement condition
/// (Phial of Galadriel: "while you have 5 or less life") therefore reads the life
/// totals as they stood before any of the gains happened, and competing
/// replacements surface their CR 616.1 choices in APNAP order. The staged gains
/// are applied together by [`settle_staged_life_gains`]. A gain a cross-event
/// substitute replaces outright (CR 614.6, Tainted Remedy) is staged the same way:
/// its continuation is taken off the replacement slot and held in `staged`, so it
/// cannot change a life total a later recipient's replacement still has to read,
/// and two substitutes in one batch cannot overwrite each other.
///
/// On a pause the recipients not yet reached stay in `recipients`; the caller
/// parks them and resumes this function after the prompt is answered, staging the
/// answered recipient's surviving event itself (it is recorded in `paused_on`).
pub fn stage_life_gains(
    state: &mut GameState,
    recipients: &mut Vec<PlayerId>,
    amount: u32,
    staged: &mut StagedLifeGains,
    paused_on: &mut Option<PlayerId>,
    events: &mut Vec<GameEvent>,
) -> StagedLifeGainOutcome {
    while !recipients.is_empty() {
        let recipient = recipients.remove(0);
        let Some(proposed) =
            proposed_life_gain(state, recipient, amount, DamageResultSource::default())
        else {
            continue;
        };
        match replacement::replace_event(state, proposed, events) {
            ReplacementResult::Execute(ProposedEvent::LifeGain {
                player_id, amount, ..
            }) => staged.gains.push((player_id, amount)),
            ReplacementResult::Execute(other) => {
                debug_assert!(false, "a life-gain proposal replaced into {other:?}");
            }
            // CR 614.6: a cross-event substitute (Lich, Tainted Remedy) replaces
            // the gain outright. CR 101.4: it happens with the rest of the
            // simultaneous batch, so hold it instead of running it now.
            ReplacementResult::Prevented => {
                staged.substitutes.extend(take_life_gain_substitute(state));
            }
            ReplacementResult::NeedsChoice(player) => {
                state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                    player, state,
                ));
                *paused_on = Some(recipient);
                return StagedLifeGainOutcome::Deferred;
            }
        }
    }
    StagedLifeGainOutcome::Staged
}

/// CR 101.4 + CR 614.6: take the continuation a cross-event substitute (Lich,
/// Tainted Remedy) just left in place of a staged life gain, with the replaced
/// gain's amount, so it runs with the rest of the simultaneous batch instead of
/// now. `None` when the replacement left no continuation to run.
pub(crate) fn take_life_gain_substitute(state: &mut GameState) -> Option<StagedLifeGainSubstitute> {
    let drain = state.take_ready_post_replacement_drain()?;
    Some(StagedLifeGainSubstitute {
        drain,
        amount: state.last_effect_count,
    })
}

/// CR 101.4 + CR 119.3: settle one simultaneous life gain once every recipient is
/// staged. The surviving gains are applied together in the order staged, then any
/// same-event continuation the replacements left drains (CR 614.6), then each
/// substituted outcome runs its own continuation (CR 614.6: the replaced gain
/// never happens and the modified event occurs instead, reading the amount of the
/// gain it replaced). Returns the total life actually gained, or the deferral
/// when a continuation paused for player input; the outcomes not yet run stay in
/// `staged` for the caller to park.
pub fn settle_staged_life_gains(
    state: &mut GameState,
    staged: &mut StagedLifeGains,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    let mut total = 0;
    for (player_id, amount) in std::mem::take(&mut staged.gains) {
        total += apply_life_gain_after_replacement(
            state,
            ProposedEvent::LifeGain {
                player_id,
                amount,
                applied: HashSet::new(),
                damage_source: DamageResultSource::default(),
            },
            events,
        );
    }
    let deferred = || ReplacementDeferred::SubstitutionContinuation { applied: total };
    if matches!(
        drain_substitution_continuation(state, events),
        SubstitutionDrainOutcome::Deferred
    ) {
        return Err(deferred());
    }
    while !staged.substitutes.is_empty() {
        let StagedLifeGainSubstitute { drain, amount } = staged.substitutes.remove(0);
        state.last_effect_count = amount;
        state.install_post_replacement_drain(drain, ResidentDrainPolicy::Replace);
        if matches!(
            drain_substitution_continuation(state, events),
            SubstitutionDrainOutcome::Deferred
        ) {
            return Err(deferred());
        }
    }
    Ok(total)
}

/// CR 614.1a + CR 614.6 — Issue #317: Drain a `post_replacement_continuation`
/// stashed by cross-event-type substitution in a life-gain or life-loss
/// replacement. Mirrors the drain points in `engine.rs` (land plays) and
/// `stack.rs` (stack resolution); life-change events have no natural drain
/// site otherwise, so the substitute effect ("draw that many cards instead",
/// Lich) would silently never run.
///
/// `EventContextAmount` in the substitute reads `state.last_effect_count`
/// (CR 615.5 fallback path), which the applier stamps with the prevented
/// amount before returning.
fn drain_substitution_continuation(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> SubstitutionDrainOutcome {
    if !state.has_post_replacement_drain() {
        return SubstitutionDrainOutcome::Completed;
    }

    // A life payment and several other production callers enter this authority
    // while their own prompt is still the ambient `waiting_for`. That prompt is
    // not evidence that the replacement continuation deferred. Run the
    // substitute from a clean synchronous sentinel, then restore the caller's
    // prompt only when the substitute itself completed without raising one.
    let prior_waiting_for = state.waiting_for.clone();
    state.set_waiting_for(WaitingFor::Priority {
        player: state.active_player,
    });
    if let Some(waiting_for) =
        crate::game::engine_replacement::apply_pending_post_replacement_effect(
            state, None, None, None, events,
        )
    {
        state.set_waiting_for(waiting_for);
        SubstitutionDrainOutcome::Deferred
    } else {
        state.set_waiting_for(prior_waiting_for);
        SubstitutionDrainOutcome::Completed
    }
}

/// CR 119.3: Settle a post-replacement `ProposedEvent::LifeGain`: the one
/// place the final gain edit is made.
///
/// Order before anything observable: a recorded replacement-quantity overflow,
/// then an ingress window that already failed. Either is handled per `policy`:
/// `Reject` returns the typed error; `IgnoreImpossible` reports `Ok(0)` without
/// a `LifeChanged`. An open ingress window records the failure for the owning
/// public boundary to reject and restore; without one, ordinary resolution and
/// legacy parked records use the logged compatibility skip. The final edit
/// itself always applies: the life total and the gained-this-turn counter stop
/// at their limits (`apply_final_life_change`).
fn settle_life_gain(
    state: &mut GameState,
    event: ProposedEvent,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    let ProposedEvent::LifeGain {
        player_id: pid,
        amount: gain_amount,
        damage_source,
        ..
    } = event
    else {
        debug_assert!(
            false,
            "settle_life_gain called with non-LifeGain ProposedEvent"
        );
        return Ok(0);
    };
    if let Some(settled) = settle_quantity_overflow(state, pid, policy, "life gain") {
        return settled.map_err(LifeChangeError::Unrepresentable);
    }
    if ingress_window_has_failed(state) {
        return Ok(0);
    }

    // Horde Magic (casual variant): the Horde seat has no life total, so life
    // gain does nothing to it (mirrors the CR 119.7 "can't gain life" no-op
    // shape, though here the cause is the absence of a life total, not a
    // static ability). No mutation, no LifeChanged event.
    if crate::game::horde::player_has_no_life_total(state, pid) {
        return Ok(0);
    }

    let position = life_change_position(state, pid, gain_amount, |p| p.life_gained_this_turn);
    // CR 119.9: gaining 0 life is no life-gain event, so nothing is mutated or
    // journaled; the `LifeChanged` below still fires with amount 0, which no
    // gain trigger reads as a gain.
    if gain_amount != 0 {
        apply_final_life_change(state, pid, i64::from(gain_amount));
    }
    // CR 611.3a + CR 119: gate escalation on a live life-reading static.
    crate::game::layers::mark_layers_full_if_dimension_read_live(
        state,
        crate::game::layers::LayerInvalidationDimension::LifeTotal,
    );
    events.push(GameEvent::LifeChanged {
        position,
        player_id: pid,
        amount: arithmetic::u32_to_i32_saturating(gain_amount),
        // CR 119.3 + CR 810.9a: each settled event carries its intermediate
        // displayed total, including the shared pool rather than a stored share.
        new_total: LifeTotalReading(crate::game::players::reported_life(state, pid)),
        // CR 120.3f + CR 702.15b: a lifelink gain names the damage's source.
        // CR 119.9: a gain replaced down to 0 is no gain event, so it names
        // nothing; a named amount-0 change would read as a damage loss.
        damage_source: if gain_amount > 0 {
            damage_source
        } else {
            DamageResultSource::default()
        },
    });
    Ok(gain_amount)
}

/// CR 107.14: The most energy ONE checked payment can remove from `player`.
///
/// The stored payment is a signed `i32` delta, and the same checked edit that subtracts it
/// also advances the per-turn paid-or-lost tally (`types::game_state`'s
/// `apply_resolved_player_edit`), so a reserve larger than the tally's remaining room is not
/// payable even though the energy total alone would cover it. Shared by the `PayAmountChoice`
/// mint and the submit-time guard so a prompt never publishes a maximum its settlement refuses.
pub(crate) fn max_representable_energy_spend(player: &crate::types::player::Player) -> u32 {
    player
        .energy
        .min(u32::MAX.saturating_sub(player.energy_paid_or_lost_this_turn))
        .min(i32::MAX as u32)
}

/// CR 119.3 + CR 119.9 + CR 702.15e: sample before the write, even within a batch.
fn life_change_position(
    state: &GameState,
    player: PlayerId,
    amount: u32,
    prior: impl FnOnce(&crate::types::player::Player) -> u32,
) -> LifeChangePosition {
    match (
        amount,
        state.players.iter().find(|p| p.id == player).map(prior),
    ) {
        (0, _) | (_, None) => LifeChangePosition::Unreported,
        (_, Some(0)) => LifeChangePosition::First,
        _ => LifeChangePosition::Later,
    }
}

/// CR 119.3: applies a final life change of `delta` through the writer as consecutive
/// same-direction edits, each within the `i32` a journaled life edit carries. Saturating
/// edits in one direction compose, so the result is that of one edit of `delta`.
pub(crate) fn apply_final_life_change(state: &mut GameState, player: PlayerId, delta: i64) {
    if delta > 0 {
        crate::game::game_record::note_life_before_gain(state, player);
    }
    let mut remaining = delta;
    while remaining != 0 {
        let step = arithmetic::i64_to_i32_saturating(remaining);
        let applied = apply_final_player_resource_edit(
            state,
            player,
            ResolvedPlayerEdit::Life { delta: step },
        );
        debug_assert!(applied.is_ok(), "the writer's life arm saturates");
        remaining -= i64::from(step);
    }
}

/// Applies a final player-resource gain or life change through the scalar
/// authority (`GameState::resolve_and_apply_player_edit`): the one adapter that
/// maps its overflow to `LifeChangeUnrepresentable`. Callers pass a nonzero
/// life delta, which the writer saturates and never fails, or a positive
/// counter/energy delta, for which `ResourceOverflow` is the only failure a
/// well-formed final event can produce; every other error is an invariant
/// violation of the caller.
pub(crate) fn apply_final_player_resource_edit(
    state: &mut GameState,
    player: PlayerId,
    edit: ResolvedPlayerEdit,
) -> Result<(), LifeChangeUnrepresentable> {
    match state.resolve_and_apply_player_edit(player, edit) {
        Ok(()) => Ok(()),
        Err(ResolvedPlayerEditReplayInvariantError::ResourceOverflow) => {
            if let Some(window) = state.ingress_life_window.as_mut() {
                window.failed_player.get_or_insert(player);
            }
            Err(LifeChangeUnrepresentable { player })
        }
        Err(ResolvedPlayerEditReplayInvariantError::UnknownPlayer(_)) => {
            unreachable!("post-replacement player-resource change must target a live player")
        }
        Err(
            ResolvedPlayerEditReplayInvariantError::ZeroDelta
            | ResolvedPlayerEditReplayInvariantError::ResourceUnderflow
            | ResolvedPlayerEditReplayInvariantError::SpeedPreconditionMismatch { .. },
        ) => unreachable!(
            "a nonzero life delta or positive counter/energy delta reports only ResourceOverflow"
        ),
    }
}

/// Whether an open ingress window has already recorded an unrepresentable
/// settlement: the action will be rejected, so no further player-resource edit
/// (life, player counter, or energy) applies.
pub(crate) fn ingress_window_has_failed(state: &GameState) -> bool {
    state
        .ingress_life_window
        .is_some_and(|window| window.failed_player.is_some())
}

/// The failure branch of a settle step, per policy. `Reject` hands the typed
/// error to the caller. `IgnoreImpossible` reports `Ok(0)` for an
/// engine-unrepresentable player-counter or energy change (a life change
/// saturates instead). An open ingress window records the failure so
/// its public action boundary rejects and restores; with no window, ordinary
/// resolution and legacy parked records log and skip it for compatibility. This
/// fallback is an engine-capacity policy, not CR 101.3 impossibility.
pub(crate) fn settle_unrepresentable(
    state: &mut GameState,
    unrepresentable: LifeChangeUnrepresentable,
    policy: UnrepresentablePolicy,
    site: &'static str,
) -> Result<u32, LifeChangeUnrepresentable> {
    match policy {
        UnrepresentablePolicy::Reject => Err(unrepresentable),
        UnrepresentablePolicy::IgnoreImpossible => {
            match state.ingress_life_window.as_mut() {
                Some(window) => {
                    window.failed_player.get_or_insert(unrepresentable.player);
                }
                // The engine's numeric capacity, not a CR 101.3 impossibility:
                // outside an open ingress window this is the compatibility
                // fallback for ordinary resolution; the log records the skip.
                None => unrepresentable.log_discarded(site),
            }
            Ok(0)
        }
    }
}

/// Consumes a replacement-quantity overflow recorded while this life, player
/// counter or energy event was replaced. The overflowed result exceeds the
/// engine's numeric range, so it takes the same failure branch as any other
/// engine-unrepresentable player-resource change: `Reject` returns the typed error; `IgnoreImpossible` returns `Ok(0)`
/// and either records failure for an open ingress window to reject and restore,
/// or logs and skips under the outside-boundary compatibility policy. This is
/// a capacity limit, not a CR 101.3 impossibility. Taken first so the record is
/// always cleared, even when an ingress window has already failed. `None` when
/// nothing was recorded.
pub(crate) fn settle_quantity_overflow(
    state: &mut GameState,
    pid: PlayerId,
    policy: UnrepresentablePolicy,
    site: &'static str,
) -> Option<Result<u32, LifeChangeUnrepresentable>> {
    state.take_replacement_quantity_overflow().map(|_| {
        settle_unrepresentable(
            state,
            LifeChangeUnrepresentable { player: pid },
            policy,
            site,
        )
    })
}

/// Applies a post-replacement `ProposedEvent::LifeGain` under the compatibility
/// policy. The gain saturates at the life total's `i32` limit; an ingress
/// window that already failed or a recorded replacement-quantity overflow is
/// settled as `settle_life_gain` describes.
///
/// Extracted from `apply_life_gain`'s Execute arm so the same mutation can be
/// invoked by `resolve_gain`. Caller is responsible for emitting `EffectResolved`.
pub fn apply_life_gain_after_replacement(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> u32 {
    ordinary_settled_amount(settle_life_gain(
        state,
        event,
        UnrepresentablePolicy::IgnoreImpossible,
        events,
    ))
}

/// Resume-path settle for a parked life gain: applies the event the player's
/// `ChooseReplacement` answer delivered under the policy the parked record was
/// stamped with. The gain saturates at the life total's `i32` limit. On a
/// failure `settle_life_gain` reports, `Reject` returns the typed error so the
/// boundary restores the record and prompt, and `IgnoreImpossible` reports
/// `Ok(0)`; an open ingress window still makes its public action reject and
/// restore, while a legacy payload resumed without one retains the logged
/// compatibility skip.
pub(crate) fn settle_life_gain_after_choice(
    state: &mut GameState,
    event: ProposedEvent,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    settle_life_gain(state, event, policy, events)
}

/// Compatibility-policy settle result as a plain amount. `IgnoreImpossible`
/// records ingress failure for the public owner to reject and restore, or uses
/// the logged skip outside a boundary; the `Err` arms are defensive. Only for
/// settles that can never pause (life gain has no redirect): a settle that CAN
/// pause must propagate [`LifeChangeError::Deferred`] to its caller instead of
/// collapsing it here.
fn ordinary_settled_amount(result: Result<u32, LifeChangeError>) -> u32 {
    match result {
        Ok(applied) => applied,
        Err(LifeChangeError::Unrepresentable(unrepresentable)) => {
            ordinary_settlement(Err(unrepresentable), 0, "ordinary life settle")
        }
        Err(LifeChangeError::Deferred(_)) => {
            debug_assert!(
                false,
                "ordinary_settled_amount called on a settle that parked a prompt"
            );
            0
        }
    }
}

/// Compatibility-policy settle result for any player-resource settle step.
/// `IgnoreImpossible` records ingress failure for the public owner to reject
/// and restore, or uses the logged skip outside a boundary; the `Err` arm is
/// defensive, and yields `skipped`.
pub(crate) fn ordinary_settlement<T>(
    result: Result<T, LifeChangeUnrepresentable>,
    skipped: T,
    site: &'static str,
) -> T {
    result.unwrap_or_else(|unrepresentable| {
        debug_assert!(
            false,
            "compatibility settlement records ingress failure or skips outside a boundary"
        );
        unrepresentable.log_discarded(site);
        skipped
    })
}

/// CR 119.3: An effect that causes a player to lose life adjusts the total by
/// subtracting that much
/// from the player's life total.
/// Returns the actual amount of life lost (may differ due to replacements like doubling).
/// Returns `Err(ReplacementDeferred)` whenever the replacement/substitution
/// pipeline pauses for player input.
///
/// The loss itself always applies: the life total stops at its `i32` limit. A
/// player-counter or energy settlement it reaches through a substitute or
/// continuation that the engine cannot represent is not a CR 101.3
/// impossibility. An open ingress window makes the owning public action reject
/// and restore; without one, ordinary resolution and legacy parked records use
/// the logged compatibility skip. Direct action-ingress callers use
/// [`try_apply_life_loss`] to reject explicitly.
pub fn apply_life_loss(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    let Some(proposed) = proposed_life_loss(state, player_id, amount) else {
        return Ok(0);
    };
    apply_ordinary_life_loss(state, proposed, events)
}

/// Runs a proposed loss through replacement under the ordinary entries' contract.
fn apply_ordinary_life_loss(
    state: &mut GameState,
    proposed: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    ordinary_life_outcome(apply_life_change_core(
        state,
        proposed,
        settle_life_loss,
        UnrepresentablePolicy::IgnoreImpossible,
        events,
    ))
}

/// Action-ingress life loss: the loss twin of [`try_apply_life_gain`].
pub fn try_apply_life_loss(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    try_apply_life_loss_with_prohibition_board(state, player_id, amount, None, events)
}

/// CR 614.12a + CR 119.4: entry payments judge life-loss prohibitions before
/// entry, while replacements and settlement still operate on the live state.
/// `None` uses the live board, as ordinary life loss does.
pub(crate) fn try_apply_life_loss_with_prohibition_board(
    state: &mut GameState,
    player_id: PlayerId,
    amount: u32,
    prohibition_board: Option<&GameState>,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    let Some(proposed) = proposed_life_loss(prohibition_board.unwrap_or(state), player_id, amount)
    else {
        return Ok(0);
    };
    run_ingress_life_change(state, proposed, settle_life_loss, events)
}

/// CR 120.3a: Damage dealt to a player normally causes that player to lose
/// that much life. This damage-specific seam delegates the resulting life-loss
/// event to the generic CR 119.3 authority.
///
/// The proposed loss names `source_id`, the damage's source, so the settled
/// `LifeChanged` says which hit it is the result of, a parked loss included.
pub fn apply_damage_life_loss(
    state: &mut GameState,
    player_id: PlayerId,
    source_id: ObjectId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    apply_attributed_damage_life_loss(state, player_id, source_id, None, amount, events)
}

/// [`apply_damage_life_loss`] for a hit that may name its card as the final blow.
pub(in crate::game) fn apply_attributed_damage_life_loss(
    state: &mut GameState,
    player_id: PlayerId,
    source_id: ObjectId,
    dealer: Option<DamageNoteDealer<'_>>,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    let Some(proposed) = proposed_damage_life_loss(state, player_id, source_id, amount) else {
        return Ok(0);
    };
    ordinary_life_outcome(apply_life_change_core(
        state,
        proposed,
        |state, event, policy, events| {
            // Additional replacement work can sit between this edit and damage delivery.
            let dealer = dealer.filter(|_| !state.has_post_replacement_drain());
            settle_life_loss_naming(state, event, policy, dealer, events)
        },
        UnrepresentablePolicy::IgnoreImpossible,
        events,
    ))
}

/// CR 120.3a: bind the hit's source before checking life-loss replacements.
pub(super) fn proposed_damage_life_loss(
    state: &GameState,
    player_id: PlayerId,
    source_id: ObjectId,
    amount: u32,
) -> Option<ProposedEvent> {
    let mut proposed = proposed_life_loss(state, player_id, amount)?;
    if let ProposedEvent::LifeLoss { damage_source, .. } = &mut proposed {
        *damage_source = DamageResultSource(Some(source_id));
    }
    Some(proposed)
}

/// CR 119.3: Settle a post-replacement `ProposedEvent::LifeLoss`: the loss twin
/// of [`settle_life_gain`] (same order, same per-policy failure branch).
fn settle_life_loss(
    state: &mut GameState,
    event: ProposedEvent,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    settle_life_loss_naming(state, event, policy, None, events)
}

fn settle_life_loss_naming(
    state: &mut GameState,
    event: ProposedEvent,
    policy: UnrepresentablePolicy,
    dealer: Option<DamageNoteDealer<'_>>,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    let ProposedEvent::LifeLoss {
        player_id: pid,
        amount: loss_amount,
        damage_source,
        ..
    } = event
    else {
        debug_assert!(
            false,
            "settle_life_loss called with non-LifeLoss ProposedEvent"
        );
        return Ok(0);
    };
    if let Some(settled) = settle_quantity_overflow(state, pid, policy, "life loss") {
        return settled.map_err(LifeChangeError::Unrepresentable);
    }
    if ingress_window_has_failed(state) {
        return Ok(0);
    }

    // CR 120.4c: a life floor replaces the loss that damage results in, after
    // every other change to that loss.
    let loss_amount = match damage_source {
        DamageResultSource(Some(source)) if loss_amount != 0 => {
            let floored = crate::game::replacement::damage_life_loss_after_floor(
                state,
                pid,
                source,
                loss_amount,
            );
            if floored == 0 {
                return Ok(0);
            }
            floored
        }
        _ => loss_amount,
    };

    // Horde Magic (casual variant): the Horde seat has no life total. Damage it
    // suffers (CR 120.3a: damage to a player causes that much life loss) and any
    // direct life loss (CR 119.3) is redirected to milling that many cards from
    // the top of its own library — the milled count stands in for the "loss".
    // The Horde's `life` is NOT decremented and `life_lost_this_turn` is NOT
    // incremented, so it can never lose to the CR 704.5a life state-based
    // action. Lifelink is unaffected: the dealer's life GAIN is a separate
    // upstream `LifeGain` event, not routed through this loss-mutation point.
    if crate::game::horde::player_has_no_life_total(state, pid) {
        // Single authority for the Horde damage→mill redirect. It proposes a
        // real Mill event through the replacement pipeline (so the Bruvac
        // doubling class folds its count) and applies the community advanced
        // legendary rule when the ruleset opts in (a milled legendary
        // permanent enters + phases out instead of being buried). A mill
        // replacement choice that parks mid-redirect surfaces here as a
        // `Deferred` pause — the prompt is already in `waiting_for` — so the
        // caller stops exactly as it would for a life-loss ordering choice.
        match crate::game::horde::mill_from_loss(state, pid, loss_amount, events) {
            crate::game::horde::MillFromLossOutcome::Settled => return Ok(loss_amount),
            crate::game::horde::MillFromLossOutcome::Paused => {
                return Err(LifeChangeError::Deferred(
                    ReplacementDeferred::ReplacementChoice,
                ));
            }
        }
    }

    let position = life_change_position(state, pid, loss_amount, |p| p.life_lost_this_turn);
    // A loss of 0 changes nothing: no state mutation and no journal command;
    // the event below still fires as before.
    if loss_amount != 0 {
        // Note the pre-loss total using the dealer of the hit, if it can be named.
        crate::game::game_record::note_life_loss(state, pid, dealer);
        let before = crate::game::players::team_life_total(state, pid);
        apply_final_life_change(state, pid, -i64::from(loss_amount));
        let after = crate::game::players::team_life_total(state, pid);
        // The clone-local preview observes the real edit before events or a
        // substitution continuation can introduce later, unrelated work.
        crate::game::life_safety::record_life_mutation_receipt(
            state,
            pid,
            before,
            after,
            loss_amount,
        );
    }
    // CR 611.3a + CR 119 + CR 120.3a: gate escalation on a live life-reading
    // static. Also the sink for non-infect player damage (deal_damage.rs).
    crate::game::layers::mark_layers_full_if_dimension_read_live(
        state,
        crate::game::layers::LayerInvalidationDimension::LifeTotal,
    );
    events.push(GameEvent::LifeChanged {
        position,
        player_id: pid,
        amount: -arithmetic::u32_to_i32_saturating(loss_amount),
        // CR 119.3 + CR 810.9a: read the displayed pool after this individual
        // loss, not the final snapshot or the changed seat's stored share.
        new_total: LifeTotalReading(crate::game::players::reported_life(state, pid)),
        damage_source,
    });
    Ok(loss_amount)
}

/// CR 119.3: Apply a post-replacement `ProposedEvent::LifeLoss` under the
/// compatibility policy. The loss saturates at the life total's `i32` limit;
/// an ingress window that already failed or a recorded replacement-quantity
/// overflow is settled as `settle_life_gain` describes.
///
/// Returns `Err` when the Horde no-life-total redirect parked a mill
/// replacement choice mid-settle — the prompt is already in `waiting_for`.
/// Callers must stop (or mirror their own `NeedsChoice` handling), never
/// proceed as if the loss settled.
///
/// Extracted from `apply_life_loss`'s Execute arm. Caller is responsible for
/// emitting `EffectResolved`.
pub fn apply_life_loss_after_replacement(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    match settle_life_loss(
        state,
        event,
        UnrepresentablePolicy::IgnoreImpossible,
        events,
    ) {
        Ok(applied) => Ok(applied),
        Err(LifeChangeError::Deferred(deferred)) => Err(deferred),
        Err(LifeChangeError::Unrepresentable(unrepresentable)) => Ok(ordinary_settlement(
            Err(unrepresentable),
            0,
            "ordinary life settle",
        )),
    }
}

/// Resume-path settle for a parked life loss: the loss twin of
/// [`settle_life_gain_after_choice`].
pub(crate) fn settle_life_loss_after_choice(
    state: &mut GameState,
    event: ProposedEvent,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<u32, LifeChangeError> {
    settle_life_loss(state, event, policy, events)
}

/// Outcome of applying a life-total permutation via `apply_life_totals_assignment`.
///
/// Typed (not a bare bool) so the control-flow signal is self-documenting at
/// call sites: `Applied` means the caller should emit its `EffectResolved`;
/// `Deferred` means a competing replacement (CR 616.1) installed a choice
/// `WaitingFor` and the caller must return without emitting — the resume path
/// completes resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifeAssignmentOutcome {
    Applied,
    Deferred,
}

/// CR 119.5: the signed change that takes `current` to `target`, exact.
pub(super) fn life_total_difference(target: i32, current: i64) -> i64 {
    i64::from(target) - current
}

/// CR 119.5: applies `difference` as one gain or one loss through the replacement pipeline.
/// The amount is the difference's magnitude; one past `u32::MAX` stops there.
pub(super) fn apply_life_difference(
    state: &mut GameState,
    player: PlayerId,
    difference: i64,
    events: &mut Vec<GameEvent>,
) -> Result<u32, ReplacementDeferred> {
    let amount = arithmetic::i64_to_u32_saturating(difference.abs());
    match difference.cmp(&0) {
        Ordering::Greater => apply_life_gain(state, player, amount, events),
        Ordering::Less => apply_life_loss(state, player, amount, events),
        Ordering::Equal => Ok(0),
    }
}

/// CR 701.12c / CR 119.7 + CR 119.8: Apply a simultaneous life-total permutation.
///
/// `assignment[i] = (receiver, resulting_life)` — each named player's life total
/// becomes `resulting_life` by *gaining or losing the difference* from a snapshot
/// taken before any mutation (so the permutation is simultaneous and each delta
/// is measured against the pre-resolution total, per CR 701.12c). The changes
/// route through `apply_life_gain` / `apply_life_loss` — not a raw
/// `player.life = ...` set — so replacement effects may modify them and triggered
/// abilities (Blood Artist-likes) trigger on the resulting gain/loss.
///
/// Shared by `ExchangeLifeTotals` (2-slot swap) and `RedistributeLifeTotals`
/// (N-slot controller-chosen permutation). Callers that require all-or-nothing
/// legality (CR 701.12a exchange) must pre-check before calling; the
/// redistribution resolver instead filters illegal receivers out of each
/// enumerated option, so every assignment reaching this helper is already legal.
pub fn apply_life_totals_assignment(
    state: &mut GameState,
    assignment: &[(PlayerId, i32)],
    completion_player: PlayerId,
    completion: Option<PendingEffectResolved>,
    events: &mut Vec<GameEvent>,
) -> Result<LifeAssignmentOutcome, EffectError> {
    // CR 701.12c: snapshot every receiver's current life BEFORE any mutation so
    // each delta is measured against the pre-permutation total. Each difference
    // is exact in `i64`.
    let mut deltas: Vec<(PlayerId, i64)> = Vec::with_capacity(assignment.len());
    for &(pid, new_life) in assignment {
        // Computes from the member's own stored field (CR 810.9a calls for the
        // team's total).
        let old = state
            .players
            .iter()
            .find(|p| p.id == pid)
            .map(|p| i64::from(p.life))
            .ok_or(EffectError::PlayerNotFound)?;
        deltas.push((pid, life_total_difference(new_life, old)));
    }

    for (index, (pid, diff)) in deltas.iter().copied().enumerate() {
        if apply_life_difference(state, pid, diff, events).is_err() {
            // CR 616.1: a competing replacement required a player choice; the
            // helper installed the WaitingFor and the resume path completes the
            // remaining assignments. The parked tail stores each difference
            // saturated to `i32` (`PendingLifeTotalAssignment`).
            state.push_life_total_assignment(PendingLifeTotalAssignment {
                completion_player,
                remaining: deltas[index + 1..]
                    .iter()
                    .map(|&(pid, diff)| (pid, arithmetic::i64_to_i32_saturating(diff)))
                    .collect(),
                completion: completion.clone(),
            });
            return Ok(LifeAssignmentOutcome::Deferred);
        }
    }
    Ok(LifeAssignmentOutcome::Applied)
}

pub(crate) fn drain_pending_life_total_assignment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    while let Some(mut pending) = state.take_active_life_total_assignment() {
        state.set_waiting_for(WaitingFor::Priority {
            player: pending.completion_player,
        });

        let Some((pid, diff)) = pending.remaining.first().copied() else {
            complete_pending_life_total_assignment(state, pending, events);
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                return;
            }
            continue;
        };

        pending.remaining.remove(0);
        state.push_life_total_assignment(pending);

        let deferred = apply_life_difference(state, pid, i64::from(diff), events).is_err();
        if deferred || !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
    }
}

fn complete_pending_life_total_assignment(
    state: &mut GameState,
    pending: PendingLifeTotalAssignment,
    events: &mut Vec<GameEvent>,
) {
    state.set_waiting_for(WaitingFor::Priority {
        player: pending.completion_player,
    });

    if let Some(PendingEffectResolved {
        kind,
        source_id,
        resolution_event,
        post_actions,
        player_action,
    }) = pending.completion
    {
        debug_assert!(
            post_actions.is_empty(),
            "life-total assignment completion does not support counter post-actions"
        );
        match resolution_event {
            PendingEffectResolutionEvent::Emit => {
                events.push(GameEvent::EffectResolved {
                    kind,
                    source_id,
                    subject: None,
                });
            }
            PendingEffectResolutionEvent::Suppress => {}
        }
        if let Some(action) = player_action {
            events.push(GameEvent::PlayerPerformedAction {
                player_id: action.player_id,
                action: action.action,
                look_count: None,
                scry_bottom_count: None,
                scry_top_count: None,
            });
        }
    }

    super::drain_pending_continuation(state, events);
}

/// CR 119.3: If an effect causes a player to lose life, adjust their life total.
pub fn resolve_lose(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (amount, target_filter) = match &ability.effect {
        Effect::LoseLife { amount, target } => (amount, target.as_ref()),
        _ => return Err(EffectError::MissingParam("LoseLife amount".to_string())),
    };

    // CR 608.2b: a declared player whose target was illegal loses nothing.
    let Some(target_player_id) = resolve_life_loss_target(state, ability, target_filter) else {
        return Ok(());
    };
    // CR 800.4 + CR 609.3: a player who leaves mid-resolution cannot lose
    // life. Skip only this instruction, not its remaining siblings.
    if !crate::game::players::is_alive(state, target_player_id) {
        return Ok(());
    }

    let amount = loss_amount(state, ability, amount, target_filter, target_player_id);
    if apply_life_loss(state, target_player_id, amount, events).is_err() {
        return Ok(());
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

fn loss_amount(
    state: &GameState,
    ability: &ResolvedAbility,
    amount: &QuantityExpr,
    target: Option<&TargetFilter>,
    recipient: PlayerId,
) -> u32 {
    // CR 508.5 + CR 608.2h: a local possessive in the defending player's
    // loss amount reads that same player. Keep the ability controller so
    // explicit "you" reads still name the source controller.
    if matches!(target, Some(TargetFilter::DefendingPlayer { .. })) {
        let mut scoped = ability.clone();
        scoped.scoped_player = Some(recipient);
        return resolve_amount_with_targets(state, amount, &scoped);
    }
    // CR 119.3 + CR 107.1: the exact amount reaches settlement, which takes
    // the full u32. CR 107.1b: a negative total is 0.
    resolve_amount_with_targets(state, amount, ability)
}

/// CR 608.2d: check whether the named player can lose life when the choice is
/// made. With an “if you do” or “if you don’t” rider, the loss is a resolution
/// cost (CR 118.12), and a replacement may modify payment (CR 118.11).
pub(super) fn optional_loss_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
    pending: Option<&crate::types::game_state::StackEntry>,
) -> bool {
    let Effect::LoseLife {
        amount,
        target: Some(filter),
    } = &ability.effect
    else {
        return false;
    };
    if ability.optional_for.is_some() {
        return false;
    }
    use crate::types::game_state::StackEntryKind;
    let event = match pending {
        Some(entry) => match &entry.kind {
            StackEntryKind::TriggeredAbility { trigger_event, .. } => trigger_event
                .as_ref()
                .or_else(|| state.stack_trigger_event_batches.get(&entry.id)?.first()),
            StackEntryKind::Spell { .. }
            | StackEntryKind::ActivatedAbility { .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => None,
        },
        None => state.current_trigger_event.as_ref(),
    };
    let event_player = || {
        // allow-raw-event-referent: CR 608.2h reads the recorded event's player, owner or controller even after departure; only that player can lose life.
        match crate::game::targeting::resolve_event_context_target_for_event_or_state(
            state,
            filter,
            ability.source_id,
            event,
        ) {
            Some(TargetRef::Player(player)) => Some(player),
            Some(TargetRef::Object(_)) | None => None,
        }
    };
    // CR 608.2h: a parent binding takes precedence over the triggering event.
    // Read the latter from its own entry when examining an unresolving trigger.
    let player = match filter {
        TargetFilter::ParentTargetOwner | TargetFilter::ParentTargetController
            if ability.has_authoritative_empty_binding() =>
        {
            None
        }
        TargetFilter::ParentTargetOwner => {
            crate::game::ability_utils::parent_target_owner(ability, state).or_else(event_player)
        }
        TargetFilter::ParentTargetController => {
            crate::game::ability_utils::parent_target_controller(ability, state)
                .or_else(event_player)
        }
        TargetFilter::TriggeringPlayer => event_player(),
        TargetFilter::ScopedPlayer => ability.scoped_player,
        _ if filter.is_context_ref() => resolve_life_loss_target(state, ability, Some(filter)),
        _ if ability.has_authoritative_empty_binding() => None,
        _ if crate::game::ability_utils::primary_announced_player(&ability.targets, ability)
            .is_some() =>
        {
            resolve_life_loss_target(state, ability, Some(filter))
        }
        // A filter with no announced player also describes collective actions.
        // Never infer a single recipient from the historical controller fallback.
        _ => return false,
    };
    let Some(player) = player.filter(|&p| crate::game::players::is_alive(state, p)) else {
        return true;
    };
    if !crate::game::static_abilities::player_has_cant_lose_life(state, player) {
        return false;
    }
    // A pending trigger cannot use a quantity supplied only at resolution to
    // establish that a locked player's loss would be zero.
    (pending.is_some() && !matches!(amount, QuantityExpr::Fixed { .. }))
        || loss_amount(state, ability, amount, Some(filter), player) > 0
}

pub(crate) fn resolve_life_loss_target(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: Option<&TargetFilter>,
) -> Option<PlayerId> {
    // CR 115.1: When the filter is a context-ref (Controller, etc.) the acting
    // player MUST come from state slots — not `ability.targets`, which inherits
    // the parent's chosen Player target via chain target propagation. Mirrors
    // the Draw/Mill/Discard guard in `resolve_player_for_context_ref`.
    if let Some(filter) = target_filter {
        if filter.is_context_ref() {
            return super::resolve_player_for_context_ref(state, ability, filter);
        }
    }

    // Non-context-ref filters (e.g., explicit Player target on "target opponent
    // loses 2 life"): the chosen player is in `ability.targets`.
    // CR 601.2c: the read skips a separately announced quantity slot, so the
    // primary target keeps its distinct slot identity.
    if let Some(player) =
        crate::game::ability_utils::primary_announced_player(&ability.targets, ability)
    {
        return Some(player);
    }

    // No filter and no Player target: defensive fallback to controller (matches
    // historical behavior for `LoseLife { target: None }`). CR 608.2b: a filter
    // that declared its own target slot names no one once that slot is empty.
    match target_filter {
        Some(filter) if super::declared_player_slot_is_empty(state, ability, filter) => None,
        _ => Some(ability.controller),
    }
}

/// CR 119.5: Set a player's life total to a specific number.
///
/// Per CR 119.5: "If an effect sets a player's life total to a specific number,
/// the player gains or loses the necessary amount of life to end up with the
/// new total." The delta is therefore dispatched as either a `LifeGain` or
/// `LifeLoss` event through [`apply_life_gain`] / [`apply_life_loss`] so
/// the full replacement pipeline fires and the CantGainLife / CantLoseLife
/// short-circuits are consistent with every other life-change event.
pub fn resolve_set_life_total(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (amount_expr, target) = match &ability.effect {
        Effect::SetLifeTotal { amount, target } => (amount, target),
        _ => return Err(EffectError::MissingParam("SetLifeTotal amount".to_string())),
    };
    // CR 119.5 + CR 608.2f: Resolve which players' life totals are set. The
    // common single-player forms ("your" → Controller, "target player's" →
    // the chosen target) preserve the original single-player behavior. The
    // non-targeted all-players form ("each player's life total becomes N" —
    // Worldfire, issue #2882) expands to every player in APNAP order.
    let target_player_ids: Vec<PlayerId> = if matches!(target, TargetFilter::AllPlayers) {
        crate::game::players::apnap_order(state)
    } else {
        let Some(player) = resolve_life_loss_target(state, ability, Some(target)) else {
            return Ok(());
        };
        vec![player]
    };

    // CR 119.5: Set each player's life total one at a time, decomposing into the
    // matching gain/loss event. apply_life_gain / apply_life_loss each
    // handle their own CR 119.7 / CR 119.8 short-circuits and replacement
    // pipeline routing.
    for target_player_id in target_player_ids {
        // CR 119.5 + CR 109.5: Resolve the new life total per player so a
        // third-person "the number of [X] THEY control" count (Biorhythm,
        // Shaman of Forgotten Ways) binds to each recipient. `scoped_player` is
        // rebound to the player whose life total is being set; the count's
        // `ScopedPlayer` controller reads it, while `original_controller` (and
        // hence any `You`-scoped count) and the ability's targets / chosen_x
        // stay fixed to the caster. Single-player and caster-scoped forms
        // ("becomes 10", "your life total", Repay in Kind's cross-player
        // extremum) are unaffected — they carry no `ScopedPlayer` ref to vary.
        let mut scoped_ability = ability.clone();
        scoped_ability.set_scoped_player_recursive(target_player_id);
        let amount = crate::game::quantity::resolve_quantity_with_targets(
            state,
            amount_expr,
            &scoped_ability,
        );

        // CR 810.9a: "If a cost or effect needs to know the value of an
        // individual player's life total, that cost or effect uses the
        // team's life total instead" — degenerates to `Player::life` outside
        // team-based formats. CR 810.9c: the player gains or loses the
        // necessary amount; the team's life total is adjusted by that change,
        // which the writer stores on the player's own field first and caps at
        // the `i32` limit it moves toward.
        if !state.players.iter().any(|p| p.id == target_player_id) {
            return Err(EffectError::PlayerNotFound);
        }
        let current_life = crate::game::players::team_life_sum(state, target_player_id);
        let diff = life_total_difference(amount, current_life);

        if apply_life_difference(state, target_player_id, diff, events).is_err() {
            // CR 616.1: A competing replacement required a player choice; the
            // helper already installed the WaitingFor state. Return without
            // emitting EffectResolved — the resume path completes resolution.
            // (A multi-player set that hits a replacement mid-list defers from
            // that player onward, mirroring the original single-player path.)
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parked `LifeLoss` saved before `damage_source` existed decodes with none.
    #[test]
    fn a_life_loss_record_decodes_with_and_without_a_damage_source() {
        let decode = |value: serde_json::Value| {
            let loss: ProposedEvent = serde_json::from_value(value).unwrap();
            match loss {
                ProposedEvent::LifeLoss { damage_source, .. } => damage_source.0,
                other => panic!("expected a LifeLoss, got {other:?}"),
            }
        };
        let old = serde_json::json!({
            "LifeLoss": { "player_id": 0, "amount": 2, "applied": [] }
        });
        assert_eq!(decode(old.clone()), None);
        let mut named = old;
        named["LifeLoss"]["damage_source"] = serde_json::json!(7);
        assert_eq!(decode(named), Some(crate::types::identifiers::ObjectId(7)));
    }

    #[test]
    fn optional_life_loss_classifies_an_announced_player_but_not_an_unbound_group() {
        use crate::database::card_db::CardDatabase;
        use crate::game::{
            ability_utils::build_resolved_from_def,
            scenario::{GameScenario, P0, P1},
            scenario_db::GameScenarioDbExt,
        };
        use crate::types::zones::Zone;
        let db = CardDatabase::from_mtgjson(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/optional_loss_cards.json"),
        )
        .unwrap();
        let mut s = GameScenario::new_n_player(3, 11666);
        s.add_real_card(P0, "Platinum Emperion", Zone::Battlefield, &db);
        let group = s.add_real_card(P0, "Faerie Tauntings", Zone::Battlefield, &db);
        let targeted = s.add_real_card(P1, "Disciple of the Vault", Zone::Battlefield, &db);
        let r = s.build();
        let state = r.state();
        let trigger = |source, controller| {
            let def = &state.objects[&source].base_trigger_definitions[0];
            build_resolved_from_def(def.execute.as_ref().unwrap(), source, controller)
        };
        let group = trigger(group, P0);
        assert!(matches!(group.effect, Effect::LoseLife { .. }));
        assert!(group.targets.is_empty());
        assert!(!optional_loss_is_infeasible(state, &group, None));
        let mut targeted = trigger(targeted, P1);
        assert!(matches!(targeted.effect, Effect::LoseLife { .. }));
        targeted.targets = vec![TargetRef::Player(P0)];
        assert!(optional_loss_is_infeasible(state, &targeted, None));
        targeted.targets = vec![TargetRef::Player(crate::types::player::PlayerId(2))];
        assert!(!optional_loss_is_infeasible(state, &targeted, None));
    }

    use crate::game::game_object::AttachTarget;
    use crate::game::zones::create_object;
    use crate::types::ability::TurnWindow;
    use crate::types::ability::{
        AggregateFunction, ChooseOneOfKind, ControllerRef, QuantityExpr, QuantityRef,
        SharedQuality, StaticDefinition, TargetFilter, TargetRef, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::Keyword;
    use crate::types::player::PlayerId;
    use crate::types::statics::StaticMode;
    use crate::types::zones::Zone;

    /// Helper: add a permanent with the given life-lock `StaticMode` affecting
    /// players matching `ControllerRef`. Mirrors `win_lose::tests::add_cant_win_permanent`.
    fn add_life_lock_permanent(
        state: &mut GameState,
        owner: PlayerId,
        mode: StaticMode,
        affected_controller: ControllerRef,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(900),
            owner,
            "Life Lock".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(mode).affected(TargetFilter::Typed(
                TypedFilter::default().controller(affected_controller),
            )),
        );
        id
    }

    /// CR 616.1: `life_gain_may_prompt` / `life_loss_may_prompt` answer "can
    /// this event's own replacement pipeline open a player choice". No
    /// replacement: false. A lone mandatory "+1" modifier: false (it only
    /// carries `MandatoryBodyContinuation`, which never prompts; this row is
    /// what proves the gate is not that cause). "+1" with "twice": true
    /// (ordering material). An optional replacement: true. The loss twin uses
    /// Bloodletter of Aclazotz (a lone mandatory doubler on P1's loss during
    /// P0's turn: false) and a typed optional loss replacement (true).
    /// "Can't gain/lose life" (CR 119.7 / CR 119.8) and amount 0 never reach
    /// the pipeline: false, each paired with the same board's positive row as
    /// its reach-guard.
    #[test]
    fn life_change_may_prompt_reads_the_replacement_candidates() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::replacements::ReplacementEvent;

        const PLUS_ONE: &str = "If you would gain life, you gain that much life plus 1 instead.";
        const TWICE: &str = "If you would gain life, you gain twice that much life instead.";
        const BLOODLETTER: &str = "Flying\nIf an opponent would lose life during your turn, they lose twice that much life instead.";

        fn add_optional(state: &mut GameState, event: ReplacementEvent) {
            let id = create_object(
                state,
                CardId(951),
                P0,
                "Optional Replacement".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .replacement_definitions
                .push(
                    ReplacementDefinition::new(event)
                        .mode(ReplacementMode::Optional { decline: None })
                        .description("Optional Replacement".to_string()),
                );
        }

        let board = |gain_texts: &[&str], bloodletter: bool, optional: &[ReplacementEvent]| {
            let mut scenario = GameScenario::new();
            for text in gain_texts {
                scenario.add_enchantment_from_oracle(P0, "Modifier", text);
            }
            if bloodletter {
                scenario
                    .add_creature(P0, "Bloodletter of Aclazotz", 2, 4)
                    .from_oracle_text_with_keywords(&["Flying"], BLOODLETTER);
            }
            for event in optional {
                add_optional(&mut scenario.state, event.clone());
            }
            let mut runner = scenario.build();
            runner.state_mut().active_player = P0;
            runner
        };

        let none = board(&[], false, &[]);
        assert!(!life_gain_may_prompt(none.state(), P0, 2));
        assert!(!life_loss_may_prompt(none.state(), P1, 2));

        let lone = board(&[PLUS_ONE], true, &[]);
        assert_eq!(
            lone.state()
                .objects
                .values()
                .filter(|obj| !obj.replacement_definitions.is_empty())
                .count(),
            2,
            "reach-guard: both lone modifiers parsed into replacements"
        );
        assert!(!life_gain_may_prompt(lone.state(), P0, 2), "lone +1 gain");
        assert!(!life_loss_may_prompt(lone.state(), P1, 2), "lone x2 loss");

        let competing = board(&[PLUS_ONE, TWICE], true, &[ReplacementEvent::LoseLife]);
        assert!(
            life_gain_may_prompt(competing.state(), P0, 2),
            "+1 and x2 gain"
        );
        assert!(
            !life_gain_may_prompt(competing.state(), P0, 0),
            "amount 0 gain"
        );
        assert!(
            life_loss_may_prompt(competing.state(), P0, 2),
            "optional loss (its controller's)"
        );
        assert!(
            !life_loss_may_prompt(competing.state(), P0, 0),
            "amount 0 loss"
        );

        // CR 119.7 / CR 119.8: "can't gain/lose life" short-circuits before
        // the pipeline even with the choice-capable replacements present.
        let mut locked = competing.state().clone();
        add_life_lock_permanent(
            &mut locked,
            P0,
            StaticMode::CantGainLife,
            ControllerRef::You,
        );
        add_life_lock_permanent(
            &mut locked,
            P0,
            StaticMode::CantLoseLife,
            ControllerRef::You,
        );
        assert!(!life_gain_may_prompt(&locked, P0, 2), "can't gain life");
        assert!(!life_loss_may_prompt(&locked, P0, 2), "can't lose life");

        // A typed optional life-gain replacement opens a choice on its own.
        let optional = board(&[], false, &[ReplacementEvent::GainLife]);
        assert!(
            life_gain_may_prompt(optional.state(), P0, 2),
            "optional gain"
        );
    }

    #[test]
    fn gain_life_increases_controller_life() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].life, 25);
    }

    #[test]
    fn set_life_total_all_players_sets_every_player_no_target() {
        // CR 119.5 + issue #2882: Worldfire's "Each player's life total becomes 1"
        // must set EVERY player to 1 with no targeting prompt — not just the
        // controller and not a single chosen player.
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 15;
        let ability = ResolvedAbility::new(
            Effect::SetLifeTotal {
                target: TargetFilter::AllPlayers,
                amount: QuantityExpr::Fixed { value: 1 },
            },
            vec![], // no Player targets — AllPlayers is a non-targeted scope
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_set_life_total(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].life, 1,
            "controller's life should become 1"
        );
        assert_eq!(state.players[1].life, 1, "opponent's life should become 1");
    }

    #[test]
    fn skemfar_shadowsage_gain_life_mode_uses_shared_creature_type_count() {
        let mut state = GameState::new_two_player(42);
        state.all_creature_types = vec![
            "Elf".to_string(),
            "Warrior".to_string(),
            "Druid".to_string(),
            "Human".to_string(),
        ];
        let source = create_object(
            &mut state,
            CardId(901),
            PlayerId(0),
            "Skemfar Shadowsage".to_string(),
            Zone::Battlefield,
        );
        for (name, subtypes) in [
            ("Elf Warrior", vec!["Elf", "Warrior"]),
            ("Elf Druid", vec!["Elf", "Druid"]),
            ("Human Warrior", vec!["Human", "Warrior"]),
        ] {
            let id = create_object(
                &mut state,
                CardId(902),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.card_types.subtypes = subtypes
                .into_iter()
                .map(|subtype| subtype.to_string())
                .collect();
        }
        let changeling = create_object(
            &mut state,
            CardId(903),
            PlayerId(0),
            "Masked Vandal".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&changeling).unwrap();
        obj.card_types.core_types = vec![CoreType::Creature];
        obj.card_types.subtypes = vec!["Shapeshifter".to_string()];
        obj.keywords.push(Keyword::Changeling);

        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCountBySharedQuality {
                        filter: TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Creature],
                            controller: Some(ControllerRef::You),
                            properties: Vec::new(),
                        }),
                        quality: SharedQuality::CreatureType,
                        aggregate: AggregateFunction::Max,
                    },
                },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].life, 23);
    }

    #[test]
    fn lose_life_decreases_target_life() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 3 },
                target: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_lose(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, 17);
    }

    /// CR 115.1 + CR 119.3: Astarion, the Decadent (Feed mode) — "Target
    /// opponent loses life equal to the amount of life they lost this turn."
    /// The third-person "they" anaphor is the effect's player target, so the
    /// amount resolves through `PlayerScope::Target` (the target's *own*
    /// `life_lost_this_turn`), NOT the controller's. The controller's count is
    /// seeded high as a trap: a `Controller`-scoped resolution would drain the
    /// target by 99 instead of 3.
    #[test]
    fn lose_life_amount_target_relative_life_lost_this_turn() {
        use crate::types::ability::PlayerScope;
        let mut state = GameState::new_two_player(42);
        state.players[0].life_lost_this_turn = 99; // controller — must be ignored
        state.players[1].life_lost_this_turn = 3; // target opponent
        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::LifeLost {
                        player: PlayerScope::Target,
                        window: TurnWindow::ThisTurn,
                    },
                },
                target: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_lose(&mut state, &ability, &mut events).unwrap();

        // Target opponent (20 starting) loses 3 — their own life lost this turn.
        assert_eq!(state.players[1].life, 17);
        // Controller is untouched (it is the source, not a target/recipient).
        assert_eq!(state.players[0].life, 20);
    }

    #[test]
    fn lose_life_parent_target_controller_uses_attack_event_source() {
        let mut state = GameState::new_two_player(42);
        let decree = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Marchesa's Decree".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![(
                attacker,
                crate::game::combat::AttackTarget::Player(PlayerId(0)),
            )],
            declaration_records: Vec::new(),
        });
        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 1 },
                target: Some(TargetFilter::ParentTargetController),
            },
            vec![],
            decree,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_lose(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].life, 20);
        assert_eq!(state.players[1].life, 19);
    }

    #[test]
    fn lose_life_attached_to_resolves_player_host() {
        let mut state = GameState::new_two_player(42);
        let curse = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Curse".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&curse).unwrap().attached_to =
            Some(AttachTarget::Player(PlayerId(1)));

        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: Some(TargetFilter::AttachedTo),
            },
            vec![],
            curse,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_lose(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].life, 20);
        assert_eq!(state.players[1].life, 18);
    }

    #[test]
    fn gain_life_emits_positive_life_changed() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 4 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::LifeChanged { amount, .. } if *amount == 4)));
    }

    #[test]
    fn lose_life_emits_negative_life_changed() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: None,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_lose(&mut state, &ability, &mut events).unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::LifeChanged { amount, .. } if *amount == -2)));
    }

    /// CR 119.3: every `LifeChanged` reports the player's life total
    /// as it stands once that one change is applied — not the total after the
    /// whole action. A run of changes is therefore replayable one at a time,
    /// which is what lets a presentation layer show intermediate totals without
    /// summing amounts (a sum diverges once a replacement alters one of them).
    #[test]
    fn life_changed_reports_the_total_after_each_individual_change() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        for amount in [3, 4] {
            let ability = ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: amount },
                    player: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            resolve_gain(&mut state, &ability, &mut events).unwrap();
        }

        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 5 },
                target: None,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        resolve_lose(&mut state, &ability, &mut events).unwrap();

        let totals: Vec<(i32, Option<i32>)> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id,
                    amount,
                    new_total,
                    ..
                } if *player_id == PlayerId(0) => Some((*amount, new_total.total())),
                _ => None,
            })
            .collect();

        assert_eq!(totals, vec![(3, Some(23)), (4, Some(27)), (-5, Some(22))]);
        assert_eq!(state.players[0].life, 22);
    }

    /// CR 119.7: "can't gain life" suppresses life gain, life total unchanged.
    #[test]
    fn gain_life_blocked_by_cant_gain_life() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantGainLife,
            ControllerRef::You,
        );

        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].life, 20, "life total must not change");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::LifeChanged { .. })),
            "no LifeChanged event should be emitted"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::GainLife,
                ..
            }
        )));
    }

    /// CR 119.7: `apply_life_gain` must short-circuit before the replacement
    /// pipeline — replacements "won't do anything" per CR 119.7.
    #[test]
    fn apply_life_gain_short_circuits_on_cant_gain() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantGainLife,
            ControllerRef::You,
        );

        let mut events = Vec::new();
        let gained = apply_life_gain(&mut state, PlayerId(0), 3, &mut events).unwrap();

        assert_eq!(gained, 0);
        assert_eq!(state.players[0].life, 20);
    }

    /// CR 119.8: `apply_damage_life_loss` short-circuits for a CantLoseLife player.
    #[test]
    fn apply_damage_life_loss_short_circuits_on_cant_lose() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantLoseLife,
            ControllerRef::You,
        );

        let mut events = Vec::new();
        let lost =
            apply_damage_life_loss(&mut state, PlayerId(0), ObjectId(100), 4, &mut events).unwrap();

        assert_eq!(lost, 0);
        assert_eq!(state.players[0].life, 20);
    }

    /// CR 120.3f + CR 702.15b: the damage's lifelink gain names the source that
    /// dealt it, and a gain that is not damage-caused names nothing.
    /// `DamageResultSource` equality is transparent, so each source is read by `.0`.
    #[test]
    fn apply_damage_lifelink_gain_names_its_source_and_plain_gain_names_none() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let gained =
            apply_damage_lifelink_gain(&mut state, PlayerId(0), ObjectId(100), 3, &mut events)
                .unwrap();
        assert_eq!(gained, 3);
        assert_eq!(
            apply_life_gain(&mut state, PlayerId(0), 2, &mut events),
            Ok(2)
        );

        let changes: Vec<(i32, Option<ObjectId>)> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    amount,
                    damage_source,
                    ..
                } => Some((*amount, damage_source.0)),
                _ => None,
            })
            .collect();
        assert_eq!(changes, vec![(3, Some(ObjectId(100))), (2, None)]);
        assert_eq!(state.players[0].life, 25);
    }

    /// CR 119.9: gaining 0 life is no gain event. Settlement omits the source
    /// from the zero-amount `LifeChanged` because a named zero reads as damage.
    /// Sulfuric Vortex suppresses the proposal before settlement. This test
    /// constructs a zero-amount proposal to exercise the settlement guard.
    /// The positive gain beside it retains its source.
    #[test]
    fn a_named_life_gain_replaced_to_zero_settles_unnamed() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        let named = |amount| ProposedEvent::LifeGain {
            player_id: PlayerId(0),
            amount,
            applied: HashSet::new(),
            damage_source: DamageResultSource(Some(ObjectId(100))),
        };

        settle_life_gain(
            &mut state,
            named(0),
            UnrepresentablePolicy::IgnoreImpossible,
            &mut events,
        )
        .unwrap();
        settle_life_gain(
            &mut state,
            named(4),
            UnrepresentablePolicy::IgnoreImpossible,
            &mut events,
        )
        .unwrap();

        let changes: Vec<(i32, Option<ObjectId>)> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    amount,
                    damage_source,
                    ..
                } => Some((*amount, damage_source.0)),
                _ => None,
            })
            .collect();
        assert_eq!(changes, vec![(0, None), (4, Some(ObjectId(100)))]);
    }

    /// Invigorate: "If you control a Forest, rather than pay this spell's mana cost, you may have an
    /// opponent gain 3 life." A life gain paid as a cost (CR 118.1) is not the result of damage,
    /// so the simultaneous gains `stage_life_gains` and `settle_staged_life_gains` settle name no
    /// source.
    #[test]
    fn a_life_gain_cost_names_no_damage_source() {
        let mut state = GameState::new_two_player(42);
        let mut recipients = vec![PlayerId(1)];
        let mut staged = StagedLifeGains::default();
        let mut paused_on = None;
        let mut events = Vec::new();

        assert_eq!(
            stage_life_gains(
                &mut state,
                &mut recipients,
                3,
                &mut staged,
                &mut paused_on,
                &mut events
            ),
            StagedLifeGainOutcome::Staged
        );
        assert_eq!(
            settle_staged_life_gains(&mut state, &mut staged, &mut events),
            Ok(3)
        );

        let changes: Vec<(PlayerId, i32, Option<ObjectId>)> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id,
                    amount,
                    damage_source,
                    ..
                } => Some((*player_id, *amount, damage_source.0)),
                _ => None,
            })
            .collect();
        assert_eq!(changes, vec![(PlayerId(1), 3, None)]);
        assert_eq!(state.players[1].life, 23);
    }

    /// CR 701.12c + CR 616.1: If a life-total assignment pauses on a replacement
    /// choice, the resume path must apply the remaining snapshot deltas.
    #[test]
    fn life_total_assignment_resumes_tail_after_replacement_choice() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 5;

        let shield = create_object(
            &mut state,
            CardId(950),
            PlayerId(0),
            "Life Shield".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&shield)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::LifeReduced)
                    .mode(ReplacementMode::Optional { decline: None })
                    .description("Life Shield".to_string()),
            );

        let mut events = Vec::new();
        let outcome = apply_life_totals_assignment(
            &mut state,
            &[(PlayerId(0), 5), (PlayerId(1), 20)],
            PlayerId(0),
            Some(PendingEffectResolved::new(
                EffectKind::ExchangeLifeTotals,
                ObjectId(100),
            )),
            &mut events,
        )
        .unwrap();

        assert_eq!(outcome, LifeAssignmentOutcome::Deferred);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(state.players[0].life, 20);
        assert_eq!(state.players[1].life, 5);

        let WaitingFor::ReplacementChoice { player, .. } = state.waiting_for.clone() else {
            panic!("expected replacement choice");
        };
        let serialized = serde_json::to_string(
            &crate::types::resolution::ResolutionStateWire::from_game_state(state),
        )
        .expect("life-total assignment prompt serializes as v2 frames");
        let mut state =
            serde_json::from_str::<crate::types::resolution::ResolutionStateWire>(&serialized)
                .expect("life-total assignment prompt restores from v2 frames")
                .into_game_state();
        state.rehydrate_rng();
        state.active_player = player;
        state.priority_player = player;

        let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept life-loss replacement");

        assert_eq!(state.players[0].life, 5);
        assert_eq!(state.players[1].life, 20);
        assert!(state.active_life_total_assignment().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(result.events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::ExchangeLifeTotals,
                source_id: ObjectId(100),
                ..
            }
        )));
    }

    /// CR 119.8: `resolve_lose` suppresses life loss for CantLoseLife player.
    #[test]
    fn lose_life_blocked_by_cant_lose_life() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(1),
            StaticMode::CantLoseLife,
            ControllerRef::You,
        );

        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 3 },
                target: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_lose(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, 20);
    }

    /// CR 119.5 + CR 119.7 + CR 119.8: Set-life-total is gated by both locks.
    /// With both active (Teferi's Protection case), no life change occurs even
    /// from a set-life-to-N effect.
    #[test]
    fn set_life_total_blocked_by_both_locks() {
        let mut state = GameState::new_two_player(42);
        let id = add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantGainLife,
            ControllerRef::You,
        );
        // Add the CantLoseLife static to the same permanent.
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(StaticMode::CantLoseLife).affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );

        // Try to set PlayerId(0)'s life to 10 (would lose 10).
        let ability_loss = ResolvedAbility::new(
            Effect::SetLifeTotal {
                amount: QuantityExpr::Fixed { value: 10 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_life_total(&mut state, &ability_loss, &mut events).unwrap();
        assert_eq!(state.players[0].life, 20, "life loss must be suppressed");

        // Try to set life to 40 (would gain 20).
        let ability_gain = ResolvedAbility::new(
            Effect::SetLifeTotal {
                amount: QuantityExpr::Fixed { value: 40 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_life_total(&mut state, &ability_gain, &mut events).unwrap();
        assert_eq!(state.players[0].life, 20, "life gain must be suppressed");
    }

    /// CR 119.5 + CR 119.8: Setting life to a lower total under CantLoseLife
    /// suppresses only the loss direction — the life total stays the same.
    #[test]
    fn set_life_total_downward_blocked_by_cant_lose_only() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantLoseLife,
            ControllerRef::You,
        );

        // Setting life to 5 would lose 15.
        let ability = ResolvedAbility::new(
            Effect::SetLifeTotal {
                amount: QuantityExpr::Fixed { value: 5 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_life_total(&mut state, &ability, &mut events).unwrap();
        assert_eq!(
            state.players[0].life, 20,
            "loss direction must be suppressed"
        );
    }

    /// CR 119.5 + CR 119.7: Setting life to a higher total under CantGainLife
    /// suppresses only the gain direction — the life total stays the same.
    #[test]
    fn set_life_total_upward_blocked_by_cant_gain_only() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantGainLife,
            ControllerRef::You,
        );

        // Setting life to 30 would gain 10.
        let ability = ResolvedAbility::new(
            Effect::SetLifeTotal {
                amount: QuantityExpr::Fixed { value: 30 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_life_total(&mut state, &ability, &mut events).unwrap();
        assert_eq!(
            state.players[0].life, 20,
            "gain direction must be suppressed"
        );
    }

    /// CR 119.5: With no locks, set-life-total routes through the gain/loss
    /// helpers and updates the life total both directions.
    #[test]
    fn set_life_total_both_directions_without_locks() {
        // Upward.
        let mut state = GameState::new_two_player(42);
        let ability_gain = ResolvedAbility::new(
            Effect::SetLifeTotal {
                amount: QuantityExpr::Fixed { value: 30 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_life_total(&mut state, &ability_gain, &mut events).unwrap();
        assert_eq!(state.players[0].life, 30, "set-life-up must take effect");

        // Downward.
        let ability_loss = ResolvedAbility::new(
            Effect::SetLifeTotal {
                amount: QuantityExpr::Fixed { value: 5 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_set_life_total(&mut state, &ability_loss, &mut events).unwrap();
        assert_eq!(state.players[0].life, 5, "set-life-down must take effect");
    }

    /// CR 119.7: The lock only affects players matching the static's filter.
    /// An opponent with no lock continues to gain life normally.
    #[test]
    fn cant_gain_life_only_affects_matching_player() {
        let mut state = GameState::new_two_player(42);
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantGainLife,
            ControllerRef::You,
        );

        // PlayerId(1) is not affected by this permanent's "You" scope.
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(200),
            PlayerId(1),
        );
        let mut events = Vec::new();
        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, 25, "opponent still gains life");
    }

    #[test]
    fn lose_life_controller_filter_does_not_inherit_parent_player_target() {
        // CR 115.1 regression: a chained `LoseLife { target: Some(Controller) }`
        // must hit the spell controller, not the parent's inherited Player
        // target. Mirrors the Discard / Shuffle / Mill / Draw guard.
        let mut state = GameState::new_two_player(42);
        let p0_life_before = state.players[0].life;
        let p1_life_before = state.players[1].life;

        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: Some(TargetFilter::Controller),
            },
            vec![TargetRef::Player(PlayerId(1))], // inherited parent target
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_lose(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].life,
            p0_life_before - 2,
            "P0 (controller) should lose life — Controller filter resolves to caster"
        );
        assert_eq!(
            state.players[1].life, p1_life_before,
            "P1 must not lose life despite being in ability.targets — Controller filter must not consult inherited targets"
        );
    }

    /// Issue #310 audit: "Each opponent loses N life." (Bloodletting,
    /// Bloodtithe Harvester face, etc.) parses as `Effect::LoseLife
    /// { target: None }` with `player_scope: Opponent` on the surrounding
    /// ability. The player_scope iteration loop must rebind `controller`
    /// to each opponent per CR 608.2 + CR 109.5 so the inner LoseLife
    /// resolver picks the iterated player as the life loser.
    #[test]
    fn player_scope_opponent_lose_life_targets_each_opponent() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::PlayerFilter;

        let mut state = GameState::new_two_player(42);
        let p0_life_before = state.players[0].life;
        let p1_life_before = state.players[1].life;

        let mut ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.player_scope = Some(PlayerFilter::Opponent);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(
            state.players[0].life, p0_life_before,
            "caster must not lose life from Each opponent loses N life"
        );
        assert_eq!(
            state.players[1].life,
            p1_life_before - 2,
            "opponent must lose 2 life"
        );
    }

    /// CR 119.3 + CR 109.5: Genesis of the Daleks chapter IV — "...and each of
    /// your opponents loses life equal to ...". End-to-end resolution guard for
    /// the parser fix that lifts the "each of your opponents" subject onto the
    /// sub_ability's `player_scope` (leaving `LoseLife.target: None`) instead of
    /// stamping a non-resolvable `Typed(controller=Opponent)` target.
    ///
    /// This drives the actual parsed encoding through `resolve_ability_chain`:
    /// the controller (p0) must NOT lose life and the opponent (p1) MUST. The
    /// AST-only parser test (`genesis_villainous_branch_splits_destroy_and_lose_life`)
    /// asserts the shape; this test asserts the runtime routing, closing the
    /// path-divergence gap where a green AST test masked the inverse drain.
    #[test]
    fn genesis_each_opponent_loses_life_drains_opponent() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::PlayerFilter;

        let mut state = GameState::new_two_player(42);
        let p0_life_before = state.players[0].life;
        let p1_life_before = state.players[1].life;

        // Genesis branch-1 LoseLife encoding: undirected `target: None` with the
        // each-opponent scope lifted onto the ability (the post-fix shape). The
        // amount is fixed here — the bug under test is target routing, not amount
        // resolution (the dynamic `ZoneChangeAggregateThisTurn` amount is covered
        // by the AST parser test).
        let mut ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 5 },
                target: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.player_scope = Some(PlayerFilter::Opponent);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(
            state.players[0].life, p0_life_before,
            "Genesis's controller (p0) must NOT lose life — the each-opponent \
             scope routes the loss to opponents, not the source controller"
        );
        assert_eq!(
            state.players[1].life,
            p1_life_before - 5,
            "each opponent (p1) must lose 5 life"
        );
    }

    /// CR 115.10a + CR 119.3 + CR 608.2c (Wound Reflection / Archfiend of Despair /
    /// Warlock Class L3): "each opponent loses life equal to the life they lost
    /// this turn" resolves with a `LifeLost { ScopedPlayer }` amount under
    /// `player_scope: Opponent`. Each iterated opponent must lose its OWN life lost
    /// this turn — NOT the source controller's. The controller's count is seeded
    /// high (99) as a trap: the prior `Controller`-scoped encoding drained every
    /// opponent by 99. This is the canonical runtime regression guard for the
    /// reported bug; the parser fix is covered in oracle_effect/mod.rs.
    #[test]
    fn each_opponent_loses_own_life_lost_uses_scoped_player() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::{PlayerFilter, PlayerScope};

        // 3-player game so two distinct opponents prove per-iteration scoping.
        let mut state = GameState::new(crate::types::FormatConfig::standard(), 3, 42);
        state.players[0].life_lost_this_turn = 99; // controller — trap, must be ignored
        state.players[1].life_lost_this_turn = 3; // opponent A
        state.players[2].life_lost_this_turn = 5; // opponent B
        let p0_life_before = state.players[0].life;
        let p1_life_before = state.players[1].life;
        let p2_life_before = state.players[2].life;

        let mut ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::LifeLost {
                        player: PlayerScope::ScopedPlayer,
                        window: TurnWindow::ThisTurn,
                    },
                },
                target: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.player_scope = Some(PlayerFilter::Opponent);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Controller untouched — it is the source, not an affected opponent.
        assert_eq!(
            state.players[0].life, p0_life_before,
            "controller must not lose life — the trap value (99) must be ignored"
        );
        // Each opponent loses ITS OWN life lost this turn (3 and 5), not 99.
        assert_eq!(
            state.players[1].life,
            p1_life_before - 3,
            "opponent A must lose its own life lost (3), not the controller's 99"
        );
        assert_eq!(
            state.players[2].life,
            p2_life_before - 5,
            "opponent B must lose its own life lost (5), not the controller's 99"
        );
    }

    /// CR 101.4 + CR 616.1: `stage_life_gain` arms. (a) amount 0 and CR 119.7
    /// "can't gain life" never reach the pipeline: `Suppressed`, no change.
    /// (b) a cross-event substitute (Lich: "draw that many cards instead")
    /// cannot be staged: it finishes inline (`SettledInline`, cards drawn), and
    /// an interactive substitute reports `SubstitutionContinuation`. (c) a
    /// plain gain under a lone doubler stages its FINAL event and writes
    /// nothing: no life change and no `LifeChanged` until the caller settles
    /// it, then the settle applies exactly that event.
    #[test]
    fn stage_life_gain_arms() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, PlayerFilter, ReplacementDefinition,
        };
        use crate::types::replacements::ReplacementEvent;

        // (a)
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        assert_eq!(
            stage_life_gain(
                &mut state,
                PlayerId(0),
                0,
                DamageResultSource::default(),
                &mut events
            ),
            Ok(StagedLifeGain::Suppressed)
        );
        add_life_lock_permanent(
            &mut state,
            PlayerId(0),
            StaticMode::CantGainLife,
            ControllerRef::You,
        );
        assert_eq!(
            stage_life_gain(
                &mut state,
                PlayerId(0),
                3,
                DamageResultSource::default(),
                &mut events
            ),
            Ok(StagedLifeGain::Suppressed)
        );
        assert_eq!(state.players[0].life, 20);
        assert!(events.is_empty());

        // (b) Lich: drawn inline, nothing left to settle.
        let mut state = GameState::new_two_player(42);
        let lich = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Lich".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&lich)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::GainLife)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    target: TargetFilter::Controller,
                },
            ))]
        .into();
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(600 + i),
                PlayerId(0),
                format!("Library {i}"),
                Zone::Library,
            );
        }
        let hand_before = state.players[0].hand.len();
        assert_eq!(
            stage_life_gain(
                &mut state,
                PlayerId(0),
                3,
                DamageResultSource::default(),
                &mut Vec::new()
            ),
            Ok(StagedLifeGain::SettledInline)
        );
        assert_eq!(state.players[0].hand.len(), hand_before + 3, "(b) drew 3");
        assert_eq!(state.players[0].life, 20);
        assert!(!state.has_post_replacement_drain());

        // (b) interactive substitute: the deferral is reported, not staged.
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(702),
            PlayerId(0),
            "Interactive Lich".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::GainLife)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                    )],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ))]
        .into();
        assert_eq!(
            stage_life_gain(
                &mut state,
                PlayerId(0),
                4,
                DamageResultSource::default(),
                &mut Vec::new()
            ),
            Err(ReplacementDeferred::SubstitutionContinuation { applied: 0 })
        );

        // (c) a lone doubler: the final event is 6, nothing written yet.
        let mut scenario = crate::game::scenario::GameScenario::new();
        scenario.add_enchantment_from_oracle(
            PlayerId(0),
            "Twice",
            "If you would gain life, you gain twice that much life instead.",
        );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let mut events = Vec::new();
        let staged = stage_life_gain(
            state,
            PlayerId(0),
            3,
            DamageResultSource::default(),
            &mut events,
        );
        let Ok(StagedLifeGain::Final(event)) = staged else {
            panic!("(c) expected a staged final event, got {staged:?}");
        };
        assert!(
            matches!(
                event,
                ProposedEvent::LifeGain {
                    player_id: PlayerId(0),
                    amount: 6,
                    ..
                }
            ),
            "(c) the doubled final event, got {event:?}"
        );
        assert_eq!(state.players[0].life, 20, "(c) staging writes nothing");
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::LifeChanged { .. })));
        assert_eq!(
            apply_life_gain_after_replacement(state, event, &mut events),
            6
        );
        assert_eq!(state.players[0].life, 26);
    }

    /// Issue #317 (Lich): "If you would gain life, draw that many cards
    /// instead." The replacement substitutes a *different* event type
    /// (`Effect::Draw`) for the original `LifeGain` event. CR 614.1a +
    /// CR 614.6: the original event is suppressed, the substitute effect
    /// runs as a post-replacement continuation. `EventContextAmount` in
    /// "draw that many cards" must resolve against the original prevented
    /// gain quantity (via `state.last_effect_count` per the CR 615.5
    /// fallback path).
    #[test]
    fn lich_gain_life_substituted_by_draw_cards_instead() {
        use crate::types::ability::{AbilityDefinition, AbilityKind, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        // Lich source — its GainLife replacement substitutes Draw.
        let lich = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Lich".to_string(),
            Zone::Battlefield,
        );
        let replacement =
            ReplacementDefinition::new(ReplacementEvent::GainLife).execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::EventContextAmount,
                    },
                    target: TargetFilter::Controller,
                },
            ));
        state
            .objects
            .get_mut(&lich)
            .unwrap()
            .replacement_definitions = vec![replacement].into();

        // Stock the controller's library so Draw has cards to pull.
        for i in 0..10 {
            create_object(
                &mut state,
                CardId(600 + i),
                PlayerId(0),
                format!("Library {i}"),
                Zone::Library,
            );
        }

        let p0_life_before = state.players[0].life;
        let p0_hand_before = state.players[0].hand.len();

        // Resolve a "you gain 4 life" effect on Lich's controller.
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 4 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_gain(&mut state, &ability, &mut events).unwrap();

        // Life must NOT change — the original LifeGain event is suppressed.
        assert_eq!(
            state.players[0].life, p0_life_before,
            "Lich's controller must not gain life — replacement substitutes Draw"
        );
        // Hand must contain 4 additional cards — "draw that many cards instead".
        assert_eq!(
            state.players[0].hand.len(),
            p0_hand_before + 4,
            "Lich's controller must draw 4 cards (matching the prevented gain amount)"
        );
        // The post-replacement continuation must be drained.
        assert!(
            !state.has_post_replacement_drain(),
            "post_replacement_continuation must be drained after life-gain replacement"
        );
    }

    #[test]
    fn interactive_gain_life_substitution_defers_original_completion() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, PlayerFilter, ReplacementDefinition,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Interactive Lich".to_string(),
            Zone::Battlefield,
        );
        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::GainLife)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![branch],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ))]
        .into();

        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 4 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(701),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch { .. }
        ));
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::GainLife,
                    source_id: ObjectId(701),
                    ..
                }
            )),
            "the replaced GainLife must not complete before its substitute choice"
        );
    }

    #[test]
    fn apply_life_gain_reports_interactive_substitution_continuation() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, PlayerFilter, ReplacementDefinition,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(702),
            PlayerId(0),
            "Interactive Lich".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::GainLife)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                    )],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ))]
        .into();

        let outcome = apply_life_gain(&mut state, PlayerId(0), 4, &mut Vec::new());

        // The branch prompt fully REPLACES the gain, so the root added nothing
        // before pausing. The deferral says so, which is the point of carrying
        // the figure: a caller narrating this event must report what actually
        // happened (0), not the 4 that was proposed.
        assert_eq!(
            outcome,
            Err(ReplacementDeferred::SubstitutionContinuation { applied: 0 })
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch { .. }
        ));
    }

    /// Issue #317: A scaling-shape replacement (`Effect::GainLife { amount:
    /// Multiply { factor: 2, inner: EventContextAmount } }` — Boon Reflection
    /// shape) must still flow through Branch 2 of `gain_life_applier` and
    /// modify the amount — not be misclassified as substitution. This pins
    /// the boundary between "scaling" (same event type, modified amount) and
    /// "substitution" (different event type).
    #[test]
    fn gain_life_scaling_shape_modifies_amount_does_not_substitute() {
        use crate::types::ability::{AbilityDefinition, AbilityKind, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let doubler = create_object(
            &mut state,
            CardId(501),
            PlayerId(0),
            "Boon Reflection".to_string(),
            Zone::Battlefield,
        );
        let replacement =
            ReplacementDefinition::new(ReplacementEvent::GainLife).execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GainLife {
                    amount: QuantityExpr::Multiply {
                        factor: 2,
                        inner: Box::new(QuantityExpr::Ref {
                            qty: crate::types::ability::QuantityRef::EventContextAmount,
                        }),
                    },
                    player: TargetFilter::Controller,
                },
            ));
        state
            .objects
            .get_mut(&doubler)
            .unwrap()
            .replacement_definitions = vec![replacement].into();

        let p0_life_before = state.players[0].life;
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_gain(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].life,
            p0_life_before + 6,
            "Boon Reflection doubles the gain to 6 — scaling, not substitution"
        );
        // CR 614.6: the applier substituted the amount; the `post_effect`
        // filter must suppress stashing the same GainLife execute as a
        // continuation, and the Execute-arm drain must clear any residual
        // template. A leaked Template here would drain on the next zone
        // change as a phantom GainLife — same defect class as Jace
        // empty-library win.
        assert!(
            !state.has_post_replacement_drain(),
            "GainLife→GainLife amount-substitution must not leak a post-replacement \
             continuation; found {:?}",
            state.post_replacement_continuation()
        );
    }

    #[test]
    fn gain_life_target_player_uses_declared_target() {
        // CR 115.1 + CR 119.3: "target player gains N life" — the gaining
        // player is the declared target in ability.targets, not the controller.
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 4 },
                player: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_gain(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.players[1].life, 24, "target player (p1) gains 4 life");
        assert_eq!(state.players[0].life, 20, "controller (p0) is unaffected");
    }

    /// Through both entries a final life edit saturates; a nested player-counter
    /// or energy settlement keeps one fallible core and an explicit policy per
    /// entry (ordinary skip vs. action-ingress rejection).
    mod representability {
        use super::*;
        use crate::game::effects::energy::{
            add_energy_with_replacement, try_add_energy_with_replacement,
        };
        use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::actions::GameAction;
        use crate::types::game_state::IngressLifeWindow;
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;
        use crate::types::proposed_event::CounterCause;

        fn scenario() -> GameScenario {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario
        }

        fn add_card(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
            scenario.add_real_card(
                player,
                name,
                Zone::Battlefield,
                crate::test_support::shared_card_db(),
            )
        }

        fn mana(color: ManaType) -> ManaUnit {
            ManaUnit::new(color, ObjectId(9_999), false, Vec::new())
        }

        fn life_changed_count(events: &[GameEvent]) -> usize {
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::LifeChanged { .. }))
                .count()
        }

        fn life_changed_amounts(events: &[GameEvent]) -> Vec<i32> {
            events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::LifeChanged { amount, .. } => Some(*amount),
                    _ => None,
                })
                .collect()
        }

        fn gain_life_effect_resolved(events: &[GameEvent]) -> bool {
            events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::GainLife,
                        ..
                    }
                )
            })
        }

        fn unrepresentable(player: PlayerId) -> LifeChangeError {
            LifeChangeError::Unrepresentable(LifeChangeUnrepresentable { player })
        }

        /// Through both the ordinary and the `try_*` entries a life total
        /// saturates at the `i32` limit it moves toward and the per-turn
        /// counters count the rules amount. An amount past `i32::MAX` is carried
        /// exactly and its event reports the clamp. One below the limit both
        /// apply.
        #[test]
        fn ordinary_and_try_entries_saturate_at_the_life_limits() {
            let mut state = GameState::new_two_player(42);
            let player = PlayerId(0);

            // Gain: life i32::MAX - 1, gain 2 lands on i32::MAX.
            state.players[0].life = i32::MAX - 1;
            let mut events = Vec::new();
            assert_eq!(apply_life_gain(&mut state, player, 2, &mut events), Ok(2));
            assert_eq!(state.players[0].life, i32::MAX);
            assert_eq!(state.players[0].life_gained_this_turn, 2);
            assert_eq!(life_changed_count(&events), 1);
            state.players[0].life = i32::MAX - 1;
            assert_eq!(
                try_apply_life_gain(&mut state, player, 2, &mut events),
                Ok(2)
            );
            assert_eq!(state.players[0].life, i32::MAX);
            assert_eq!(state.players[0].life_gained_this_turn, 4);
            assert_eq!(life_changed_count(&events), 2);
            assert_eq!(state.ingress_life_window, None, "the window closes");

            // Loss: life i32::MIN + 1, lose 2 lands on i32::MIN.
            state.players[0].life = i32::MIN + 1;
            assert_eq!(apply_life_loss(&mut state, player, 2, &mut events), Ok(2));
            assert_eq!(state.players[0].life, i32::MIN);
            assert_eq!(state.players[0].life_lost_this_turn, 2);
            state.players[0].life = i32::MIN + 1;
            assert_eq!(
                try_apply_life_loss(&mut state, player, 2, &mut events),
                Ok(2)
            );
            assert_eq!(state.players[0].life, i32::MIN);
            assert_eq!(state.players[0].life_lost_this_turn, 4);
            assert_eq!(life_changed_count(&events), 4);

            // CR 119.3: an amount past i32::MAX is carried exactly through both
            // entries; the total stops at the limit and the event reports the
            // rules amount clamped to `[-i32::MAX, i32::MAX]`.
            let wide_start = events.len();
            state.players[0].life = 0;
            assert_eq!(
                apply_life_gain(&mut state, player, u32::MAX, &mut events),
                Ok(u32::MAX)
            );
            assert_eq!(state.players[0].life, i32::MAX);
            state.players[0].life = 0;
            assert_eq!(
                try_apply_life_gain(&mut state, player, u32::MAX, &mut events),
                Ok(u32::MAX)
            );
            assert_eq!(state.players[0].life, i32::MAX);
            assert_eq!(state.players[0].life_gained_this_turn, u32::MAX);
            state.players[0].life = 0;
            assert_eq!(
                apply_life_loss(&mut state, player, u32::MAX, &mut events),
                Ok(u32::MAX)
            );
            assert_eq!(state.players[0].life, i32::MIN);
            state.players[0].life = 0;
            assert_eq!(
                try_apply_life_loss(&mut state, player, u32::MAX, &mut events),
                Ok(u32::MAX)
            );
            assert_eq!(state.players[0].life, i32::MIN);
            assert_eq!(state.players[0].life_lost_this_turn, u32::MAX);
            assert_eq!(state.ingress_life_window, None, "the window closes");
            assert_eq!(
                life_changed_amounts(&events[wide_start..]),
                vec![i32::MAX, i32::MAX, -i32::MAX, -i32::MAX]
            );
            assert_eq!(life_changed_count(&events), 8);

            // One below the limit both apply.
            state.players[0].life = i32::MAX - 2;
            assert_eq!(apply_life_gain(&mut state, player, 2, &mut events), Ok(2));
            assert_eq!(state.players[0].life, i32::MAX);
            state.players[0].life = i32::MAX - 2;
            assert_eq!(
                try_apply_life_gain(&mut state, player, 2, &mut events),
                Ok(2)
            );
            assert_eq!(state.players[0].life, i32::MAX);
            assert_eq!(life_changed_count(&events), 10);
        }

        /// Windows nest: a `try_*` entry opened inside an outer window reports
        /// only to its own caller and restores the outer window exactly.
        #[test]
        fn try_entry_restores_the_outer_ingress_window() {
            let mut state = GameState::new_two_player(42);
            let player = PlayerId(0);
            let outer = Some(IngressLifeWindow {
                failed_player: Some(PlayerId(1)),
            });
            let mut events = Vec::new();

            state.ingress_life_window = outer;
            // A failing inner window, with energy as the vehicle: an energy
            // total past `u32::MAX` is still unrepresentable.
            state.players[0].energy = u32::MAX - 1;
            assert_eq!(
                try_add_energy_with_replacement(
                    &mut state,
                    player,
                    player,
                    2,
                    CounterCause::ResolvingEffect,
                    &mut events
                ),
                Err(LifeChangeUnrepresentable { player })
            );
            assert_eq!(
                state.ingress_life_window, outer,
                "a failing inner window must leave the outer one untouched"
            );
            assert_eq!(state.players[0].energy, u32::MAX - 1);

            state.players[0].life = i32::MAX - 2;
            assert_eq!(
                try_apply_life_gain(&mut state, player, 2, &mut events),
                Ok(2)
            );
            assert_eq!(
                state.ingress_life_window, outer,
                "a representable inner call must restore the outer window exactly"
            );
        }

        /// Inside an open ingress window an ordinary entry whose result is
        /// unrepresentable (energy past `u32::MAX`) records its failure for the
        /// ingress caller instead of skipping silently, and once a failure is
        /// recorded no later settlement in that window edits life.
        #[test]
        fn ordinary_entry_inside_an_ingress_window_records_the_failure() {
            let mut state = GameState::new_two_player(42);
            let player = PlayerId(0);
            let mut events = Vec::new();
            state.players[0].life = i32::MAX - 1;
            state.players[0].energy = u32::MAX - 1;

            let (results, window) = within_ingress_life_window(&mut state, |state| {
                let failing = add_energy_with_replacement(
                    state,
                    player,
                    player,
                    2,
                    CounterCause::ResolvingEffect,
                    &mut events,
                );
                // Representable on its own, but the window already failed.
                let later = apply_life_gain(state, player, 1, &mut events);
                (failing, later)
            });

            assert_eq!(results, (true, Ok(0)));
            assert_eq!(
                window,
                IngressLifeWindow {
                    failed_player: Some(player)
                }
            );
            assert_eq!(state.players[0].life, i32::MAX - 1);
            assert_eq!(state.players[0].life_gained_this_turn, 0);
            assert_eq!(state.players[0].energy, u32::MAX - 1);
            assert_eq!(life_changed_count(&events), 0);
            assert_eq!(state.ingress_life_window, None, "the window closes");
        }

        /// Activates Lochmere Serpent's "{B}, Sacrifice a Swamp: You gain 1 life
        /// and draw a card." with `doublers` in play, returning the runner, the
        /// activation's events and P0's hand size before it.
        fn activate_serpent_gain(
            start_life: i32,
            doublers: &[&str],
        ) -> (GameRunner, Result<Vec<GameEvent>, EngineError>, usize) {
            let mut scenario = scenario();
            scenario.with_life(P0, start_life);
            let serpent = add_card(&mut scenario, P0, "Lochmere Serpent");
            for doubler in doublers {
                add_card(&mut scenario, P0, doubler);
            }
            let sacrificed = add_card(&mut scenario, P0, "Swamp");
            add_card(&mut scenario, P0, "Swamp");
            scenario.with_mana_pool(P0, vec![mana(ManaType::Black)]);
            scenario.with_library_top(P0, &["Filler One", "Filler Two"]);
            let mut runner = scenario.build();
            let hand_before = runner.state().players[0].hand.len();
            let events = runner
                .activate(serpent, 1)
                .pay_with(&[sacrificed])
                .try_resolve()
                .map(|outcome| outcome.events().to_vec());
            (runner, events, hand_before)
        }

        /// A public resolution whose gain would pass `i32::MAX` lands on the
        /// limit, reports the rules amount, and finishes the rest of the
        /// instruction ("draw a card").
        #[test]
        fn public_resolution_saturates_the_gain_and_finishes_the_instruction() {
            // Control: one below the limit — 1 doubled to 2 reaches i32::MAX.
            let (runner, events, hand_before) =
                activate_serpent_gain(i32::MAX - 2, &["Rhox Faithmender"]);
            let events = events.expect("the control activation must resolve");
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "reach guard: the control activation must settle, got {:?}",
                runner.state().waiting_for
            );
            assert_eq!(runner.life(P0), i32::MAX);
            assert_eq!(runner.state().players[0].life_gained_this_turn, 2);
            assert_eq!(runner.state().players[0].hand.len(), hand_before + 1);
            assert!(gain_life_effect_resolved(&events));

            // i32::MAX - 1 + 2 saturates at i32::MAX; the gain reports the
            // rules amount and the draw still runs.
            let (runner, events, hand_before) =
                activate_serpent_gain(i32::MAX - 1, &["Rhox Faithmender"]);
            let events = events.expect("the saturating gain must resolve the action");
            assert_eq!(runner.life(P0), i32::MAX);
            assert_eq!(runner.state().players[0].life_gained_this_turn, 2);
            assert_eq!(
                runner.state().players[0].hand.len(),
                hand_before + 1,
                "the resolution must run the draw"
            );
            assert!(
                runner.state().stack.is_empty(),
                "the ability finishes resolving"
            );
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert_eq!(life_changed_amounts(&events), vec![2]);
            assert!(gain_life_effect_resolved(&events));
        }

        /// A parked life event whose resumed gain would pass `i32::MAX` lands on
        /// the limit: the answering public action is accepted, the gain reports
        /// the rules amount, and the rest of the instruction runs.
        #[test]
        fn parked_gain_resume_saturates_at_the_cap() {
            let doublers = ["Rhox Faithmender", "Boon Reflection"];
            for start_life in [i32::MAX - 4, i32::MAX - 3] {
                let (mut runner, result, hand_before) =
                    activate_serpent_gain(start_life, &doublers);
                result.expect("the activation must stop at the ordering prompt");
                assert!(
                    matches!(
                        runner.state().waiting_for,
                        WaitingFor::ReplacementChoice { .. }
                    ),
                    "reach guard: two doublers must park an ordering prompt, got {:?}",
                    runner.state().waiting_for
                );
                assert_eq!(
                    runner
                        .state()
                        .pending_replacement
                        .as_ref()
                        .map(|pending| pending.unrepresentable_life_change),
                    Some(UnrepresentablePolicy::Reject),
                    "a gain parked inside the activation's action window is stamped Reject \
                     for its resume"
                );
                let mut events = Vec::new();
                let mut rejected = None;
                for _ in 0..4 {
                    if !matches!(
                        runner.state().waiting_for,
                        WaitingFor::ReplacementChoice { .. }
                    ) {
                        break;
                    }
                    match runner.act(GameAction::ChooseReplacement { index: 0 }) {
                        Ok(result) => events.extend(result.events),
                        Err(error) => {
                            rejected = Some(error);
                            break;
                        }
                    }
                }
                assert!(
                    rejected.is_none(),
                    "every answer must be accepted (start life {start_life}): {rejected:?}"
                );
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                assert_eq!(
                    runner.state().players[0].hand.len(),
                    hand_before + 1,
                    "the draw after the gain must run (start life {start_life})"
                );
                assert_eq!(runner.life(P0), i32::MAX, "1 doubled twice is 4");
                assert_eq!(runner.state().players[0].life_gained_this_turn, 4);
                assert_eq!(life_changed_amounts(&events), vec![4]);
            }
        }

        /// CR 701.12c + CR 616.1: a life-total assignment parked on its first
        /// receiver's replacement-ordering choice stores each later difference
        /// saturated to `i32` (`PendingLifeTotalAssignment`), and the resume
        /// applies the stored tail. P1 controls Boon Reflection ("If you would
        /// gain life, you gain twice that much life instead.") and Leyline of
        /// Hope (its "If you would gain life, you gain that much life plus 1
        /// instead."), so P1's gain, listed first, parks on the ordering prompt.
        /// A tail difference of -3,000,000,000 is stored as `i32::MIN` and the
        /// receiver loses 2,147,483,648 (the one narrowing the record's doc
        /// names); a tail of -5 is stored and applied as -5.
        #[test]
        fn life_total_assignment_parks_and_resumes_a_saturated_tail() {
            for (p0_life, p0_target, stored, p0_after) in [
                (2_000_000_000, -1_000_000_000, i32::MIN, -147_483_648),
                (20, 15, -5, 15),
            ] {
                let mut scenario = GameScenario::new();
                scenario.with_life(P0, p0_life).with_life(P1, 20);
                add_card(&mut scenario, P1, "Boon Reflection");
                add_card(&mut scenario, P1, "Leyline of Hope");
                let mut runner = scenario.build();

                let mut events = Vec::new();
                let outcome = apply_life_totals_assignment(
                    runner.state_mut(),
                    &[(P1, 30), (P0, p0_target)],
                    P0,
                    Some(PendingEffectResolved::new(
                        EffectKind::ExchangeLifeTotals,
                        ObjectId(100),
                    )),
                    &mut events,
                )
                .unwrap();

                assert_eq!(outcome, LifeAssignmentOutcome::Deferred);
                assert!(
                    matches!(
                        runner.state().waiting_for,
                        WaitingFor::ReplacementChoice { player, .. } if player == P1
                    ),
                    "reach guard: P1's gain parks the ordering prompt, got {:?}",
                    runner.state().waiting_for
                );
                let pending = runner
                    .state()
                    .active_life_total_assignment()
                    .cloned()
                    .expect("the tail is parked");
                assert_eq!(pending.remaining, vec![(P0, stored)]);
                let wire = serde_json::to_value(&pending).expect("the record serializes");
                assert_eq!(
                    wire["remaining"],
                    serde_json::json!([[0, stored]]),
                    "the parked tail keeps its `(player, i32)` wire shape"
                );
                let restored: PendingLifeTotalAssignment =
                    serde_json::from_value(wire).expect("the record deserializes");
                assert_eq!(restored, pending);

                while matches!(
                    runner.state().waiting_for,
                    WaitingFor::ReplacementChoice { .. }
                ) {
                    runner
                        .act(GameAction::ChooseReplacement { index: 0 })
                        .expect("P1's ordering answer is accepted");
                }

                assert_eq!(runner.life(P0), p0_after);
                assert_eq!(
                    runner.state().players[0].life_lost_this_turn,
                    stored.unsigned_abs()
                );
                assert!(
                    runner.life(P1) > 30,
                    "reach guard: both of P1's replacements applied to the gain"
                );
                assert!(runner.state().active_life_total_assignment().is_none());
            }
        }

        /// Casts Dazzling Reflection ("You gain life equal to target creature's
        /// power. The next time that creature would deal damage this turn,
        /// prevent that damage.") on a P0 creature of `power` with `doublers` in
        /// play; any ordering prompt is answered with index 0 and must be
        /// accepted. Returns the runner, the cast's events and the spell.
        fn cast_dazzling_reflection(
            power: i32,
            doublers: &[&str],
        ) -> (GameRunner, Result<Vec<GameEvent>, EngineError>, ObjectId) {
            cast_dazzling_reflection_answering(power, doublers, Some(0))
        }

        /// As [`cast_dazzling_reflection`], with the ordering answer chosen by the
        /// caller: `None` halts the cast at the CR 616.1 prompt instead.
        fn cast_dazzling_reflection_answering(
            power: i32,
            doublers: &[&str],
            replacement_choice: Option<usize>,
        ) -> (GameRunner, Result<Vec<GameEvent>, EngineError>, ObjectId) {
            let mut scenario = scenario();
            for doubler in doublers {
                add_card(&mut scenario, P0, doubler);
            }
            let creature = scenario.add_creature(P0, "Test Behemoth", power, 1).id();
            let spell = scenario.add_real_card(
                P0,
                "Dazzling Reflection",
                Zone::Hand,
                crate::test_support::shared_card_db(),
            );
            scenario.with_mana_pool(P0, vec![mana(ManaType::White), mana(ManaType::White)]);
            let mut runner = scenario.build();
            let cast = runner
                .cast(spell)
                // Both of the spell's target slots name the same creature; with
                // Rhox Faithmender also on the battlefield the second slot has two
                // legal creatures, so it must be declared explicitly.
                .target_object(creature)
                .target_object(creature);
            let events = match replacement_choice {
                Some(index) => cast.replacement_choice(index),
                None => cast,
            }
            .try_resolve()
            .map(|outcome| outcome.events().to_vec());
            (runner, events, spell)
        }

        fn prevent_damage_resolved(events: &[GameEvent]) -> bool {
            events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::PreventDamage,
                        ..
                    }
                )
            })
        }

        /// Boon Reflection doubling 1,200,000,000 to 2,400,000,000 (past
        /// `i32::MAX`) resolves the whole spell: the total stops at `i32::MAX`,
        /// the gain counts the rules amount (CR 119.3), the event reports the
        /// clamp, and the prevention and the graveyard move happen.
        #[test]
        fn ordinary_replacement_quantity_past_i32_resolves_and_saturates() {
            // Control A: no doubler — the whole power is gained.
            let (runner, events, _) = cast_dazzling_reflection(1_100_000_000, &[]);
            let events = events.expect("the representable cast must resolve");
            assert_eq!(runner.life(P0), 1_100_000_020);
            assert!(prevent_damage_resolved(&events));

            // Control B: Boon Reflection is live and applies when representable.
            let (runner, events, _) = cast_dazzling_reflection(500_000_000, &["Boon Reflection"]);
            let events = events.expect("the representable cast must resolve");
            assert_eq!(runner.life(P0), 1_000_000_020);
            assert!(prevent_damage_resolved(&events));

            // Past `i32::MAX`: the whole spell resolves and the total saturates.
            let (runner, events, spell) =
                cast_dazzling_reflection(1_200_000_000, &["Boon Reflection"]);
            let events = events.expect("a doubled gain past i32::MAX must resolve");
            assert_eq!(runner.life(P0), i32::MAX);
            assert_eq!(
                runner.state().players[0].life_gained_this_turn,
                2_400_000_000,
                "the gained counter counts the rules amount"
            );
            assert_eq!(life_changed_amounts(&events), vec![i32::MAX]);
            assert!(prevent_damage_resolved(&events));
            assert!(
                runner.state().players[0].graveyard.contains(&spell),
                "the resolved spell moves to the graveyard"
            );
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert_eq!(runner.state().replacement_quantity_overflow, None);
        }

        /// A choice-resumed ordinary delivery whose later application passes
        /// `i32::MAX` (600,000,000 → 1,200,000,000 → 2,400,000,000) is accepted
        /// and saturates.
        #[test]
        fn choice_resumed_ordinary_quantity_past_i32_accepts_the_answer() {
            // Reach guard: the same setup, left unanswered, halts at the CR 616.1
            // ordering prompt for the two doublers, so the answer below is a real
            // prompt answer rather than a no-prompt degenerate path.
            let (prompted, _, _) = cast_dazzling_reflection_answering(
                600_000_000,
                &["Rhox Faithmender", "Boon Reflection"],
                None,
            );
            assert!(
                matches!(
                    prompted.state().waiting_for,
                    WaitingFor::ReplacementChoice {
                        candidate_count: 2,
                        ..
                    }
                ),
                "reach guard: two doublers must park an ordering prompt, got {:?}",
                prompted.state().waiting_for
            );

            // 600,000,000 doubled is 1,200,000,000; doubled again passes i32::MAX.
            let (runner, events, spell) =
                cast_dazzling_reflection(600_000_000, &["Rhox Faithmender", "Boon Reflection"]);
            let events = events.expect("the answer past i32::MAX must be accepted");
            assert_eq!(runner.life(P0), i32::MAX);
            assert_eq!(
                runner.state().players[0].life_gained_this_turn,
                2_400_000_000,
                "the gained counter counts the rules amount"
            );
            assert_eq!(life_changed_amounts(&events), vec![i32::MAX]);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert!(runner.state().players[0].graveyard.contains(&spell));
            assert!(runner.state().stack.is_empty());
            assert_eq!(runner.state().replacement_quantity_overflow, None);
        }

        /// The settle steps take a recorded overflow under each policy.
        #[test]
        fn settle_takes_the_replacement_quantity_overflow_under_each_policy() {
            let player = PlayerId(0);
            let source = ObjectId(1);
            let gain_event = || ProposedEvent::LifeGain {
                player_id: player,
                amount: 3,
                applied: HashSet::new(),
                damage_source: Default::default(),
            };
            let loss_event = || ProposedEvent::LifeLoss {
                player_id: player,
                amount: 3,
                applied: HashSet::new(),
                damage_source: Default::default(),
            };
            let mut events = Vec::new();

            // Ordinary entries: the capacity-exceeding change is skipped by the
            // compatibility fallback outside a public action boundary.
            let mut state = GameState::new_two_player(42);
            state.record_replacement_quantity_overflow(source);
            assert_eq!(apply_life_gain(&mut state, player, 3, &mut events), Ok(0));
            assert_eq!(state.replacement_quantity_overflow, None);
            state.record_replacement_quantity_overflow(source);
            assert_eq!(apply_life_loss(&mut state, player, 3, &mut events), Ok(0));
            assert_eq!(state.replacement_quantity_overflow, None);
            assert_eq!(state.players[0].life, 20);
            assert_eq!(state.players[0].life_gained_this_turn, 0);
            assert_eq!(state.players[0].life_lost_this_turn, 0);
            assert_eq!(life_changed_count(&events), 0);

            // Reject policy, through the ingress entries: the loop head stops at
            // the pre-set record and the settle step reports the error.
            state.record_replacement_quantity_overflow(source);
            assert_eq!(
                try_apply_life_gain(&mut state, player, 3, &mut events),
                Err(unrepresentable(player))
            );
            assert_eq!(state.replacement_quantity_overflow, None);
            state.record_replacement_quantity_overflow(source);
            assert_eq!(
                try_apply_life_loss(&mut state, player, 3, &mut events),
                Err(unrepresentable(player))
            );
            assert_eq!(state.replacement_quantity_overflow, None);

            // Reject policy, resume path.
            state.record_replacement_quantity_overflow(source);
            assert_eq!(
                settle_life_gain_after_choice(
                    &mut state,
                    gain_event(),
                    UnrepresentablePolicy::Reject,
                    &mut events
                ),
                Err(LifeChangeError::Unrepresentable(
                    LifeChangeUnrepresentable { player }
                ))
            );
            assert_eq!(state.replacement_quantity_overflow, None);
            state.record_replacement_quantity_overflow(source);
            assert_eq!(
                settle_life_loss_after_choice(
                    &mut state,
                    loss_event(),
                    UnrepresentablePolicy::Reject,
                    &mut events
                ),
                Err(LifeChangeError::Unrepresentable(
                    LifeChangeUnrepresentable { player }
                ))
            );
            assert_eq!(state.replacement_quantity_overflow, None);

            // Inside an open window an ordinary entry records the failure.
            state.record_replacement_quantity_overflow(source);
            let (result, window) = within_ingress_life_window(&mut state, |state| {
                apply_life_gain(state, player, 3, &mut events)
            });
            assert_eq!(result, Ok(0));
            assert_eq!(window.failed_player, Some(player));
            assert_eq!(state.replacement_quantity_overflow, None);
            state.record_replacement_quantity_overflow(source);
            let (result, window) = within_ingress_life_window(&mut state, |state| {
                apply_life_loss(state, player, 3, &mut events)
            });
            assert_eq!(result, Ok(0));
            assert_eq!(window.failed_player, Some(player));
            assert_eq!(state.replacement_quantity_overflow, None);

            // A window that already failed still has the record taken.
            state.ingress_life_window = Some(IngressLifeWindow {
                failed_player: Some(PlayerId(1)),
            });
            state.record_replacement_quantity_overflow(source);
            assert_eq!(apply_life_gain(&mut state, player, 3, &mut events), Ok(0));
            assert_eq!(state.replacement_quantity_overflow, None);
            state.record_replacement_quantity_overflow(source);
            assert_eq!(apply_life_loss(&mut state, player, 3, &mut events), Ok(0));
            assert_eq!(state.replacement_quantity_overflow, None);
            state.ingress_life_window = None;

            // An amount of 0 never runs the pipeline: the record is untouched.
            state.record_replacement_quantity_overflow(source);
            assert_eq!(apply_life_gain(&mut state, player, 0, &mut events), Ok(0));
            assert_eq!(
                state.replacement_quantity_overflow,
                Some(crate::types::game_state::ReplacementQuantityOverflow { source })
            );
            assert_eq!(life_changed_count(&events), 0);
        }

        /// CR 119.3: an ordinary life loss applies in full when it is lethal
        /// (effect and damage paths), since the edit authority never refuses a
        /// life change.
        #[test]
        fn lethal_life_loss_still_applies_through_effect_and_damage_paths() {
            // Sign in Blood: "Target player draws two cards and loses 2 life."
            let mut scenario = scenario();
            scenario.with_life(P1, 2);
            scenario.with_library_top(P1, &["Filler One", "Filler Two", "Filler Three"]);
            let sign = scenario.add_real_card(
                P0,
                "Sign in Blood",
                Zone::Hand,
                crate::test_support::shared_card_db(),
            );
            scenario.with_mana_pool(P0, vec![mana(ManaType::Black), mana(ManaType::Black)]);
            let mut runner = scenario.build();
            let outcome = runner.cast(sign).target_player(P1).resolve();
            // CR 800.4a: the lethal loss eliminates P1 at the boundary and their
            // hand leaves the game with them, so the draw is read from its events
            // (the final hand size is 0 either way). Draw precedes the loss.
            let drawn = outcome
                .events()
                .iter()
                .filter(|event| {
                    matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P1)
                })
                .count();
            assert_eq!(
                drawn, 2,
                "reach guard: the draw half must run before the loss"
            );
            outcome.assert_life_delta(P1, -2);
            assert_eq!(runner.life(P1), 0);
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
                "P1 at 0 life must lose to state-based actions, got {:?}",
                runner.state().waiting_for
            );

            // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
            let mut scenario = self::scenario();
            scenario.with_life(P1, 3);
            let bolt = scenario.add_real_card(
                P0,
                "Lightning Bolt",
                Zone::Hand,
                crate::test_support::shared_card_db(),
            );
            scenario.with_mana_pool(P0, vec![mana(ManaType::Red)]);
            let mut runner = scenario.build();
            let outcome = runner.cast(bolt).target_player(P1).resolve();
            outcome.assert_zone(&[bolt], Zone::Graveyard);
            outcome.assert_life_delta(P1, -3);
            assert_eq!(runner.life(P1), 0);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::GameOver { .. }
            ));
        }

        /// CR 119.5 + CR 701.12c: the difference helper is exact across the
        /// whole `i32` range of targets and any current total a sum of `i32`
        /// life fields can hold.
        #[test]
        fn life_total_difference_is_exact_across_the_range() {
            assert_eq!(life_total_difference(7, 20), -13);
            assert_eq!(life_total_difference(20, 7), 13);
            assert_eq!(life_total_difference(i32::MAX, -1), 1 << 31);
            assert_eq!(life_total_difference(i32::MIN, 1), -(1 << 31) - 1);
            assert_eq!(
                life_total_difference(i32::MIN, i64::from(i32::MAX)),
                -(i64::from(u32::MAX))
            );
            assert_eq!(
                life_total_difference(i32::MAX, i64::from(i32::MIN)),
                i64::from(u32::MAX)
            );
            // A Two-Headed Giant team's exact total may lie outside `i32`.
            assert_eq!(life_total_difference(10, 4_294_967_294), -4_294_967_284);
        }
    }
}
