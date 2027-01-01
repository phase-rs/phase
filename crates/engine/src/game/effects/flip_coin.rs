use crate::types::game_state::{GameRng, RandomDraw};
use crate::types::resolved_commands::{DrawnResult, ResolvedFrameTransition};
use std::collections::HashSet;

use rand::Rng;

use super::ResolutionProgress;
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::replacement::{self, ReplacementResult};
#[cfg(test)]
use crate::types::ability::AbilityDefinition;
use crate::types::ability::{
    CoinFlipCall, CoinFlipResult, CoinFlipRun, Effect, EffectError, EffectKind, QuantityExpr,
    ResolvedAbility, TargetFilter, TargetRef, TokenAttackDestination,
};
use crate::types::events::{flip_result, CoinFlipReading, GameEvent};
use crate::types::game_state::{
    GameState, ResolutionCoinFlip, ResolvingTriggerContext, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::resolution::{
    FlipBranchContext, PendingCoinFlip, PendingCoinFlipKind, ResolutionFrame,
};

/// CR 705.1 + CR 614.1a: what routing one flip through the replacement pipeline
/// left on the table. No outcome publishes a `CoinFlipped`: until a coin is kept
/// from each set, no flip of the batch has a result (CR 614.6: the ignored flips
/// never happen).
enum FlipOutcome {
    /// The flip's set of coins, never empty: one coin per replacement-multiplied
    /// flip, or one coin when CR 705.3 indicates the result.
    Flipped(Vec<CoinFlipResult>),
    /// CR 614.6: a replacement prevented the flip, so it has no result and no
    /// branch.
    Prevented,
    /// CR 616.1: a replacement-order prompt was opened (unreachable today; see
    /// `flip_through_replacement`).
    AwaitingOrder,
}

/// The flips one batch performs before anyone chooses anything (see [`flip_batch`]).
struct FlipBatch {
    /// One set of coins per flip that was not prevented, in flip order.
    sets: Vec<Vec<CoinFlipResult>>,
    /// Flips of the instruction not yet performed: 0 unless [`MAX_BATCH_COINS`]
    /// split the run.
    remaining: u32,
}

/// CR 705.3: where a run stands in the set of coins one instruction flips at
/// once. An `Exactly` run ("flip five coins") is one set; an `UntilLoss` run
/// flips one coin at a time, so each of its flips is its own set.
///
/// A set with an indicated result never opens a keep prompt: every coin of it
/// agrees, so there is nothing to choose. It can still wait beneath a paused
/// branch; [`PendingCoinFlipKind::Settling`] carries the indicated result for the
/// flips a split run still owes.
#[derive(Debug, Clone, Copy)]
enum FlipSet {
    /// No coin of the current set has been flipped.
    Unstarted,
    /// The set is underway; `fixed` is the result CR 705.3 indicates for each
    /// of its coins.
    Underway { fixed: Option<CoinFlipResult> },
}

impl FlipSet {
    /// CR 705.3 + CR 109.5: the indicated result for the coins `player` is
    /// flipping now. The first coin of a set records `player` in the per-turn
    /// flipper set; if that is the player's first set this turn and a
    /// `WinFirstCoinFlipSetEachTurn` static applies to them (Edgar, King of
    /// Figaro), the whole set comes up heads and is won. The result is captured
    /// once per set: every coin of a set is flipped at once.
    fn begin(&mut self, state: &mut GameState, player: PlayerId) -> Option<CoinFlipResult> {
        match *self {
            FlipSet::Underway { fixed } => fixed,
            FlipSet::Unstarted => {
                let first_set_this_turn =
                    crate::game::ledger::record_coin_flip_set_begun(state, player);
                let fixed = (first_set_this_turn
                    && crate::game::static_abilities::player_wins_first_coin_flip_set_each_turn(
                        state, player,
                    ))
                .then_some(CoinFlipResult::Won);
                *self = FlipSet::Underway { fixed };
                fixed
            }
        }
    }

    /// CR 705.3: the result indicated for the coins of the set underway.
    fn indicated(self) -> Option<CoinFlipResult> {
        match self {
            FlipSet::Unstarted => None,
            FlipSet::Underway { fixed } => fixed,
        }
    }
}

/// CR 705.1: the actual result of one coin flip, drawn from `rng`.
pub(crate) fn sample_coin(rng: &mut GameRng) -> CoinFlipResult {
    CoinFlipResult::from_won(rng.draw(RandomDraw::Outcome).random_bool(0.5))
}

/// CR 705.1: one coin's actual result, drawn with a receipt. A forced-outcome proof's result
/// replaces the sample, which still advances the generator as an unforced flip would.
pub(crate) fn flip_actual(state: &mut GameState) -> CoinFlipResult {
    state.draw_receipted(|rng| {
        let sampled = sample_coin(rng);
        let result = crate::game::period_confirm::forced_coin().unwrap_or(sampled);
        (result, DrawnResult::Coin(result))
    })
}

/// CR 705.1 + CR 614.1a: route one flip through the CR 614 replacement pipeline
/// before touching the RNG, mirroring `draw`/`scry`/`mill`, and flip its coins.
///
/// Each flip of a multi-flip instruction is its own event, so every Krark's Thumb
/// applies to it exactly once (CR 614.5 + CR 616.1f): one Thumb makes it a set of
/// two coins, two Thumbs a set of four.
fn flip_through_replacement(
    state: &mut GameState,
    player: PlayerId,
    set: &mut FlipSet,
    events: &mut Vec<GameEvent>,
) -> FlipOutcome {
    let proposed = ProposedEvent::CoinFlip {
        player_id: player,
        count: 1,
        applied: HashSet::new(),
    };

    let count = match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(ProposedEvent::CoinFlip { count, .. }) => count,
        // A different event was substituted, or nothing matched cleanly — treat
        // as a normal single flip rather than guessing at a foreign event.
        ReplacementResult::Execute(_) => 1,
        ReplacementResult::Prevented => return FlipOutcome::Prevented,
        ReplacementResult::NeedsChoice(choice_player) => {
            // CR 616.1: unreachable for every shipped coin-flip replacement.
            // Krark's Thumb — the only parsed one — is a count multiplier that
            // `candidate_materiality` classifies as a commuting `Count` writer,
            // and its mode is Mandatory, so competing Thumbs auto-apply and no
            // ordering or optional choice is ever opened.
            //
            // This arm is NOT a correct suspension either, so do not lean on it
            // if such a choice ever appears: the run parks nothing for it, and
            // `handle_replacement_choice` has no CoinFlip delivery. A
            // non-commuting coin-flip replacement needs its flip context parked
            // OUTSIDE the resolution stack (the `pending_die_roll_instruction`
            // precedent in `roll_die::resolve_step`) plus a delivery in
            // `engine_replacement`, not this arm.
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                choice_player,
                state,
            ));
            return FlipOutcome::AwaitingOrder;
        }
    };

    if count == 0 {
        return FlipOutcome::Prevented;
    }

    // CR 705.3: the coins this flip adds belong to the run's current set; the
    // set's indicated result (if any) is fixed when its first coin is flipped.
    let fixed = set.begin(state, player);

    // CR 705.1: flip each coin with the game's seeded RNG.
    let coins: Vec<CoinFlipResult> = (0..count).map(|_| flip_actual(state)).collect();

    // CR 614.1a + CR 705.3: an indicated result replaces each coin's actual
    // result, so every coin of the flip agrees and "ignore one" has a single
    // outcome.
    FlipOutcome::Flipped(match fixed {
        Some(result) => vec![result],
        None => coins,
    })
}

/// CR 614.1a + CR 608.2c: perform `flips` flips of one instruction at once. "You
/// will know the results of all simultaneous flips before choosing which to
/// ignore" (Krark's Thumb ruling, 2019-01-25), so every coin of the batch is
/// flipped here, before a prompt can open. `None`: a replacement-order prompt
/// opened instead.
///
/// The batch stops early only at [`MAX_BATCH_COINS`]. It then never leaves a last
/// batch of one flip, so a prompt with a single set normally belongs to a single flip or an
/// until-loss flip (or the last pair of a save from before batches).
fn flip_batch(
    state: &mut GameState,
    flipper: PlayerId,
    flips: u32,
    set: &mut FlipSet,
    events: &mut Vec<GameEvent>,
) -> Option<FlipBatch> {
    let mut batch = FlipBatch {
        sets: Vec::new(),
        remaining: flips,
    };
    let mut coins = 0usize;
    while batch.remaining > 0 {
        // The size of the next set is not known before its replacements apply;
        // the last set's size is the estimate.
        if let Some(size) = batch.sets.last().map(Vec::len) {
            let over = |more: usize| coins.saturating_add(size * more) > MAX_BATCH_COINS;
            if over(1) || (batch.remaining == 2 && over(2)) {
                break;
            }
        }
        batch.remaining -= 1;
        match flip_through_replacement(state, flipper, set, events) {
            FlipOutcome::Flipped(coins_of_flip) => {
                coins += coins_of_flip.len();
                batch.sets.push(coins_of_flip);
            }
            FlipOutcome::Prevented => {}
            FlipOutcome::AwaitingOrder => return None,
        }
    }
    Some(batch)
}

/// CR 705.2 + CR 601.2c: execute only the selected, already-bound outcome.
/// CR 608.2b: its target occurrences retain the outer resolution's legality
/// verdicts; entering a child is not a second whole-ability fizzle check.
fn run_flip_branch(
    state: &mut GameState,
    branch: Option<&ResolvedAbility>,
    chain_root_targets: &[TargetRef],
    branch_context: &FlipBranchContext,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionProgress, EffectError> {
    if let Some(bound) = branch {
        // CR 705.2 + CR 608.2c: each settled flip starts from the pristine
        // binding, so one execution's mutations cannot alter later rewards.
        let mut sub = bound.clone();
        sub.set_chain_root_targets_recursive(chain_root_targets.to_vec());
        // CR 113.7a + CR 400.7: the outcome acts only for the permanent that
        // flipped; a source that left and returned is a new object. Source
        // identity only: the targets, pins, provenance and controller announced
        // for this outcome are untouched.
        crate::game::ability_utils::inherit_result_branch_source_identity(state, &mut sub);
        sub.context.forwarded_result_context = branch_context.forwarded_result_context.clone();
        // CR 601.2c + CR 608.2d: only coin entry protects independently
        // declared/unchosen branch slots; ordinary legacy hand-offs keep their
        // existing forwarded-result binding behavior.
        if !crate::game::ability_utils::node_has_stack_target_declaration(&sub)
            && !super::awaits_resolution_object_choice(&sub)
        {
            super::bind_forwarded_result_targets_for_legacy_effect(&mut sub);
        }
        // CR 601.2c + CR 608.2d: declarations belong to this branch, not the
        // parent's incoming referent. Resolution-time choosers make their own
        // choice. Preserve the incoming channel through independent instructions
        // when a later instruction in this branch still names its antecedent.
        if !crate::game::ability_utils::node_has_stack_target_declaration(&sub)
            && super::can_inherit_parent_targets(&sub)
            && !super::awaits_resolution_object_choice(&sub)
            && (super::ability_refs_parent_target(&sub)
                || matches!(sub.effect, Effect::FlipCoins { .. }))
        {
            if let Some(reason) = branch_context.parent_target_missing_reason {
                sub.parent_target_missing_reason = Some(reason.inherited());
            }
            sub.replace_target_occurrences(branch_context.parent_occurrences.occurrences());
            // CR 400.7 + CR 603.7c: these are incoming references, not this
            // branch's announcements. Legacy reference readers use the keyed
            // authority; preserve the captured pins rather than re-pinning to
            // the board after a keep-choice restore.
            sub.set_target_incarnations_recursive(
                branch_context
                    .parent_occurrences
                    .pins
                    .iter()
                    .flatten()
                    .copied()
                    .collect(),
            );
        }
        // CR 608.2c: "that opponent" in the branch names the player chosen
        // earlier in this resolution.
        if !branch_context.chosen_players.is_empty() {
            sub.set_chosen_players_recursive(&branch_context.chosen_players);
        }
        // CR 608.2c + CR 609.3: an instruction naming an object the resolution
        // chose and found none of does nothing, while the rest of the branch
        // still happens. The shared missing-forward-result authority drops
        // exactly the dependent nodes; if the whole branch depended on the
        // absent object, there is nothing left to run.
        let named_nothing = branch_context
            .forwarded_result_context
            .as_deref()
            .is_some_and(|context| context.targets.is_empty());
        if named_nothing {
            let Some(pruned) = super::without_missing_forward_result_dependencies(&sub) else {
                return Ok(ResolutionProgress::Complete);
            };
            sub = pruned;
            // CR 608.2c + CR 609.3: the surviving instructions are still part of
            // the resolution that found nothing, so they keep that fact: a
            // nested flip inside this branch captures it
            // (`FlipBranchContext::from_ability`) and prunes ITS dependent
            // branch the same way, instead of falling back to the ability's own
            // source. The pruning above only reaches this branch's own node
            // chain, not the payloads of a nested coin effect.
            sub.context.forwarded_result_context = branch_context.forwarded_result_context.clone();
        }
        // The one branch entry, with or without that fact. It keeps the root's
        // forwarded result (the ordinary chain entry would discard it as stale
        // resumed-root state) and is otherwise the ordinary depth-0 entry, so a
        // branch root that repeats ("repeat this process") behaves the same
        // either way. Children receive the fact through the parent-to-child
        // context hand-off.
        return super::resolve_flip_branch_chain(state, &sub, events);
    }
    Ok(ResolutionProgress::Complete)
}

/// CR 608.2c + CR 705.2: "for each flip you won, create a token" is one instruction whose
/// count is the number of wins, so all its tokens are created together ("All of the tokens
/// enter the battlefield at the same time", Mirror March ruling, 2019-01-25), and one
/// replacement effect applies to all of them. The same goes for "put a +1/+1 counter on
/// this creature for each flip you won" (Crazed Firecat).
///
/// The count field of such a reward, or `None` for one that is followed once per win:
/// - the reward itself, or an instruction after it, carries a choice, a cost, a condition
///   or a repetition of its own;
/// - a later instruction does anything but name the tokens just created ("Those tokens
///   gain haste. Exile them at the beginning of the next end step.");
/// - the number per win is not printed, so each win reads it anew;
/// - any other effect (extra turns, card draws, nested flips), whose repetitions happen
///   one after another.
fn count_paid_per_win(reward: &mut ResolvedAbility) -> Option<&mut i32> {
    let is_bare = |node: &ResolvedAbility| {
        !node.optional
            && node.optional_for.is_none()
            && node.condition.is_none()
            && node.else_ability.is_none()
            && node.unless_pay.is_none()
            && node.repeat_for.is_none()
            && node.player_scope.is_none()
    };
    if !is_bare(reward) {
        return None;
    }
    let mut next = reward.sub_ability.as_deref();
    while let Some(node) = next {
        let object = match &node.effect {
            Effect::GenericEffect { target, .. } => target.as_ref(),
            Effect::CreateDelayedTrigger { effect, .. } => effect.effect.target_filter(),
            _ => None,
        };
        if !is_bare(node) || object != Some(&TargetFilter::LastCreated) {
            return None;
        }
        next = node.sub_ability.as_deref();
    }
    let count = match &mut reward.effect {
        // CR 508.4: "for each player" tokens take their number from the list of players.
        Effect::Token {
            attack_destination: TokenAttackDestination::EachPlayer { .. },
            ..
        }
        | Effect::CopyTokenOf {
            attack_destination: TokenAttackDestination::EachPlayer { .. },
            ..
        } => return None,
        Effect::Token {
            count,
            additional_members,
            ..
        } if additional_members.is_empty() => count,
        Effect::CopyTokenOf { count, .. } | Effect::PutCounter { count, .. } => count,
        _ => return None,
    };
    match count {
        QuantityExpr::Fixed { value } => Some(value),
        _ => None,
    }
}

/// Whether the rewards of `won`, a run's win branch, are paid together (see
/// [`count_paid_per_win`]).
pub(crate) fn pays_wins_together(won: &ResolvedAbility) -> bool {
    count_paid_per_win(&mut won.clone()).is_some()
}

/// CR 608.2c: the one instruction that pays `wins` won flips at once, if `won` is such a
/// reward.
fn reward_for_wins(won: &ResolvedAbility, wins: usize) -> Option<ResolvedAbility> {
    let mut reward = won.clone();
    let count = count_paid_per_win(&mut reward)?;
    *count = count.saturating_mul(i32::try_from(wins).unwrap_or(i32::MAX));
    Some(reward)
}

// Safety cap prevents infinite loops with pathological RNG seeds.
const MAX_FLIPS: u32 = 1000;

/// Safety cap on the coins one batch puts on the table. An announced X is
/// unbounded, while one prompt must stay inside `MAX_INTERACTION_LIST_LEN` and
/// the server's action-list limit (10,000 each). A run past the cap flips the
/// rest as further batches: only there does a player choose before seeing every
/// coin of the instruction.
const MAX_BATCH_COINS: usize = 2_000;

/// The run's fixed context, borrowed from the resolving ability or the parked frame.
struct FlipRun<'a> {
    source_id: ObjectId,
    controller: PlayerId,
    flipper: PlayerId,
    /// CR 705.2: whether the flips are won and lost or only show a face. A coin of a
    /// face-only run is `Won` for heads and `Lost` for tails: that names its branch, and
    /// [`FlipRun::reading`] alone says whether anyone won or lost the flip. Absent when an
    /// older build parked the run.
    call: Option<CoinFlipCall>,
    chain_root_targets: &'a [TargetRef],
    win_effect: Option<&'a ResolvedAbility>,
    lose_effect: Option<&'a ResolvedAbility>,
    /// CR 608.2c: incoming pinned references and chosen players, retained
    /// across a Krark's Thumb suspension.
    branch_context: &'a FlipBranchContext,
    trigger_context: &'a Option<ResolvingTriggerContext>,
}

impl FlipRun<'_> {
    /// CR 608.2c + CR 400.7e: the frame that holds the run's position `kind` while a
    /// player keeps coins, or while a branch above it finishes. The branches are cloned
    /// here, so each later one still starts from its pristine binding.
    ///
    /// Fresh coin-keep, pre-roll replacement-ordering, and post-roll die suspensions
    /// retain their owning scope, including explicit emptiness; legacy missing scope
    /// is not reconstructed. Continuation die-result handoff follows
    /// [`crate::game::effects::drain_pending_continuation`].
    fn frame(&self, kind: PendingCoinFlipKind) -> PendingCoinFlip {
        PendingCoinFlip {
            source_id: self.source_id,
            controller: self.controller,
            flipper: self.flipper,
            win_effect: self.win_effect.map(|d| Box::new(d.clone())),
            lose_effect: self.lose_effect.map(|d| Box::new(d.clone())),
            kind,
            chain_root_targets: self.chain_root_targets.to_vec(),
            branch_context: self.branch_context.clone(),
            trigger_context: self.trigger_context.clone(),
        }
    }

    /// CR 614.1a + CR 705.1: ask the flipper to keep one coin of each set, with every
    /// coin on the table, and park the run at `kind`, its position once they have.
    fn ask_keep(
        &self,
        state: &mut GameState,
        sets: Vec<Vec<CoinFlipResult>>,
        kind: PendingCoinFlipKind,
    ) -> Result<FlipRunStep, EffectError> {
        state
            .install_direct_choice_frame(
                ResolutionFrame::CoinFlip(self.frame(kind)),
                WaitingFor::CoinFlipKeepChoice {
                    player: self.flipper,
                    sets,
                    call: self.call,
                },
            )
            .map_err(|error| EffectError::InvalidParam(error.to_string()))?;
        Ok(FlipRunStep::Pending(ResolutionProgress::Waiting))
    }

    /// CR 705.2 + CR 705.3: what a kept coin says about winning and losing. `indicated` is
    /// the result its set was given.
    fn reading(
        &self,
        coin: CoinFlipResult,
        indicated: Option<CoinFlipResult>,
    ) -> Option<CoinFlipReading> {
        self.call
            .map(|call| CoinFlipReading::from_outcome(call, coin == CoinFlipResult::Won, indicated))
    }

    /// CR 705.1 + CR 614.6: publish the kept coin of each flip, in flip order. **The
    /// only `CoinFlipped` emitter of a coin-flip run**: one event per flip that
    /// happened, for the player who flipped (CR 705.2), never one for an ignored or a
    /// prevented flip.
    ///
    /// The flips of one batch happened together, before any instruction that depends
    /// on their results, so they are all published before the first branch runs.
    ///
    /// CR 608.2c: they also enter the resolution's ledger, for later instructions that
    /// count them ([`QuantityRef::CoinFlipCount`]). A run an older build parked without a
    /// `call` has no reading to add, and no instruction of its time counts flips.
    fn publish(
        &self,
        state: &mut GameState,
        kept: &[CoinFlipResult],
        set: FlipSet,
        events: &mut Vec<GameEvent>,
    ) {
        state.coin_flips_this_resolution.extend(
            kept.iter()
                .filter_map(|&coin| self.reading(coin, set.indicated())),
        );
        events.extend(kept.iter().map(|&coin| GameEvent::CoinFlipped {
            player_id: self.flipper,
            won: coin == CoinFlipResult::Won,
            reading: self.reading(coin, set.indicated()),
        }));
    }

    /// CR 705.2: record `coin` for the flipper (not the source's controller), so a
    /// `WhileCondition` loop gate ("if you lose the flip, repeat this process") reads the
    /// flip followed last. Overwrite-on-produce, mirroring reveal tracking: a face-only
    /// coin without an indicated win was neither won nor lost and clears the result, so
    /// the gate cannot read a stale one.
    fn record(&self, state: &mut GameState, coin: CoinFlipResult, set: FlipSet) {
        let reading = self.reading(coin, set.indicated());
        crate::game::ledger::record_resolution_coin_flip(
            state,
            flip_result(coin == CoinFlipResult::Won, reading).map(|result| ResolutionCoinFlip {
                flipper: self.flipper,
                result,
            }),
        );
    }

    /// CR 705.2: record `result`, then run its won or lost branch in the source
    /// controller's context (CR 608.2c: the controller follows the spell or ability's
    /// instructions).
    fn follow_flip(
        &self,
        state: &mut GameState,
        result: CoinFlipResult,
        set: FlipSet,
        events: &mut Vec<GameEvent>,
    ) -> Result<ResolutionProgress, EffectError> {
        self.record(state, result, set);
        self.run_branch(state, result, events)
    }

    fn branch(&self, result: CoinFlipResult) -> Option<&ResolvedAbility> {
        match result {
            CoinFlipResult::Won => self.win_effect,
            CoinFlipResult::Lost => self.lose_effect,
        }
    }

    fn run_branch(
        &self,
        state: &mut GameState,
        result: CoinFlipResult,
        events: &mut Vec<GameEvent>,
    ) -> Result<ResolutionProgress, EffectError> {
        self.follow(state, self.branch(result), events)
    }

    fn follow(
        &self,
        state: &mut GameState,
        branch: Option<&ResolvedAbility>,
        events: &mut Vec<GameEvent>,
    ) -> Result<ResolutionProgress, EffectError> {
        run_flip_branch(
            state,
            branch,
            self.chain_root_targets,
            self.branch_context,
            events,
        )
    }

    /// The single instruction that pays the won coins among `kept`, if there is any win and
    /// the run rewards its wins together. A run that also has a branch for lost flips
    /// follows its branches in flip order.
    fn reward_for_kept(&self, kept: &[CoinFlipResult]) -> Option<ResolvedAbility> {
        let wins = kept
            .iter()
            .filter(|&&result| result == CoinFlipResult::Won)
            .count();
        if wins == 0 || self.lose_effect.is_some() {
            return None;
        }
        reward_for_wins(self.win_effect?, wins)
    }

    /// CR 608.2c: follow one branch (`follow`) of a run that owes `owed` afterwards.
    ///
    /// The owed position is installed before the branch, so a branch that pauses leaves it
    /// beneath its entire child stack (the die-roll precedent, `roll_die::resume_after_ignore`)
    /// and [`drain_active_coin_flip`] continues the run once that work is done. A branch that
    /// completes takes it off again and the caller goes on in place.
    ///
    /// Judged by the branch's own progress, not by `waiting_for`: work a branch left queued
    /// (CR 608.2g: or a spell it is still casting) also comes before the next flip's branch.
    fn follow_above(
        &self,
        state: &mut GameState,
        owed: PendingCoinFlipKind,
        next: FlipRunStep,
        events: &mut Vec<GameEvent>,
        follow: impl FnOnce(
            &Self,
            &mut GameState,
            &mut Vec<GameEvent>,
        ) -> Result<ResolutionProgress, EffectError>,
    ) -> Result<FlipRunStep, EffectError> {
        state
            .resolve_and_apply_frame_transition(ResolvedFrameTransition::Push {
                frame: ResolutionFrame::CoinFlip(self.frame(owed)),
            })
            .map_err(|error| {
                EffectError::InvalidParam(format!("coin-flip frame pre-install: {error}"))
            })?;
        match follow(self, state, events) {
            Ok(ResolutionProgress::Complete) => {
                state.take_active_coin_flip_frame().map_err(|error| {
                    EffectError::InvalidParam(format!("coin-flip frame pop: {error}"))
                })?;
                Ok(next)
            }
            Ok(progress @ (ResolutionProgress::Queued | ResolutionProgress::Waiting)) => {
                Ok(FlipRunStep::Pending(progress))
            }
            Err(error) => {
                // An erroring branch leaves no coin owner behind it.
                if state.active_coin_flip_frame().is_some() {
                    state.take_active_coin_flip_frame().map_err(|pop| {
                        EffectError::InvalidParam(format!("coin-flip frame pop: {pop}"))
                    })?;
                }
                Err(error)
            }
        }
    }
}

impl<'a> FlipRun<'a> {
    /// The fixed context of the run parked in `pending`, whose flips are read as `call`.
    fn parked(pending: &'a PendingCoinFlip, call: Option<CoinFlipCall>) -> Self {
        FlipRun {
            source_id: pending.source_id,
            controller: pending.controller,
            flipper: pending.flipper,
            call,
            chain_root_targets: &pending.chain_root_targets,
            win_effect: pending.win_effect.as_deref(),
            lose_effect: pending.lose_effect.as_deref(),
            branch_context: &pending.branch_context,
            trigger_context: &pending.trigger_context,
        }
    }
}

/// CR 608.2c: how the run decides that its instructions have all been followed, so it
/// can report `EffectResolved`.
enum RunCompletionTest {
    /// The pre-merge single-flip contract: the flip's branch left `waiting_for` exactly as it
    /// was before the flip. Used only by a fresh single flip.
    WaitingForUnchanged(Box<WaitingFor>),
    /// No interactive resolution choice is pending (`waits_for_resolution_choice`).
    NoResolutionChoicePending,
}

/// CR 705.2 + CR 608.2c: whether an `Exactly` run's per-flip branch is the "for each flip
/// you win" quantity expansion of one instruction ("Flip three coins. For each flip you win,
/// ...") or one flip's conditional result ("Flip a coin. If you win the flip, ..."). Decided
/// once for the run; an `UntilLoss` run's rewards are always the former.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlipBranchGrouping {
    /// One flip: its branch is the run's last instruction, so nothing is owed after it.
    Single,
    /// The branches share the counted-repeat fence, and each is followed above the
    /// position the run still owes.
    CountedRepeat,
}

/// What the run does next.
enum FlipRunStep {
    /// Go on from this position: flip the coins it owes, or follow what it owes first.
    Flip(PendingCoinFlipKind),
    /// CR 608.2c: follow the branch of each kept, already published coin in flip order,
    /// then flip the `remaining` coins.
    Settle {
        kept: Vec<CoinFlipResult>,
        remaining: u32,
    },
    /// CR 705.2 + CR 608.2c: an until-loss run was lost; follow the lose branch, then pay
    /// `owed_wins` rewards.
    Lost { owed_wins: u32 },
    /// CR 608.2c + CR 705.2: pay the `owed_wins` rewards of a finished until-loss run.
    Reward { owed_wins: u32 },
    /// Every instruction of the run was followed.
    Finished,
    /// The run waits: for a keep choice, or for work a branch left above its frame.
    Pending(ResolutionProgress),
}

/// CR 705.1 + CR 705.2: what the kept coin of an until-loss flip leads to. A won flip is only
/// counted; its reward is owed until the loss (CR 608.2c: the reward instruction follows the
/// flipping instruction).
fn after_until_loss_flip(
    state: &mut GameState,
    run: &FlipRun<'_>,
    result: CoinFlipResult,
    set: FlipSet,
    wins_so_far: u32,
) -> FlipRunStep {
    match result {
        CoinFlipResult::Won => {
            run.record(state, result, set);
            FlipRunStep::Flip(PendingCoinFlipKind::UntilLoss {
                wins_so_far: wins_so_far + 1,
            })
        }
        CoinFlipResult::Lost => FlipRunStep::Lost {
            owed_wins: wins_so_far,
        },
    }
}

/// The single coin of a set that leaves nothing to choose.
fn only_coin(coins: &[CoinFlipResult]) -> Option<CoinFlipResult> {
    match coins {
        [coin] => Some(*coin),
        _ => None,
    }
}

/// CR 705.1 + CR 705.2 + CR 614.1a + CR 614.6 + CR 608.2c: drive a coin-flip run from
/// `step` until it completes or waits.
///
/// An `Exactly` run flips every coin of the instruction, then asks for one coin of each set
/// if any set has more than one, then publishes the kept coins, then follows their branches
/// in order. An `UntilLoss` run does the same one flip at a time, because whether there is a
/// next flip depends on the coin kept from this one. A prevented flip never happened
/// (CR 614.6): it adds no set, and an `UntilLoss` run flips again without counting it.
///
/// **The only `EffectResolved` emitter for a coin-flip run**, reported once `test` passes.
fn drive_flip_run(
    state: &mut GameState,
    run: &FlipRun<'_>,
    mut step: FlipRunStep,
    mut set: FlipSet,
    grouping: FlipBranchGrouping,
    test: &RunCompletionTest,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionProgress, EffectError> {
    loop {
        step = match step {
            FlipRunStep::Flip(PendingCoinFlipKind::Exactly { remaining: 0 }) => {
                FlipRunStep::Finished
            }
            FlipRunStep::Flip(PendingCoinFlipKind::Exactly { remaining }) => {
                let Some(batch) = flip_batch(state, run.flipper, remaining, &mut set, events)
                else {
                    return Ok(ResolutionProgress::Waiting);
                };
                let FlipBatch { sets, remaining } = batch;
                match sets
                    .iter()
                    .map(|coins| only_coin(coins))
                    .collect::<Option<Vec<_>>>()
                {
                    Some(kept) => {
                        run.publish(state, &kept, set, events);
                        FlipRunStep::Settle { kept, remaining }
                    }
                    None => {
                        run.ask_keep(state, sets, PendingCoinFlipKind::Exactly { remaining })?
                    }
                }
            }
            // The cap is checked before every flip, including the first after a resume.
            FlipRunStep::Flip(PendingCoinFlipKind::UntilLoss { wins_so_far })
                if wins_so_far >= MAX_FLIPS =>
            {
                FlipRunStep::Reward {
                    owed_wins: wins_so_far,
                }
            }
            FlipRunStep::Flip(PendingCoinFlipKind::UntilLoss { wins_so_far }) => {
                // CR 608.2c: "flip a coin until you lose a flip" checks the kept
                // result before the next flip, so each flip starts a new set.
                set = FlipSet::Unstarted;
                match flip_through_replacement(state, run.flipper, &mut set, events) {
                    FlipOutcome::Flipped(coins) => match only_coin(&coins) {
                        Some(result) => {
                            run.publish(state, &[result], set, events);
                            after_until_loss_flip(state, run, result, set, wins_so_far)
                        }
                        None => run.ask_keep(
                            state,
                            vec![coins],
                            PendingCoinFlipKind::UntilLoss { wins_so_far },
                        )?,
                    },
                    FlipOutcome::Prevented => {
                        FlipRunStep::Flip(PendingCoinFlipKind::UntilLoss { wins_so_far })
                    }
                    FlipOutcome::AwaitingOrder => return Ok(ResolutionProgress::Waiting),
                }
            }
            FlipRunStep::Flip(PendingCoinFlipKind::Settling {
                kept, remaining, ..
            }) => FlipRunStep::Settle { kept, remaining },
            FlipRunStep::Flip(PendingCoinFlipKind::Rewards { owed_wins }) => {
                FlipRunStep::Reward { owed_wins }
            }
            FlipRunStep::Settle { kept, remaining } => match kept.split_first() {
                None => FlipRunStep::Flip(PendingCoinFlipKind::Exactly { remaining }),
                Some((&result, rest)) => match (grouping, run.reward_for_kept(&kept)) {
                    // CR 608.2c: one instruction pays every win. The flip followed last is
                    // the last one of the batch.
                    (FlipBranchGrouping::CountedRepeat, Some(reward)) => {
                        run.record(state, *rest.last().unwrap_or(&result), set);
                        let owed = PendingCoinFlipKind::Settling {
                            kept: Vec::new(),
                            remaining,
                            indicated: set.indicated(),
                            call: run.call,
                        };
                        let next = FlipRunStep::Settle {
                            kept: Vec::new(),
                            remaining,
                        };
                        run.follow_above(state, owed, next, events, |run, state, events| {
                            run.follow(state, Some(&reward), events)
                        })?
                    }
                    (FlipBranchGrouping::Single, _) => {
                        run.follow_flip(state, result, set, events)?;
                        FlipRunStep::Settle {
                            kept: rest.to_vec(),
                            remaining,
                        }
                    }
                    // Nothing to follow, so nothing can wait above the run.
                    (FlipBranchGrouping::CountedRepeat, None) if run.branch(result).is_none() => {
                        run.record(state, result, set);
                        FlipRunStep::Settle {
                            kept: rest.to_vec(),
                            remaining,
                        }
                    }
                    // CR 608.2c: the branches of a multi-flip run are one instruction
                    // expanded by a count, so they share the counted-repeat fence.
                    (FlipBranchGrouping::CountedRepeat, None) => {
                        let owed = PendingCoinFlipKind::Settling {
                            kept: rest.to_vec(),
                            remaining,
                            indicated: set.indicated(),
                            call: run.call,
                        };
                        let next = FlipRunStep::Settle {
                            kept: rest.to_vec(),
                            remaining,
                        };
                        run.follow_above(state, owed, next, events, |run, state, events| {
                            super::within_counted_repeat_iteration(state, |state| {
                                run.follow_flip(state, result, set, events)
                            })
                        })?
                    }
                },
            },
            FlipRunStep::Lost { owed_wins } if run.lose_effect.is_none() => {
                run.record(state, CoinFlipResult::Lost, set);
                FlipRunStep::Reward { owed_wins }
            }
            FlipRunStep::Lost { owed_wins } => run.follow_above(
                state,
                PendingCoinFlipKind::Rewards { owed_wins },
                FlipRunStep::Reward { owed_wins },
                events,
                |run, state, events| run.follow_flip(state, CoinFlipResult::Lost, set, events),
            )?,
            FlipRunStep::Reward { owed_wins } if owed_wins == 0 || run.win_effect.is_none() => {
                FlipRunStep::Finished
            }
            // CR 608.2c + CR 705.2: "for each flip you won" is one instruction. Its count is
            // the number of wins where that can be said in one go; otherwise it is expanded
            // by that count, and every reward shares the counted-repeat fence.
            FlipRunStep::Reward { owed_wins } => {
                let together = run
                    .win_effect
                    .and_then(|won| reward_for_wins(won, owed_wins as usize));
                let owed_wins = if together.is_some() { 0 } else { owed_wins - 1 };
                run.follow_above(
                    state,
                    PendingCoinFlipKind::Rewards { owed_wins },
                    FlipRunStep::Reward { owed_wins },
                    events,
                    |run, state, events| match &together {
                        Some(reward) => run.follow(state, Some(reward), events),
                        None => super::within_counted_repeat_iteration(state, |state| {
                            run.run_branch(state, CoinFlipResult::Won, events)
                        }),
                    },
                )?
            }
            FlipRunStep::Pending(progress) => return Ok(progress),
            FlipRunStep::Finished => {
                let choice_pending = super::waits_for_resolution_choice(&state.waiting_for);
                // CR 608.2c: a single flip owns no frame, so its paused branch is told
                // apart here; the run owes nothing after it.
                let followed_every_instruction = match test {
                    RunCompletionTest::WaitingForUnchanged(prior) => state.waiting_for == **prior,
                    RunCompletionTest::NoResolutionChoicePending => !choice_pending,
                };
                if followed_every_instruction {
                    events.push(GameEvent::EffectResolved {
                        kind: EffectKind::FlipCoins,
                        source_id: run.source_id,
                        subject: None,
                    });
                }
                return Ok(if choice_pending {
                    ResolutionProgress::Waiting
                } else {
                    ResolutionProgress::Complete
                });
            }
        };
    }
}

/// CR 705: Flip coins and execute the win/lose branches.
///
/// The one dispatch target for every coin-flip effect: [`Effect::FlipCoins`] carries the
/// [`CoinFlipRun`] plus its branches and flipper.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::FlipCoins {
        flips,
        win_effect,
        lose_effect,
        flipper,
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam("FlipCoins".to_string()));
    };

    let branches = ability.coin_branches.as_deref();
    if win_effect.is_some() != branches.is_some_and(|branches| branches.won.is_some())
        || lose_effect.is_some() != branches.is_some_and(|branches| branches.lost.is_some())
        || (win_effect.is_none() && lose_effect.is_none() && branches.is_some())
    {
        return Err(EffectError::MissingParam(
            "resolved coin branches".to_string(),
        ));
    }

    // CR 608.2c: a later "for each flip you win" counts this instruction's flips.
    state.coin_flips_this_resolution.clear();

    // CR 705.2: "only the player who flips a coin wins or loses the flip." The
    // `flipper` names that player ("that player flips a coin" → the triggering
    // player, Mirrored Depths / Planar Chaos); the bare "flip a coin" defaults
    // to the controller. The flipper drives the RNG, the recorded `CoinFlipped`,
    // and the win/lose branch — the branch still runs in the SOURCE controller's
    // context (CR 608.2c: the controller follows the spell/ability's
    // instructions), so e.g. Mirrored Depths' controller is the one who counters
    // the spell on a lost flip. "each player flips a coin" is NOT this case — it
    // rides the surrounding `player_scope` iteration, which rebinds
    // `ability.controller` per player, so a `Controller` flipper there flips once
    // per player (CR 101.4 APNAP).
    // CR 608.2b: a declared player whose target was illegal flips no coin.
    let Some(flipper) = super::resolve_player_for_context_ref(state, ability, flipper) else {
        return Ok(());
    };

    // CR 107.1b + CR 608.2h: the flip count is resolved once, in the ability's
    // context, when the run starts; a negative result becomes zero.
    let (kind, call, grouping) = match flips {
        CoinFlipRun::Exactly { count, call } => {
            let remaining = resolve_quantity_with_targets(state, count, ability).max(0) as u32;
            let grouping = if remaining > 1 {
                FlipBranchGrouping::CountedRepeat
            } else {
                FlipBranchGrouping::Single
            };
            (PendingCoinFlipKind::Exactly { remaining }, *call, grouping)
        }
        CoinFlipRun::UntilLoss => (
            PendingCoinFlipKind::UntilLoss { wins_so_far: 0 },
            CoinFlipCall::Called,
            FlipBranchGrouping::CountedRepeat,
        ),
    };

    // CR 608.2c: a single flip reports `EffectResolved` once its branch has left
    // `waiting_for` as it was before the flip; every other run, once no interactive
    // resolution choice is pending.
    let test = if flips.is_single_flip() {
        RunCompletionTest::WaitingForUnchanged(Box::new(state.waiting_for.clone()))
    } else {
        RunCompletionTest::NoResolutionChoicePending
    };

    // CR 608.2c: every flip's branch inherits this resolution's chosen players and
    // completed-empty result, inline or across a Krark's Thumb suspension.
    let branch_context = FlipBranchContext::from_ability(ability, state);

    // CR 608.2c + CR 400.7e: fresh absence is owned emptiness; resumed absence is
    // legacy authority and must not be recaptured.
    let trigger_context =
        Some(
            ResolvingTriggerContext::capture(state).unwrap_or_else(|| ResolvingTriggerContext {
                event: None,
                events: Vec::new(),
                match_count: None,
                damage_total: None,
                die_result: None,
            }),
        );

    let run = FlipRun {
        source_id: ability.source_id,
        controller: ability.controller,
        flipper,
        call: Some(call),
        chain_root_targets: &ability.context.chain_root_targets,
        win_effect: branches.and_then(|branches| branches.won.as_ref()),
        lose_effect: branches.and_then(|branches| branches.lost.as_ref()),
        branch_context: &branch_context,
        trigger_context: &trigger_context,
    };
    // The dispatcher reads the run's progress off the resolution stack and
    // `waiting_for` (`LegacyEffectBoundary::classify`).
    drive_flip_run(
        state,
        &run,
        FlipRunStep::Flip(kind),
        FlipSet::Unstarted,
        grouping,
        &test,
        events,
    )?;
    Ok(())
}

/// CR 705.1 + CR 614.1a: resume a coin-flip run after the flipper keeps one coin of each
/// set on the table: `kept[i]` is the coin kept from set `i`, and `call` how the prompt said
/// the flips are read (CR 705.2).
///
/// Publishes exactly one `CoinFlipped` per kept coin (the ignored flips never happen,
/// CR 614.6), follows their branches, then continues the run from the parked position. It
/// may wait again, for another keep choice or beneath a paused branch.
///
/// Returns `Ok(Some(wf))` when the run waits for another player choice, `Ok(None)` when it
/// completed or left queued work; the caller then drains the resolution back to Priority,
/// which continues a run still parked beneath such work ([`drain_active_coin_flip`]).
///
/// On entry the answered `CoinFlipKeepChoice` is cleared to a neutral
/// `Priority { controller }` so any new resolution-choice `WaitingFor` is an
/// unambiguous re-suspension (`super::waits_for_resolution_choice`), even when a
/// re-suspended flip's results coincide with the one just resolved.
pub fn resume_after_keep(
    state: &mut GameState,
    pending: PendingCoinFlip,
    call: Option<CoinFlipCall>,
    kept: Vec<CoinFlipResult>,
    events: &mut Vec<GameEvent>,
) -> Result<Option<WaitingFor>, EffectError> {
    let run = FlipRun::parked(&pending, call);
    // CR 705.3: a set that asked for a keep choice had no indicated result.
    let set = FlipSet::Underway { fixed: None };
    let (step, grouping) = match &pending.kind {
        // A single set with nothing left to flip is a single flip, or the last pair of a
        // run saved before batches existed: either way the last branch of the run.
        PendingCoinFlipKind::Exactly { remaining } => (
            FlipRunStep::Settle {
                kept: kept.clone(),
                remaining: *remaining,
            },
            if kept.len() > 1 || *remaining > 0 {
                FlipBranchGrouping::CountedRepeat
            } else {
                FlipBranchGrouping::Single
            },
        ),
        PendingCoinFlipKind::UntilLoss { wins_so_far } => {
            let result = only_coin(&kept).ok_or_else(|| {
                EffectError::InvalidParam("an until-loss flip keeps exactly one coin".to_string())
            })?;
            (
                after_until_loss_flip(state, &run, result, set, *wins_so_far),
                FlipBranchGrouping::CountedRepeat,
            )
        }
        PendingCoinFlipKind::Settling { .. } | PendingCoinFlipKind::Rewards { .. } => {
            return Err(EffectError::InvalidParam(
                "a coin-flip run beneath a paused branch owns no keep choice".to_string(),
            ));
        }
    };

    // CR 705.1 + CR 614.1a + CR 705.2: the surviving flips are recorded for the
    // flipper (the player who flipped), not necessarily the source's controller
    // (Mirrored Depths / Planar Chaos, "that player flips a coin").
    run.publish(state, &kept, set, events);
    // CR 705.3: the kept flips happened, so the flipper's "first time … each turn"
    // window is spent. Already recorded when their set began; idempotent here so a
    // state saved before the per-turn record existed resumes with it spent.
    crate::game::ledger::record_coin_flip_set_begun(state, pending.flipper);

    // Clear the resolving keep choice so a re-suspension is unambiguous.
    state.set_waiting_for(WaitingFor::Priority {
        player: pending.controller,
    });

    // CR 608.2c: every resumed path completes once no interactive resolution choice is pending.
    let test = RunCompletionTest::NoResolutionChoicePending;
    Ok(
        match drive_flip_run(state, &run, step, set, grouping, &test, events)? {
            ResolutionProgress::Waiting => Some(state.waiting_for.clone()),
            ResolutionProgress::Complete | ResolutionProgress::Queued => None,
        },
    )
}

/// CR 608.2c: whether the stack top is a coin-flip run whose branch paused above it and has
/// finished, so a priority-time drain may continue it. A run still at a keep prompt stays
/// parked for `GameAction::SelectCoinFlips`, the only thing that knows the kept coins.
///
/// CR 614.12a: nor may it go on while the branch's token has made its "as this enters"
/// choice but is still owed its entry.
/// `engine_replacement::resume_pending_liminal_token_entry` makes that entry later in the
/// same boundary pass and then resumes the exposed frames.
pub(crate) fn active_coin_flip_is_resumable(state: &GameState) -> bool {
    state.pending_liminal_entry_resume.is_none()
        && state
            .active_coin_flip_frame()
            .is_some_and(|pending| pending.kind.follows_a_branch())
}

/// CR 800.4a: whether the open keep choice belongs to a run whose controller left. The
/// ability that flips ceased to exist with them, whoever flips for it (Planar Chaos, "that
/// player flips a coin").
pub(crate) fn keep_choice_is_orphaned(state: &GameState, leaving: &HashSet<PlayerId>) -> bool {
    matches!(state.waiting_for, WaitingFor::CoinFlipKeepChoice { .. })
        && state
            .active_coin_flip_frame()
            .is_some_and(|pending| leaving.contains(&pending.controller))
}

/// CR 800.4a: drop the coin-flip runs on top of the resolution stack that a departure
/// ended: a run whose controller left, with the instructions that player still owed after
/// it, and a run whose flipper left before keeping a coin: nobody else can win or lose
/// that flip (CR 705.2). A surviving controller's instructions after the run stay.
/// Returns whether a run ended.
pub(crate) fn abandon_runs_of_departed(state: &mut GameState, leaving: &HashSet<PlayerId>) -> bool {
    let mut ended = false;
    while state.active_coin_flip_frame().is_some_and(|pending| {
        leaving.contains(&pending.controller)
            || (!pending.kind.follows_a_branch() && leaving.contains(&pending.flipper))
    }) {
        ended = true;
        let _ = state.take_active_coin_flip_frame();
        if state
            .active_ability_continuation()
            .is_some_and(|pending| leaving.contains(&pending.chain.controller))
        {
            let _ = state.clear_active_ability_continuation();
        }
    }
    ended
}

/// CR 608.2c: continue a coin-flip run once the branch that paused above it has finished:
/// follow the branches of the coins already kept, flip what is still owed, pay the rewards
/// still owed, and only then run the instructions after the run.
///
/// Mirrors `roll_die::drain_active_die_roll`, including its scope rules: the frame's own
/// trigger context is replayed (legacy absence is not reconstructed), and a die value a
/// branch published passes through, while an error restores the entry value.
pub(crate) fn drain_active_coin_flip(state: &mut GameState, events: &mut Vec<GameEvent>) {
    if !active_coin_flip_is_resumable(state) {
        return;
    }
    let Ok(Some(pending)) = state.take_active_coin_flip_frame() else {
        return;
    };
    // CR 800.4a: the controller left while another player answered inside the branch. The
    // ability ceased to exist, so nothing else of the run happens.
    if !crate::game::players::is_alive(state, pending.controller) {
        if state
            .active_ability_continuation()
            .is_some_and(|after| after.chain.controller == pending.controller)
        {
            let _ = state.clear_active_ability_continuation();
        }
        super::resume_resolution_frames(state, events);
        return;
    }
    // CR 705.3: the flips a split run still owes belong to the set underway and are read
    // like it. A run that only owes rewards flips and records nothing more.
    let (set, call) = match &pending.kind {
        PendingCoinFlipKind::Settling {
            indicated, call, ..
        } => (FlipSet::Underway { fixed: *indicated }, *call),
        PendingCoinFlipKind::Rewards { .. }
        | PendingCoinFlipKind::Exactly { .. }
        | PendingCoinFlipKind::UntilLoss { .. } => (FlipSet::Unstarted, None),
    };

    let entry_die = state.die_result_this_resolution;
    let entry_publication = state.die_result_publication;
    let trigger_snapshot = pending
        .trigger_context
        .as_ref()
        .map(|context| crate::game::triggers::push_resolving_trigger_context(state, context));
    match drive_flip_run(
        state,
        &FlipRun::parked(&pending, call),
        FlipRunStep::Flip(pending.kind.clone()),
        set,
        FlipBranchGrouping::CountedRepeat,
        &RunCompletionTest::NoResolutionChoicePending,
        events,
    ) {
        Ok(ResolutionProgress::Waiting) => {}
        Ok(ResolutionProgress::Complete | ResolutionProgress::Queued) => {
            super::drain_pending_continuation(state, events);
            super::resume_resolution_frames(state, events);
        }
        Err(_) => {
            state.die_result_this_resolution = entry_die;
            state.die_result_publication = entry_publication;
        }
    }
    let exit_die = state.die_result_this_resolution;
    if let Some(snapshot) = trigger_snapshot {
        crate::game::triggers::restore_trigger_event_context(state, snapshot);
    }
    state.die_result_this_resolution = exit_die;
}

#[cfg(test)]
fn bound_coin(
    effect: Effect,
    targets: Vec<TargetRef>,
    source_id: ObjectId,
    controller: PlayerId,
) -> ResolvedAbility {
    crate::game::ability_utils::build_resolved_from_def_with_targets(
        &AbilityDefinition::new(crate::types::ability::AbilityKind::Spell, effect),
        source_id,
        controller,
        targets,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{AbilityDefinition, AbilityKind, QuantityExpr};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    #[test]
    fn flip_coin_emits_event() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: None,
                lose_effect: None,
                flipper: crate::types::ability::TargetFilter::Controller,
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
            .any(|e| matches!(e, GameEvent::CoinFlipped { .. })));
    }

    #[test]
    fn flip_coin_with_branches_resolves_one() {
        let mut state = GameState::new_two_player(42);

        let win_effect = Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: crate::types::ability::TargetFilter::Controller,
            },
        ));
        let lose_effect = Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 3 },
                target: None,
            },
        ));

        let ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(win_effect),
                lose_effect: Some(lose_effect),
                flipper: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let initial_life = state.players[0].life;
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Exactly one branch should have fired — life changed
        let new_life = state.players[0].life;
        assert_ne!(new_life, initial_life, "One branch should have fired");
        // Either gained 5 (won) or lost 3 (lost)
        assert!(
            new_life == initial_life + 5 || new_life == initial_life - 3,
            "Expected +5 or -3, got {}",
            new_life - initial_life
        );
    }

    #[test]
    fn flip_coin_until_lose_emits_multiple_events() {
        let mut state = GameState::new_two_player(42);
        // Add cards to library to draw from
        for i in 0..10 {
            crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                crate::types::zones::Zone::Library,
            );
        }

        let ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::UntilLoss,
                win_effect: Some(Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                ))),
                lose_effect: None,
                flipper: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());

        // Must have at least one CoinFlipped event (the losing flip)
        let flip_count = events
            .iter()
            .filter(|e| matches!(e, GameEvent::CoinFlipped { .. }))
            .count();
        assert!(flip_count >= 1);

        // The last CoinFlipped should be a loss
        let last_flip = events
            .iter()
            .rev()
            .find(|e| matches!(e, GameEvent::CoinFlipped { .. }));
        assert!(matches!(
            last_flip,
            Some(GameEvent::CoinFlipped { won: false, .. })
        ));
    }

    #[test]
    fn flip_coins_emits_n_coin_flip_events() {
        // CR 705.1: FlipCoins with count=5 emits exactly 5 CoinFlipped events.
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 5 },
                    call: CoinFlipCall::Called,
                },
                win_effect: None,
                lose_effect: None,
                flipper: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let flip_count = events
            .iter()
            .filter(|e| matches!(e, GameEvent::CoinFlipped { .. }))
            .count();
        assert_eq!(flip_count, 5);
    }

    #[test]
    fn flip_coins_zero_count_is_noop() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 0 },
                    call: CoinFlipCall::Called,
                },
                win_effect: None,
                lose_effect: None,
                flipper: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let flip_count = events
            .iter()
            .filter(|e| matches!(e, GameEvent::CoinFlipped { .. }))
            .count();
        assert_eq!(flip_count, 0);
    }

    #[test]
    fn flip_coins_runs_win_effect_per_heads() {
        // CR 705.2: `win_effect` fires once per heads. With a deterministic
        // seed and 4 coins, the exact heads count is stable; assert that the
        // win_effect ran exactly that many times.
        let mut state = GameState::new_two_player(42);
        let initial_life = state.players[0].life;

        let win_effect = Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: crate::types::ability::TargetFilter::Controller,
            },
        ));

        let ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 4 },
                    call: CoinFlipCall::Called,
                },
                win_effect: Some(win_effect),
                lose_effect: None,
                flipper: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let heads = events
            .iter()
            .filter(|e| matches!(e, GameEvent::CoinFlipped { won: true, .. }))
            .count() as i32;
        assert_eq!(state.players[0].life - initial_life, heads);
    }

    #[test]
    fn flip_coins_continues_after_token_branch_returns_priority() {
        let mut state = GameState::new_two_player(42);
        let win_effect = Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Coin Token".to_string(),
                power: crate::types::ability::PtValue::Fixed(1),
                toughness: crate::types::ability::PtValue::Fixed(1),
                types: vec!["Creature".to_string()],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: crate::types::ability::TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
        ));
        let ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 8 },
                    call: CoinFlipCall::Called,
                },
                win_effect: Some(win_effect),
                lose_effect: None,
                flipper: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::CoinFlipped { .. }))
                .count(),
            8,
            "a token branch returns priority but must not stop the flip loop"
        );
    }

    // --- Issue #432: Ral, Monsoon Mage coin-flip transform ---------------------
    //
    // Ral's trigger is a single-flip `FlipCoins { win_effect, lose_effect }` carried on an
    // `AbilityDefinition` whose own `sub_ability` is the return-transformed
    // `ChangeZone` gated by `IfYouDo`. `win_effect` is an OPTIONAL
    // `ChangeZone(Exile, SelfRef)` ("you may exile Ral"). The handler used to
    // rebuild the branch with the lossy `ResolvedAbility::new`, dropping
    // `win_effect.optional` so the player was never prompted and the
    // return-transformed chain never keyed off the exile. These tests drive the
    // genuine resolution pipeline (`build_resolved_from_def` → `resolve_ability_chain`,
    // exactly as `game/triggers.rs` + `game/stack.rs` do) and the genuine
    // `apply(DecideOptionalEffect)` pipeline, with the RNG deterministically
    // seeded for a win or a loss.

    use crate::game::ability_utils::build_resolved_from_def;
    use crate::game::effects::resolve_ability_chain;
    use crate::game::engine::apply;
    use crate::game::game_object::BackFaceData;
    use crate::game::zones::create_object;
    use crate::types::ability::{AbilityCondition, TargetFilter};
    use crate::types::actions::GameAction;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::game_state::WaitingFor;
    use crate::types::identifiers::CardId;
    use crate::types::mana::ManaCost;
    use crate::types::zones::Zone;

    /// Build Ral, Monsoon Mage as a battlefield permanent with a back face so
    /// `enter_transformed` has a face to flip to (CR 712.6d).
    fn setup_ral(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Ral, Monsoon Mage".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.set_power(Some(1));
        obj.set_toughness(Some(3));
        obj.set_copiable_base_power(Some(1));
        obj.set_copiable_base_toughness(Some(3));
        obj.back_face = Some(BackFaceData {
            is_swap_snapshot: false,
            trigger_printed_origins: Vec::new(),
            name: "Ral, Leyline Prodigy".to_string(),
            power: None,
            toughness: None,
            loyalty: Some(3),
            printed_loyalty: None,
            defense: None,
            card_types: CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Planeswalker],
                subtypes: vec!["Ral".to_string()],
            },
            mana_cost: ManaCost::default(),
            keywords: vec![],
            abilities: vec![],
            trigger_definitions: Default::default(),
            replacement_definitions: Default::default(),
            static_definitions: Default::default(),
            color: vec![],
            printed_ref: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            layout_kind: None,
            parse_warnings: vec![],
        });
        id
    }

    /// Reproduce Ral's parsed trigger `execute` `AbilityDefinition`:
    /// Single-flip `FlipCoins` whose `win_effect` is an optional self-exile, with the
    /// return-transformed `ChangeZone` as the definition's `sub_ability`,
    /// gated `IfYouDo`.
    fn ral_trigger_definition() -> AbilityDefinition {
        let win_effect = Box::new({
            let mut def = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Exile,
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
            def.optional = true;
            def
        });
        let lose_effect = Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
                damage_source: None,
                excess: None,
            },
        ));
        let return_transformed = {
            let mut def = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Battlefield,
                    target: TargetFilter::ParentTarget,
                    owner_library: false,
                    enter_transformed: true,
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
            def.condition = Some(AbilityCondition::effect_performed());
            def
        };
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(win_effect),
                lose_effect: Some(lose_effect),
                flipper: crate::types::ability::TargetFilter::Controller,
            },
        );
        def.sub_ability = Some(Box::new(return_transformed));
        def
    }

    #[test]
    fn ral_wins_flip_and_accepts_exile_returns_transformed() {
        let mut state = GameState::new_two_player(0);
        // Seed 0 → first `random_bool(0.5)` is a WIN.
        state.rng = crate::types::game_state::GameRng::seed_from_u64(0);
        let ral = setup_ral(&mut state);

        let ability = build_resolved_from_def(&ral_trigger_definition(), ral, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Win branch is `optional` → the chain must SUSPEND for the player's
        // "you may exile Ral" choice. Pre-fix, `optional` was dropped and the
        // chain ran straight through with no prompt.
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected OptionalEffectChoice, got {:?}",
            state.waiting_for
        );
        // The premature `EffectResolved` guard: while suspended, FlipCoins must
        // NOT have reported itself resolved.
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::FlipCoins,
                    ..
                }
            )),
            "FlipCoins EffectResolved fired before the optional choice was made"
        );
        assert!(state.active_optional_effect_frame().is_some());
        assert!(matches!(
            state.resolution_stack.active_predecessor(),
            Some(crate::types::resolution::ResolutionFrame::AbilityContinuation(_))
        ));

        // Accept the optional exile through the real `apply` pipeline.
        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("DecideOptionalEffect should succeed");

        // Ral was exiled, then the `IfYouDo` sub-ability returned him to the
        // battlefield transformed (CR 712.6d — back face up).
        let obj = state
            .objects
            .get(&ral)
            .expect("Ral object should still exist");
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "Ral should have returned to the battlefield"
        );
        assert!(
            obj.transformed,
            "Ral should be on his back face after returning transformed; events: {:?}",
            result.events
        );
    }

    #[test]
    fn ral_wins_flip_and_declines_exile_stays_front_face() {
        let mut state = GameState::new_two_player(0);
        state.rng = crate::types::game_state::GameRng::seed_from_u64(0);
        let ral = setup_ral(&mut state);

        let ability = build_resolved_from_def(&ral_trigger_definition(), ral, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected OptionalEffectChoice, got {:?}",
            state.waiting_for
        );

        // Decline the optional exile.
        apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("DecideOptionalEffect should succeed");

        let obj = state.objects.get(&ral).expect("Ral object should exist");
        assert_eq!(
            obj.zone,
            Zone::Battlefield,
            "Ral should remain on the battlefield when the exile is declined"
        );
        assert!(
            !obj.transformed,
            "Ral should stay on his front face when the exile is declined"
        );
    }

    #[test]
    fn ral_loses_flip_takes_one_damage() {
        let mut state = GameState::new_two_player(1);
        // Seed 1 → first `random_bool(0.5)` is a LOSS.
        state.rng = crate::types::game_state::GameRng::seed_from_u64(1);
        let ral = setup_ral(&mut state);
        let initial_life = state.players[0].life;

        let ability = build_resolved_from_def(&ral_trigger_definition(), ral, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Lose branch is non-optional → resolves inline, no suspension.
        assert!(
            !matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "lose branch should not suspend for an optional choice, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.players[0].life,
            initial_life - 1,
            "controller should take 1 damage on a lost flip"
        );
        let obj = state.objects.get(&ral).expect("Ral object should exist");
        assert_eq!(obj.zone, Zone::Battlefield, "Ral should not be exiled");
        assert!(!obj.transformed, "Ral should not transform on a loss");
    }

    #[test]
    fn krark_lose_branch_target_is_triggering_spell() {
        use crate::parser::oracle_trigger::parse_trigger_line;
        use crate::types::ability::TargetFilter;

        const KRARK_TRIGGER: &str = "Whenever you cast an instant or sorcery spell, flip a coin. \
            If you lose the flip, return that spell to its owner's hand. \
            If you win the flip, copy that spell, and you may choose new targets for the copy.";

        let trig_def = parse_trigger_line(KRARK_TRIGGER, "Krark, the Thumbless");
        let execute = trig_def.execute.as_ref().unwrap();
        let Effect::FlipCoins {
            flips, lose_effect, ..
        } = execute.effect.as_ref()
        else {
            panic!("expected FlipCoins");
        };
        assert!(flips.is_single_flip(), "Krark flips a single coin");
        let lose = lose_effect.as_ref().unwrap();
        match lose.effect.as_ref() {
            Effect::Bounce { target, .. } => {
                assert_eq!(
                    *target,
                    TargetFilter::TriggeringSource,
                    "that spell in a SpellCast trigger must bounce TriggeringSource"
                );
            }
            Effect::ChangeZone {
                target,
                destination: Zone::Hand,
                ..
            } => {
                assert_eq!(
                    *target,
                    TargetFilter::TriggeringSource,
                    "that spell in a SpellCast trigger must return TriggeringSource"
                );
            }
            other => panic!("unexpected lose effect {other:?}"),
        }
    }

    #[test]
    fn krark_isolated_flip_seed0_emits_win_and_runs_copy_branch() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::zones::create_object;
        use crate::parser::oracle_trigger::parse_trigger_line;
        use crate::types::card_type::CoreType;
        use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};
        use crate::types::identifiers::CardId;
        use crate::types::player::PlayerId;

        const KRARK_TRIGGER: &str = "Whenever you cast an instant or sorcery spell, flip a coin. \
            If you lose the flip, return that spell to its owner's hand. \
            If you win the flip, copy that spell, and you may choose new targets for the copy.";

        let trig_def = parse_trigger_line(KRARK_TRIGGER, "Krark, the Thumbless");
        let execute = trig_def.execute.as_ref().expect("Krark trigger execute");

        let mut state = GameState::new_two_player(0);
        state.rng = crate::types::game_state::GameRng::seed_from_u64(0);

        let krark_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Krark, the Thumbless".to_string(),
            Zone::Battlefield,
        );
        let spell_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Draw Spell".to_string(),
            Zone::Stack,
        );
        {
            let spell = state.objects.get_mut(&spell_id).unwrap();
            spell.card_types.core_types.push(CoreType::Instant);
        }
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(10 + i),
                PlayerId(0),
                format!("Library {i}"),
                Zone::Library,
            );
        }
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(2),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: spell_id,
            card_id: CardId(2),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        let ability = build_resolved_from_def(execute, krark_id, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let won = events
            .iter()
            .find_map(|e| match e {
                GameEvent::CoinFlipped { won, .. } => Some(*won),
                _ => None,
            })
            .expect("CoinFlipped event");
        assert!(won, "seed 0 must win the flip");

        // Win branch copies the spell — stack should now have the copy above the original.
        assert!(
            state.stack.len() >= 2,
            "win branch should copy onto stack; stack = {:?}",
            state.stack.len()
        );
        assert_eq!(
            state.objects.get(&spell_id).unwrap().zone,
            Zone::Stack,
            "win branch must not bounce the original spell"
        );
    }

    #[test]
    fn krark_isolated_flip_seed1_emits_loss_and_bounces_spell() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::zones::create_object;
        use crate::parser::oracle_trigger::parse_trigger_line;
        use crate::types::card_type::CoreType;
        use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};
        use crate::types::identifiers::CardId;
        use crate::types::player::PlayerId;

        const KRARK_TRIGGER: &str = "Whenever you cast an instant or sorcery spell, flip a coin. \
            If you lose the flip, return that spell to its owner's hand. \
            If you win the flip, copy that spell, and you may choose new targets for the copy.";

        let trig_def = parse_trigger_line(KRARK_TRIGGER, "Krark, the Thumbless");
        let execute = trig_def.execute.as_ref().expect("Krark trigger execute");

        let mut state = GameState::new_two_player(1);
        state.rng = crate::types::game_state::GameRng::seed_from_u64(1);

        let krark_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Krark, the Thumbless".to_string(),
            Zone::Battlefield,
        );
        let spell_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Draw Spell".to_string(),
            Zone::Stack,
        );
        {
            let spell = state.objects.get_mut(&spell_id).unwrap();
            spell.card_types.core_types.push(CoreType::Instant);
        }
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(2),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: spell_id,
            card_id: CardId(2),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        let ability = build_resolved_from_def(execute, krark_id, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let won = events
            .iter()
            .find_map(|e| match e {
                GameEvent::CoinFlipped { won, .. } => Some(*won),
                _ => None,
            })
            .expect("CoinFlipped event");
        assert!(!won, "seed 1 must lose the flip");
        assert_eq!(
            state.objects.get(&spell_id).unwrap().zone,
            Zone::Hand,
            "lose branch must return the spell to hand"
        );
        assert!(state.stack.is_empty(), "bounced spell must leave the stack");
    }

    // --- Issue #2940: Krark, the Thumbless win/lose flip branches ----------------

    use crate::parser::oracle_trigger::parse_trigger_line;
    use crate::types::ability::CopyRetargetPermission;

    const KRARK_TRIGGER: &str = "Whenever you cast an instant or sorcery spell, flip a coin. \
        If you lose the flip, return that spell to its owner's hand. \
        If you win the flip, copy that spell, and you may choose new targets for the copy.";

    #[test]
    fn krark_thumbless_parses_flip_branches_in_correct_slots() {
        let def = parse_trigger_line(KRARK_TRIGGER, "Krark, the Thumbless");
        let execute = def
            .execute
            .as_ref()
            .expect("Krark trigger should have execute ability");
        let Effect::FlipCoins {
            flips,
            win_effect,
            lose_effect,
            ..
        } = execute.effect.as_ref()
        else {
            panic!("expected FlipCoins execute, got {:?}", execute.effect);
        };
        assert!(flips.is_single_flip(), "Krark flips a single coin");
        let win = win_effect.as_ref().expect("win branch should be populated");
        let lose = lose_effect
            .as_ref()
            .expect("lose branch should be populated");
        assert!(
            matches!(win.effect.as_ref(), Effect::CopySpell { .. }),
            "win branch should copy the spell, got {:?}",
            win.effect
        );
        assert!(
            matches!(
                lose.effect.as_ref(),
                Effect::Bounce { .. }
                    | Effect::ChangeZone {
                        destination: Zone::Hand,
                        ..
                    }
            ),
            "lose branch should return spell to hand, got {:?}",
            lose.effect
        );
        fn copy_retarget(def: &AbilityDefinition) -> CopyRetargetPermission {
            match def.effect.as_ref() {
                Effect::CopySpell { retarget, .. } => retarget.clone(),
                _ => def
                    .sub_ability
                    .as_deref()
                    .map(copy_retarget)
                    .unwrap_or(CopyRetargetPermission::KeepOriginalTargets),
            }
        }
        assert_eq!(
            copy_retarget(win),
            CopyRetargetPermission::MayChooseNewTargets,
            "win copy should allow new targets, got {:?}",
            win.effect
        );
    }

    // --- PR #3349: subject flipper (Mirrored Depths / Planar Chaos) -----------
    //
    // CR 705.2: "only the player who flips a coin wins or loses the flip." When a
    // NON-controller casts a spell into "Whenever a player casts a spell, that
    // player flips a coin", the SUBJECT (the casting player) must flip, and the
    // recorded `CoinFlipped` and the win/lose outcome belong to that player — not
    // the enchantment/source controller. The parser binds this as
    // single-flip `FlipCoins { flipper: TriggeringPlayer }` (see imperative.rs parser tests);
    // these tests assert the runtime resolver honors it.

    /// Build the Mirrored Depths flip ability: `FlipCoins { flipper:
    /// TriggeringPlayer }` whose lose branch counters the cast spell. The flip
    /// effect's controller is P0 (the enchantment owner); a SpellCast event names
    /// the actual caster.
    fn triggering_player_flip(lose_effect: Option<Box<AbilityDefinition>>) -> Effect {
        Effect::FlipCoins {
            flips: CoinFlipRun::single(),
            win_effect: None,
            lose_effect,
            flipper: TargetFilter::TriggeringPlayer,
        }
    }

    #[test]
    fn opponent_casts_into_subject_flip_opponent_is_the_flipper() {
        // CR 705.2: P1 (the opponent) casts the spell; P0 controls the flip
        // source. The `CoinFlipped` must be recorded for P1, the flipper.
        let mut state = GameState::new_two_player(0);
        state.rng = crate::types::game_state::GameRng::seed_from_u64(0);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mirrored Depths".to_string(),
            Zone::Battlefield,
        );
        // P1 is the casting (triggering) player.
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(1),
            object_id: ObjectId(999),
            card_id: CardId(2),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        let ability =
            ResolvedAbility::new(triggering_player_flip(None), vec![], source, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let flip = events
            .iter()
            .find_map(|e| match e {
                GameEvent::CoinFlipped { player_id, won, .. } => Some((*player_id, *won)),
                _ => None,
            })
            .expect("a coin was flipped");
        assert_eq!(
            flip.0,
            PlayerId(1),
            "the OPPONENT (caster) flips, not the source controller P0"
        );
    }

    #[test]
    fn opponent_casts_into_subject_flip_lose_branch_resolves_for_the_flip() {
        // CR 705.2: P1 casts; with a seed that loses the flip, the lose branch
        // (here: the caster P1 loses 3 life) must fire — driven by P1's result.
        // Seed 1 → first flip is a LOSS (mirrors `ral_loses_flip_takes_one_damage`).
        let mut state = GameState::new_two_player(1);
        state.rng = crate::types::game_state::GameRng::seed_from_u64(1);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Planar Chaos".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(1),
            object_id: ObjectId(999),
            card_id: CardId(2),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        // Lose branch: "that player loses 3 life" — bound to TriggeringPlayer so
        // it drains the flipper, proving the loss is attributed to P1.
        let lose = Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 3 },
                target: Some(TargetFilter::TriggeringPlayer),
            },
        ));
        let p1_initial = state.players[1].life;
        let p0_initial = state.players[0].life;

        let ability = bound_coin(
            triggering_player_flip(Some(lose)),
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // The recorded flip is the opponent's and is a loss.
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::CoinFlipped {
                    player_id: PlayerId(1),
                    won: false,
                    ..
                }
            )),
            "expected P1 to lose the flip, events: {events:?}"
        );
        assert_eq!(
            state.players[1].life,
            p1_initial - 3,
            "the flipper (P1) takes the lose-branch loss"
        );
        assert_eq!(
            state.players[0].life, p0_initial,
            "the source controller (P0) is unaffected"
        );
    }

    #[test]
    fn each_player_flips_once_per_player_not_collapsed_to_one() {
        // CR 101.4 + CR 705.2: "each player flips a coin" rides player_scope=All
        // iteration; `flipper = Controller` resolves to each iterated player, so a
        // 2-player game records exactly 2 flips, one per player — NOT a single
        // controller flip.
        let mut state = GameState::new_two_player(7);
        state.rng = crate::types::game_state::GameRng::seed_from_u64(7);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Each-Player Flipper".to_string(),
            Zone::Battlefield,
        );

        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
        );
        def.player_scope = Some(crate::types::ability::PlayerFilter::All);

        let ability = build_resolved_from_def(&def, source, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let flippers: Vec<PlayerId> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CoinFlipped { player_id, .. } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            flippers.len(),
            2,
            "each of 2 players flips exactly once, got {flippers:?}"
        );
        assert!(
            flippers.contains(&PlayerId(0)) && flippers.contains(&PlayerId(1)),
            "both players must flip their own coin, got {flippers:?}"
        );
    }

    #[test]
    fn flip_coin_flipper_serde_back_compat_and_roundtrip() {
        use crate::types::ability::Effect;

        // (a) CR 705.2: a current `FlipCoins` with no `flipper` field deserializes to
        // the Controller default.
        let current: Effect = serde_json::from_str(
            r#"{"type":"FlipCoins","flips":{"type":"Exactly","count":{"type":"Fixed","value":1}},"win_effect":null,"lose_effect":null}"#,
        )
        .expect("current FlipCoins without flipper must deserialize");
        assert!(
            matches!(
                current,
                Effect::FlipCoins {
                    flips: CoinFlipRun::Exactly {
                        count: QuantityExpr::Fixed { value: 1 },
                        ..
                    },
                    flipper: TargetFilter::Controller,
                    ..
                }
            ),
            "missing flipper must default to Controller, got {current:?}"
        );
        let until_loss: Effect =
            serde_json::from_str(r#"{"type":"FlipCoins","flips":{"type":"UntilLoss"}}"#)
                .expect("an UntilLoss run with no branches must deserialize");
        assert!(
            matches!(
                until_loss,
                Effect::FlipCoins {
                    flips: CoinFlipRun::UntilLoss,
                    win_effect: None,
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                }
            ),
            "got {until_loss:?}"
        );

        // (b) The default flipper is skipped on serialize (back-compatible output).
        let controller_flip = Effect::FlipCoins {
            flips: CoinFlipRun::single(),
            win_effect: None,
            lose_effect: None,
            flipper: TargetFilter::Controller,
        };
        let json = serde_json::to_string(&controller_flip).unwrap();
        assert!(
            !json.contains("flipper"),
            "default Controller flipper must be omitted from JSON, got {json}"
        );

        // (c) A non-default flipper round-trips.
        let subject_flip = Effect::FlipCoins {
            flips: CoinFlipRun::single(),
            win_effect: None,
            lose_effect: None,
            flipper: TargetFilter::TriggeringPlayer,
        };
        let json = serde_json::to_string(&subject_flip).unwrap();
        assert!(
            json.contains("flipper"),
            "non-default flipper must serialize"
        );
        let back: Effect = serde_json::from_str(&json).unwrap();
        assert_eq!(back, subject_flip, "non-default flipper must round-trip");

        // (d) Card data fails closed: the retired shapes are `Err` at the type level. Their
        // only reader is the persisted-state migration (`migrate_legacy_coin_flip_effects`);
        // an alias or a `flips` default here would let them parse silently, and a legacy
        // `FlipCoins { count }` would read as one flip because `count` is ignored.
        for legacy in [
            r#"{"type":"FlipCoin","win_effect":null,"lose_effect":null}"#,
            r#"{"type":"FlipCoinUntilLose","win_effect":{"kind":"Spell","effect":{"type":"Draw","count":{"type":"Fixed","value":1}}}}"#,
            r#"{"type":"FlipCoins","count":{"type":"Fixed","value":3},"win_effect":null,"lose_effect":null}"#,
        ] {
            assert!(
                serde_json::from_str::<Effect>(legacy).is_err(),
                "retired coin-flip shape must be rejected at the type level: {legacy}"
            );
        }
        let missing_flips = serde_json::from_str::<Effect>(
            r#"{"type":"FlipCoins","count":{"type":"Fixed","value":3}}"#,
        )
        .unwrap_err();
        assert!(
            missing_flips.to_string().contains("flips"),
            "a legacy counted FlipCoins fails on the missing `flips` field, got {missing_flips}"
        );
    }

    /// CR 705.2: resolving a single flip records the flipper's result in
    /// `state.resolution_coin_flip` so a downstream `WhileCondition` loop gate
    /// can read it. The recorded result must agree with the emitted `CoinFlipped`.
    #[test]
    fn flip_records_resolution_coin_flip() {
        use crate::types::ability::TargetFilter;
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let recorded = state
            .resolution_coin_flip
            .expect("flip must record resolution_coin_flip");
        assert_eq!(recorded.flipper, PlayerId(0), "flipper is the controller");
        let event_won = events.iter().find_map(|e| match e {
            GameEvent::CoinFlipped { won, .. } => Some(*won),
            _ => None,
        });
        assert_eq!(
            Some(recorded.result),
            event_won.map(CoinFlipResult::from_won),
            "recorded result must match the CoinFlipped event"
        );
    }

    #[test]
    fn known_neither_coin_flip_clears_the_previous_resolution_result() {
        use crate::types::ability::{CoinFace, QuantityExpr, TargetFilter};

        let mut state = GameState::new_two_player(42);
        let flipper = PlayerId(0);
        let ability = |flips| {
            ResolvedAbility::new(
                Effect::FlipCoins {
                    flips,
                    win_effect: None,
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                },
                vec![],
                ObjectId(1),
                flipper,
            )
        };
        let mut events = Vec::new();
        resolve(&mut state, &ability(CoinFlipRun::single()), &mut events).unwrap();
        let before = state
            .resolution_coin_flip
            .expect("called flip sets the ledger");
        assert_eq!(before.flipper, flipper);
        resolve(
            &mut state,
            &ability(CoinFlipRun::Exactly {
                count: QuantityExpr::Fixed { value: 1 },
                call: CoinFlipCall::FaceOnly,
            }),
            &mut events,
        )
        .unwrap();
        // CR 705.2: No win or loss is published to a reader in this resolution.
        let reading = events
            .iter()
            .rev()
            .find_map(|event| match event {
                GameEvent::CoinFlipped { reading, .. } => *reading,
                _ => None,
            })
            .expect("the uncalled coin settles");
        assert!(matches!(
            reading,
            CoinFlipReading::FaceOnly {
                face: CoinFace::Heads | CoinFace::Tails,
                result: None,
            }
        ));
        assert_eq!(state.resolution_coin_flip, None);
    }

    /// CR 705.2: a run that counts heads pays them together like a run that counts wins, but
    /// none of its flips is won or lost: not in an event, and not in the result a later "if
    /// you lose the flip" reads. No printed card puts counters for its heads, so the effect is a
    /// literal; the nearest is Ral Zarek ("Take an extra turn after this one for each coin that
    /// comes up heads"), whose extra turns are added one head at a time.
    ///
    /// The count is read directly: no printed card's parse counts faces yet. The nearest is
    /// Two-Headed Giant ("If both coins come up heads").
    #[test]
    fn a_face_only_run_pays_its_heads_together_without_a_win_or_a_loss() {
        use crate::types::ability::{CoinFace, CoinFlipFilter, QuantityRef};

        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "Counter".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        state.resolution_coin_flip = Some(ResolutionCoinFlip {
            flipper: PlayerId(0),
            result: CoinFlipResult::Lost,
        });
        let ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 8 },
                    call: CoinFlipCall::FaceOnly,
                },
                win_effect: Some(Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::PutCounter {
                        counter_type: crate::types::counter::CounterType::Plus1Plus1,
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::SelfRef,
                    },
                ))),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let mut heads = 0;
        let mut flips = 0;
        for event in &events {
            if let GameEvent::CoinFlipped { won, reading, .. } = event {
                flips += 1;
                heads += u32::from(*won);
                assert!(matches!(
                    reading,
                    Some(CoinFlipReading::FaceOnly { result: None, .. })
                ));
            }
        }
        assert_eq!(flips, 8);
        assert!((2..8).contains(&heads), "reach guard: heads and tails");
        let additions: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CounterAdded { count, .. } => Some(*count),
                _ => None,
            })
            .collect();
        assert_eq!(additions, [heads], "one instruction pays every head");
        assert_eq!(state.resolution_coin_flip, None);

        // CR 705.2: nobody won or lost these flips; their faces can be counted.
        let count = |state: &GameState, filter: CoinFlipFilter| {
            crate::game::quantity::resolve_quantity(
                state,
                &QuantityExpr::Ref {
                    qty: QuantityRef::CoinFlipCount { filter },
                },
                PlayerId(0),
                source,
            )
        };
        let heads = i32::try_from(heads).unwrap();
        for (filter, matching) in [
            (CoinFlipFilter::Result(CoinFlipResult::Won), 0),
            (CoinFlipFilter::Result(CoinFlipResult::Lost), 0),
            (CoinFlipFilter::Face(CoinFace::Heads), heads),
            (CoinFlipFilter::Face(CoinFace::Tails), 8 - heads),
        ] {
            assert_eq!(count(&state, filter), matching, "{filter:?}");
        }

        // CR 608.2c: the next flip instruction starts its own count. A called flip (Yusri,
        // Fortune's Flame) has a winner or a loser, and records no face.
        let called = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 3 },
                    call: CoinFlipCall::Called,
                },
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        resolve(&mut state, &called, &mut events).unwrap();
        let won = count(&state, CoinFlipFilter::Result(CoinFlipResult::Won));
        let lost = count(&state, CoinFlipFilter::Result(CoinFlipResult::Lost));
        assert_eq!(won + lost, 3);
        for face in [CoinFace::Heads, CoinFace::Tails] {
            assert_eq!(count(&state, CoinFlipFilter::Face(face)), 0);
        }

        // CR 705.3: a face-only flip an effect says was won counts both ways, as when Edgar,
        // King of Figaro ("those coins come up heads and you win those flips") meets Ral
        // Zarek's five coins.
        state.coin_flips_this_resolution = vec![CoinFlipReading::FaceOnly {
            face: CoinFace::Heads,
            result: Some(CoinFlipResult::Won),
        }];
        assert_eq!(
            count(&state, CoinFlipFilter::Result(CoinFlipResult::Won)),
            1
        );
        assert_eq!(count(&state, CoinFlipFilter::Face(CoinFace::Heads)), 1);
    }

    /// CR 705.2 + CR 608.2c: end-to-end runtime proof of the new primitive — a
    /// bare-flip body under `WhileCondition { CoinFlipOutcome{Lost} }` re-follows
    /// the process while the controller keeps losing and STOPS the instant a flip
    /// is won. Deterministic regardless of seed: the loop only continues on a
    /// loss, so it must terminate on a win and the final flip is a win. Mirrors
    /// the `flip_coin_until_lose` termination assertion (inverted polarity).
    #[test]
    fn while_condition_lost_flip_loops_until_win() {
        use crate::types::ability::{
            AbilityCondition, CoinFlipResult, RepeatContinuation, TargetFilter,
        };

        let mut state = GameState::new_two_player(42);
        let mut ability = ResolvedAbility::new(
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        ability.repeat_until = Some(RepeatContinuation::WhileCondition {
            condition: Box::new(AbilityCondition::CoinFlipOutcome {
                result: CoinFlipResult::Lost,
            }),
            max_iterations: None,
        });

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let flips: Vec<bool> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CoinFlipped { won, .. } => Some(*won),
                _ => None,
            })
            .collect();
        assert!(!flips.is_empty(), "at least one flip must occur");
        // Every flip before the last must be a loss (the loop's continue gate).
        assert!(
            flips[..flips.len() - 1].iter().all(|won| !won),
            "all non-final flips must be losses, got {flips:?}"
        );
        // The loop only stops on a win, so the final flip is a win.
        assert_eq!(
            flips.last(),
            Some(&true),
            "the loop must terminate on a won flip, got {flips:?}"
        );
        assert_eq!(
            state.resolution_coin_flip,
            Some(ResolutionCoinFlip {
                flipper: PlayerId(0),
                result: CoinFlipResult::Won,
            }),
            "final resolution flip is the winning flip for the controller"
        );
    }

    /// CR 705.2 + CR 608.2c (matt's blocker on #5682): the resolution-scoped flip
    /// result must NOT outlive its resolution. A stale winning flip left over
    /// from a prior resolution must be cleared at the authoritative
    /// resolution-lifetime boundary (top-level `resolve_ability_chain` entry), so
    /// a later resolution whose own `CoinFlipOutcome` gate never flips a coin
    /// reads `false` and does not run the gated effect.
    #[test]
    fn stale_flip_does_not_leak_into_next_resolution() {
        use crate::types::ability::{AbilityCondition, CoinFlipResult, QuantityExpr, TargetFilter};

        let mut state = GameState::new_two_player(42);
        // Simulate a prior resolution that ended having WON a flip.
        state.resolution_coin_flip = Some(ResolutionCoinFlip {
            flipper: PlayerId(0),
            result: CoinFlipResult::Won,
        });

        // A fresh, unrelated resolution that performs NO coin flip but is gated on
        // "if you win the flip". Pre-fix, the stale Won would satisfy this gate and
        // the draw would wrongly fire.
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        ability.condition = Some(AbilityCondition::CoinFlipOutcome {
            result: CoinFlipResult::Won,
        });

        let hand_before = state.players[0].hand.len();
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // The top-level boundary clear wiped the stale flip before any instruction
        // ran, so the gate is false and no card was drawn.
        assert!(
            state.resolution_coin_flip.is_none(),
            "stale flip must be cleared at the resolution-lifetime boundary, got {:?}",
            state.resolution_coin_flip
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::CardDrawn { .. })),
            "gated draw must not fire off a stale flip, events: {events:?}"
        );
        assert_eq!(
            state.players[0].hand.len(),
            hand_before,
            "no card should have been drawn"
        );
    }

    /// CR 705.2 + CR 608.2c (matt's required runtime scenario for #5682): drive
    /// the real Unleash the Flux process end-to-end through the action pipeline.
    /// Each player sacrifices a nonland permanent of their choice, then the
    /// controller flips a coin, and "if you lose the flip, repeat this process."
    /// Proves at runtime that an actual LOSS re-follows the whole process (a fresh
    /// each-player sacrifice prompt appears) and an actual WIN stops it — driving
    /// the each-player sacrifice choices (`SelectCards`), the flip continuation
    /// resume, and the `WhileCondition` repeat decision.
    #[test]
    fn unleash_the_flux_runtime_loss_repeats_win_stops() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
        use crate::parser::parse_oracle_text;
        use crate::types::ability::CoinFlipResult;
        use crate::types::actions::GameAction;
        use crate::types::phase::Phase;
        use crate::types::resolved_commands::{
            ResolvedCoinFlipLedgerEdit, ResolvedLedgerEdit, ResolvedRulesCommand,
        };

        // Parse the real card and lift its encounter-trigger execute body: the
        // each-player-sacrifice root (`player_scope`), the flip sub-ability, and
        // the `WhileCondition { CoinFlipOutcome{Lost} }` repeat.
        let parsed = parse_oracle_text(
            "When you encounter Unleash the Flux, each player sacrifices a nonland permanent of their choice, then you flip a coin. If you lose the flip, repeat this process. (Then planeswalk away from this phenomenon.)",
            "Unleash the Flux",
            &[],
            &["Phenomenon".to_string()],
            &[],
        );
        let execute = parsed
            .triggers
            .iter()
            .find_map(|t| t.execute.as_ref())
            .expect("Unleash the Flux must have an encounter trigger with an execute body");

        // Two players, three nonland permanents each: enough for two PROMPTED
        // iterations. With count == 1, a step is auto-resolved (no prompt) once a
        // player has a single eligible permanent; keeping >= 2 candidates in both
        // iterations keeps each flip on its own action so the test can prime the
        // RNG per flip. (3 → prompt in iter 1, then 2 → prompt in iter 2.)
        let mut scenario = GameScenario::new_n_player(2, 7);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..3 {
            scenario.add_vanilla(P0, 2, 2);
            scenario.add_vanilla(P1, 2, 2);
        }
        // Off-battlefield stand-in for the phenomenon as the ability source; a
        // hand card is never a "nonland permanent" sacrifice candidate.
        let source = scenario.add_card_to_hand(P0, "Unleash the Flux");
        let mut runner = scenario.build();

        let ability = build_resolved_from_def_with_targets(execute, source, P0, vec![]);

        // Prime iteration 1's flip as a LOSS (seed 1 → first flip loses). Nothing
        // else draws the RNG before the flip, so this survives to the flip.
        runner.state_mut().rng = crate::types::game_state::GameRng::seed_from_u64(1);
        let mut events = Vec::new();
        resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
            .expect("initial resolution must set up the first sacrifice choice");

        // Submit the first eligible card from the current each-player sacrifice
        // prompt (asserting the process actually paused on an interactive choice),
        // returning any coin-flip results the resulting drain produced.
        let sacrifice_first = |runner: &mut GameRunner| -> Vec<bool> {
            let cards = match runner.state().waiting_for.clone() {
                WaitingFor::EffectZoneChoice { cards, .. } => cards,
                other => panic!("expected an each-player sacrifice prompt, got {other:?}"),
            };
            let result = runner
                .act(GameAction::SelectCards {
                    cards: vec![cards[0]],
                })
                .expect("submitting a sacrifice choice must be accepted");
            result
                .events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::CoinFlipped { won, .. } => Some(*won),
                    _ => None,
                })
                .collect()
        };

        // ── Iteration 1: both players sacrifice, controller LOSES the flip ──
        // The flip only happens once every player has chosen, so the first
        // choice produces no flip and the second produces the LOSS.
        assert!(
            sacrifice_first(&mut runner).is_empty(),
            "no coin is flipped until every player has sacrificed"
        );
        let journal_before_loss = runner.state().resolved_rules_journal.entries().len();
        assert_eq!(
            sacrifice_first(&mut runner),
            vec![false],
            "iteration 1 must flip exactly once and the controller must LOSE it"
        );
        // CR 705.2 + CR 608.2c: the repeat's iteration head clears the lost flip
        // through the journal.
        let lost_flip_cleared = runner
            .state()
            .resolved_rules_journal
            .entries_since(journal_before_loss)
            .iter()
            .any(|entry| {
                matches!(
                    &entry.command,
                    Some(ResolvedRulesCommand::LedgerEdit(command))
                        if command.edit == ResolvedLedgerEdit::CoinFlip {
                            edit: ResolvedCoinFlipLedgerEdit::Result {
                                expected_old: Some(ResolutionCoinFlip {
                                    flipper: P0,
                                    result: CoinFlipResult::Lost,
                                }),
                                resulting: None,
                            },
                        }
                )
            });
        assert!(lost_flip_cleared, "the iteration head journals the clear");

        assert_eq!(
            runner.state().players[0].graveyard.len() + runner.state().players[1].graveyard.len(),
            2,
            "one nonland permanent per player must be sacrificed in iteration 1"
        );
        // The LOST flip re-follows the process: a fresh each-player sacrifice
        // prompt is open again (the stored flip was already cleared by the next
        // iteration's intra-loop reset, which is why the repeat itself is the
        // observable proof of the loss).
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { .. }
            ),
            "a LOST flip must repeat the process — a fresh sacrifice prompt is expected, got {:?}",
            runner.state().waiting_for
        );

        // ── Iteration 2: both players sacrifice, controller WINS the flip ──
        assert!(
            sacrifice_first(&mut runner).is_empty(),
            "no coin is flipped until every player has sacrificed (iteration 2)"
        );
        // Prime iteration 2's flip as a WIN (seed 0 → first flip wins) just before
        // the action that performs the sacrifices and resumes into the flip.
        runner.state_mut().rng = crate::types::game_state::GameRng::seed_from_u64(0);
        assert_eq!(
            sacrifice_first(&mut runner),
            vec![true],
            "iteration 2 must flip exactly once and the controller must WIN it"
        );

        assert_eq!(
            runner.state().players[0].graveyard.len() + runner.state().players[1].graveyard.len(),
            4,
            "a second nonland permanent per player is sacrificed in iteration 2"
        );
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { .. }
            ),
            "a WON flip must STOP the process — no further sacrifice prompt, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            runner.state().resolution_coin_flip,
            Some(ResolutionCoinFlip {
                flipper: P0,
                result: CoinFlipResult::Won,
            }),
            "the process stops on the controller's winning flip"
        );
        assert!(
            runner.state().active_repeat_until().is_none(),
            "the repeat loop must be fully drained after the winning flip"
        );
    }

    // --- Run-level characterization -------------------------------------------
    //
    // These pin how a whole coin-flip run behaves (reward timing, count latching,
    // the safety cap, and the single completion marker) independently of how the
    // resolver is structured, so a later consolidation of the flip resolvers must
    // keep them green unchanged.

    /// Counts the `EffectResolved` markers a coin-flip run reported for `source`.
    fn coin_run_markers(events: &[GameEvent], source: ObjectId) -> usize {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::FlipCoins,
                        source_id,
                        ..
                    } if *source_id == source
                )
            })
            .count()
    }

    /// The `won` result of every `CoinFlipped` event, in order.
    fn coin_flip_results(events: &[GameEvent]) -> Vec<bool> {
        events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CoinFlipped { won, .. } => Some(*won),
                _ => None,
            })
            .collect()
    }

    fn gain_life_definition(amount: i32) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: amount },
                player: TargetFilter::Controller,
            },
        )
    }

    fn until_loss_gain_life() -> Effect {
        Effect::FlipCoins {
            flips: CoinFlipRun::UntilLoss,
            win_effect: Some(Box::new(gain_life_definition(1))),
            lose_effect: None,
            flipper: TargetFilter::Controller,
        }
    }

    /// CR 705.1 + CR 608.2c: "flip a coin until you lose a flip. For each flip you
    /// won, [reward]" follows its instructions in written order, so every flip of
    /// the run happens before any reward is paid.
    #[test]
    fn until_loss_rewards_follow_every_flip() {
        let mut reached = false;
        for seed in 0..64u64 {
            let mut state = GameState::new_two_player(42);
            state.rng = crate::types::game_state::GameRng::seed_from_u64(seed);
            let start_life = state.players[0].life;
            let ability = bound_coin(until_loss_gain_life(), vec![], ObjectId(1), PlayerId(0));
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();

            let flips = coin_flip_results(&events);
            let wins = flips.iter().filter(|won| **won).count();
            // Reach guard: at least two won flips, so a reward interleaved after
            // the first win would sit between two flips.
            if wins < 2 {
                continue;
            }
            reached = true;

            assert_eq!(
                flips.last(),
                Some(&false),
                "the run ends on the losing flip, got {flips:?}"
            );
            let last_flip = events
                .iter()
                .rposition(|e| matches!(e, GameEvent::CoinFlipped { .. }))
                .expect("the run flipped");
            let rewards: Vec<usize> = events
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, GameEvent::LifeChanged { .. }))
                .map(|(index, _)| index)
                .collect();
            assert_eq!(
                rewards.len(),
                wins,
                "one reward per won flip (seed {seed}, flips {flips:?})"
            );
            assert!(
                rewards.iter().all(|index| *index > last_flip),
                "every reward comes after the last flip (seed {seed}, flips {flips:?})"
            );
            assert_eq!(state.players[0].life - start_life, wins as i32);
            break;
        }
        assert!(reached, "some seed in 0..64 must win at least two flips");
    }

    /// Engine contract (no printed card has this shape): an `UntilLoss` run's
    /// `lose_effect` runs as the losing flip settles (CR 705.2), before the owed
    /// `win_effect` rewards are paid (CR 608.2c: the reward instruction follows the
    /// flipping instruction). Win GainLife 1, lose GainLife 7.
    #[test]
    fn until_loss_lose_branch_runs_at_the_loss_before_rewards() {
        let mut reached = false;
        for seed in 0..64u64 {
            let mut state = GameState::new_two_player(42);
            state.rng = crate::types::game_state::GameRng::seed_from_u64(seed);
            let start_life = state.players[0].life;
            let ability = bound_coin(
                Effect::FlipCoins {
                    flips: CoinFlipRun::UntilLoss,
                    win_effect: Some(Box::new(gain_life_definition(1))),
                    lose_effect: Some(Box::new(gain_life_definition(7))),
                    flipper: TargetFilter::Controller,
                },
                vec![],
                ObjectId(1),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();

            let flips = coin_flip_results(&events);
            let wins = flips.iter().filter(|won| **won).count();
            // Reach guard: at least one owed reward, so the order is observable.
            if wins < 1 {
                continue;
            }
            reached = true;

            assert_eq!(
                flips.last(),
                Some(&false),
                "the run ends on the losing flip, got {flips:?}"
            );
            let last_flip = events
                .iter()
                .rposition(|e| matches!(e, GameEvent::CoinFlipped { .. }))
                .expect("the run flipped");
            let life_changes: Vec<(usize, i32)> = events
                .iter()
                .enumerate()
                .filter_map(|(index, e)| match e {
                    GameEvent::LifeChanged { amount, .. } => Some((index, *amount)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                life_changes.len(),
                wins + 1,
                "one lose-branch change plus one reward per won flip (seed {seed}, flips {flips:?})"
            );
            let (lose_index, lose_amount) = life_changes[0];
            assert_eq!(lose_amount, 7, "the lose branch runs first");
            assert!(
                lose_index > last_flip,
                "the lose branch runs once the losing flip has settled"
            );
            assert!(
                life_changes[1..].iter().all(|(_, amount)| *amount == 1),
                "every later change is a +1 reward, got {life_changes:?}"
            );
            assert_eq!(state.players[0].life - start_life, wins as i32 + 7);
            assert_eq!(coin_run_markers(&events, ObjectId(1)), 1);
            break;
        }
        assert!(reached, "some seed in 0..64 must win at least one flip");
    }

    /// CR 608.2h + CR 107.1b: "flip N coins" determines N once, when the run
    /// starts. A won flip that draws a card grows the hand, but the run still
    /// flips exactly the count the hand size gave at the start.
    #[test]
    fn exactly_count_is_latched_when_the_run_starts() {
        use crate::types::ability::{PlayerScope, QuantityRef};

        let mut reached = false;
        for seed in 0..64u64 {
            let mut state = GameState::new_two_player(42);
            state.rng = crate::types::game_state::GameRng::seed_from_u64(seed);
            for i in 0..10 {
                create_object(
                    &mut state,
                    CardId(100 + i),
                    PlayerId(0),
                    format!("Library Card {i}"),
                    Zone::Library,
                );
            }
            for i in 0..2 {
                create_object(
                    &mut state,
                    CardId(200 + i),
                    PlayerId(0),
                    format!("Hand Card {i}"),
                    Zone::Hand,
                );
            }
            assert_eq!(
                state.players[0].hand.len(),
                2,
                "the run starts with 2 cards"
            );

            let ability = bound_coin(
                Effect::FlipCoins {
                    flips: CoinFlipRun::Exactly {
                        call: CoinFlipCall::Called,
                        count: QuantityExpr::Ref {
                            qty: QuantityRef::HandSize {
                                player: PlayerScope::Controller,
                            },
                        },
                    },
                    win_effect: Some(Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ))),
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                },
                vec![],
                ObjectId(1),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).unwrap();

            let flips = coin_flip_results(&events);
            assert_eq!(
                flips.len(),
                2,
                "the count is latched at the starting hand size (seed {seed}, flips {flips:?})"
            );
            // Reach guard: the first flip was won, so the hand had already grown
            // to 3 when the second flip happened. A per-flip re-read of the hand
            // size would have flipped a third coin.
            if !flips[0] {
                continue;
            }
            reached = true;
            let wins = flips.iter().filter(|won| **won).count();
            assert_eq!(
                state.players[0].hand.len(),
                2 + wins,
                "each won flip drew exactly one card"
            );
            break;
        }
        assert!(reached, "some seed in 0..64 must win the first flip");
    }

    /// A run parked at a kept flip, for the cap tests below.
    fn pending_until_lose(wins_so_far: u32) -> PendingCoinFlip {
        PendingCoinFlip {
            source_id: ObjectId(1),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: Some(Box::new(
                crate::game::ability_utils::build_resolved_from_def(
                    &gain_life_definition(1),
                    ObjectId(1),
                    PlayerId(0),
                ),
            )),
            lose_effect: None,
            kind: PendingCoinFlipKind::UntilLoss { wins_so_far },
            chain_root_targets: vec![],
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        }
    }

    /// CR 705.1 + CR 608.2c: a kept win that lands the streak on the safety cap
    /// ends the run without another flip, pays every owed reward, and reports the
    /// run resolved exactly once.
    #[test]
    fn kept_win_at_the_cap_pays_every_reward_and_reports_once() {
        // The safety cap is the module-level `MAX_FLIPS`. `wins_so_far` counts the
        // wins before the kept one.
        // At the cap: wins_so_far = MAX_FLIPS - 1, and the kept flip is the MAX_FLIPS-th win.
        let mut state = GameState::new_two_player(42);
        let start_life = state.players[0].life;
        let mut events = Vec::new();
        let outcome = resume_after_keep(
            &mut state,
            pending_until_lose(MAX_FLIPS - 1),
            None,
            vec![CoinFlipResult::Won],
            &mut events,
        )
        .expect("resuming the kept win succeeds");
        assert_eq!(outcome, None, "the run completed");
        assert_eq!(
            coin_flip_results(&events),
            vec![true],
            "only the kept flip happens: no further flip at the cap"
        );
        assert_eq!(
            state.players[0].life - start_life,
            MAX_FLIPS as i32,
            "every one of the {MAX_FLIPS} owed rewards is paid"
        );
        assert_eq!(
            coin_run_markers(&events, ObjectId(1)),
            1,
            "the completed run reports resolved exactly once"
        );

        // Negative pair: one win short of the cap, the kept win still flips again.
        let mut state = GameState::new_two_player(42);
        let start_life = state.players[0].life;
        let mut events = Vec::new();
        let outcome = resume_after_keep(
            &mut state,
            pending_until_lose(MAX_FLIPS - 2),
            None,
            vec![CoinFlipResult::Won],
            &mut events,
        )
        .expect("resuming the kept win succeeds");
        assert_eq!(outcome, None, "the run completed");
        let flips = coin_flip_results(&events);
        assert!(
            flips.len() >= 2,
            "below the cap the run flips again after the kept win, got {flips:?}"
        );
        let later_wins = flips.iter().skip(1).filter(|won| **won).count() as i32;
        assert_eq!(
            state.players[0].life - start_life,
            (MAX_FLIPS - 1) as i32 + later_wins,
            "rewards paid == the kept win plus every owed and later win"
        );
        assert_eq!(coin_run_markers(&events, ObjectId(1)), 1);
    }

    /// Engine contract: a run that completes with no pending resolution choice
    /// reports `EffectResolved` exactly once, for every run form.
    #[test]
    fn fresh_runs_report_resolved_once() {
        let source = ObjectId(1);
        let fresh_state = || {
            let mut state = GameState::new_two_player(42);
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            state
        };
        let ability = |effect: Effect| bound_coin(effect, vec![], source, PlayerId(0));

        // Single flip, no branches.
        let mut state = fresh_state();
        let mut events = Vec::new();
        resolve(
            &mut state,
            &ability(Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            }),
            &mut events,
        )
        .unwrap();
        assert_eq!(coin_flip_results(&events).len(), 1);
        assert_eq!(coin_run_markers(&events, source), 1, "single flip");

        // Three flips, no branches.
        let mut state = fresh_state();
        let mut events = Vec::new();
        resolve(
            &mut state,
            &ability(Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 3 },
                    call: CoinFlipCall::Called,
                },
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            }),
            &mut events,
        )
        .unwrap();
        assert_eq!(coin_flip_results(&events).len(), 3);
        assert_eq!(coin_run_markers(&events, source), 1, "three flips");

        // Zero flips: no flip happens, the run still reports resolved once.
        let mut state = fresh_state();
        let mut events = Vec::new();
        resolve(
            &mut state,
            &ability(Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 0 },
                    call: CoinFlipCall::Called,
                },
                win_effect: None,
                lose_effect: None,
                flipper: TargetFilter::Controller,
            }),
            &mut events,
        )
        .unwrap();
        assert!(coin_flip_results(&events).is_empty(), "no coin is flipped");
        assert_eq!(coin_run_markers(&events, source), 1, "zero flips");

        // Until-loss with a reward.
        let mut state = fresh_state();
        let mut events = Vec::new();
        resolve(&mut state, &ability(until_loss_gain_life()), &mut events).unwrap();
        assert_eq!(
            coin_flip_results(&events).last(),
            Some(&false),
            "the until-loss run ends on a loss"
        );
        assert_eq!(coin_run_markers(&events, source), 1, "until-loss run");
    }
}

#[cfg(test)]
mod branch_context_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityKind, ControllerRef, ForwardedResultContext, QuantityExpr, SubAbilityLink,
        TargetFilter, TypedFilter,
    };
    use crate::types::format::FormatConfig;
    use crate::types::game_state::GameRng;
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);
    const P2: PlayerId = PlayerId(2);

    /// A three-player game whose first coin flip is a LOSS (seed 1; see
    /// `ral_loses_flip_takes_one_damage`), with P0's creature and P0's source.
    fn game_losing_the_flip() -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 1);
        state.rng = GameRng::seed_from_u64(1);
        let creature = create_object(
            &mut state,
            CardId(1),
            P0,
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let source = create_object(
            &mut state,
            CardId(2),
            P0,
            "Risky Gamble".to_string(),
            Zone::Battlefield,
        );
        (state, creature, source)
    }

    fn give_to(recipient: TargetFilter) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GiveControl {
                target: TargetFilter::ParentTarget,
                recipient,
            },
        )
    }

    /// "that opponent gains control of that creature": the Nth chosen player.
    fn chosen_player() -> TargetFilter {
        TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::ChosenPlayer { index: 0 }),
        )
    }

    /// A lose branch that hands "that creature" to P1, followed by an
    /// instruction independent of it (P0 gains 3 life).
    fn handoff_then_independent_life_gain() -> AbilityDefinition {
        let mut life = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
        );
        life.sub_link = SubAbilityLink::SequentialSibling;
        let mut handoff = give_to(TargetFilter::SpecificPlayer { id: P1 });
        handoff.sub_ability = Some(Box::new(life));
        handoff
    }

    fn flip_ability(
        lose_effect: AbilityDefinition,
        targets: Vec<TargetRef>,
        source: ObjectId,
    ) -> ResolvedAbility {
        bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: None,
                lose_effect: Some(Box::new(lose_effect)),
                flipper: TargetFilter::Controller,
            },
            targets,
            source,
            P0,
        )
    }

    /// The Krark's-Thumb-parked image of `ability`'s flip, as `resolve` would
    /// push it.
    fn parked(ability: &ResolvedAbility, state: &GameState) -> PendingCoinFlip {
        let branches = ability
            .coin_branches
            .as_deref()
            .expect("bound coin fixture");
        PendingCoinFlip {
            source_id: ability.source_id,
            controller: ability.controller,
            flipper: ability.controller,
            win_effect: None,
            lose_effect: branches.lost.clone().map(Box::new),
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: ability.context.chain_root_targets.clone(),
            branch_context: FlipBranchContext::from_ability(ability, state),
            trigger_context: Some(ResolvingTriggerContext {
                event: None,
                events: vec![],
                match_count: None,
                damage_total: None,
                die_result: None,
            }),
        }
    }

    fn lost_flip(events: &[GameEvent]) -> bool {
        events.iter().any(|event| {
            matches!(
                event,
                GameEvent::CoinFlipped {
                    player_id: P0,
                    won: false,
                    ..
                }
            )
        })
    }

    fn controller_changed(events: &[GameEvent]) -> bool {
        events
            .iter()
            .any(|event| matches!(event, GameEvent::ControllerChanged { .. }))
    }

    /// U-E1: the branch reads "that opponent" from the players chosen earlier in
    /// the flipping resolution, inline and across a Krark's Thumb suspension.
    #[test]
    fn branch_inherits_the_chosen_player_inline_and_resumed() {
        for resumed in [false, true] {
            let (mut state, creature, source) = game_losing_the_flip();
            let mut ability = flip_ability(
                give_to(chosen_player()),
                vec![TargetRef::Object(creature)],
                source,
            );
            ability.chosen_players = vec![P2];

            let mut events = Vec::new();
            if resumed {
                let pending = parked(&ability, &state);
                resume_after_keep(
                    &mut state,
                    pending,
                    None,
                    vec![CoinFlipResult::Lost],
                    &mut events,
                )
                .unwrap();
            } else {
                resolve(&mut state, &ability, &mut events).unwrap();
            }
            crate::game::layers::evaluate_layers(&mut state);

            assert!(lost_flip(&events), "reach: resumed={resumed}");
            assert_eq!(
                state.objects[&creature].controller, P2,
                "resumed={resumed}: the chosen opponent, not another one"
            );
        }
    }

    /// U-E3 (B1): when the flipping node's result is completed-but-empty ("choose
    /// a creature" found none), a lost flip's handoff of "that creature" does
    /// nothing, inline and resumed, while an independent instruction in the same
    /// branch still resolves.
    #[test]
    fn completed_empty_result_prunes_the_dependent_branch_node() {
        for resumed in [false, true] {
            let (mut state, creature, source) = game_losing_the_flip();
            let mut ability =
                flip_ability(handoff_then_independent_life_gain(), Vec::new(), source);
            ability.context.forwarded_result_context = Some(Box::new(
                ForwardedResultContext::from_object_ids(&state, &[]),
            ));
            let life_before = state.players[0].life;

            let mut events = Vec::new();
            if resumed {
                let pending = parked(&ability, &state);
                resume_after_keep(
                    &mut state,
                    pending,
                    None,
                    vec![CoinFlipResult::Lost],
                    &mut events,
                )
                .unwrap();
            } else {
                resolve(&mut state, &ability, &mut events).unwrap();
            }
            crate::game::layers::evaluate_layers(&mut state);

            assert!(lost_flip(&events), "reach: resumed={resumed}");
            assert_eq!(
                state.players[0].life,
                life_before + 3,
                "reach: the independent sibling still resolves (resumed={resumed})"
            );
            assert!(!controller_changed(&events), "resumed={resumed}");
            assert_eq!(
                state.objects[&source].controller, P0,
                "the resolving source is not handed over (resumed={resumed})"
            );
            assert_eq!(state.objects[&creature].controller, P0);
        }
    }

    /// U-E3 control: without the completed-empty marker the same handoff names
    /// the flip's own target, so the prune is what stops the transfer above.
    #[test]
    fn without_the_marker_the_branch_hands_over_its_target() {
        let (mut state, creature, source) = game_losing_the_flip();
        let ability = flip_ability(
            handoff_then_independent_life_gain(),
            vec![TargetRef::Object(creature)],
            source,
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        crate::game::layers::evaluate_layers(&mut state);

        assert!(lost_flip(&events));
        assert_eq!(state.objects[&creature].controller, P1);
    }

    /// A nested "flip a coin" whose BOTH outcomes hand "that creature" to P1, so
    /// no nested outcome can be the one that happens to be harmless.
    fn nested_flip() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(Box::new(give_to(TargetFilter::SpecificPlayer { id: P1 }))),
                lose_effect: Some(Box::new(give_to(TargetFilter::SpecificPlayer { id: P1 }))),
                flipper: TargetFilter::Controller,
            },
        )
    }

    /// Where the nested flip sits in the surviving lose branch.
    #[derive(Clone, Copy, Debug)]
    enum NestedAt {
        /// The branch is itself the nested flip.
        BranchRoot,
        /// An independent instruction (P0 gains 3 life), then the nested flip.
        AfterIndependentInstruction,
    }

    fn lose_branch_with_nested_flip(at: NestedAt) -> AbilityDefinition {
        match at {
            NestedAt::BranchRoot => nested_flip(),
            NestedAt::AfterIndependentInstruction => {
                let mut flip = nested_flip();
                flip.sub_link = SubAbilityLink::SequentialSibling;
                let mut life = AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                        player: TargetFilter::Controller,
                    },
                );
                life.sub_ability = Some(Box::new(flip));
                life
            }
        }
    }

    /// A seed whose first Outcome draws are exactly `draws`.
    fn seed_for(draws: &[bool]) -> u64 {
        use crate::types::game_state::RandomDraw;
        (0u64..100_000)
            .find(|&seed| {
                let mut rng = GameRng::seed_from_u64(seed);
                draws
                    .iter()
                    .all(|&want| rng.draw(RandomDraw::Outcome).random_bool(0.5) == want)
            })
            .expect("a seed exists for the wanted draw prefix")
    }

    #[derive(Clone, Copy, Debug)]
    enum Path {
        /// The outer flip is lost inline and the nested flip follows.
        Inline,
        /// The outer flip's lost branch resumes from a parked frame.
        Resumed,
        /// As `Resumed`, and the NESTED flip is doubled by the flipper's own
        /// Krark's Thumb, so it parks a frame of its own before it resumes.
        NestedKrark,
    }

    /// Everything the empty-result rows assert on.
    struct NestedRun {
        source_controller: PlayerId,
        creature_controller: PlayerId,
        life_gained: i32,
        events: Vec<GameEvent>,
        control_effects: usize,
        flip_results: Vec<bool>,
    }

    /// Resolve an outer lost flip whose branch holds a nested flip, in a
    /// resolution whose chooser found nothing (`marker`) or in one that did not.
    fn run_nested(at: NestedAt, path: Path, nested_won: bool, marker: bool) -> NestedRun {
        use crate::game::scenario::GameScenario;
        use crate::types::actions::GameAction;

        let mut scenario = GameScenario::new_n_player(3, 7);
        let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let source = scenario.add_basic_land(P0, crate::types::mana::ManaColor::Green);
        if matches!(path, Path::NestedKrark) {
            scenario.add_artifact_from_oracle(
                P0,
                "Krark's Thumb",
                "If you would flip a coin, instead flip two coins and ignore one.",
            );
        }
        let mut runner = scenario.build();

        let mut ability = flip_ability(lose_branch_with_nested_flip(at), Vec::new(), source);
        if marker {
            ability.context.forwarded_result_context = Some(Box::new(
                ForwardedResultContext::from_object_ids(runner.state(), &[]),
            ));
        }
        let life_before = runner.state().players[0].life;
        let control_before = runner.state().transient_continuous_effects.len();

        let mut events = Vec::new();
        match path {
            Path::Inline => {
                runner.state_mut().rng = GameRng::seed_from_u64(seed_for(&[false, nested_won]));
                resolve(runner.state_mut(), &ability, &mut events).unwrap();
            }
            Path::Resumed => {
                runner.state_mut().rng = GameRng::seed_from_u64(seed_for(&[nested_won]));
                let pending = parked(&ability, runner.state());
                resume_after_keep(
                    runner.state_mut(),
                    pending,
                    None,
                    vec![CoinFlipResult::Lost],
                    &mut events,
                )
                .unwrap();
            }
            Path::NestedKrark => {
                runner.state_mut().rng =
                    GameRng::seed_from_u64(seed_for(&[nested_won, !nested_won]));
                let pending = parked(&ability, runner.state());
                resume_after_keep(
                    runner.state_mut(),
                    pending,
                    None,
                    vec![CoinFlipResult::Lost],
                    &mut events,
                )
                .unwrap();
                let WaitingFor::CoinFlipKeepChoice { sets, .. } =
                    runner.state().waiting_for.clone()
                else {
                    panic!(
                        "reach: the nested flip must be doubled, got {:?}",
                        runner.state().waiting_for
                    );
                };
                assert_eq!(
                    sets,
                    vec![vec![
                        CoinFlipResult::from_won(nested_won),
                        CoinFlipResult::from_won(!nested_won),
                    ]]
                );
                let frame = runner
                    .state()
                    .active_coin_flip_frame()
                    .expect("the doubled nested flip parked a frame");
                assert_eq!(
                    frame.branch_context.forwarded_result_context.is_some(),
                    marker,
                    "the nested frame carries the enclosing completed-empty result"
                );
                events.extend(
                    runner
                        .act(GameAction::SelectCoinFlips {
                            keep_indices: vec![0],
                        })
                        .unwrap()
                        .events,
                );
            }
        }
        crate::game::layers::evaluate_layers(runner.state_mut());

        // Every path records the lost outer flip, then the nested one.
        let flip_results: Vec<bool> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CoinFlipped { won, .. } => Some(*won),
                _ => None,
            })
            .collect();
        NestedRun {
            source_controller: runner.state().objects[&source].controller,
            creature_controller: runner.state().objects[&creature].controller,
            life_gained: runner.state().players[0].life - life_before,
            events,
            control_effects: runner.state().transient_continuous_effects.len() - control_before,
            flip_results,
        }
    }

    /// B1 through a NESTED flip: the enclosing resolution's chooser found
    /// nothing, so a nested flip inside the surviving lost branch must hand over
    /// nothing, whichever way it lands, whether the nested flip is the branch
    /// itself or follows an independent instruction, and whether the whole thing
    /// runs inline, resumes from a parked frame, or parks again under the
    /// flipper's Krark's Thumb. The independent instruction still happens.
    #[test]
    fn nested_flip_in_an_empty_result_branch_hands_over_nothing() {
        for at in [NestedAt::BranchRoot, NestedAt::AfterIndependentInstruction] {
            for path in [Path::Inline, Path::Resumed, Path::NestedKrark] {
                for nested_won in [false, true] {
                    let run = run_nested(at, path, nested_won, true);
                    let label = format!("{at:?} {path:?} nested_won={nested_won}");
                    assert_eq!(
                        run.flip_results,
                        vec![false, nested_won],
                        "reach: the lost outer flip, then the nested flip ({label})"
                    );
                    assert!(!controller_changed(&run.events), "{label}");
                    assert_eq!(run.control_effects, 0, "{label}");
                    assert_eq!(run.source_controller, P0, "{label}");
                    assert_eq!(run.creature_controller, P0, "{label}");
                    let expected_life = match at {
                        NestedAt::BranchRoot => 0,
                        NestedAt::AfterIndependentInstruction => 3,
                    };
                    assert_eq!(run.life_gained, expected_life, "{label}");
                }
            }
        }
    }

    /// Control for the row above: with no completed-empty result the very same
    /// nested handoff falls back to the ability's own source, which is the defect
    /// the marker prevents. Without this the row above could pass vacuously.
    #[test]
    fn nested_flip_without_the_marker_reaches_the_source_fallback() {
        let run = run_nested(NestedAt::BranchRoot, Path::Inline, false, false);
        assert_eq!(run.flip_results, vec![false, false]);
        assert!(controller_changed(&run.events));
        assert_eq!(run.source_controller, P1);
    }

    /// CR 608.2c: a surviving branch root that repeats ("repeat this
    /// process") must keep its repeat dispatch when the branch carries the
    /// enclosing completed-empty result: it offers the repeat decision, runs
    /// another iteration when accepted, and settles when declined.
    #[test]
    fn repeatable_root_of_an_empty_result_branch_offers_the_repeat_decision() {
        use crate::types::ability::RepeatContinuation;
        use crate::types::actions::GameAction;

        let (mut state, creature, source) = game_losing_the_flip();
        let mut handoff = give_to(TargetFilter::SpecificPlayer { id: P1 });
        let mut repeatable = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
        );
        repeatable.sub_link = SubAbilityLink::SequentialSibling;
        repeatable.repeat_until = Some(RepeatContinuation::ControllerChoice);
        handoff.sub_ability = Some(Box::new(repeatable));
        let mut ability = flip_ability(handoff, Vec::new(), source);
        ability.context.forwarded_result_context = Some(Box::new(
            ForwardedResultContext::from_object_ids(&state, &[]),
        ));
        let life_before = state.players[0].life;

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(lost_flip(&events), "reach: the lost branch ran");
        assert!(
            matches!(state.waiting_for, WaitingFor::RepeatDecision { .. }),
            "the repeatable root must offer the repeat decision, got {:?}",
            state.waiting_for
        );
        assert_eq!(state.players[0].life, life_before + 3);

        crate::game::engine::apply(
            &mut state,
            P0,
            GameAction::DecideOptionalEffect { accept: true },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::RepeatDecision { .. }
        ));
        assert_eq!(
            state.players[0].life,
            life_before + 6,
            "another iteration ran"
        );

        crate::game::engine::apply(
            &mut state,
            P0,
            GameAction::DecideOptionalEffect { accept: false },
        )
        .unwrap();
        assert!(
            !matches!(state.waiting_for, WaitingFor::RepeatDecision { .. }),
            "declining settles the loop, got {:?}",
            state.waiting_for
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(state.players[0].life, life_before + 6);
        assert_eq!(state.objects[&source].controller, P0);
        assert_eq!(state.objects[&creature].controller, P0);
        assert!(state.resolution_stack.is_empty());
    }

    /// CR 608.2d + CR 115.10: an object the flipping resolution selected BEFORE
    /// the flip must not answer an independent choice that begins the branch
    /// ("choose a creature you control ..."): the root makes its own pick, and
    /// "that creature" names that pick, not the earlier object.
    #[test]
    fn branch_root_chooser_is_not_answered_by_the_flips_earlier_object() {
        use crate::game::scenario::GameScenario;
        use crate::types::actions::GameAction;

        let mut scenario = GameScenario::new_n_player(3, 7);
        let artifact = scenario.add_artifact_from_oracle(P0, "Trinket", "").id();
        let bear = scenario.add_creature(P0, "Bear A", 2, 2).id();
        let other_bear = scenario.add_creature(P0, "Bear B", 2, 2).id();
        let mut runner = scenario.build();
        runner.state_mut().rng = GameRng::seed_from_u64(seed_for(&[false]));

        let mut chooser = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::TargetOnly {
                target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            },
        );
        chooser.target_choice_timing = crate::types::ability::TargetChoiceTiming::Resolution;
        chooser.sub_ability = Some(Box::new(give_to(TargetFilter::SpecificPlayer { id: P1 })));
        let ability = flip_ability(chooser, vec![TargetRef::Object(artifact)], artifact);

        let mut events = Vec::new();
        resolve(runner.state_mut(), &ability, &mut events).unwrap();

        assert!(lost_flip(&events), "reach: the lost branch ran");
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = runner.state().waiting_for.clone()
        else {
            panic!(
                "the branch root must prompt for its own pick, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            cards.into_iter().collect::<std::collections::HashSet<_>>(),
            std::collections::HashSet::from([bear, other_bear])
        );
        runner
            .act(GameAction::SelectCards { cards: vec![bear] })
            .unwrap();
        crate::game::layers::evaluate_layers(runner.state_mut());
        assert_eq!(runner.state().objects[&bear].controller, P1);
        assert_eq!(runner.state().objects[&artifact].controller, P0);
        assert_eq!(runner.state().objects[&other_bear].controller, P0);
    }

    /// A winning-branch instruction with its own announced player occurrence,
    /// independent of the coin parent's incoming context.
    fn declaring_branch(effect: Effect) -> AbilityDefinition {
        let mut branch = AbilityDefinition::new(AbilityKind::Spell, effect);
        branch.declares_chosen_group =
            Some(crate::types::ability::ChosenGroupId::declared_player(0));
        branch
    }

    fn opponent() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
    }

    /// Goblin Lyre shape: "If you win the flip, ~ deals 2 damage to target
    /// opponent or planeswalker." with P2 (not the default first opponent) announced.
    #[test]
    fn announced_player_reaches_a_declaring_win_branch() {
        let (mut state, _creature, source) = game_losing_the_flip();
        state.rng = GameRng::seed_from_u64(seed_for(&[true]));
        let win = declaring_branch(Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 2 },
            target: opponent(),
            damage_source: None,
            excess: None,
        });
        let mut ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(Box::new(win)),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        crate::game::ability_utils::assign_targets_in_chain(
            &state,
            &mut ability,
            &[TargetRef::Player(P2)],
        )
        .expect("announce the win branch's player");
        let before = state.players.iter().map(|p| p.life).collect::<Vec<_>>();

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::CoinFlipped { won: true, .. })),
            "reach: a won flip"
        );
        assert_eq!(state.players[2].life, before[2] - 2, "the announced player");
        assert_eq!(state.players[1].life, before[1]);
    }

    /// Ral Zarek, Guest Lecturer -7 shape: five flips, the announced opponent
    /// skips one turn per heads.
    #[test]
    fn announced_player_reaches_every_declaring_win_branch_of_a_multi_flip() {
        let (mut state, _creature, source) = game_losing_the_flip();
        state.rng = GameRng::seed_from_u64(seed_for(&[true, true, true, true, false]));
        let win = declaring_branch(Effect::SkipNextTurn {
            target: opponent(),
            count: QuantityExpr::Fixed { value: 1 },
        });
        let mut ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 5 },
                    call: CoinFlipCall::Called,
                },
                win_effect: Some(Box::new(win)),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        crate::game::ability_utils::assign_targets_in_chain(
            &state,
            &mut ability,
            &[TargetRef::Player(P2)],
        )
        .expect("announce the win branch's player");

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let heads = events
            .iter()
            .filter(|e| matches!(e, GameEvent::CoinFlipped { won: true, .. }))
            .count();
        assert_eq!(heads, 4, "reach: four heads");
        let skips = |player: usize| state.turns_to_skip.get(player).copied().unwrap_or(0);
        assert_eq!(
            skips(2),
            4,
            "the announced opponent skips one turn per heads"
        );
        assert_eq!(skips(1), 0);
    }

    /// Runs "Flip <count> coins. For each flip you win, put a +1/+1 counter on
    /// ~", with "and you gain 1 life" where `and_gain_life`, through `resolve_effect` (which opens the node's instruction scope)
    /// with the given draws, and returns the `CounterAdded` leads on the source.
    /// No printed fixed-count run of more than one flip in the checked corpus
    /// places counters in a per-flip branch. Goblin Traprunner has that
    /// structure with a token reward. Chaotic Goo places a counter after a
    /// single flip, and Crazed Firecat places counters after an until-loss run.
    fn per_flip_counter_leads(
        count: i32,
        draws: &[bool],
        and_gain_life: bool,
    ) -> (
        Vec<GameEvent>,
        Vec<Option<crate::types::game_state::InstructionLead>>,
    ) {
        let (mut state, _creature, source) = game_losing_the_flip();
        state.rng = GameRng::seed_from_u64(seed_for(draws));
        let mut win = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
        );
        if and_gain_life {
            win.sub_ability = Some(Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
            )));
        }
        let ability = bound_coin(
            Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: count },
                    call: CoinFlipCall::Called,
                },
                win_effect: Some(Box::new(win)),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        let mut events = Vec::new();
        crate::game::effects::resolve_effect(&mut state, &ability, &mut events).unwrap();
        let leads = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CounterAdded {
                    object_id,
                    instruction_lead,
                    ..
                } if *object_id == source => Some(*instruction_lead),
                _ => None,
            })
            .collect();
        (events, leads)
    }

    /// CR 705.2 + CR 608.2c: the per-flip branches of a multi-flip run ("Flip
    /// two coins. For each flip you win, ...") are one instruction expanded by
    /// a count, so their placements share the counted-repeat fence (no lead,
    /// one group per recipient). Counters alone are placed at once, which is one
    /// placement with its own lead. A single flip ("Flip a coin. If you win the
    /// flip, ...") is no repetition: its placement keeps its own lead.
    #[test]
    fn exactly_run_branch_placements_share_the_fence() {
        let (events, leads) = per_flip_counter_leads(2, &[true, true], true);
        let wins = events
            .iter()
            .filter(|e| matches!(e, GameEvent::CoinFlipped { won: true, .. }))
            .count();
        assert_eq!(wins, 2, "reach: both flips were won");
        assert_eq!(leads.len(), 2, "reach: each won flip placed a counter");
        assert_eq!(
            leads,
            vec![None, None],
            "the branches of a multi-flip run carry no instruction lead"
        );

        let (events, leads) = per_flip_counter_leads(2, &[true, true], false);
        let placed: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CounterAdded { count, .. } => Some(*count),
                _ => None,
            })
            .collect();
        assert_eq!(placed, [2], "both wins are paid by one placement");
        assert!(matches!(leads[..], [Some(_)]), "{leads:?}");

        let (events, leads) = per_flip_counter_leads(1, &[true], false);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::CoinFlipped { won: true, .. })),
            "reach: the single flip was won"
        );
        assert_eq!(leads.len(), 1, "reach: the won flip placed a counter");
        assert!(
            leads[0].is_some(),
            "a single flip is no repetition, so its placement keeps its lead"
        );
    }
}
