//! Typed, serializable suspension frames for ability resolution.
//!
//! This module deliberately models only suspended resolution work. Migrated
//! families use [`ResolutionStack`] as their runtime authority; unmigrated
//! families remain in their legacy `GameState` slots until their Phase-3 turn.

mod frame_vec;
mod public_zone_choices;
pub use public_zone_choices::{PublicZoneChoice, PublicZoneChoices, PublicZoneObject};

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

pub use frame_vec::ChildStackDepth;
use frame_vec::{FrameSlot, FrameVec};

use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    AbilityDefinition, ChosenGroupId, CoinFlipCall, CoinFlipResult, ContinuousEffectOnset,
    CostPaidObjectSnapshot, DieResultBranch, DieRollIgnoreRule, DieRollModifier,
    DiscardedCardResult, Effect, EffectKind, ForwardedResultContext, ObjectScope,
    ParentTargetMissingReason, QuantityExpr, QuantityRef, ResolvedAbility, RevealedCardsByPlayer,
    TargetRef,
};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    AbilityOnsetRecord, BatchDeliveryStage, ChangeZoneMemberEntry, CostResume, DrainStatus,
    DrawSequenceStack, GameState, GameStateDecode, GameStateDecodeMode, LogicalZoneChangeGroup,
    LogicalZoneChangeTerminalOutcome, ParentTargetOccurrences, PayCostKind, PendingBatchDeliveries,
    PendingChangeZoneIteration, PendingChooseOneOf, PendingComponentDeliveryParent,
    PendingConniveReentry, PendingContinuation, PendingCopyTokenResolution,
    PendingCounterAdditionQueue, PendingCounterMoveQueue, PendingCounterPostAction,
    PendingCounterRemoval, PendingCounterRemovalQueue, PendingDebugCardEntries,
    PendingEachPlayerCopyChosen, PendingLifeTotalAssignment, PendingMultiDraw,
    PendingPerCategoryZoneChoice, PendingPerPlayerZoneChoice, PendingRepeatIteration,
    PendingRepeatUntil, PendingSpellResolution, PendingVoteBallotIteration,
    PendingZoneChangeDelivery, PostReplacementDrain, PostReplacementDrainDispatch,
    PostReplacementDrainStack, PostReplacementFrameId, RepeatIterationChoice, ResidentDrainPolicy,
    ResolvingTriggerContext, StagedBatchMemberState, WaitingFor, ABILITY_ONSET_RECORD_FIELD,
};
use crate::types::identifiers::{
    DiscardFrameId, LogicalZoneChangeGroupId, ObjectId, ObjectIncarnationRef, TrackedSetId,
};
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::resolved_commands::ResolvedTurnTally;
use crate::types::zones::{EtbTapState, Zone};

/// The complete shipped draw authority carried by one `MultiDraw` frame.
///
/// The plan's designed `DrawResolutionState` was never shipped. The actual
/// model is a draw-sequence stack plus the dedicated exact-subject connive
/// re-entry link. General replacement drains stay in their own adjacent
/// `PostReplacement` frame, where a `DrainStatus::Paused` entry proves the
/// parent/child relationship while the draw is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiDrawFrame {
    pub draw_sequences: DrawSequenceStack,
    /// The exact conniver snapshot remains inside its active draw authority so
    /// an adjacent paused PostReplacement parent stays the draw's immediate
    /// predecessor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connive_reentry: Option<PendingConniveReentry>,
}

/// CR 701.9a + CR 614.1: One discard operation's serializable authority.
/// Replacement choices may suspend the operation, but only terminal delivery
/// may append the captured hand-time result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscardFrame {
    pub id: DiscardFrameId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<ObjectId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<DiscardedCardResult>,
}

/// CR 603.12a + CR 608.2c: A repeated optional-cost process parked at one
/// payment decision. The count belongs to this one process and remains in its
/// frame through the reflexive modal prompt after the last payment driver has
/// completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRepeatedOptionalPayment {
    pub payment_unit: Box<ResolvedAbility>,
    pub reflexive: Box<ResolvedAbility>,
    pub remaining: u32,
}

/// The complete parked repeated optional-payment authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatedOptionalPaymentFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Box<PendingRepeatedOptionalPayment>>,
    pub optional_cost_payments_this_resolution: u32,
}

/// CR 101.4 + CR 608.2d: the responders a continuing any-player poll still owes
/// an offer, carried while the accepted action's own child prompt owns the stack
/// top.
///
/// CR 101.4 polls every eligible player, so an acceptance whose action stays
/// available (see `acceptance_leaves_the_option_open`) must still reach the
/// responders after it. When the accepted action resolves to completion the next
/// offer is installed immediately and this is never set. When that action
/// instead suspends on a prompt of its own — a CR 616.1 replacement-ordering
/// choice, say — the poll cannot also own the prompt (only one frame may), so
/// the cursor parks here and arms once the frames above it are gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedOpponentMayPoll {
    /// The responder owed the next offer.
    pub next: PlayerId,
    /// The responders after `next`, in CR 101.4 turn order.
    pub remaining: Vec<PlayerId>,
    /// The prompt's decision subject, preserved verbatim so the re-offer asks
    /// the same question about the same object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_subject_id: Option<ObjectId>,
    pub source_id: ObjectId,
    /// Captured source display name, preserved so the re-offer names the same
    /// source the first offer did. Display-only.
    #[serde(
        default,
        skip_serializing_if = "crate::types::display_only::DisplayOnly::is_none"
    )]
    pub source_display_name: crate::types::display_only::DisplayOnly<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// CR 701.20e + CR 609.3: the logical library and actual size of a private look.
/// Only the presentation for the immediately following offer may use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookEvidence {
    pub library: PlayerId,
    pub count: u32,
}

/// The complete parked optional-effect authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionalEffectFrame {
    #[serde(
        default,
        skip_serializing_if = "crate::types::display_only::DisplayOnly::is_none"
    )]
    pub completed_look: crate::types::display_only::DisplayOnly<Option<LookEvidence>>,
    pub ability: Box<ResolvedAbility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_event: Option<GameEvent>,
    /// CR 603.2c + CR 608.2: the plural batched-trigger event list mirroring
    /// `GameState::current_trigger_events`, so an effect that reads the whole
    /// event batch (e.g. `Effect::ReproduceEventCounters`) still sees every
    /// occurrence when the "may" decision resumes resolution — the singular
    /// `trigger_event` alone drops the batch's other occurrences.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trigger_events: Vec<GameEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_match_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_total: Option<u32>,
    /// CR 608.2c: the resolving instruction-result frame survives a choice
    /// prompt, including save/reload before its named result is published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_result_occurrence: Option<crate::types::game_state::ReturnResultOccurrenceId>,
    /// CR 614.6 + CR 615.5 + CR 608.2c + CR 608.2d: `Some` when this "may" was reached inside a
    /// replacement's own action that owns an amount. The answer resumes that action, so its
    /// "that much" is still the amount the replacement replaced or prevented (Channel Harm: "If
    /// damage is prevented this way, you may have Channel Harm deal that much damage to target
    /// creature."). Captured when the offer is made (`quantity::current_replacement_action`),
    /// like `PendingContinuation::replacement_action`. Re-entered by every resolution of this
    /// frame's ability. Serde-defaulted: a save taken at the prompt before this field existed
    /// resumes outside the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_action: Option<crate::types::game_state::ReplacementActionScope>,
    /// `Some` when this frame is a parked any-player poll cursor rather than a
    /// live offer: it owns no prompt, so its gate is [`FrameGate::AfterChild`]
    /// and it arms in `resume_resolution_frames` once the frames above it are
    /// gone. Mirrors [`CipherEncodeStage::Parked`] and
    /// [`RepeatedOptionalPaymentFrame::pending`], whose gates are likewise a
    /// direct choice only while they actually hold a live offer. Legacy saves
    /// default to `None`, i.e. an ordinary live offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_poll: Option<Box<ParkedOpponentMayPoll>>,
    /// CR 605.3a + CR 608.2d: who owns the live prompt while this offer is
    /// pending — the frame itself ([`OptionalEffectPromptOwner::Frame`]), or a
    /// mana ability the payer activated at the offer that is asking its own
    /// question ([`OptionalEffectPromptOwner::ManaAbility`]). Legacy saves
    /// default to `Frame`, i.e. an ordinary live offer.
    #[serde(default, skip_serializing_if = "OptionalEffectPromptOwner::is_frame")]
    pub prompt_owner: OptionalEffectPromptOwner,
}

/// CR 605.3a + CR 608.2d: the owner of an [`OptionalEffectFrame`]'s prompt.
/// Mana abilities function while a spell or ability is resolving, so at a
/// "you may pay {cost}" offer (Extort) the payer may activate one to build
/// their pool before answering. When that ability asks its own question — a
/// `ChooseManaColor` prompt, its own `ManaAbilityManaPayment` window, a paused
/// cost move — the child pause owns the prompt and the frame waits on it like
/// every other [`FrameGate::AfterChild`] owner, exactly as a
/// [`OptionalEffectFrame::parked_poll`] cursor does. The completed (or
/// cancelled) ability's root hands the prompt back
/// (`mana_abilities::restore_optional_effect_offer`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OptionalEffectPromptOwner {
    /// The frame owns the live `WaitingFor::OptionalEffectChoice` prompt.
    #[default]
    Frame,
    /// A mana ability activated at the offer owns the live prompt; the offer
    /// returns when its root completes.
    ManaAbility,
}

impl OptionalEffectPromptOwner {
    /// Serde skip predicate: the default owner is omitted from the wire.
    pub fn is_frame(&self) -> bool {
        matches!(self, Self::Frame)
    }
}

impl OptionalEffectFrame {
    /// CR 608.2d: a live offer of `ability`'s "may", carrying the resolution context its answer
    /// resumes in. Mirrors `PendingContinuation::new`, which captures its own.
    pub(crate) fn live_offer(ability: ResolvedAbility, state: &GameState) -> Self {
        Self {
            ability: Box::new(ability),
            // CR 608.2: capture the triggering event in lockstep with the stashed ability while
            // `current_trigger_event` is still live (we are inside `execute_effect`). Restored
            // when the optional decision resumes so an optional ("may") trigger's effect
            // resolves `TriggeringPlayer` and other event-context refs exactly as a
            // non-optional trigger would.
            trigger_event: state.current_trigger_event.clone(),
            // CR 603.2c + CR 608.2: capture the PLURAL event batch in lockstep so a "you may"
            // reproduction (Captain Marvel, Apex Avenger) folds every `CounterAdded` occurrence
            // when the decision resumes.
            trigger_events: state.current_trigger_events.clone(),
            // CR 603.2c + CR 608.2: mirror the batched-trigger subject count so a "you may"
            // sub-ability of a batched trigger (Ur-Dragon's optional permanent-from-hand
            // sub-effect) resumes with the same `EventContextAmount` the pre-pause resolution
            // observed.
            trigger_match_count: state.current_trigger_match_count,
            damage_total: state.current_trigger_damage_total,
            return_result_occurrence: state.active_return_result_occurrence,
            // CR 614.6 + CR 615.5: the replacement action this offer is made in, if it owns an
            // amount.
            replacement_action: crate::game::quantity::current_replacement_action(),
            completed_look: Default::default(),
            parked_poll: None,
            prompt_owner: OptionalEffectPromptOwner::Frame,
        }
    }
}

/// CR 705.1 + CR 614.1a: where a coin-flip run paused for a Krark's Thumb keep choice.
///
/// CR 608.2c: the position is everything the run needs to follow its remaining
/// instructions in order once the kept flip settles. Legacy kind syntax
/// (`Single`, `FlipN`, `UntilLose`) remains readable through
/// [`PendingCoinFlipKindWire`]; pre-v11 parked frames are nevertheless refused
/// because they did not preserve bound branches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PendingCoinFlipKindWire")]
pub enum PendingCoinFlipKind {
    /// CR 705.1: waiting for a keep choice over every coin on the table. `remaining` flips
    /// come after it: 0, except in a run split by the batch cap and in a save written before
    /// version 30, whose prompt held one flip of the run.
    Exactly { remaining: u32 },
    /// CR 705.2 + CR 608.2c: flips won so far in this run, before the paused one. Their
    /// rewards are still owed: they are paid after the losing flip.
    UntilLoss { wins_so_far: u32 },
    /// CR 608.2c: waiting beneath the paused branch of one flip. `kept` are the results still
    /// owed their branch, in flip order, already published; then `remaining` flips are owed.
    /// With nothing left in either, only the end of the run is owed.
    Settling {
        kept: Vec<CoinFlipResult>,
        remaining: u32,
        /// CR 705.3: the result indicated for the set the `remaining` flips belong to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        indicated: Option<CoinFlipResult>,
        /// CR 705.2: whether the run's flips are won and lost or only show a face, as the
        /// keep prompt's `call`. Absent when a run parked by an older build got here.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<CoinFlipCall>,
    },
    /// CR 608.2c + CR 705.2: waiting beneath the paused lose branch, or a paused reward, of
    /// an until-loss run; `owed_wins` rewards follow.
    Rewards { owed_wins: u32 },
}

impl PendingCoinFlipKind {
    /// Whether the run waits for a branch above it, rather than owning a keep prompt.
    pub const fn follows_a_branch(&self) -> bool {
        match self {
            Self::Settling { .. } | Self::Rewards { .. } => true,
            Self::Exactly { .. } | Self::UntilLoss { .. } => false,
        }
    }

    /// Whether a branch, flip or reward is still owed once the branch above finishes.
    pub fn owes_work_after_branch(&self) -> bool {
        match self {
            Self::Settling {
                kept, remaining, ..
            } => !kept.is_empty() || *remaining > 0,
            Self::Rewards { owed_wins } => *owed_wins > 0,
            Self::Exactly { .. } | Self::UntilLoss { .. } => false,
        }
    }
}

/// CR 608.2c: Lexical inputs to the selected coin branch, separate from its
/// independently announced targets. Forwarded results preserve the distinction
/// between no producer, a completed empty producer, and a populated result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlipBranchContext {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen_players: Vec<PlayerId>,
    #[serde(default)]
    pub parent_occurrences: ParentTargetOccurrences,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_result_context: Option<Box<ForwardedResultContext>>,
    /// CR 608.2b: empty incoming occurrences can still name an unavailable
    /// announcement, rather than an unassigned reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_target_missing_reason: Option<ParentTargetMissingReason>,
}

impl FlipBranchContext {
    /// CR 400.7: capture every incoming occurrence, preserving existing pins.
    /// Resolution-time choices fill only missing pins at this live handoff,
    /// never during restore. A missing live object remains unpinned and the
    /// parked-frame writer refuses it rather than emitting an unrestorable save.
    pub fn from_ability(ability: &ResolvedAbility, state: &GameState) -> Self {
        Self {
            chosen_players: ability.chosen_players.clone(),
            parent_occurrences: {
                let mut occurrences = ParentTargetOccurrences::of(ability);
                occurrences.pins.resize(occurrences.targets.len(), None);
                for (target, pin) in occurrences.targets.iter().zip(&mut occurrences.pins) {
                    if pin.is_some() {
                        continue;
                    }
                    if let TargetRef::Object(id) = target {
                        *pin = ability
                            .context
                            .forwarded_result_context
                            .as_deref()
                            .and_then(|context| {
                                context
                                    .object_incarnations
                                    .iter()
                                    .find(|pin| pin.object_id == *id)
                                    .copied()
                            })
                            .or_else(|| {
                                ability
                                    .target_incarnations
                                    .iter()
                                    .find(|pin| pin.object_id == *id)
                                    .copied()
                            })
                            .or_else(|| {
                                state.objects.get(id).map(
                                    crate::types::identifiers::ObjectIncarnationRef::from_object,
                                )
                            });
                    }
                }
                occurrences
            },
            forwarded_result_context: ability
                .context
                .forwarded_result_context
                .as_deref()
                .cloned()
                .map(Box::new),
            parent_target_missing_reason: ability.parent_target_missing_reason,
        }
    }

    /// CR 400.7: both persistence directions require captured object identity.
    /// Neither writing nor restoring can invent a pin from a later board.
    fn validate_incoming_pins(&self) -> Result<(), String> {
        let incoming = &self.parent_occurrences;
        crate::game::target_occurrences::pins_align_with(&incoming.targets, &incoming.pins)
            .map_err(|error| error.to_string())?;
        if incoming.targets.iter().enumerate().any(|(index, target)| {
            matches!(target, TargetRef::Object(_))
                && incoming.pins.get(index).is_none_or(Option::is_none)
        }) {
            return Err(
                "INVALID_COIN_BRANCH_BINDINGS: incoming object reference is missing its pin".into(),
            );
        }
        if let Some(context) = self.forwarded_result_context.as_deref() {
            let mut pins = context.object_incarnations.iter();
            for target in &context.targets {
                if let TargetRef::Object(id) = target {
                    if pins.next().is_none_or(|pin| pin.object_id != *id) {
                        return Err("INVALID_COIN_BRANCH_BINDINGS: forwarded object pins do not match references".into());
                    }
                }
            }
            if pins.next().is_some() {
                return Err(
                    "INVALID_COIN_BRANCH_BINDINGS: forwarded object pins exceed references".into(),
                );
            }
        }
        Ok(())
    }

    /// `true` when the branch inherits nothing (the serialized default).
    pub fn is_empty(&self) -> bool {
        self.chosen_players.is_empty()
            && self.parent_occurrences.targets.is_empty()
            && self.forwarded_result_context.is_none()
            && self.parent_target_missing_reason.is_none()
    }
}

/// The persisted shapes of [`PendingCoinFlipKind`]: the current kinds plus the
/// pre-version-8 kinds, each mapped totally and losslessly onto a current kind.
///
/// Shape rules: the current-shape variants mirror [`PendingCoinFlipKind`] field for
/// field, so a later serde-defaulted frame field is a pure addition to both.
#[derive(Deserialize)]
enum PendingCoinFlipKindWire {
    Exactly {
        remaining: u32,
    },
    UntilLoss {
        wins_so_far: u32,
    },
    Settling {
        kept: Vec<CoinFlipResult>,
        remaining: u32,
        #[serde(default)]
        indicated: Option<CoinFlipResult>,
        #[serde(default)]
        call: Option<CoinFlipCall>,
    },
    Rewards {
        owed_wins: u32,
    },
    /// Legacy single flip: the same resume behaviour as `Exactly { remaining: 0 }`.
    Single,
    /// Legacy N-flip run: the same meaning as `Exactly { remaining }`.
    FlipN {
        remaining: u32,
    },
    /// Legacy until-loss run: the same meaning as `UntilLoss { wins_so_far }`.
    UntilLose {
        wins_so_far: u32,
    },
}

impl From<PendingCoinFlipKindWire> for PendingCoinFlipKind {
    fn from(wire: PendingCoinFlipKindWire) -> Self {
        match wire {
            PendingCoinFlipKindWire::Exactly { remaining }
            | PendingCoinFlipKindWire::FlipN { remaining } => Self::Exactly { remaining },
            PendingCoinFlipKindWire::Single => Self::Exactly { remaining: 0 },
            PendingCoinFlipKindWire::UntilLoss { wins_so_far }
            | PendingCoinFlipKindWire::UntilLose { wins_so_far } => Self::UntilLoss { wins_so_far },
            PendingCoinFlipKindWire::Settling {
                kept,
                remaining,
                indicated,
                call,
            } => Self::Settling {
                kept,
                remaining,
                indicated,
                call,
            },
            PendingCoinFlipKindWire::Rewards { owed_wins } => Self::Rewards { owed_wins },
        }
    }
}

/// CR 705.1 + CR 614.1a + CR 608.2c: Full resolution context and run position for a
/// coin-flip run paused at a Krark's Thumb keep choice, or beneath a paused branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCoinFlip {
    pub source_id: ObjectId,
    pub controller: PlayerId,
    /// CR 705.2: The player who flips (and therefore wins or loses) the coin.
    /// Current frames preserve this independently of the controller.
    pub flipper: PlayerId,
    /// Pristine announced branches, including their local target occurrences
    /// and legality verdicts. Each execution works from an independent copy.
    pub win_effect: Option<Box<ResolvedAbility>>,
    pub lose_effect: Option<Box<ResolvedAbility>>,
    pub kind: PendingCoinFlipKind,
    /// CR 608.2h: the creating ability's chain-root target list, carried
    /// across the Krark's Thumb keep-choice suspension so a counter-gated
    /// "that many" nested in `win_effect`/`lose_effect` still resolves
    /// against the live chain-root target once the flip's branch runs.
    pub chain_root_targets: Vec<TargetRef>,
    /// What the branches inherit across the keep-choice suspension.
    pub branch_context: FlipBranchContext,
    /// CR 608.2c + CR 400.7e: the suspension's owning scope. `Some` with empty
    /// channels clears foreign ambient authority; `None` preserves legacy no-push behavior.
    /// The hand-written wire below carries it under the same optional key.
    pub trigger_context: Option<ResolvingTriggerContext>,
}

// The runtime keeps its existing branch fields; the wire requires an explicit
// payload even for a bare flip. Missing legacy bindings must never become an
// apparently valid empty current frame.
impl Serialize for PendingCoinFlip {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.branch_context
            .validate_incoming_pins()
            .map_err(serde::ser::Error::custom)?;
        #[derive(Serialize)]
        struct Branches<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            won: Option<&'a ResolvedAbility>,
            #[serde(skip_serializing_if = "Option::is_none")]
            lost: Option<&'a ResolvedAbility>,
        }
        #[derive(Serialize)]
        struct Wire<'a> {
            source_id: ObjectId,
            controller: PlayerId,
            flipper: PlayerId,
            bound_branches: Branches<'a>,
            kind: &'a PendingCoinFlipKind,
            chain_root_targets: &'a [TargetRef],
            #[serde(skip_serializing_if = "FlipBranchContext::is_empty")]
            branch_context: &'a FlipBranchContext,
            #[serde(skip_serializing_if = "Option::is_none")]
            trigger_context: Option<&'a ResolvingTriggerContext>,
        }
        Wire {
            source_id: self.source_id,
            controller: self.controller,
            flipper: self.flipper,
            bound_branches: Branches {
                won: self.win_effect.as_deref(),
                lost: self.lose_effect.as_deref(),
            },
            kind: &self.kind,
            chain_root_targets: &self.chain_root_targets,
            branch_context: &self.branch_context,
            trigger_context: self.trigger_context.as_ref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PendingCoinFlip {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            source_id: ObjectId,
            controller: PlayerId,
            #[serde(default)]
            flipper: PlayerId,
            #[serde(default)]
            bound_branches: Option<crate::types::ability::ResolvedCoinBranches>,
            kind: PendingCoinFlipKind,
            #[serde(default)]
            chain_root_targets: Vec<TargetRef>,
            #[serde(default)]
            branch_context: FlipBranchContext,
            #[serde(default)]
            trigger_context: Option<ResolvingTriggerContext>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let branches = wire.bound_branches.ok_or_else(|| {
            serde::de::Error::custom(
                "INVALID_COIN_BRANCH_BINDINGS: parked coin flip is missing bound_branches",
            )
        })?;
        wire.branch_context
            .validate_incoming_pins()
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            source_id: wire.source_id,
            controller: wire.controller,
            flipper: wire.flipper,
            win_effect: branches.won.map(Box::new),
            lose_effect: branches.lost.map(Box::new),
            kind: wire.kind,
            chain_root_targets: wire.chain_root_targets,
            branch_context: wire.branch_context,
            trigger_context: wire.trigger_context,
        })
    }
}

/// CR 706.6 + CR 614.1a: Full resolution context for a die-roll resolver paused
/// at an "ignore the lowest roll" choice (Barbarian Class, Pixie Guide, Wyll).
///
/// CR 608.2c: the declared slot-context capture of a suspending ability,
/// taken through the single capture authority
/// (`targeting::capture_parked_slot_context`) while the ability is still in
/// scope. Carried as `Option` on the parked die-roll frames: `None` means no
/// capture ran (pre-M2 frames keep the legacy root path), while `Some` — even
/// with empty lists — is an authoritative capture the resume path must honor
/// instead of the legacy lists. The presence bit is structural: a `bool`
/// alongside separately writable lists cannot express "recorded empty".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedDeclarationPayload {
    /// CR 608.2c: the declared (target, pin) entries counted from the slot
    /// base. Resume indexes these — never the legacy chain-root list — so
    /// modal bases, downstream offsets, and repeated IDs resolve exactly
    /// like the live authority.
    #[serde(default)]
    pub targets: Vec<TargetRef>,
    /// CR 400.7: the announced pin of each declared entry, aligned with
    /// `targets`. Positional — repeated IDs keep distinct pins.
    #[serde(default)]
    pub target_pins: Vec<Option<ObjectIncarnationRef>>,
    /// CR 608.2b: the slot base's offset in root numbering, so resume judges
    /// the root-numbered illegality stamp at `ahead + index` like the live
    /// authority.
    #[serde(default)]
    pub ahead: usize,
    /// CR 608.2b + CR 608.2c: legally announced players by group at suspension.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_players: Vec<(ChosenGroupId, PlayerId)>,
}

/// The dice have all been rolled (`results` holds their NATURAL values) but no
/// `GameEvent::DieRolled` has been emitted yet: CR 706.6 says an ignored roll
/// "is considered to have never happened", so emission is deferred to
/// `roll_die::resume_after_ignore`, which emits only for the survivors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDieRoll {
    pub source_id: ObjectId,
    pub controller: PlayerId,
    /// CR 706.6: the player who rolled, and therefore the player who chooses
    /// which of several tied-lowest rolls to ignore.
    pub roller: PlayerId,
    /// CR 109.5 + CR 706.2: the printed controller the inline modifier read
    /// (`original_controller.unwrap_or(controller)`), captured independently
    /// of the roller so a scoped seat keeps reading "you" as the printed
    /// player after a suspension. `None` on pre-field frames, which keep the
    /// acting controller (the legacy read). Skipped on the wire when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_controller: Option<PlayerId>,
    /// CR 109.5 + CR 706.2: the ability's scoped-player binding, captured
    /// independently of the roller so a resumed `ControllerRef::ScopedPlayer`
    /// member read measures the same seat the inline path measured instead
    /// of falling back to the triggering player or printed controller.
    /// `None` on pre-field frames, which keep the legacy fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_player: Option<PlayerId>,
    pub targets: Vec<TargetRef>,
    pub sides: u8,
    /// CR 706.2 + CR 706.6: the NATURAL results — "the number indicated on the
    /// top face of the die before any modifiers" — in roll order. The ignore set
    /// is computed over THESE values, because CR 706.6 forbids any effect
    /// applying to an ignored roll and ranking it by its modified value would be
    /// such an effect. `modifier` is applied only to surviving dice, in
    /// `resume_after_ignore`.
    pub results: Vec<u8>,
    /// CR 706.6: one ignore rule per applied die-roll replacement, in
    /// application order. Each applied replacement independently instructs the
    /// roller to ignore a roll, so N stacked replacements ignore N rolls. Empty
    /// when no replacement applied (nothing is ignored).
    #[serde(default)]
    pub ignore_rules: Vec<DieRollIgnoreRule>,
    pub results_table: Vec<DieResultBranch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifier: Option<DieRollModifier>,
    /// CR 706.4 + CR 608.2: the value of `state.die_result_this_resolution` at
    /// the moment the keep-choice was raised. Captured because `apply()` clears
    /// the field on every action boundary, and `stack.rs` clears it at further
    /// reset points. Restored around the continuation drain, mirroring
    /// `choose_zone_trigger_context`. NOT the aggregate this roll produces —
    /// that is re-stamped by `resume_after_ignore`.
    ///
    /// SCOPE: this protects the `QuantityRef::EventContextAmount` cascade
    /// (`game/quantity.rs`), which is how most "equal to the result" cards read
    /// their die result. It does NOT protect
    /// `snapshot_resolution_context_quantity` (`game/effects/effect.rs`), which
    /// reverse-scans the `events` slice and never consults this field — that
    /// consumer's correctness comes from emission ordering instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub die_result: Option<i32>,
    /// CR 706.3a + CR 608.2c: the index into `results` at which the per-die
    /// results-table loop resumes.
    ///
    /// Each surviving die consults the results table independently, and a
    /// branch body may itself be interactive ("roll two d20; for each, target
    /// player discards a card"). When a branch suspends on its own
    /// `WaitingFor`, the instruction is only PARTLY done: the dice after the
    /// suspending one still owe their branches. This cursor is what lets the
    /// resume path re-enter the loop at the next unrolled die instead of
    /// restarting at zero (which would re-run every earlier branch) or
    /// abandoning the remainder (which would silently drop them).
    ///
    /// `running_total` and `rolled_any` travel with it for the same reason —
    /// the aggregate that "equal to the result(s)" card text reads (CR 706.4 —
    /// an ability without a results table specifies how to use its results)
    /// spans the whole instruction, so a mid-loop suspension must not lose the
    /// survivors already counted.
    #[serde(default)]
    pub next_index: usize,
    /// CR 706.4: sum of the surviving dice's post-modifier results counted so
    /// far, carried across a mid-loop branch suspension.
    #[serde(default)]
    pub running_total: i32,
    /// CR 706.4: whether any die has survived so far. Distinguishes "every roll
    /// was ignored" (stamp `None`) from "the surviving total happens to be 0".
    #[serde(default)]
    pub rolled_any: bool,
    /// CR 706.4 + CR 706.6: the surviving dice's post-modifier results counted
    /// so far, in roll order, carried across a mid-loop branch suspension so the
    /// completed instruction publishes every result to
    /// `GameState::die_results_this_resolution`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rolled_results: Vec<u8>,
    /// CR 706.6: the rolls the ignore rules DETERMINED must go, held across the
    /// tie-break prompt.
    ///
    /// With a stacked run of "ignore the lowest" the ignored set can be part
    /// forced and part chosen: over naturals `[4, 7, 7]` with two rules, the 4
    /// is not the roller's to keep and only the two 7s are a real choice. The
    /// prompt therefore offers ONLY the tied rolls, and this field carries the
    /// forced remainder so the resume path drops both halves together.
    #[serde(default)]
    pub forced_ignored: Vec<usize>,
    /// CR 608.2h: the creating ability's chain-root target list, carried
    /// across the CR 706.6 ignore choice AND any mid-loop results-branch
    /// suspension so a counter-gated "that many" nested in a results-table
    /// branch still resolves against the live chain-root target once that
    /// branch actually runs. `#[serde(default)]` for in-flight states
    /// serialized before this field existed.
    #[serde(default)]
    pub chain_root_targets: Vec<TargetRef>,
    /// CR 608.2c + CR 400.7e: the post-roll instruction's owning scope, retained
    /// unchanged across results-table child pauses. An explicit empty scope is
    /// distinct from unavailable authority in legacy frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_context: Option<ResolvingTriggerContext>,
    /// CR 608.2b: declared slots (chain-root numbering) stamped illegal as
    /// the chain began to resolve, captured at park time so a resumed
    /// indexed read applies the same legality the live slot authority
    /// would. `#[serde(default)]` for in-flight states serialized before
    /// this field existed.
    #[serde(default)]
    pub illegal_target_slots: Vec<usize>,
    /// CR 400.7: announced pins aligned position-for-position with
    /// `chain_root_targets` (`None` for players and unpinned occurrences),
    /// captured at park time so a resumed indexed read applies the same
    /// incarnation check the live slot authority would. Currency is
    /// evaluated at resume, not at park. `#[serde(default)]` for
    /// in-flight states serialized before this field existed.
    #[serde(default)]
    pub chain_root_target_pins: Vec<Option<ObjectIncarnationRef>>,
    /// CR 608.2c: the declared slot-context capture (see
    /// `CapturedDeclarationPayload`). `None` on pre-M2 frames — which keep
    /// the legacy root path — and on frames built without a capture;
    /// `Some`, even with empty lists, is authoritative on resume. Skipped on
    /// the wire when absent; `#[serde(default)]` for in-flight states
    /// serialized before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_capture: Option<CapturedDeclarationPayload>,
    /// CR 400.7: the suspending node's own positional pins, aligned with
    /// `targets`, for the local fallback and occurrence-aware parked reads.
    #[serde(default)]
    pub local_target_pins: Vec<Option<ObjectIncarnationRef>>,
    /// CR 400.7 + CR 603.7c: the keyed delayed-referent pins
    /// (`ResolvedAbility::target_incarnations`), captured at park time so a
    /// resumed indexed read applies the same eligibility guard the live
    /// slot authority would. Keyed by object id, not positional — an id
    /// with no entry passes (fail-open). Currency is evaluated at resume,
    /// not at park. `#[serde(default)]` for in-flight states serialized
    /// before this field existed.
    #[serde(default)]
    pub keyed_target_incarnations: Vec<ObjectIncarnationRef>,
    /// CR 608.2c: the live declared-player verdict
    /// (`filter::declared_target_player`), captured at park time so a
    /// resumed player-axis read answers exactly what the live path would.
    /// Carried separately from the mode-relative declared list, which
    /// cannot see an earlier mode's player. `None` (pre-capture frames and
    /// in-flight states serialized before this field existed) resumes
    /// through the legacy reconstruction.
    #[serde(default)]
    pub declared_player: Option<crate::game::filter::DeclaredPlayerTarget>,
    /// CR 706.3a + CR 608.2c: Enclosing chain's `chain_tracked_set_id` captured
    /// when this die roll began, carried across CR 706.6 keep choices and
    /// mid-loop results-table branch pauses so every surviving die's branch and
    /// any post-roll sibling sees the same pre-roll tracked set. Omitted on the
    /// wire when absent; v17 and earlier payloads decode as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_tracked_set_id: Option<TrackedSetId>,
}

/// CR 706.1 + CR 616.1: A die-roll INSTRUCTION parked across a replacement
/// ordering choice, before any die has been rolled.
///
/// `roll_die::resolve` proposes the instruction to the CR 614 pipeline before
/// touching the RNG. When two or more die-roll replacements apply (Barbarian
/// Class + Pixie Guide), CR 616.1 makes the affected player order them, which
/// suspends the resolver on `WaitingFor::ReplacementChoice` — and unlike the
/// CR 706.6 ignore choice, the dice do NOT exist yet, so `PendingDieRoll`
/// cannot carry it. This carrier retains the instruction's results table,
/// modifier, targets, source, and owning trigger scope so the resume path can
/// finish the roll with the fully-modified `ProposedEvent::RollDice`.
///
/// The `sides` and the die count both ride the proposed event, not this frame:
/// a replacement may change how many dice are rolled (CR 706.1), so re-reading
/// them from here would discard the very modification the choice was about.
///
/// `continuation` names WHICH caller finishes the roll. Not every die roll is an
/// `Effect::RollDie` resolution: the CR 703.4g roll-to-visit turn-based action
/// rolls a d6 with no resolution context at all, and its completion emits
/// `AttractionsRolledToVisit` / `AttractionVisited` instead of consulting a
/// results table. Both callers park the SAME frame and the resume path
/// dispatches on this tag, so a CR 616.1 ordering choice cannot silently drop
/// either roll.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDieRollInstruction {
    pub source_id: ObjectId,
    pub controller: PlayerId,
    /// CR 706.6: the player who rolls, and therefore the player who breaks an
    /// ignore tie once the dice exist.
    pub roller: PlayerId,
    /// CR 109.5 + CR 706.2: the printed controller the inline modifier
    /// reads, carried across the CR 616.1 choice so it survives into the
    /// `PendingDieRoll` this instruction produces. `None` for frames built
    /// without a capture. Skipped on the wire when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_controller: Option<PlayerId>,
    /// CR 109.5 + CR 706.2: the ability's scoped-player binding, carried
    /// across the CR 616.1 choice so a resumed `ControllerRef::ScopedPlayer`
    /// member read measures the same seat the inline path measured instead
    /// of falling back to the triggering player or printed controller.
    /// `None` for frames built without a capture. Skipped on the wire when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_player: Option<PlayerId>,
    pub targets: Vec<TargetRef>,
    pub results_table: Vec<DieResultBranch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifier: Option<DieRollModifier>,
    /// CR 706.4 + CR 608.2: the value of `state.die_result_this_resolution` when
    /// the instruction was proposed. Same save/restore contract as
    /// `PendingDieRoll::die_result` — `apply()` clears the field on every action
    /// boundary, and the CR 616.1 ordering choice is such a boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub die_result: Option<i32>,
    /// CR 608.2c + CR 400.7e + CR 616.1: the rolling resolution's scope,
    /// captured before replacement ordering. Some(empty) clears foreign input;
    /// None preserves legacy no-push behavior and the non-resolution visit path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_context: Option<ResolvingTriggerContext>,
    /// Which caller owns the completion of this roll (see the type docs).
    #[serde(default)]
    pub continuation: DieRollContinuation,
    /// CR 608.2h: the creating ability's chain-root target list, carried
    /// across the CR 616.1 replacement-ordering choice so it survives into
    /// the `PendingDieRoll` this instruction produces. `#[serde(default)]`
    /// for in-flight states serialized before this field existed.
    #[serde(default)]
    pub chain_root_targets: Vec<TargetRef>,
    /// CR 608.2b: declared slots stamped illegal, carried across the CR
    /// 616.1 choice so they survive into the `PendingDieRoll` this
    /// instruction produces. `#[serde(default)]` for in-flight states
    /// serialized before this field existed.
    #[serde(default)]
    pub illegal_target_slots: Vec<usize>,
    /// CR 400.7: announced pins aligned with `chain_root_targets`, carried
    /// across the CR 616.1 choice so they survive into the `PendingDieRoll`
    /// this instruction produces. `#[serde(default)]` for in-flight states
    /// serialized before this field existed.
    #[serde(default)]
    pub chain_root_target_pins: Vec<Option<ObjectIncarnationRef>>,
    /// CR 608.2c: the declared slot-context capture (see
    /// `CapturedDeclarationPayload`), carried across the CR 616.1 choice so
    /// it survives into the `PendingDieRoll` this instruction produces.
    /// Skipped on the wire when absent; `#[serde(default)]` for in-flight
    /// states serialized before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_capture: Option<CapturedDeclarationPayload>,
    /// CR 400.7: the suspending node's positional pins aligned with
    /// `targets`, carried across the CR 616.1 choice. `#[serde(default)]`
    /// for in-flight states serialized before this field existed.
    #[serde(default)]
    pub local_target_pins: Vec<Option<ObjectIncarnationRef>>,
    /// CR 400.7 + CR 603.7c: the keyed delayed-referent pins, carried
    /// across the CR 616.1 choice so they survive into the `PendingDieRoll`
    /// this instruction produces. `#[serde(default)]` for in-flight states
    /// serialized before this field existed.
    #[serde(default)]
    pub keyed_target_incarnations: Vec<ObjectIncarnationRef>,
    /// CR 608.2c: the live declared-player verdict, carried across the
    /// CR 616.1 choice so it survives into the `PendingDieRoll` this
    /// instruction produces. `None` for frames built without a capture.
    #[serde(default)]
    pub declared_player: Option<crate::game::filter::DeclaredPlayerTarget>,
}

/// CR 706.1: Which caller finishes a parked die-roll instruction once a CR 616.1
/// replacement-ordering choice settles.
///
/// A die roll is not always a spell/ability resolution. The two production
/// origins differ in everything that happens AFTER the dice land — event
/// emission, whether a results table is consulted, and whether
/// `die_result_this_resolution` is stamped — so the parked frame names its owner
/// rather than letting the resume path infer one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DieRollContinuation {
    /// CR 706.3a: an `Effect::RollDie` resolution — apply the modifier, consult
    /// the results table, stamp the aggregate.
    #[default]
    Resolution,
    /// CR 701.52a + CR 703.4g: the roll-to-visit turn-based action — no results
    /// table, no modifier, no resolution stamp; each surviving result decides
    /// which Attractions are visited.
    RollToVisitAttractions,
}

/// CR 701.34a + CR 614.1a: Remaining proliferate actions after a count-modifying
/// replacement effect. Each completed `ProliferateChoice` drains one action;
/// when `remaining` reaches zero the originating effect resolves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingProliferateActions {
    pub actor: PlayerId,
    pub source_id: ObjectId,
    /// The instruction's result across all repetitions and counter choices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referent_set: Option<TrackedSetId>,
    pub remaining: u32,
}

/// CR 702.140c + CR 731.2a: Context stored when a mutating creature spell
/// resolves with a legal target. Resolution pauses until the spell's controller
/// chooses top or bottom via `GameAction::ChooseMutateMergeSide`; the typed
/// frame remains the sole authority until `merge::handle_mutate_merge_choice`
/// performs the merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingMutateMerge {
    /// The resolving mutate spell object (the card/token being merged onto the
    /// target). Retains its original owner so CR 731.3 can route it correctly.
    pub merging_id: ObjectId,
    /// The surviving battlefield creature. The merged permanent keeps THIS
    /// object's `ObjectId` (CR 731.2c continuity).
    pub target_id: ObjectId,
    /// The mutate spell's controller — the player who chooses top/bottom
    /// (CR 702.140c).
    pub controller: PlayerId,
    /// CR 400.7: historical frames may lack a recoverable original stack or target identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) spell_pin: Option<ObjectIncarnationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) host_pin: Option<ObjectIncarnationRef>,
    /// Current writers must explicitly own or acknowledge the merge report.
    pub(crate) report: MergeReport,
}

impl PendingMutateMerge {
    fn recorded_pins(
        &self,
        state: &GameState,
    ) -> (Option<ObjectIncarnationRef>, Option<ObjectIncarnationRef>) {
        let Some(entry) = state
            .resolving_stack_entry
            .as_ref()
            .filter(|entry| entry.id == self.merging_id)
        else {
            return (None, None);
        };
        let crate::types::game_state::StackEntryKind::Spell {
            ability,
            casting_variant: crate::types::game_state::CastingVariant::Mutate,
            ..
        } = &entry.kind
        else {
            return (None, None);
        };
        (
            state
                .resolving_stack_object
                .filter(|pin| pin.object_id == self.merging_id),
            ability
                .as_ref()
                .and_then(|ability| ability.target_pin_at(0))
                .filter(|pin| pin.object_id == self.target_id),
        )
    }

    fn recover_legacy_pins(&mut self, state: &GameState) {
        (self.spell_pin, self.host_pin) = self.recorded_pins(state);
    }

    pub(crate) fn validate(&self, state: &GameState) -> Result<(), String> {
        let (spell, host) = self.recorded_pins(state);
        if self.merging_id == self.target_id
            || self.spell_pin.is_some() && self.spell_pin != spell
            || self.host_pin.is_some() && self.host_pin != host
            || self.spell_pin.is_some_and(|pin| {
                pin.is_current(state)
                    && state.objects.get(&pin.object_id).is_some_and(|obj| {
                        obj.zone == crate::types::zones::Zone::Stack
                            && obj.controller != self.controller
                    })
            })
            || self.report == MergeReport::Owed
                && (self.spell_pin.is_none() || self.host_pin.is_none())
            || !matches!(state.waiting_for, WaitingFor::MutateMergeChoice { player, merging_id, target_id }
                if player == self.controller && merging_id == self.merging_id && target_id == self.target_id)
        {
            return Err(
                "mutate choice does not match its original resolving spell, target and chooser"
                    .into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MergeReport {
    Owed,
    Published,
}

/// CR 702.99a: Context stored when a Cipher spell has finished its own effects
/// and owes its controller the "you may exile this card encoded on a creature
/// you control" offer.
///
/// The frame exists so the offer OWNS its prompt like every other direct
/// choice. Before it existed, `begin_encode_choice` set `WaitingFor` with no
/// frame behind it; when the spell's own resolution was still paused on a
/// player answer (Hidden Strings: "You may tap or untap ..."), that overwrote
/// the live prompt, stranded its frame, and left the stack permanently invalid
/// — the next prompt of any kind then failed `validate` (issue #7470).
///
/// Ordering is the other half: the encode is the spell's LAST instruction, so
/// when a direct-choice owner is already active this frame is inserted as its
/// PARENT and arms only once that owner is consumed.
/// Whether a parked Cipher offer is already asking its question.
///
/// CR 702.99a + the single-prompt-owner invariant: only ONE frame may own the
/// live prompt, so an offer parked beneath the spell's own still-open choice
/// must not claim ownership yet. It becomes [`Self::Armed`] when
/// `resume_resolution_frames` reaches it, i.e. once the frames above it are
/// gone. Mirrors `RepeatedOptionalPaymentFrame`, whose gate is likewise a
/// direct choice only while it actually holds a pending offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CipherEncodeStage {
    /// Waiting for the spell's own effects to finish. Owns no prompt.
    Parked,
    /// Asking its controller which creature hosts the card.
    Armed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCipherEncode {
    /// Whether the offer currently owns the prompt.
    pub stage: CipherEncodeStage,
    /// The resolved Cipher card, held off the stack until the offer settles.
    pub card_id: ObjectId,
    /// The spell's controller — the player who chooses the host (CR 702.99a).
    pub controller: PlayerId,
    /// Legal hosts captured when the offer was parked. Re-validated against the
    /// live board by `handle_encode_choice`, which already re-checks the chosen
    /// creature, so a host that left the battlefield meanwhile simply declines.
    pub creatures: Vec<ObjectId>,
}

/// CR 508.4: an entrant put onto the battlefield attacking joins combat once its
/// entry has completed; this frame wakes after the entry's whole child stack.
///
/// Parked only when no logical owner resumes the move and the entrant's
/// as-enters continuation paused, at the child boundary the move captured before
/// its operation pushed its first frame. It owns no prompt: when it resumes it
/// leaves the stack, takes the seat the entrant's parked entry owes and seats it,
/// which may raise `WaitingFor::EntryAttackTargetChoice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEntryAttackSeat {
    /// The incarnation that entered (CR 400.7): a later one is not seated.
    pub entrant: ObjectIncarnationRef,
}

/// CR 800.4a: one logical zone-change owner a player-left-game sweep retires a
/// member from: a parked batch delivery or a paused `ChangeZone` iteration.
pub(crate) enum ZoneChangeOwnerMut<'a> {
    Batch(&'a mut PendingBatchDeliveries),
    ChangeZone(&'a mut PendingChangeZoneIteration),
}

/// The ChangeZone owner plus the only sidecar that is not already embedded in
/// `PendingChangeZoneIteration`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeZoneFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingChangeZoneIteration>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::types::deterministic_serde::option_hash_set"
    )]
    pub devour_eligible_snapshot: Option<HashSet<ObjectId>>,
    /// CR 608.2c: the ChangeZone family's structural parent for one
    /// staged batch child. Mutually exclusive with `pending`; holds no group,
    /// suffix or tail (the child owns the group and the completion owns the
    /// tail).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting_batch: Option<ChangeZoneBatchMarker>,
}

/// Identifies the staged batch a ChangeZone parent frame awaits. Structural
/// identity only: the marker holds no choice of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeZoneBatchMarker {
    pub group_id: LogicalZoneChangeGroupId,
    #[serde(default, skip_serializing_if = "BatchMarkerResidency::is_parked")]
    pub residency: BatchMarkerResidency,
}

/// Whether a marker's batch is parked on the stack or detached for a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BatchMarkerResidency {
    #[default]
    Parked,
    Detached,
}

impl BatchMarkerResidency {
    pub fn is_parked(&self) -> bool {
        matches!(self, Self::Parked)
    }
}

/// The complete parked continuation authority.
///
/// `ChooseFromZone` stores its narrow trigger-context sidecar beside the
/// continuation it will drain, not beside the independent per-category
/// iterator. Keeping it here prevents a legacy-to-typed-frame conversion from
/// dropping that sidecar at a save boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbilityContinuationFrame {
    pub pending: PendingContinuation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choose_zone_trigger_context: Option<ResolvingTriggerContext>,
}

/// The per-category zone-choice owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerCategoryZoneChoiceFrame {
    pub pending: PendingPerCategoryZoneChoice,
}

/// The one place that states every serializable family of suspended
/// resolution work. The variants intentionally mirror the exhaustive census;
/// a new pause family must be added here before it can cross the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ResolutionFrame {
    UnlessCompletion(Box<crate::game::stack::DetachedUnlessReport>),
    AbilityContinuation(AbilityContinuationFrame),
    RepeatFor(PendingRepeatIteration),
    RepeatUntil(PendingRepeatUntil),
    RepeatedOptionalPayment(RepeatedOptionalPaymentFrame),
    ChangeZone(Box<ChangeZoneFrame>),
    BatchDelivery(Box<PendingBatchDeliveries>),
    CounterMoves(PendingCounterMoveQueue),
    CounterRemovals(PendingCounterRemovalQueue),
    CounterAdditions(PendingCounterAdditionQueue),
    CopyToken(PendingCopyTokenResolution),
    DebugCardEntries(Box<PendingDebugCardEntries>),
    EachPlayerCopyChosen(PendingEachPlayerCopyChosen),
    ChooseOneOf(PendingChooseOneOf),
    VoteBallot(PendingVoteBallotIteration),
    PerPlayerZoneChoice(PendingPerPlayerZoneChoice),
    PerCategoryZoneChoice(PerCategoryZoneChoiceFrame),
    OptionalEffect(OptionalEffectFrame),
    CoinFlip(PendingCoinFlip),
    DieRoll(Box<PendingDieRoll>),
    Proliferate(PendingProliferateActions),
    MultiDraw(MultiDrawFrame),
    Discard(Box<DiscardFrame>),
    ConniveReentry(PendingConniveReentry),
    LifeTotalAssignment(PendingLifeTotalAssignment),
    SpellResolution(PendingSpellResolution),
    MutateMerge(PendingMutateMerge),
    CipherEncode(PendingCipherEncode),
    EntryAttackSeat(PendingEntryAttackSeat),
    PostReplacement(PostReplacementDrainStack),
}

/// The discriminant of a [`ResolutionFrame`], used by checked stack
/// transitions without exposing the backing vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FrameKind {
    UnlessCompletion,
    AbilityContinuation,
    RepeatFor,
    RepeatUntil,
    RepeatedOptionalPayment,
    ChangeZone,
    BatchDelivery,
    CounterMoves,
    CounterRemovals,
    CounterAdditions,
    CopyToken,
    DebugCardEntries,
    EachPlayerCopyChosen,
    ChooseOneOf,
    VoteBallot,
    PerPlayerZoneChoice,
    PerCategoryZoneChoice,
    OptionalEffect,
    CoinFlip,
    DieRoll,
    Proliferate,
    MultiDraw,
    Discard,
    ConniveReentry,
    LifeTotalAssignment,
    SpellResolution,
    MutateMerge,
    CipherEncode,
    EntryAttackSeat,
    PostReplacement,
}

impl ResolutionFrame {
    pub const fn kind(&self) -> FrameKind {
        match self {
            Self::UnlessCompletion(_) => FrameKind::UnlessCompletion,
            Self::AbilityContinuation(_) => FrameKind::AbilityContinuation,
            Self::RepeatFor(_) => FrameKind::RepeatFor,
            Self::RepeatUntil(_) => FrameKind::RepeatUntil,
            Self::RepeatedOptionalPayment(_) => FrameKind::RepeatedOptionalPayment,
            Self::ChangeZone(_) => FrameKind::ChangeZone,
            Self::BatchDelivery(_) => FrameKind::BatchDelivery,
            Self::CounterMoves(_) => FrameKind::CounterMoves,
            Self::CounterRemovals(_) => FrameKind::CounterRemovals,
            Self::CounterAdditions(_) => FrameKind::CounterAdditions,
            Self::CopyToken(_) => FrameKind::CopyToken,
            Self::DebugCardEntries(_) => FrameKind::DebugCardEntries,
            Self::EachPlayerCopyChosen(_) => FrameKind::EachPlayerCopyChosen,
            Self::ChooseOneOf(_) => FrameKind::ChooseOneOf,
            Self::VoteBallot(_) => FrameKind::VoteBallot,
            Self::PerPlayerZoneChoice(_) => FrameKind::PerPlayerZoneChoice,
            Self::PerCategoryZoneChoice(_) => FrameKind::PerCategoryZoneChoice,
            Self::OptionalEffect(_) => FrameKind::OptionalEffect,
            Self::CoinFlip(_) => FrameKind::CoinFlip,
            Self::DieRoll(_) => FrameKind::DieRoll,
            Self::Proliferate(_) => FrameKind::Proliferate,
            Self::MultiDraw(_) => FrameKind::MultiDraw,
            Self::Discard(_) => FrameKind::Discard,
            Self::ConniveReentry(_) => FrameKind::ConniveReentry,
            Self::LifeTotalAssignment(_) => FrameKind::LifeTotalAssignment,
            Self::SpellResolution(_) => FrameKind::SpellResolution,
            Self::MutateMerge(_) => FrameKind::MutateMerge,
            Self::CipherEncode(_) => FrameKind::CipherEncode,
            Self::EntryAttackSeat(_) => FrameKind::EntryAttackSeat,
            Self::PostReplacement(_) => FrameKind::PostReplacement,
        }
    }

    /// Whether this frame resides in `GameState::resolution_stack` at runtime.
    ///
    /// The typed-frame wire also carries the remaining legacy resolution authorities as
    /// frames. Those are projected back into their dedicated state fields on
    /// decode, so they may follow an active stack-resident child in wire order.
    const fn is_runtime_stack_resident(&self) -> bool {
        match self {
            Self::UnlessCompletion(_)
            | Self::AbilityContinuation(_)
            | Self::RepeatFor(_)
            | Self::RepeatUntil(_)
            | Self::RepeatedOptionalPayment(_)
            | Self::ChangeZone(_)
            | Self::BatchDelivery(_)
            | Self::CounterMoves(_)
            | Self::CounterRemovals(_)
            | Self::CounterAdditions(_)
            | Self::CopyToken(_)
            | Self::DebugCardEntries(_)
            | Self::EachPlayerCopyChosen(_)
            | Self::ChooseOneOf(_)
            | Self::VoteBallot(_)
            | Self::PerPlayerZoneChoice(_)
            | Self::PerCategoryZoneChoice(_)
            | Self::OptionalEffect(_)
            | Self::CoinFlip(_)
            | Self::DieRoll(_)
            | Self::Proliferate(_)
            | Self::MutateMerge(_)
            | Self::MultiDraw(_)
            | Self::Discard(_)
            | Self::ConniveReentry(_)
            | Self::LifeTotalAssignment(_)
            | Self::SpellResolution(_)
            | Self::CipherEncode(_)
            | Self::EntryAttackSeat(_)
            | Self::PostReplacement(_) => true,
        }
    }

    /// Parent continuations wake only after their child has completed. Direct
    /// choice frames are the prompt-owning family and will be checked against
    /// the concrete `WaitingFor` variant by the structural API.
    pub const fn gate(&self) -> FrameGate {
        match self {
            Self::RepeatedOptionalPayment(RepeatedOptionalPaymentFrame {
                pending: Some(_),
                ..
            }) => FrameGate::DirectChoice(DirectChoiceGate::RepeatedOptionalPayment),
            // CR 101.4 + the single-prompt-owner invariant: a parked poll cursor
            // carries the responders still owed an offer while the accepted
            // action's OWN prompt owns the stack top. It raises nothing in that
            // role — the child does — so it waits on that child like every other
            // `AfterChild` owner, exactly as a past-cursor-0 `DieRoll` and a
            // `Parked` Cipher offer do. Reporting `DirectChoice` here would
            // demand the top frame match an `OpponentMayChoice` that is not, and
            // must not be, the active prompt.
            Self::OptionalEffect(frame) if frame.parked_poll.is_some() => FrameGate::AfterChild,
            // CR 605.3a + CR 608.2d: while a mana ability activated at this
            // offer asks its own question, the child pause owns the prompt and
            // the frame waits on it, like a parked poll cursor above.
            Self::OptionalEffect(frame) => match frame.prompt_owner {
                OptionalEffectPromptOwner::Frame => {
                    FrameGate::DirectChoice(DirectChoiceGate::OptionalEffect)
                }
                OptionalEffectPromptOwner::ManaAbility => FrameGate::AfterChild,
            },
            // CR 614.1a + CR 608.2c: like the die roll below, the coin-flip frame serves
            // two roles. At a keep position it owns the prompt it raised. Once a branch
            // of the run has paused, the prompt is that branch's and the run waits for it.
            Self::CoinFlip(pending) => {
                if pending.kind.follows_a_branch() {
                    FrameGate::AfterChild
                } else {
                    FrameGate::DirectChoice(DirectChoiceGate::CoinFlipKeep)
                }
            }
            // CR 706.6 + CR 706.3a: the die-roll frame serves two distinct
            // roles, and its cursor is what tells them apart.
            //
            // At cursor 0 it is parked for the CR 706.6 ignore prompt, which it
            // RAISES itself (there is no child frame to wait on) — a
            // prompt-owning direct-choice frame. `AfterChild` would type-check
            // and is the wrong answer for that role.
            //
            // Past cursor 0 it is a mid-loop continuation: a results-table
            // branch suspended on ITS OWN prompt (CR 608.2c) and the frame was
            // re-parked underneath to carry the remaining dice. It owns no
            // prompt in that role — the branch's child does — so it waits on
            // that child exactly like every other `AfterChild` owner. Reporting
            // `DirectChoice` here would demand the top frame match a
            // `DieKeepChoice` that is not, and must not be, the active prompt.
            Self::DieRoll(pending) => {
                if pending.next_index == 0 {
                    FrameGate::DirectChoice(DirectChoiceGate::DieRollKeep)
                } else {
                    FrameGate::AfterChild
                }
            }
            Self::Proliferate(_) => FrameGate::DirectChoice(DirectChoiceGate::Proliferate),
            Self::MutateMerge(_) => FrameGate::DirectChoice(DirectChoiceGate::MutateMerge),
            Self::CipherEncode(PendingCipherEncode {
                stage: CipherEncodeStage::Armed,
                ..
            }) => FrameGate::DirectChoice(DirectChoiceGate::CipherEncode),
            Self::CipherEncode(PendingCipherEncode {
                stage: CipherEncodeStage::Parked,
                ..
            })
            | Self::UnlessCompletion(_)
            | Self::AbilityContinuation(_)
            | Self::RepeatFor(_)
            | Self::RepeatUntil(_)
            | Self::RepeatedOptionalPayment(RepeatedOptionalPaymentFrame {
                pending: None, ..
            })
            | Self::ChangeZone(_)
            | Self::BatchDelivery(_)
            | Self::CounterMoves(_)
            | Self::CounterRemovals(_)
            | Self::CounterAdditions(_)
            | Self::CopyToken(_)
            | Self::DebugCardEntries(_)
            | Self::EachPlayerCopyChosen(_)
            | Self::ChooseOneOf(_)
            | Self::VoteBallot(_)
            | Self::PerPlayerZoneChoice(_)
            | Self::PerCategoryZoneChoice(_)
            | Self::MultiDraw(_)
            | Self::Discard(_)
            | Self::ConniveReentry(_)
            | Self::LifeTotalAssignment(_)
            | Self::SpellResolution(_)
            // CR 508.4: the seat waits for the entry's whole child stack.
            | Self::EntryAttackSeat(_)
            | Self::PostReplacement(_) => FrameGate::AfterChild,
        }
    }
}

/// Whether the active frame owns the current direct prompt or waits until its
/// inner child returns to a resumable boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameGate {
    DirectChoice(DirectChoiceGate),
    AfterChild,
}

/// A concrete prompt that a direct-choice frame is permitted to consume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirectChoiceGate {
    RepeatedOptionalPayment,
    OptionalEffect,
    CoinFlipKeep,
    DieRollKeep,
    Proliferate,
    MutateMerge,
    CipherEncode,
}

impl DirectChoiceGate {
    const fn matches(self, waiting_for: &WaitingFor) -> bool {
        matches!(
            (self, waiting_for),
            (
                Self::RepeatedOptionalPayment,
                WaitingFor::OptionalEffectChoice { .. }
            ) | (
                Self::RepeatedOptionalPayment,
                WaitingFor::OpponentMayChoice { .. }
            ) | (
                Self::OptionalEffect,
                WaitingFor::OptionalEffectChoice { .. }
            ) | (Self::OptionalEffect, WaitingFor::OpponentMayChoice { .. })
                | (
                    Self::OptionalEffect,
                    WaitingFor::ResolutionOptionalPaymentChoice { .. }
                )
                | (
                    Self::OptionalEffect,
                    WaitingFor::PayCost {
                        kind: PayCostKind::Sacrifice,
                        resume: CostResume::Resolution,
                        ..
                    }
                )
                | (Self::CoinFlipKeep, WaitingFor::CoinFlipKeepChoice { .. })
                | (Self::DieRollKeep, WaitingFor::DieKeepChoice { .. })
                | (Self::Proliferate, WaitingFor::ProliferateChoice { .. })
                | (Self::MutateMerge, WaitingFor::MutateMergeChoice { .. })
                | (Self::CipherEncode, WaitingFor::CipherEncodeChoice { .. })
        )
    }
}

/// A checked structural-stack failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolutionStackError {
    #[error("resolution stack is empty")]
    Empty,
    #[error("resolution stack top is {actual:?}, expected {expected:?}")]
    UnexpectedTop {
        expected: FrameKind,
        actual: FrameKind,
    },
    #[error("a parent frame requires an active child")]
    NoActiveChild,
    #[error("no parked BatchDelivery owner carries logical group {0:?}")]
    NoBatchDeliveryOwner(crate::types::identifiers::LogicalZoneChangeGroupId),
    #[error(
        "child-stack boundary {child_stack_start} is not below the active child stack of length {stack_len}"
    )]
    InvalidChildBoundary {
        child_stack_start: ChildStackDepth,
        stack_len: usize,
    },
    #[error(
        "child-stack boundary {child_stack_start} has {actual:?} immediately below it, expected {expected:?}"
    )]
    UnexpectedChildBoundaryParent {
        child_stack_start: ChildStackDepth,
        expected: FrameKind,
        actual: FrameKind,
    },
    #[error("child-stack boundary {child_stack_start} does not retain the ChangeZone owner being re-parked")]
    MismatchedChangeZoneBoundaryOwner { child_stack_start: ChildStackDepth },
    #[error("top frame {frame:?} does not match waiting prompt {waiting_for}")]
    PromptMismatch {
        frame: FrameKind,
        waiting_for: &'static str,
    },
    #[error("resolution stack contains multiple direct-choice owners")]
    MultipleDirectChoiceOwners,
    #[error("invalid adjacent post-replacement and multi-draw pair: {0}")]
    InvalidAdjacentPair(&'static str),
    #[error("invalid embedded {frame:?} frame: {message}")]
    InvalidPayload { frame: FrameKind, message: String },
}

/// Where a frame that owns no prompt goes while another frame owns the live one.
///
/// Parking is not "insert below the top". Which position keeps the stack valid
/// depends on what is currently on it, and one shape answers differently:
/// `validate` requires a paused post-replacement/draw pair to stay immediately
/// adjacent (CR 614.11a + CR 121.6b — every action a replacement requires is
/// completed before the draw sequence resumes), and admits exactly one frame
/// above such a pair, the direct-choice owner holding the live prompt. Inserting
/// below the top lands INSIDE the pair in both of those shapes.
///
/// Naming the position makes the placement a decision the stack takes from its
/// own shape. A caller that instead guesses "below the top" and inspects an
/// `Err` afterwards has no way to recover: by then it has already retained its
/// card off the normal resolution route (issue #7496 review).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkedFramePlacement {
    /// Nothing is on the stack, so the parked frame is the only frame. This is
    /// reachable while a question is open: a live prompt need not have a frame
    /// behind it — a discard choice does not.
    OnlyFrame,
    /// Immediately below the active child — the ordinary case.
    BelowActiveChild,
    /// Immediately below a complete paused post-replacement/draw pair, i.e.
    /// outside it, whether that pair is the active operation itself or sits
    /// under the direct-choice owner of the choice it paused for.
    OutsidePausedDrawPair,
}

/// Where a later instruction parks while a replacement of an unfinished draw
/// sequence is paused ([`ResolutionStack::tail_placement_around_interrupted_draw`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterruptedDrawTail {
    /// On top of the draw: the replacement finishes before the sequence resumes.
    AboveDraw,
    /// Beneath the draw and its replacement: the whole sequence comes first.
    OutsideDraw,
}

/// An ordered, LIFO stack of suspended resolution work.
///
/// Its backing storage is intentionally private, and the privacy is enforced by
/// the type system rather than by convention: [`FrameVec`] hands out positions
/// only as opaque [`FrameSlot`]s minted from the top, from an adjacent frame, or
/// from a [`PostReplacementFrameId`]. A frame located any other way — by
/// scanning, by arithmetic on the length — yields a `usize`, and the only
/// thing that accepts one is [`FrameVec::frame_at_offset`], which hands back
/// a frame to read and never a position to address, so a positional search
/// still cannot be spent on a mutation even when it can be written.
/// See [`frame_vec`] for why that replaced a grep-based guard.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolutionStack {
    frames: FrameVec,
    /// The monotonic draw-frame allocator survives an abandoned MultiDraw
    /// frame, so a stale captured ID cannot alias a later instruction.
    #[serde(default)]
    next_draw_sequence_frame_id: u64,
    /// Monotonic allocator for operation-owned discard frames. It never
    /// rewinds, so a stale replacement event cannot bind to a later discard.
    #[serde(default)]
    next_discard_frame_id: u64,
    /// The LAST post-replacement frame id allocated in this stack — named for
    /// what it holds, not for the next value, because the two sibling
    /// allocators above are *next* allocators and conflating the conventions is
    /// what makes an off-by-one in `validate` look correct.
    ///
    /// Monotonic WITHIN AN ACTION, so a stale captured id cannot alias a later
    /// frame. It is NOT monotonic across actions: every failure path in
    /// `engine::apply_action_boundary_core` restores the whole state with
    /// `*state = boundary_snapshot`, which rewinds this counter along with the
    /// `frames` it numbered.
    ///
    /// The two sibling allocators above are NOT exempt from that rewind. All
    /// three are fields of this one `ResolutionStack`, `GameState` holds exactly
    /// one of those as `resolution_stack`, and `*state = boundary_snapshot` is a
    /// wholesale `GameState` assignment — so all three rewind identically. The
    /// siblings' flat "never rewinds" wording is scoped the same way this field's
    /// is, to within an action, and has simply not been corrected yet. Do not
    /// read it onto this field as though it stated a contrast, and do not take it
    /// as license to make this counter survive a rollback.
    ///
    /// The rewind is safe precisely BECAUSE it is not selective: a handle is
    /// unserialized and dies inside its synchronous dispatch, so every id this
    /// counter issued during the rolled-back action was already dead by the time
    /// the action failed, and the frames those ids named are rolled back in the
    /// same assignment. Reissuing a rolled-back id can therefore only ever
    /// re-number a frame that no live handle refers to. An allocator that
    /// survived the rollback while its frames did not would be the actual
    /// hazard, and is what this note exists to stop a future reader from
    /// "fixing" the field into.
    ///
    /// Allocation is pre-increment, so the first id in any stack is 1 and
    /// 0 is never a live id — but correctness does not rest on that: an
    /// unstamped frame is `None`, and no handle can carry `None`.
    #[serde(default)]
    last_post_replacement_frame_id: u64,
    /// Last presentation identity issued for a damage batch in this game.
    #[serde(
        default,
        skip_serializing_if = "crate::types::display_only::DisplayOnly::is_none"
    )]
    last_damage_batch_id: crate::types::display_only::DisplayOnly<Option<u64>>,
    /// Presentation identity scoped to delivery of a standalone damage result.
    #[serde(skip)]
    pub(crate) damage_result_batch_id: crate::types::display_only::DisplayOnly<Option<u32>>,
}

/// A dispatch handle bound to the identity of the frame that issued it.
///
/// [`PostReplacementDrainDispatch`] addresses an entry WITHIN a drain stack;
/// this pairs it with the [`PostReplacementFrameId`] of the frame that drain
/// stack belongs to, so the dispatcher's cleanup can find that frame wherever it
/// has since moved to (CR 616.1g nesting, continuation inserts). Both fields are
/// private and neither is serialized: the pair must not outlive its synchronous
/// dispatch, and persisting it would legitimise exactly the cross-round-trip
/// `Dispatching` status this fix exists to forbid.
///
/// Construction is confined to this module — there is deliberately no public
/// constructor and no `dispatch()` accessor. Note that in-module code, INCLUDING
/// this file's `#[cfg(test)] mod`, can still write a struct literal; unit rows
/// must nonetheless obtain every handle from
/// [`ResolutionStack::begin_active_post_replacement_dispatch`], because a
/// hand-built literal bypasses the stamp and the allocator commit and would go
/// green for the wrong reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentifiedPostReplacementDispatch {
    frame: PostReplacementFrameId,
    dispatch: PostReplacementDrainDispatch,
}

impl IdentifiedPostReplacementDispatch {
    /// The identity of the frame this dispatch belongs to.
    pub(crate) fn frame(self) -> PostReplacementFrameId {
        self.frame
    }
}

/// CR 800.4a: the exact staged owner of one action, captured once.
///
/// `component` is the child's captured parent boundary when the owner is a
/// linked component batch. It is part of the identity, so a later mutation can
/// never land on a different staged frame that merely shares the bounded top
/// window. Both parts come from the frame itself — never from a root census.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StagedOwnerIdentity {
    pub group: crate::types::identifiers::LogicalZoneChangeGroupId,
    pub component: Option<PendingComponentDeliveryParent>,
}

/// Synchronous provenance for a batch owner, captured before it produces
/// children or returned when it parks beneath a member's choice.
///
/// Access must still check the exact group and any component edge immediately
/// above it. Never serialize or retain this witness beyond that delivery call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetainedBatchOwner {
    group: LogicalZoneChangeGroupId,
    boundary: BatchOwnerBoundary,
}

impl RetainedBatchOwner {
    pub(crate) fn group(self) -> LogicalZoneChangeGroupId {
        self.group
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchOwnerBoundary {
    ActiveOrLinked,
    BeforeChild(ChildStackDepth),
    InsertedAtChild(ChildStackDepth),
}

/// How much resolution work is left: the stack depth, then the drain count of the active
/// post-replacement frame (or its paired parent), compared lexicographically. Positional on
/// purpose: a resume loop only needs a measure that strictly decreases while it makes progress,
/// not the subtree's identity (that is `ReplacementSubtreeBoundary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResolutionPosition {
    resolution_depth: usize,
    active_post_replacement_drains: usize,
}

impl ResolutionPosition {
    /// Strictly less work remains than at `before`: the stack is lower, or as high with fewer
    /// drains in the active post-replacement frame (lexicographic on ℕ×ℕ).
    pub(crate) fn is_strictly_inside(&self, before: &Self) -> bool {
        (self.resolution_depth, self.active_post_replacement_drains)
            < (
                before.resolution_depth,
                before.active_post_replacement_drains,
            )
    }
}

/// The unresolved ability a frame parks, if it parks one whole. `$as` is `as_ref` or `as_mut`.
macro_rules! paused_ability {
    ($frame:expr, $as:ident) => {
        match $frame {
            ResolutionFrame::AbilityContinuation(frame) => Some(frame.pending.chain.$as()),
            ResolutionFrame::RepeatFor(frame) => Some(frame.ability.$as()),
            ResolutionFrame::RepeatUntil(frame) => Some(frame.ability.$as()),
            ResolutionFrame::PerPlayerZoneChoice(frame) => Some(frame.ability.$as()),
            ResolutionFrame::PerCategoryZoneChoice(frame) => Some(frame.pending.ability.$as()),
            ResolutionFrame::OptionalEffect(frame) => Some(frame.ability.$as()),
            _ => None,
        }
    };
}

impl ResolutionStack {
    pub(crate) fn allocate_damage_batch_id(&mut self) -> u32 {
        // Keep the high-water mark for repetition strides. The event wire uses
        // its low 32 bits as a wrapping identity within one stream.
        let id = self.last_damage_batch_id().wrapping_add(1);
        self.restore_last_damage_batch_id(id);
        id as u32
    }

    pub(crate) fn last_damage_batch_id(&self) -> u64 {
        self.last_damage_batch_id.get().unwrap_or_default()
    }

    pub(crate) fn restore_last_damage_batch_id(&mut self, id: u64) {
        *self.last_damage_batch_id.get_mut() = (id != 0).then_some(id);
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Record the current stack depth, before running a child producer.
    ///
    /// This is the public face of the only [`ChildStackDepth`] constructor;
    /// even this module cannot build one directly, because the field is private
    /// to [`frame_vec`] and this module is its parent, not its descendant.
    pub fn capture_child_boundary(&self) -> ChildStackDepth {
        self.frames.capture_depth()
    }

    /// CR 608.2c: the coin-flip run a producer parked at `child_stack_start` beneath a
    /// paused branch. A run at its own keep prompt is not one: it has no branch above it.
    pub fn coin_flip_run_at_child_boundary(
        &self,
        child_stack_start: ChildStackDepth,
    ) -> Option<&PendingCoinFlip> {
        match self
            .frames
            .slot_at_captured_depth(child_stack_start)
            .and_then(|slot| self.frames.get(slot))
        {
            Some(ResolutionFrame::CoinFlip(frame)) if frame.kind.follows_a_branch() => Some(frame),
            Some(_) | None => None,
        }
    }

    /// CR 608.2c: does a producer's child stack rest on the undelivered batches of its
    /// own compound CreateToken event? The next instruction must then wait below them.
    pub fn token_event_delivery_at_child_boundary(
        &self,
        child_stack_start: ChildStackDepth,
    ) -> bool {
        match self
            .frames
            .slot_at_captured_depth(child_stack_start)
            .and_then(|slot| self.frames.get(slot))
        {
            Some(ResolutionFrame::CounterAdditions(queue)) => {
                queue.completion.as_ref().is_some_and(|completion| {
                    completion.post_actions.iter().any(|action| {
                        matches!(
                            action,
                            PendingCounterPostAction::ContinueTokenEventDelivery { .. }
                        )
                    })
                })
            }
            Some(_) | None => false,
        }
    }

    /// The `CopyToken` owner at the captured `child_stack_start`, if that frame is one.
    pub fn copy_token_at_child_boundary(
        &self,
        child_stack_start: ChildStackDepth,
    ) -> Option<&PendingCopyTokenResolution> {
        match self
            .frames
            .slot_at_captured_depth(child_stack_start)
            .and_then(|slot| self.frames.get(slot))
        {
            Some(ResolutionFrame::CopyToken(frame)) => Some(frame),
            Some(
                ResolutionFrame::AbilityContinuation(_)
                | ResolutionFrame::RepeatFor(_)
                | ResolutionFrame::RepeatUntil(_)
                | ResolutionFrame::RepeatedOptionalPayment(_)
                | ResolutionFrame::ChangeZone(_)
                | ResolutionFrame::BatchDelivery(_)
                | ResolutionFrame::CounterMoves(_)
                | ResolutionFrame::CounterRemovals(_)
                | ResolutionFrame::CounterAdditions(_)
                | ResolutionFrame::DebugCardEntries(_)
                | ResolutionFrame::EachPlayerCopyChosen(_)
                | ResolutionFrame::ChooseOneOf(_)
                | ResolutionFrame::VoteBallot(_)
                | ResolutionFrame::PerPlayerZoneChoice(_)
                | ResolutionFrame::PerCategoryZoneChoice(_)
                | ResolutionFrame::OptionalEffect(_)
                | ResolutionFrame::CoinFlip(_)
                | ResolutionFrame::DieRoll(_)
                | ResolutionFrame::Proliferate(_)
                | ResolutionFrame::MultiDraw(_)
                | ResolutionFrame::Discard(_)
                | ResolutionFrame::ConniveReentry(_)
                | ResolutionFrame::LifeTotalAssignment(_)
                | ResolutionFrame::SpellResolution(_)
                | ResolutionFrame::UnlessCompletion(_)
                | ResolutionFrame::MutateMerge(_)
                | ResolutionFrame::CipherEncode(_)
                | ResolutionFrame::EntryAttackSeat(_)
                | ResolutionFrame::PostReplacement(_),
            )
            | None => None,
        }
    }

    /// The mutable twin of [`Self::copy_token_at_child_boundary`]: the same slot
    /// lookup, so the two cannot disagree about which frame is the producer's.
    pub fn copy_token_at_child_boundary_mut(
        &mut self,
        child_stack_start: ChildStackDepth,
    ) -> Option<&mut PendingCopyTokenResolution> {
        let slot = self.frames.slot_at_captured_depth(child_stack_start)?;
        match self.frames.get_mut(slot) {
            Some(ResolutionFrame::CopyToken(frame)) => Some(frame),
            Some(
                ResolutionFrame::AbilityContinuation(_)
                | ResolutionFrame::RepeatFor(_)
                | ResolutionFrame::RepeatUntil(_)
                | ResolutionFrame::RepeatedOptionalPayment(_)
                | ResolutionFrame::ChangeZone(_)
                | ResolutionFrame::BatchDelivery(_)
                | ResolutionFrame::CounterMoves(_)
                | ResolutionFrame::CounterRemovals(_)
                | ResolutionFrame::CounterAdditions(_)
                | ResolutionFrame::DebugCardEntries(_)
                | ResolutionFrame::EachPlayerCopyChosen(_)
                | ResolutionFrame::ChooseOneOf(_)
                | ResolutionFrame::VoteBallot(_)
                | ResolutionFrame::PerPlayerZoneChoice(_)
                | ResolutionFrame::PerCategoryZoneChoice(_)
                | ResolutionFrame::OptionalEffect(_)
                | ResolutionFrame::CoinFlip(_)
                | ResolutionFrame::DieRoll(_)
                | ResolutionFrame::Proliferate(_)
                | ResolutionFrame::MultiDraw(_)
                | ResolutionFrame::Discard(_)
                | ResolutionFrame::ConniveReentry(_)
                | ResolutionFrame::LifeTotalAssignment(_)
                | ResolutionFrame::SpellResolution(_)
                | ResolutionFrame::UnlessCompletion(_)
                | ResolutionFrame::MutateMerge(_)
                | ResolutionFrame::CipherEncode(_)
                | ResolutionFrame::EntryAttackSeat(_)
                | ResolutionFrame::PostReplacement(_),
            )
            | None => None,
        }
    }

    pub fn last(&self) -> Option<&ResolutionFrame> {
        self.frames.last()
    }

    pub(crate) fn ability_continuations(&self) -> impl Iterator<Item = &PendingContinuation> {
        self.frames.iter().filter_map(|frame| match frame {
            ResolutionFrame::AbilityContinuation(frame) => Some(&frame.pending),
            _ => None,
        })
    }

    /// The ability continuations from the top of the stack down, mutably.
    pub(crate) fn ability_continuations_from_top_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut PendingContinuation> {
        self.frames
            .iter_mut()
            .rev()
            .filter_map(|frame| match frame {
                ResolutionFrame::AbilityContinuation(frame) => Some(&mut frame.pending),
                _ => None,
            })
    }

    pub(crate) fn next_draw_sequence_frame_id(&self) -> u64 {
        self.next_draw_sequence_frame_id
    }

    pub(crate) fn restore_next_draw_sequence_frame_id(&mut self, next_frame_id: u64) {
        self.next_draw_sequence_frame_id = next_frame_id;
    }

    pub(crate) fn next_discard_frame_id(&self) -> u64 {
        self.next_discard_frame_id
    }

    pub(crate) fn restore_next_discard_frame_id(&mut self, next_frame_id: u64) {
        self.next_discard_frame_id = next_frame_id;
    }

    pub(crate) fn last_post_replacement_frame_id(&self) -> u64 {
        self.last_post_replacement_frame_id
    }

    pub(crate) fn restore_last_post_replacement_frame_id(&mut self, last_frame_id: u64) {
        self.last_post_replacement_frame_id = last_frame_id;
    }

    /// Starts one discard operation and returns its unique provenance id.
    pub fn begin_discard(&mut self, source_id: Option<ObjectId>) -> DiscardFrameId {
        let id = DiscardFrameId(self.next_discard_frame_id);
        self.next_discard_frame_id = self.next_discard_frame_id.saturating_add(1);
        self.push_discard(DiscardFrame {
            id,
            source_id,
            results: Vec::new(),
        });
        id
    }

    pub(crate) fn observe_draw_sequence_frame_id(&mut self, next_frame_id: u64) {
        self.next_draw_sequence_frame_id = self.next_draw_sequence_frame_id.max(next_frame_id);
    }

    fn observe_discard_frame_id(&mut self, id: DiscardFrameId) {
        self.next_discard_frame_id = self.next_discard_frame_id.max(id.0.saturating_add(1));
    }

    /// Restores a v2 payload written before the outer allocator was serialized.
    /// The active frame's allocator is the lower bound, never a reset value.
    fn recover_draw_sequence_allocator(&mut self) {
        #[expect(clippy::disallowed_methods, reason = "allocator high-water mark")]
        let next_frame_id = self
            .frames
            .iter()
            .filter_map(|frame| match frame {
                ResolutionFrame::MultiDraw(draw) => Some(draw.draw_sequences.next_frame_id()),
                _ => None,
            })
            .max();
        if let Some(next_frame_id) = next_frame_id {
            self.observe_draw_sequence_frame_id(next_frame_id);
        }
    }

    /// Restores the monotonic discard allocator from persisted in-flight
    /// operations when an older wire payload omits its outer allocator.
    fn recover_discard_allocator(&mut self) {
        #[expect(clippy::disallowed_methods, reason = "allocator high-water mark")]
        let next_frame_id = self
            .frames
            .iter()
            .filter_map(|frame| match frame {
                ResolutionFrame::Discard(frame) => Some(frame.id.0.saturating_add(1)),
                _ => None,
            })
            .max();
        if let Some(next_frame_id) = next_frame_id {
            self.next_discard_frame_id = self.next_discard_frame_id.max(next_frame_id);
        }
    }

    /// Raise the post-replacement allocator above every id the restored frames
    /// already carry, so the next mint cannot collide with a persisted frame and
    /// so [`Self::validate`] accepts a payload whose outer allocator field was
    /// absent.
    ///
    /// That is its ONLY job, stated exactly. It does not provide the `>= 1`
    /// floor — allocation is pre-increment, so a fresh stack yields 1 without
    /// any recovery — and it does not provide uniqueness against unstamped
    /// frames, which are `None` and unaddressable by type.
    fn recover_post_replacement_frame_id_allocator(&mut self) {
        #[expect(clippy::disallowed_methods, reason = "allocator high-water mark")]
        let last_frame_id = self
            .frames
            .iter()
            .filter_map(|frame| match frame {
                ResolutionFrame::PostReplacement(drains) => drains.frame_id().map(|id| id.0),
                _ => None,
            })
            .max();
        if let Some(last_frame_id) = last_frame_id {
            self.last_post_replacement_frame_id =
                self.last_post_replacement_frame_id.max(last_frame_id);
        }
    }

    /// Compares runtime frames with the `GameState` equality contract.
    ///
    /// A Devour-only ChangeZone frame preserves a live CR 614.12a/614.13a
    /// eligibility constraint, but that transient snapshot was deliberately
    /// excluded from `GameState` equality before its migration. Keep that
    /// contract: omit a frame with no iteration owner, and compare an owner
    /// without its Devour sidecar. The derived stack equality remains strict for
    /// wire round-trip validation.
    pub(crate) fn game_state_eq(&self, other: &Self) -> bool {
        // Only a Devour-only sidecar (no iteration, no batch marker) is omitted.
        // An awaiting-batch marker is retained state: two states that differ in
        // marker presence or group must not compare equal.
        let is_devour_sidecar = |frame: &ResolutionFrame| {
            matches!(
                frame,
                ResolutionFrame::ChangeZone(change_zone)
                    if change_zone.pending.is_none() && change_zone.awaiting_batch.is_none()
            )
        };
        let mut left = self.frames.iter().filter(|frame| !is_devour_sidecar(frame));
        let mut right = other
            .frames
            .iter()
            .filter(|frame| !is_devour_sidecar(frame));

        loop {
            match (left.next(), right.next()) {
                (None, None) => return true,
                (
                    Some(ResolutionFrame::ChangeZone(left)),
                    Some(ResolutionFrame::ChangeZone(right)),
                ) => {
                    if left.pending != right.pending || left.awaiting_batch != right.awaiting_batch
                    {
                        return false;
                    }
                }
                (
                    Some(ResolutionFrame::MultiDraw(left)),
                    Some(ResolutionFrame::MultiDraw(right)),
                ) if left.draw_sequences.loop_equal(&right.draw_sequences)
                    && left.connive_reentry == right.connive_reentry => {}
                (Some(left), Some(right)) if left == right => {}
                (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) => return false,
            }
        }
    }

    /// Returns the active ability-continuation owner, if that family owns the
    /// stack top. This is deliberately a top-only view; callers must not use
    /// it to recover a buried parent continuation.
    pub fn active_ability_continuation(&self) -> Option<&AbilityContinuationFrame> {
        match self.last() {
            Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Every parked ability continuation, for load migrations that rewrite a
    /// legacy chain shape in place. It exposes only continuation payloads.
    pub(crate) fn ability_continuations_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut AbilityContinuationFrame> {
        self.frames.iter_mut().filter_map(|frame| match frame {
            ResolutionFrame::AbilityContinuation(frame) => Some(frame),
            _ => None,
        })
    }

    /// Mutable counterpart to [`Self::active_ability_continuation`].
    ///
    /// It exposes only the active typed payload, never an arbitrary frame.
    pub fn active_ability_continuation_mut(&mut self) -> Option<&mut AbilityContinuationFrame> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// CR 107.3f + CR 608.2c: the rider a paused resolution-time payment parked
    /// and marked with `announcement`, found by walking down from the top one
    /// adjacent frame at a time. Frames above it (an unmarked chain parked over
    /// the rider) are passed over untouched.
    ///
    /// The stack carries no per-resolution boundary marker, and none is needed:
    /// a mark exists only from the moment a payment prompt opens until that
    /// prompt's answer consumes it, only one payment prompt can be open at a time,
    /// and no other resolution starts while it is open. So at most one frame is
    /// marked, and the topmost marked frame is the open payment's own rider.
    pub(crate) fn x_announcement_rider_mut(
        &mut self,
        announcement: crate::types::game_state::ContinuationXAnnouncement,
    ) -> Option<&mut AbilityContinuationFrame> {
        let mut slot = self.frames.top();
        while let Some(current) = slot {
            if matches!(
                self.frames.get(current),
                Some(ResolutionFrame::AbilityContinuation(frame))
                    if frame.pending.x_announcement == Some(announcement)
            ) {
                return match self.frames.get_mut(current) {
                    Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
                    Some(
                        ResolutionFrame::RepeatFor(_)
                        | ResolutionFrame::RepeatUntil(_)
                        | ResolutionFrame::RepeatedOptionalPayment(_)
                        | ResolutionFrame::ChangeZone(_)
                        | ResolutionFrame::BatchDelivery(_)
                        | ResolutionFrame::CounterMoves(_)
                        | ResolutionFrame::CounterRemovals(_)
                        | ResolutionFrame::CounterAdditions(_)
                        | ResolutionFrame::CopyToken(_)
                        | ResolutionFrame::DebugCardEntries(_)
                        | ResolutionFrame::EachPlayerCopyChosen(_)
                        | ResolutionFrame::ChooseOneOf(_)
                        | ResolutionFrame::VoteBallot(_)
                        | ResolutionFrame::PerPlayerZoneChoice(_)
                        | ResolutionFrame::PerCategoryZoneChoice(_)
                        | ResolutionFrame::OptionalEffect(_)
                        | ResolutionFrame::CoinFlip(_)
                        | ResolutionFrame::DieRoll(_)
                        | ResolutionFrame::Proliferate(_)
                        | ResolutionFrame::MultiDraw(_)
                        | ResolutionFrame::Discard(_)
                        | ResolutionFrame::ConniveReentry(_)
                        | ResolutionFrame::LifeTotalAssignment(_)
                        | ResolutionFrame::SpellResolution(_)
                        | ResolutionFrame::UnlessCompletion(_)
                        | ResolutionFrame::MutateMerge(_)
                        | ResolutionFrame::CipherEncode(_)
                        | ResolutionFrame::EntryAttackSeat(_)
                        | ResolutionFrame::PostReplacement(_),
                    )
                    | None => None,
                };
            }
            slot = self.frames.below(current);
        }
        None
    }

    /// Returns the active continuation only when the exact discard operation
    /// is its immediate parent. This fixed adjacency is the authority that
    /// permits a Recruit result to cross a replacement pause; arbitrary stack
    /// searches would risk binding a sibling discard to the wrong child.
    pub fn active_ability_continuation_with_discard_parent_mut(
        &mut self,
        discard_id: DiscardFrameId,
    ) -> Option<&mut AbilityContinuationFrame> {
        let continuation = self.frames.top()?;
        let discard = self.frames.below(continuation)?;
        match (self.frames.get(discard), self.frames.get(continuation)) {
            (
                Some(ResolutionFrame::Discard(discard)),
                Some(ResolutionFrame::AbilityContinuation(_)),
            ) if discard.id == discard_id => {}
            _ => return None,
        }
        match self.frames.get_mut(continuation) {
            Some(ResolutionFrame::AbilityContinuation(continuation)) => Some(continuation),
            Some(_) | None => {
                unreachable!("checked direct continuation must retain its frame kind")
            }
        }
    }

    /// Returns the exact active continuation's discard parent when that parent
    /// immediately precedes it. This is deliberately positional rather than a
    /// stack search: terminal zone delivery may record provenance only for the
    /// discard operation that owns the active Recruit continuation.
    pub fn active_discard_parent_of_active_ability_continuation_mut(
        &mut self,
        discard_id: DiscardFrameId,
    ) -> Option<&mut DiscardFrame> {
        let continuation = self.frames.top()?;
        let discard = self.frames.below(continuation)?;
        match (self.frames.get(discard), self.frames.get(continuation)) {
            (
                Some(ResolutionFrame::Discard(discard)),
                Some(ResolutionFrame::AbilityContinuation(_)),
            ) if discard.id == discard_id => {}
            _ => return None,
        }
        match self.frames.get_mut(discard) {
            Some(ResolutionFrame::Discard(discard)) => Some(discard),
            Some(_) | None => unreachable!("checked direct discard must retain its frame kind"),
        }
    }

    /// Returns the active discard operation, or its exact direct parent when
    /// an ability continuation has already been parked above it. Terminal
    /// discard delivery owns either of these two adjacent shapes; it must not
    /// search through another active resolution frame for a matching ID.
    pub fn active_discard_or_direct_continuation_parent_mut(
        &mut self,
        discard_id: DiscardFrameId,
    ) -> Option<&mut DiscardFrame> {
        let active = self.frames.top()?;
        let discard = match self.frames.get(active) {
            Some(ResolutionFrame::Discard(discard)) if discard.id == discard_id => active,
            Some(ResolutionFrame::AbilityContinuation(_)) => {
                let below = self.frames.below(active)?;
                match self.frames.get(below) {
                    Some(ResolutionFrame::Discard(discard)) if discard.id == discard_id => below,
                    Some(_) | None => return None,
                }
            }
            Some(_) | None => return None,
        };
        match self.frames.get_mut(discard) {
            Some(ResolutionFrame::Discard(discard)) => Some(discard),
            Some(_) | None => unreachable!("checked discard frame must retain its frame kind"),
        }
    }

    /// Identifies the exact discard parent of the active continuation without
    /// exposing any non-adjacent frame.
    pub fn active_ability_continuation_discard_parent_id(&self) -> Option<DiscardFrameId> {
        let continuation = self.frames.top()?;
        let discard = self.frames.below(continuation)?;
        match (self.frames.get(discard), self.frames.get(continuation)) {
            (
                Some(ResolutionFrame::Discard(discard)),
                Some(ResolutionFrame::AbilityContinuation(_)),
            ) => Some(discard.id),
            _ => None,
        }
    }

    pub fn active_ability_continuation_discard_parent_result(
        &self,
        discard_id: DiscardFrameId,
    ) -> Option<crate::types::ability::DiscardedCardResult> {
        let continuation = self.frames.top()?;
        let discard = self.frames.below(continuation)?;
        match (self.frames.get(discard), self.frames.get(continuation)) {
            (
                Some(ResolutionFrame::Discard(frame)),
                Some(ResolutionFrame::AbilityContinuation(_)),
            ) if frame.id == discard_id => frame.results.first().cloned(),
            _ => None,
        }
    }

    /// Consume the active ability-continuation frame.
    pub fn take_active_ability_continuation(
        &mut self,
    ) -> Result<Option<AbilityContinuationFrame>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::AbilityContinuation(_)) => {
                let ResolutionFrame::AbilityContinuation(frame) =
                    self.pop_expected(FrameKind::AbilityContinuation)?
                else {
                    unreachable!("checked ability-continuation frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::AbilityContinuation,
                actual: frame.kind(),
            }),
        }
    }

    /// Consume only an active continuation that owns an Attach
    /// `EffectZoneChoice`; callers must never take a generic continuation just
    /// because the current UI prompt happens to be an Attach choice.
    pub fn take_active_attachment_choice_continuation(
        &mut self,
    ) -> Result<Option<AbilityContinuationFrame>, ResolutionStackError> {
        if !self
            .active_ability_continuation()
            .is_some_and(|frame| frame.pending.attachment_choice.is_some())
        {
            return Ok(None);
        }
        self.take_active_ability_continuation()
    }

    /// Consumes the active continuation, or its exact parent when a
    /// `BatchDelivery` child currently owns the stack top. The batch remains
    /// parked so its undelivered zone-change members settle before the enclosing
    /// resolution advances; this fixed two-frame shape is not a general search.
    pub fn take_active_ability_continuation_or_batch_delivery_child(
        &mut self,
    ) -> Result<Option<AbilityContinuationFrame>, ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::AbilityContinuation(_)) | None => {
                self.take_active_ability_continuation()
            }
            Some(ResolutionFrame::BatchDelivery(_)) => {
                let Some(child) = self.frames.top() else {
                    return Ok(None);
                };
                let Some(parent) = self.frames.below(child) else {
                    return Ok(None);
                };
                if !matches!(
                    self.frames.get(parent),
                    Some(ResolutionFrame::AbilityContinuation(_))
                ) {
                    return Ok(None);
                }
                self.frames.swap(parent, child);
                let ResolutionFrame::AbilityContinuation(frame) =
                    self.pop_expected(FrameKind::AbilityContinuation)?
                else {
                    unreachable!("checked batch parent must retain its frame kind")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::AbilityContinuation,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a newly active ability continuation.
    pub fn push_ability_continuation(&mut self, frame: AbilityContinuationFrame) {
        self.push_inner(ResolutionFrame::AbilityContinuation(frame));
    }

    /// Re-park the currently active ability continuation without an
    /// empty-stack interval.
    pub fn replace_active_ability_continuation(
        &mut self,
        frame: AbilityContinuationFrame,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::AbilityContinuation(_)) => {
                self.replace_active(ResolutionFrame::AbilityContinuation(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::AbilityContinuation,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the active repeat-for iteration owner when it owns the stack
    /// top. Repeat consumers must never search below a nested continuation.
    pub fn active_repeat_for(&self) -> Option<&PendingRepeatIteration> {
        match self.last() {
            Some(ResolutionFrame::RepeatFor(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active repeat-for iteration owner.
    pub fn active_repeat_for_mut(&mut self) -> Option<&mut PendingRepeatIteration> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::RepeatFor(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active repeat-for iteration frame.
    pub fn take_active_repeat_for(
        &mut self,
    ) -> Result<Option<PendingRepeatIteration>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::RepeatFor(_)) => {
                let ResolutionFrame::RepeatFor(frame) = self.pop_expected(FrameKind::RepeatFor)?
                else {
                    unreachable!("checked repeat-for frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::RepeatFor,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a newly active repeat-for iteration.
    pub fn push_repeat_for(&mut self, frame: PendingRepeatIteration) {
        self.push_inner(ResolutionFrame::RepeatFor(frame));
    }

    /// Re-park the active repeat-for iteration without an empty-stack interval.
    pub fn replace_active_repeat_for(
        &mut self,
        frame: PendingRepeatIteration,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::RepeatFor(_)) => {
                self.replace_active(ResolutionFrame::RepeatFor(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::RepeatFor,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the repeat-until owner only when it owns the stack top.
    pub fn active_repeat_until(&self) -> Option<&PendingRepeatUntil> {
        match self.last() {
            Some(ResolutionFrame::RepeatUntil(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Returns the complete ChangeZone owner only when it owns the stack top.
    ///
    /// The frame retains the complete logical zone-change group and any
    /// Devour snapshot together, so no caller can resume a partial carrier.
    pub fn active_change_zone(&self) -> Option<&ChangeZoneFrame> {
        match self.last() {
            Some(ResolutionFrame::ChangeZone(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// CR 608.2c + CR 400.7j: the ability continuation that is the stack top or
    /// its immediate parent. A staged ChangeZone batch parks above the
    /// resolving continuation, so the forwarded-result parking gates must see
    /// that exact bounded neighbour — never a deeper scan.
    pub fn ability_continuation_at_top_or_parent(&self) -> Option<&AbilityContinuationFrame> {
        let top = self.frames.top()?;
        if let Some(ResolutionFrame::AbilityContinuation(frame)) = self.frames.get(top) {
            return Some(frame);
        }
        let parent = self.frames.below(top)?;
        match self.frames.get(parent) {
            Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
            _ => None,
        }
    }

    /// Mutable twin of [`Self::ability_continuation_at_top_or_parent`].
    pub fn ability_continuation_at_top_or_parent_mut(
        &mut self,
    ) -> Option<&mut AbilityContinuationFrame> {
        let top = self.frames.top()?;
        if matches!(
            self.frames.get(top),
            Some(ResolutionFrame::AbilityContinuation(_))
        ) {
            return match self.frames.get_mut(top) {
                Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
                _ => None,
            };
        }
        let parent = self.frames.below(top)?;
        if !matches!(
            self.frames.get(parent),
            Some(ResolutionFrame::AbilityContinuation(_))
        ) {
            return None;
        }
        match self.frames.get_mut(parent) {
            Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
            _ => None,
        }
    }

    /// Mutable top-only access to the complete ChangeZone owner.
    pub fn active_change_zone_mut(&mut self) -> Option<&mut ChangeZoneFrame> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::ChangeZone(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active ChangeZone owner.
    pub fn take_active_change_zone(
        &mut self,
    ) -> Result<Option<ChangeZoneFrame>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::ChangeZone(_)) => {
                let ResolutionFrame::ChangeZone(frame) =
                    self.pop_expected(FrameKind::ChangeZone)?
                else {
                    unreachable!("checked ChangeZone frame kind must match")
                };
                Ok(Some(*frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::ChangeZone,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a complete ChangeZone owner as the active inner frame.
    pub fn push_change_zone(&mut self, frame: ChangeZoneFrame) {
        self.push_inner(ResolutionFrame::ChangeZone(Box::new(frame)));
    }

    /// Re-park the active ChangeZone owner after another replacement pause.
    pub fn replace_active_change_zone(
        &mut self,
        frame: ChangeZoneFrame,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::ChangeZone(_)) => {
                self.replace_active(ResolutionFrame::ChangeZone(Box::new(frame)))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::ChangeZone,
                actual: frame.kind(),
            }),
        }
    }

    /// Insert a newly paused ChangeZone owner below the child stack raised by
    /// the current zone move. If the exact boundary or its immediate predecessor
    /// is the Devour-only owner for this move, upgrade that exact frame in place
    /// so its eligibility snapshot remains coupled to the complete logical
    /// iteration owner.
    pub fn insert_change_zone_parent_at_child_boundary(
        &mut self,
        pending: PendingChangeZoneIteration,
        child_stack_start: ChildStackDepth,
    ) -> Result<(), ResolutionStackError> {
        let Some(boundary) = self.frames.slot_at_captured_depth(child_stack_start) else {
            return Err(ResolutionStackError::InvalidChildBoundary {
                child_stack_start,
                stack_len: self.frames.len(),
            });
        };

        if let Some(ResolutionFrame::ChangeZone(frame)) = self.frames.get(boundary) {
            if frame.pending.is_none()
                && frame.awaiting_batch.is_none()
                && frame.devour_eligible_snapshot.is_some()
            {
                let devour_eligible_snapshot = frame.devour_eligible_snapshot.clone();
                self.frames.replace(
                    boundary,
                    ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
                        pending: Some(pending),
                        devour_eligible_snapshot,
                        awaiting_batch: None,
                    })),
                );
                return Ok(());
            }
        }

        if let Some(parent) = self.frames.below(boundary) {
            if let Some(ResolutionFrame::ChangeZone(frame)) = self.frames.get(parent) {
                if frame.pending.is_none()
                    && frame.awaiting_batch.is_none()
                    && frame.devour_eligible_snapshot.is_some()
                {
                    let devour_eligible_snapshot = frame.devour_eligible_snapshot.clone();
                    self.frames.replace(
                        parent,
                        ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
                            pending: Some(pending),
                            devour_eligible_snapshot,
                            awaiting_batch: None,
                        })),
                    );
                    return Ok(());
                }
            }
        }

        self.insert_parent_at_child_boundary(
            ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
                pending: Some(pending),
                devour_eligible_snapshot: None,
                awaiting_batch: None,
            })),
            child_stack_start,
        )
    }

    /// Replace the exact ChangeZone owner at the captured child boundary or
    /// immediately below it. The retained frame must own the same logical
    /// group as `pending`, so a nested ChangeZone child is never overwritten.
    /// This is the re-pause counterpart to `replace_active_change_zone`: the
    /// owner remains in place while an ETB-counter child owns the stack top.
    pub fn replace_change_zone_parent_at_child_boundary(
        &mut self,
        pending: PendingChangeZoneIteration,
        child_stack_start: ChildStackDepth,
    ) -> Result<(), ResolutionStackError> {
        let logical_group_id = pending.logical_zone_change_group.logical_group_id;
        let boundary = self.frames.slot_at_captured_depth(child_stack_start);
        if let Some(boundary) = boundary {
            if let Some(ResolutionFrame::ChangeZone(frame)) = self.frames.get(boundary) {
                if frame.pending.as_ref().is_some_and(|current| {
                    current.logical_zone_change_group.logical_group_id == logical_group_id
                }) {
                    let devour_eligible_snapshot = frame.devour_eligible_snapshot.clone();
                    self.frames.replace(
                        boundary,
                        ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
                            pending: Some(pending),
                            devour_eligible_snapshot,
                            awaiting_batch: None,
                        })),
                    );
                    return Ok(());
                }
            }
        }

        let parent_slot = boundary.and_then(|slot| self.frames.below(slot)).ok_or(
            ResolutionStackError::InvalidChildBoundary {
                child_stack_start,
                stack_len: self.frames.len(),
            },
        )?;
        let Some(parent) = self.frames.get(parent_slot) else {
            return Err(ResolutionStackError::InvalidChildBoundary {
                child_stack_start,
                stack_len: self.frames.len(),
            });
        };
        let ResolutionFrame::ChangeZone(frame) = parent else {
            return Err(ResolutionStackError::UnexpectedChildBoundaryParent {
                child_stack_start,
                expected: FrameKind::ChangeZone,
                actual: parent.kind(),
            });
        };
        if !frame.pending.as_ref().is_some_and(|current| {
            current.logical_zone_change_group.logical_group_id == logical_group_id
        }) {
            return Err(ResolutionStackError::MismatchedChangeZoneBoundaryOwner {
                child_stack_start,
            });
        }
        let devour_eligible_snapshot = frame.devour_eligible_snapshot.clone();
        self.frames.replace(
            parent_slot,
            ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
                pending: Some(pending),
                devour_eligible_snapshot,
                awaiting_batch: None,
            })),
        );
        Ok(())
    }

    /// Whether `frame` is the ChangeZone marker that awaits exactly the staged
    /// batch of `group_id`.
    fn awaits_batch(
        frame: &ResolutionFrame,
        group_id: crate::types::identifiers::LogicalZoneChangeGroupId,
    ) -> bool {
        matches!(
            frame,
            ResolutionFrame::ChangeZone(frame)
                if frame.pending.is_none()
                    && frame.awaiting_batch.is_some_and(|m| m.group_id == group_id)
        )
    }

    /// The marker of the staged population whose batch is at `batch`, when the
    /// delivery already spliced its one resolving continuation between them.
    ///
    /// Bounded neighbour access only, as in
    /// [`Self::take_change_zone_batch_marker_at_top_or_parent`]: never a search
    /// for a buried marker.
    fn staged_marker_beneath_spliced_continuation(
        &self,
        batch: FrameSlot,
        group_id: crate::types::identifiers::LogicalZoneChangeGroupId,
    ) -> Option<FrameSlot> {
        let spliced = self.frames.below(batch)?;
        if !matches!(
            self.frames.get(spliced)?,
            ResolutionFrame::AbilityContinuation(_)
        ) {
            return None;
        }
        let marker = self.frames.below(spliced)?;
        Self::awaits_batch(self.frames.get(marker)?, group_id).then_some(marker)
    }

    /// CR 608.2c: retire the ChangeZone marker that awaits exactly
    /// `group_id` when it owns the stack top or when it is the immediate parent
    /// of the resolving ability continuation spliced above it by the staged
    /// delivery. Returns whether a frame was consumed.
    pub fn take_change_zone_batch_marker_at_top_or_parent(
        &mut self,
        group_id: crate::types::identifiers::LogicalZoneChangeGroupId,
    ) -> bool {
        let is_marker = |frame: &ResolutionFrame| Self::awaits_batch(frame, group_id);
        match self.last() {
            Some(frame) if is_marker(frame) => {
                let _ = self
                    .pop_expected(FrameKind::ChangeZone)
                    .expect("checked ChangeZone marker frame must be active");
                true
            }
            // The staged delivery may splice the resolving continuation between
            // the marker and its batch; once the batch is settled the
            // continuation is the top and the marker is its immediate parent.
            // Only that exact bounded neighbour is consumed — never a deeper
            // scan for a buried marker.
            Some(ResolutionFrame::AbilityContinuation(_)) => {
                let Some(top) = self.frames.top() else {
                    return false;
                };
                let Some(parent) = self.frames.below(top) else {
                    return false;
                };
                if !self.frames.get(parent).is_some_and(is_marker) {
                    return false;
                }
                let Some(continuation) = self.frames.pop() else {
                    return false;
                };
                let _ = self.frames.pop();
                self.push_inner(continuation);
                true
            }
            Some(_) | None => false,
        }
    }

    /// Flip the residency of the marker awaiting `group_id` at
    /// the bounded neighbour `candidate` (or the predecessor of exactly one
    /// AbilityContinuation at `candidate`).
    fn flip_batch_marker_from(
        &mut self,
        group_id: crate::types::identifiers::LogicalZoneChangeGroupId,
        candidate: Option<FrameSlot>,
        residency: BatchMarkerResidency,
    ) {
        let is_marker = |frame: Option<&ResolutionFrame>| {
            matches!(
                frame,
                Some(ResolutionFrame::ChangeZone(f))
                    if f.pending.is_none() && f.awaiting_batch.is_some_and(|m| m.group_id == group_id)
            )
        };
        let Some(c0) = candidate else {
            return;
        };
        let target = if is_marker(self.frames.get(c0)) {
            Some(c0)
        } else if matches!(
            self.frames.get(c0),
            Some(ResolutionFrame::AbilityContinuation(_))
        ) {
            self.frames
                .below(c0)
                .filter(|slot| is_marker(self.frames.get(*slot)))
        } else {
            None
        };
        if let Some(slot) = target {
            if let Some(ResolutionFrame::ChangeZone(f)) = self.frames.get_mut(slot) {
                if let Some(marker) = f.awaiting_batch.as_mut() {
                    marker.residency = residency;
                }
            }
        }
    }

    /// Capture the stack boundary and active drain length before consulting.
    pub(crate) fn consult_drain_point(&self) -> (ChildStackDepth, Option<usize>) {
        let depth = self.frames.capture_depth();
        let active = match self.frames.last() {
            Some(ResolutionFrame::PostReplacement(drains)) => Some(drains.len()),
            _ => None,
        };
        (depth, active)
    }

    /// Retain only unstamped Ready work produced by the current consultation.
    pub(crate) fn retain_consultation_post_replacement(
        &mut self,
        point: (ChildStackDepth, Option<usize>),
    ) -> Option<PostReplacementDrainStack> {
        let (depth, active) = point;
        if self.frames.capture_depth() > depth {
            let top = self.frames.top()?;
            let ResolutionFrame::PostReplacement(drains) = self.frames.get(top)? else {
                return None;
            };
            if drains.frame_id().is_some()
                || drains.is_empty()
                || drains.drains().any(|d| d.ready_continuation().is_none())
            {
                return None;
            }
            return match self.frames.pop() {
                Some(ResolutionFrame::PostReplacement(drains)) => Some(drains),
                _ => unreachable!(),
            };
        }
        let from_len = active?;
        match self.frames.last_mut() {
            Some(ResolutionFrame::PostReplacement(drains)) => drains.take_trailing_ready(from_len),
            _ => None,
        }
    }

    /// Whether the captured slot still contains this exact batch owner.
    pub(crate) fn batch_at_captured_depth(
        &self,
        group: crate::types::identifiers::LogicalZoneChangeGroupId,
        depth: ChildStackDepth,
    ) -> bool {
        self.frames
            .slot_at_captured_depth(depth)
            .and_then(|slot| self.frames.get(slot))
            .is_some_and(|frame| {
                matches!(frame, ResolutionFrame::BatchDelivery(b) if b.logical_zone_change_group.logical_group_id == group)
            })
    }

    /// Take a top PostReplacement frame (all Ready, unstamped)
    /// whose immediate predecessor is BatchDelivery(group).
    pub(crate) fn take_ready_post_replacement_above_batch(
        &mut self,
        group: crate::types::identifiers::LogicalZoneChangeGroupId,
    ) -> Option<PostReplacementDrainStack> {
        if !self
            .batch_delivery_below_ready_post_replacement()
            .is_some_and(|batch| batch.logical_zone_change_group.logical_group_id == group)
        {
            return None;
        }
        match self.frames.pop() {
            Some(ResolutionFrame::PostReplacement(drains)) => {
                (!drains.is_empty()).then_some(drains)
            }
            _ => unreachable!(),
        }
    }

    /// Every staged BatchDelivery owner on the stack, for checked restore.
    pub(crate) fn staged_batch_owners_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut PendingBatchDeliveries> {
        self.frames.iter_mut().filter_map(|frame| match frame {
            ResolutionFrame::BatchDelivery(batch) if batch.staged.is_some() => Some(&mut **batch),
            _ => None,
        })
    }

    /// CR 616.1: a save written before the replacement-choice scheduler
    /// existed parks the member being asked AT the approval cursor. Make that
    /// member the asking one and move the sweep past it: either its own pause
    /// boundary captures it, or it is `PreventedWithChild` with no boundary and
    /// a decision is published (`published`). Any other shape is left for the
    /// stage validator to refuse.
    pub(crate) fn upgrade_pre_scheduler_staged_owners(&mut self, published: bool) {
        for owner in self.staged_batch_owners_mut() {
            let paused_member = owner.paused_current.as_ref().map(|paused| paused.member);
            let Some(staged) = owner.staged.as_mut() else {
                continue;
            };
            if staged.stage != BatchDeliveryStage::Approving || staged.asking.is_some() {
                continue;
            }
            let Some(member) = staged.members.get(staged.cursor) else {
                continue;
            };
            let own = paused_member == Some(member.identity)
                && matches!(
                    member.state,
                    StagedBatchMemberState::OuterConsulting
                        | StagedBatchMemberState::InnerConsulting
                );
            let child = member.state == StagedBatchMemberState::PreventedWithChild
                && paused_member.is_none()
                && published;
            if own || child {
                staged.asking = Some(member.identity);
                staged.cursor += 1;
            }
        }
    }

    /// Every staged BatchDelivery owner on the stack, bottom first.
    pub(crate) fn staged_batch_owners(&self) -> impl Iterator<Item = &PendingBatchDeliveries> {
        self.frames.iter().filter_map(|frame| match frame {
            ResolutionFrame::BatchDelivery(batch) if batch.staged.is_some() => Some(&**batch),
            _ => None,
        })
    }

    /// CR 616.1 + CR 614.6: the BatchDelivery owner directly below a ready
    /// PostReplacement drain on the stack top. A staged member's consultation
    /// can leave such a drain above its owner (a redirect that carries its own
    /// follow-up, such as Progenitus's "shuffle it into its owner's library"),
    /// and publishing a held decision puts it back there; it is the drain
    /// `take_ready_post_replacement_above_batch` detaches when the answer's
    /// approved result is recorded.
    pub(crate) fn batch_delivery_below_ready_post_replacement(
        &self,
    ) -> Option<&PendingBatchDeliveries> {
        let top = self.frames.top()?;
        let ResolutionFrame::PostReplacement(drains) = self.frames.get(top)? else {
            return None;
        };
        // An emptied drain (its follow-up no longer applies, such as
        // Progenitus's shuffle after its owner chose the command zone) carries
        // no work and does not bury the owner.
        if drains.frame_id().is_some()
            || drains
                .drains()
                .any(|drain| drain.ready_continuation().is_none())
        {
            return None;
        }
        match self.frames.get(self.frames.below(top)?)? {
            ResolutionFrame::BatchDelivery(batch) => Some(batch),
            _ => None,
        }
    }

    /// Returns the complete BatchDelivery owner only when it owns the stack
    /// top. Its logical zone-change group, paused delivery, and undelivered
    /// tail remain one payload across every replacement boundary.
    pub fn active_batch_delivery(&self) -> Option<&PendingBatchDeliveries> {
        match self.last() {
            Some(ResolutionFrame::BatchDelivery(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable top-only access to the complete BatchDelivery owner.
    pub fn active_batch_delivery_mut(&mut self) -> Option<&mut PendingBatchDeliveries> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::BatchDelivery(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// The logical zone-change owner a frame carries, with its current pause:
    /// a `BatchDelivery` or a paused `ChangeZone` iteration. These are the two
    /// owners that can announce a merged permanent's departure (CR 731.3).
    fn zone_change_owner(
        frame: &ResolutionFrame,
    ) -> Option<(&LogicalZoneChangeGroup, Option<&PendingZoneChangeDelivery>)> {
        match frame {
            ResolutionFrame::BatchDelivery(batch) => Some((
                &batch.logical_zone_change_group,
                batch.paused_current.as_ref(),
            )),
            ResolutionFrame::ChangeZone(frame) => frame.pending.as_ref().map(|pending| {
                (
                    &pending.logical_zone_change_group,
                    pending.paused_current.as_ref(),
                )
            }),
            _ => None,
        }
    }

    /// CR 731.3 + CR 800.4a: a component child's link names its immediate
    /// announcing owner. That owner either still awaits the delegated member
    /// (its pause captures the link's exact key) or already retired the member
    /// because its player left the game, in which case the link remains the
    /// owner's resume obligation.
    fn validate_component_parent(
        child: &PendingBatchDeliveries,
        owner_group: &LogicalZoneChangeGroup,
        owner_paused: Option<&PendingZoneChangeDelivery>,
        owner_staged: Option<&crate::types::game_state::StagedBatchDelivery>,
    ) -> Result<(), ResolutionStackError> {
        let valid = child.component_delivery_parent.as_ref().is_some_and(|link| {
            let owner_state = match owner_group.member_outcome(link.member) {
                Some(LogicalZoneChangeTerminalOutcome::Pending) => {
                    owner_paused.is_some_and(|paused| {
                        paused.captures(link.member, &link.expected_event)
                            && paused.terminal_completion.is_none()
                    })
                }
                Some(LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft) => owner_paused
                    .is_none_or(|paused| !paused.captures(link.member, &link.expected_event)),
                Some(_) | None => false,
            };
            link.parent_group_id == owner_group.logical_group_id
                && link.parent_group_id != child.logical_zone_change_group.logical_group_id
                && owner_state
                && matches!(&link.expected_event, crate::types::proposed_event::ProposedEvent::ZoneChange { object_id, .. } if *object_id == link.member.object_id)
                && child.logical_zone_change_group.prospective_battlefield_members.iter()
                    .any(|member| member.identity == link.member)
                // R4c: the arrangements a staged component child inherits are the
                // ones its staged owner holds for exactly this departing member.
                && link.inherited_arrangements.iter().eq(owner_staged
                    .iter()
                    .flat_map(|staged| &staged.arrangements)
                    .filter(|arrangement| {
                        arrangement
                            .batch
                            .members
                            .iter()
                            .any(|entry| entry.departing_permanent == Some(link.member))
                    }))
                // CR 603.2c: what the owner collected before a departure is an
                // occurrence its child holds or has handed back to it.
                && owner_group.collected_before_departure.iter().all(|collected| {
                    child
                        .logical_zone_change_group
                        .all_origin_occurrences
                        .iter()
                        .chain(owner_group.all_origin_occurrences.iter())
                        .any(|occurrence| {
                            crate::types::game_state::CollectedZoneChange::of(&occurrence.event)
                                == Some(*collected)
                        })
                })
        });
        if valid {
            Ok(())
        } else {
            Err(ResolutionStackError::InvalidPayload {
                frame: FrameKind::BatchDelivery,
                message: "component delivery does not identify its immediate original owner".into(),
            })
        }
    }

    /// CR 731.3 + CR 800.4a: the active batch holds undelivered objects,
    /// including absorbed components that are in no zone list until delivered.
    pub(crate) fn active_batch_held_objects(&self) -> Vec<ObjectId> {
        let Some(batch) = self.active_batch_delivery().or_else(|| {
            self.bounded_staged_owner_slot()
                .and_then(|slot| match self.frames.get(slot) {
                    Some(ResolutionFrame::BatchDelivery(batch)) => Some(batch.as_ref()),
                    _ => None,
                })
        }) else {
            return Vec::new();
        };
        if let Some(staged) = &batch.staged {
            // The legacy requests/remaining projection contains only the
            // unconsulted suffix. Held decisions and approved members are
            // still owned by the batch until physical delivery.
            return staged
                .members
                .iter()
                .filter(|member| {
                    !matches!(
                        member.state,
                        crate::types::game_state::StagedBatchMemberState::Terminal
                            | crate::types::game_state::StagedBatchMemberState::Abandoned
                    )
                })
                .map(|member| member.identity.object_id)
                .collect();
        }
        batch
            .paused_current
            .iter()
            .map(|paused| paused.member.object_id)
            .chain(batch.remaining.iter().copied())
            .chain(batch.requests.iter().map(|request| request.object_id))
            .collect()
    }

    /// The parked logical zone-change owners whose occurrences a generic trigger
    /// scan must not rediscover: the active owner; under a merged permanent's
    /// linked component child, the announcing owner beneath it; and every
    /// `ChangeZone` owner beneath frames its own move raised.
    ///
    /// CR 603.2c: a `ChangeZone` owner's drain collects its paused member's
    /// delivery whatever child paused it (the order of the counters the entrant
    /// enters with, `CounterAdditions`, or a replacement's continuation,
    /// `PostReplacement`), so the scan at that pause must leave it alone.
    pub(crate) fn parked_zone_change_owners(
        &self,
    ) -> Vec<(&LogicalZoneChangeGroup, Option<&PendingZoneChangeDelivery>)> {
        let Some(top) = self.frames.top() else {
            return Vec::new();
        };
        let active = self.frames.get(top).and_then(Self::zone_change_owner);
        let announcing_owner = match self.frames.get(top) {
            Some(ResolutionFrame::BatchDelivery(child)) => {
                child.component_delivery_parent.as_ref().and_then(|link| {
                    self.frames
                        .below(top)
                        .and_then(|below| self.frames.get(below))
                        .and_then(Self::zone_change_owner)
                        .filter(|(group, _)| group.logical_group_id == link.parent_group_id)
                })
            }
            _ => None,
        };
        let mut owners: Vec<_> = active.into_iter().chain(announcing_owner).collect();
        for frame in self.frames.iter() {
            if !matches!(frame, ResolutionFrame::ChangeZone(_)) {
                continue;
            }
            let Some(owner) = Self::zone_change_owner(frame) else {
                continue;
            };
            if !owners
                .iter()
                .any(|(group, _)| group.logical_group_id == owner.0.logical_group_id)
            {
                owners.push(owner);
            }
        }
        owners
    }

    /// The member the active logical zone-change owner is currently paused on,
    /// if it is paused on one.
    pub(crate) fn active_zone_change_owner_pause(&self) -> Option<ObjectIncarnationRef> {
        self.last()
            .and_then(Self::zone_change_owner)
            .and_then(|(_, paused)| paused.map(|paused| paused.member))
    }

    /// Whether the active frame is a parked logical zone-change owner: a batch
    /// delivery (including a merged permanent's component child) or a paused
    /// `ChangeZone` iteration.
    pub(crate) fn active_zone_change_owner_is_parked(&self) -> bool {
        self.last().and_then(Self::zone_change_owner).is_some()
    }

    /// CR 616.1 + CR 731.3: the active logical zone-change owner (a batch
    /// delivery or a paused `ChangeZone` iteration) whose current pause is this
    /// exact member and event — the owner a resumed delivery belongs to.
    pub(crate) fn active_owner_parking(
        &self,
        member: ObjectIncarnationRef,
        expected_event: &ProposedEvent,
    ) -> Option<crate::types::identifiers::LogicalZoneChangeGroupId> {
        let (group, paused) = Self::zone_change_owner(self.last()?)?;
        paused
            .is_some_and(|paused| {
                paused.captures(member, expected_event) && paused.terminal_completion.is_none()
            })
            .then_some(group.logical_group_id)
    }

    /// CR 731.3: the group of the announcing owner a settled component child
    /// hands its departure back to — the frame now on top of the stack.
    pub(crate) fn component_owner_group_mut(
        &mut self,
        link: &PendingComponentDeliveryParent,
    ) -> Result<&mut LogicalZoneChangeGroup, ResolutionStackError> {
        let group = match self.frames.last_mut() {
            Some(ResolutionFrame::BatchDelivery(batch)) => &mut batch.logical_zone_change_group,
            Some(ResolutionFrame::ChangeZone(frame)) => {
                &mut frame
                    .pending
                    .as_mut()
                    .ok_or(ResolutionStackError::NoActiveChild)?
                    .logical_zone_change_group
            }
            Some(_) => return Err(ResolutionStackError::NoActiveChild),
            None => return Err(ResolutionStackError::Empty),
        };
        if group.logical_group_id == link.parent_group_id {
            Ok(group)
        } else {
            Err(ResolutionStackError::NoActiveChild)
        }
    }

    /// Resolve batch authority only through the active owner, its linked
    /// immediate parent, or the exact boundary captured before child production.
    /// The census rejects ambiguity; it never supplies an address.
    fn checked_batch_delivery_owner_slot(
        &self,
        group: LogicalZoneChangeGroupId,
        retained: Option<&RetainedBatchOwner>,
        replacement: Option<&PendingBatchDeliveries>,
    ) -> Result<FrameSlot, ResolutionStackError> {
        if retained.is_some_and(|owner| owner.group != group)
            || replacement
                .is_some_and(|pending| pending.logical_zone_change_group.logical_group_id != group)
        {
            return Err(ResolutionStackError::NoActiveChild);
        }
        match self
            .frames
            .iter()
            .filter(|frame| {
                matches!(
                    frame,
                    ResolutionFrame::BatchDelivery(batch)
                        if batch.logical_zone_change_group.logical_group_id == group
                )
            })
            .count()
        {
            0 => return Err(ResolutionStackError::NoBatchDeliveryOwner(group)),
            1 => {}
            _ => return Err(ResolutionStackError::NoActiveChild),
        }
        let top = self.frames.top().ok_or(ResolutionStackError::Empty)?;
        let slot = match retained.map(|owner| owner.boundary) {
            Some(BatchOwnerBoundary::BeforeChild(depth)) => {
                match self.frames.capture_depth().cmp(&depth) {
                    std::cmp::Ordering::Less => return Err(ResolutionStackError::NoActiveChild),
                    std::cmp::Ordering::Equal => top,
                    std::cmp::Ordering::Greater => self
                        .frames
                        .slot_at_captured_depth(depth)
                        .and_then(|child| self.frames.below(child))
                        .ok_or(ResolutionStackError::NoActiveChild)?,
                }
            }
            Some(BatchOwnerBoundary::InsertedAtChild(depth)) => self
                .frames
                .slot_at_captured_depth(depth)
                .ok_or(ResolutionStackError::NoActiveChild)?,
            Some(BatchOwnerBoundary::ActiveOrLinked) | None => match self.frames.get(top) {
                Some(ResolutionFrame::BatchDelivery(batch))
                    if batch.logical_zone_change_group.logical_group_id == group =>
                {
                    top
                }
                Some(ResolutionFrame::BatchDelivery(child))
                    if child.component_delivery_parent.is_some() =>
                {
                    self.frames
                        .below(top)
                        .ok_or(ResolutionStackError::NoActiveChild)?
                }
                _ => return Err(ResolutionStackError::NoActiveChild),
            },
        };
        let Some(ResolutionFrame::BatchDelivery(installed)) = self.frames.get(slot) else {
            return Err(ResolutionStackError::NoActiveChild);
        };
        if installed.logical_zone_change_group.logical_group_id != group {
            return Err(ResolutionStackError::NoActiveChild);
        }
        if let Some(ResolutionFrame::BatchDelivery(child)) = self
            .frames
            .above(slot)
            .and_then(|child| self.frames.get(child))
            .filter(|frame| {
                matches!(frame, ResolutionFrame::BatchDelivery(child)
                if child.component_delivery_parent.is_some())
            })
        {
            // A later member's delegated child belongs to the replacement's
            // current pause, not the installed owner's previous pause.
            let owner = replacement.unwrap_or(installed);
            Self::validate_component_parent(
                child,
                &owner.logical_zone_change_group,
                owner.paused_current.as_ref(),
                owner.staged.as_ref(),
            )?;
        }
        Ok(slot)
    }

    /// Capture only an active owner, immediately before invoking its producer.
    pub(crate) fn capture_retained_batch_owner(
        &self,
        group: LogicalZoneChangeGroupId,
    ) -> Result<RetainedBatchOwner, ResolutionStackError> {
        if self
            .active_batch_delivery()
            .is_none_or(|batch| batch.logical_zone_change_group.logical_group_id != group)
        {
            return Err(ResolutionStackError::NoActiveChild);
        }
        let owner = RetainedBatchOwner {
            group,
            boundary: BatchOwnerBoundary::BeforeChild(self.capture_child_boundary()),
        };
        self.retained_batch_delivery_owner(&owner)?;
        Ok(owner)
    }

    /// Read the installed payload at the producer's checked retained boundary.
    pub(crate) fn retained_batch_delivery_owner(
        &self,
        owner: &RetainedBatchOwner,
    ) -> Result<&PendingBatchDeliveries, ResolutionStackError> {
        let slot = self.checked_batch_delivery_owner_slot(owner.group, Some(owner), None)?;
        let Some(ResolutionFrame::BatchDelivery(batch)) = self.frames.get(slot) else {
            unreachable!()
        };
        Ok(batch)
    }

    /// Attach output only after parking has installed the current pause.
    pub(crate) fn retained_batch_delivery_owner_mut(
        &mut self,
        owner: &RetainedBatchOwner,
    ) -> Result<&mut PendingBatchDeliveries, ResolutionStackError> {
        let slot = self.checked_batch_delivery_owner_slot(owner.group, Some(owner), None)?;
        let Some(ResolutionFrame::BatchDelivery(batch)) = self.frames.get_mut(slot) else {
            unreachable!()
        };
        Ok(batch)
    }

    /// Access only the active owner or the explicitly linked immediate parent.
    #[cfg(test)]
    pub(crate) fn batch_delivery_owner_mut(
        &mut self,
        group: LogicalZoneChangeGroupId,
    ) -> Result<&mut PendingBatchDeliveries, ResolutionStackError> {
        let slot = self.checked_batch_delivery_owner_slot(group, None, None)?;
        let Some(ResolutionFrame::BatchDelivery(batch)) = self.frames.get_mut(slot) else {
            unreachable!()
        };
        Ok(batch)
    }

    /// Install an absent owner or replace its checked active/linked location.
    pub(crate) fn park_batch_owner(
        &mut self,
        pending: PendingBatchDeliveries,
    ) -> Result<(), ResolutionStackError> {
        self.park_checked_batch_owner(pending, None, None)
            .map(|_| ())
    }

    /// Park a detached staged owner beneath all children raised by its run.
    pub(crate) fn park_batch_owner_below_children(
        &mut self,
        pending: PendingBatchDeliveries,
        boundary: ChildStackDepth,
    ) -> Result<RetainedBatchOwner, ResolutionStackError> {
        let depth = self.capture_child_boundary();
        self.park_checked_batch_owner(pending, None, (depth > boundary).then_some(boundary))
    }

    /// Park a batch under the whole typed child stack a member raised, or at
    /// the ordinary active/linked boundary when the stack does not own the prompt.
    pub(crate) fn park_batch_owner_for_paused_member(
        &mut self,
        pending: PendingBatchDeliveries,
        member_stack_start: ChildStackDepth,
    ) -> Result<RetainedBatchOwner, ResolutionStackError> {
        let depth = self.capture_child_boundary();
        assert!(
            depth >= member_stack_start,
            "a paused batch member removed a parent before its batch was parked"
        );
        let child_boundary = (depth > member_stack_start
            && matches!(
                self.last().map(ResolutionFrame::gate),
                Some(FrameGate::DirectChoice(_))
            ))
        .then_some(member_stack_start);
        self.park_checked_batch_owner(pending, None, child_boundary)
    }

    /// Replace exactly the retained owner; failed authority never inserts.
    pub(crate) fn repark_retained_batch_owner(
        &mut self,
        pending: PendingBatchDeliveries,
        owner: &RetainedBatchOwner,
    ) -> Result<(), ResolutionStackError> {
        self.park_checked_batch_owner(pending, Some(owner), None)
            .map(|_| ())
    }

    fn park_checked_batch_owner(
        &mut self,
        mut pending: PendingBatchDeliveries,
        retained: Option<&RetainedBatchOwner>,
        child_boundary: Option<ChildStackDepth>,
    ) -> Result<RetainedBatchOwner, ResolutionStackError> {
        let group = pending.logical_zone_change_group.logical_group_id;
        let boundary = match self.checked_batch_delivery_owner_slot(group, retained, Some(&pending))
        {
            Ok(slot) => {
                // All validation, including the new component pause, precedes
                // snapshot transfer, replacement, and marker mutation.
                let Some(ResolutionFrame::BatchDelivery(installed)) = self.frames.get_mut(slot)
                else {
                    unreachable!()
                };
                pending.pre_entry_battlefield = installed.pre_entry_battlefield.take();
                self.frames
                    .replace(slot, ResolutionFrame::BatchDelivery(Box::new(pending)));
                let candidate = self.frames.below(slot);
                self.flip_batch_marker_from(group, candidate, BatchMarkerResidency::Parked);
                retained.map_or(BatchOwnerBoundary::ActiveOrLinked, |owner| owner.boundary)
            }
            Err(ResolutionStackError::NoBatchDeliveryOwner(_)) if retained.is_none() => {
                let linked_child = self.frames.top().filter(|top| {
                    matches!(
                        self.frames.get(*top),
                        Some(ResolutionFrame::BatchDelivery(child))
                            if child.component_delivery_parent.as_ref()
                                .is_some_and(|link| link.parent_group_id == group)
                    )
                });
                let child_slot = match child_boundary {
                    Some(depth) => Some(
                        self.frames
                            .slot_at_captured_depth(depth)
                            .ok_or(ResolutionStackError::NoActiveChild)?,
                    ),
                    None => linked_child,
                };
                let candidate = if let Some(child_slot) = child_slot {
                    if let Some(ResolutionFrame::BatchDelivery(child)) =
                        self.frames.get(child_slot).filter(|frame| {
                            matches!(frame, ResolutionFrame::BatchDelivery(child)
                            if child.component_delivery_parent.is_some())
                        })
                    {
                        Self::validate_component_parent(
                            child,
                            &pending.logical_zone_change_group,
                            pending.paused_current.as_ref(),
                            pending.staged.as_ref(),
                        )?;
                    }
                    let candidate = self.frames.below(child_slot);
                    self.frames.insert_below(
                        child_slot,
                        ResolutionFrame::BatchDelivery(Box::new(pending)),
                    );
                    candidate
                } else {
                    let candidate = self.frames.top();
                    self.push_batch_delivery(pending);
                    candidate
                };
                self.flip_batch_marker_from(group, candidate, BatchMarkerResidency::Parked);
                child_boundary.map_or(
                    BatchOwnerBoundary::ActiveOrLinked,
                    BatchOwnerBoundary::InsertedAtChild,
                )
            }
            Err(error) => return Err(error),
        };
        Ok(RetainedBatchOwner { group, boundary })
    }

    /// CR 800.4a: visit each live logical zone-change owner once. A linked
    /// component child exposes its announcing owner immediately below; a
    /// replacement child can instead cover a staged owner in that slot.
    /// Neither case searches deeper in the stack.
    pub(crate) fn visit_active_zone_change_owners_mut(
        &mut self,
        mut visit: impl FnMut(ZoneChangeOwnerMut<'_>),
    ) {
        let Some(top) = self.frames.top() else {
            return;
        };
        let parent_group = match self.frames.get(top) {
            Some(ResolutionFrame::BatchDelivery(child)) => child
                .component_delivery_parent
                .as_ref()
                .map(|link| link.parent_group_id),
            _ => None,
        };
        let staged_slot = self.bounded_staged_owner_slot();
        if let Some(below) = self.frames.below(top) {
            match self.frames.get_mut(below) {
                Some(ResolutionFrame::BatchDelivery(parent))
                    if parent_group == Some(parent.logical_zone_change_group.logical_group_id)
                        || staged_slot == Some(below) =>
                {
                    visit(ZoneChangeOwnerMut::Batch(parent.as_mut()));
                }
                Some(ResolutionFrame::ChangeZone(frame)) => {
                    if let Some(parent) = frame.pending.as_mut().filter(|pending| {
                        parent_group == Some(pending.logical_zone_change_group.logical_group_id)
                    }) {
                        visit(ZoneChangeOwnerMut::ChangeZone(parent));
                    }
                }
                _ => {}
            }
        }
        match self.frames.get_mut(top) {
            Some(ResolutionFrame::BatchDelivery(batch)) => {
                visit(ZoneChangeOwnerMut::Batch(batch.as_mut()));
            }
            Some(ResolutionFrame::ChangeZone(frame)) => {
                if let Some(pending) = frame.pending.as_mut() {
                    visit(ZoneChangeOwnerMut::ChangeZone(pending));
                }
            }
            _ => {}
        }
    }

    /// CR 616.1 + CR 800.4a: clear a component-delivery handoff only when its
    /// announcing owner frame is no longer immediately beneath it. A handoff
    /// whose owner retired the delegated member because its player left the
    /// game stays: it is that owner's obligation to resume its own tail once
    /// the child settles.
    pub(crate) fn retire_orphaned_component_delivery_parent(&mut self) {
        let owners: Vec<_> = self
            .frames
            .iter()
            .map(|frame| Self::zone_change_owner(frame).map(|(group, _)| group.logical_group_id))
            .collect();
        for (index, frame) in self.frames.iter_mut().enumerate() {
            let ResolutionFrame::BatchDelivery(child) = frame else {
                continue;
            };
            let Some(link) = child.component_delivery_parent.as_ref() else {
                continue;
            };
            let owner_present = index
                .checked_sub(1)
                .and_then(|below| owners.get(below).copied().flatten())
                == Some(link.parent_group_id);
            if !owner_present {
                child.detach_component_parent();
            }
        }
    }

    /// Identify the staged owner of this action in the bounded top window: the
    /// stack top when it is a staged batch, or the immediate predecessor of a
    /// top `PostReplacement` delivery child. Never a scan and never a root
    /// census.
    pub(crate) fn staged_owner_identity(&self) -> Option<StagedOwnerIdentity> {
        let slot = self.bounded_staged_owner_slot()?;
        let Some(ResolutionFrame::BatchDelivery(batch)) = self.frames.get(slot) else {
            return None;
        };
        Some(StagedOwnerIdentity {
            group: batch.logical_zone_change_group.logical_group_id,
            component: batch.component_delivery_parent.clone(),
        })
    }

    /// The bounded slot holding the staged owner: the top, or the immediate
    /// predecessor of the top.
    fn bounded_staged_owner_slot(&self) -> Option<FrameSlot> {
        let top = self.frames.top()?;
        [Some(top), self.frames.below(top)]
            .into_iter()
            .flatten()
            .find(|slot| {
                matches!(
                    self.frames.get(*slot),
                    Some(ResolutionFrame::BatchDelivery(batch)) if batch.staged.is_some()
                )
            })
    }

    /// Locate the already identified staged owner in the same bounded window.
    fn staged_batch_owner_slot(&self, identity: &StagedOwnerIdentity) -> Option<FrameSlot> {
        let slot = self.bounded_staged_owner_slot()?;
        match self.frames.get(slot) {
            Some(ResolutionFrame::BatchDelivery(batch))
                if batch.logical_zone_change_group.logical_group_id == identity.group
                    && batch.component_delivery_parent == identity.component =>
            {
                Some(slot)
            }
            _ => None,
        }
    }

    pub(crate) fn staged_batch_owner(
        &self,
        identity: &StagedOwnerIdentity,
    ) -> Option<&PendingBatchDeliveries> {
        match self.frames.get(self.staged_batch_owner_slot(identity)?) {
            Some(ResolutionFrame::BatchDelivery(batch)) => Some(batch),
            _ => None,
        }
    }

    pub(crate) fn visit_staged_batch_owner_mut(
        &mut self,
        identity: &StagedOwnerIdentity,
        visit: impl FnOnce(&mut PendingBatchDeliveries),
    ) -> bool {
        let Some(slot) = self.staged_batch_owner_slot(identity) else {
            return false;
        };
        if let Some(ResolutionFrame::BatchDelivery(batch)) = self.frames.get_mut(slot) {
            visit(batch);
            true
        } else {
            false
        }
    }

    /// Mutably accesses a BatchDelivery owner while its exact active
    /// PostReplacement child finishes an as-enters copy choice. This fixed
    /// parent/child relation lets the copy-choice path record the resumed zone
    /// delivery before it retires the child; it is deliberately not a search
    /// for a buried batch frame.
    pub fn active_batch_delivery_or_post_replacement_child_mut(
        &mut self,
    ) -> Option<&mut PendingBatchDeliveries> {
        let parent = self.frames.top().and_then(|top| self.frames.below(top));
        match self.frames.last() {
            Some(ResolutionFrame::BatchDelivery(_)) => match self.frames.last_mut() {
                Some(ResolutionFrame::BatchDelivery(frame)) => Some(frame),
                Some(_) | None => unreachable!("checked active batch frame must match"),
            },
            Some(ResolutionFrame::PostReplacement(_)) => match parent {
                Some(parent) => match self.frames.get_mut(parent) {
                    Some(ResolutionFrame::BatchDelivery(frame)) => Some(frame),
                    Some(_) | None => None,
                },
                None => None,
            },
            Some(_) | None => None,
        }
    }

    /// CR 400.7 + CR 616.1: Find the UNIQUE paused delivery of a parked
    /// `BatchDelivery` or `ChangeZone` owner that a resumed delivery completes.
    /// Unlike the fixed parent/child accessor above, this walks the whole stack
    /// because a tail park can push more than one frame above the owner (counter
    /// ordering, an as-enters roll, the continuation tail). Owners are matched by
    /// the pre-move occurrence (member incarnation, object, origin zone), so a
    /// CR 614.6 destination redirect on the approved event does not defeat the
    /// match. Ambiguity (no matching owner, or more than one) fails closed, and the
    /// incarnation-bearing member key makes a collision impossible for a single
    /// owner.
    pub fn paused_delivery_mut_for_member(
        &mut self,
        member: crate::types::identifiers::ObjectIncarnationRef,
        approved_event: &crate::types::proposed_event::ProposedEvent,
    ) -> Option<&mut PendingZoneChangeDelivery> {
        let mut found = None;
        for paused in self
            .paused_zone_change_deliveries_mut()
            .filter(|paused| paused.captures_resumed(member, approved_event))
        {
            if found.is_some() {
                return None;
            }
            found = Some(paused);
        }
        found
    }

    /// Every member delivery a parked `ChangeZone` or `BatchDelivery` owner waits on.
    pub(crate) fn paused_zone_change_deliveries_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut PendingZoneChangeDelivery> {
        self.frames
            .iter_mut()
            .filter_map(Self::paused_zone_change_delivery_mut)
    }

    /// The member delivery a parked `ChangeZone` or `BatchDelivery` owner waits on.
    fn paused_zone_change_delivery_mut(
        frame: &mut ResolutionFrame,
    ) -> Option<&mut PendingZoneChangeDelivery> {
        match frame {
            ResolutionFrame::BatchDelivery(batch) => batch.paused_current.as_mut(),
            ResolutionFrame::ChangeZone(frame) => frame
                .pending
                .as_mut()
                .and_then(|pending| pending.paused_current.as_mut()),
            ResolutionFrame::AbilityContinuation(_)
            | ResolutionFrame::RepeatFor(_)
            | ResolutionFrame::RepeatUntil(_)
            | ResolutionFrame::RepeatedOptionalPayment(_)
            | ResolutionFrame::CounterMoves(_)
            | ResolutionFrame::CounterRemovals(_)
            | ResolutionFrame::CounterAdditions(_)
            | ResolutionFrame::CopyToken(_)
            | ResolutionFrame::DebugCardEntries(_)
            | ResolutionFrame::EachPlayerCopyChosen(_)
            | ResolutionFrame::ChooseOneOf(_)
            | ResolutionFrame::VoteBallot(_)
            | ResolutionFrame::PerPlayerZoneChoice(_)
            | ResolutionFrame::PerCategoryZoneChoice(_)
            | ResolutionFrame::OptionalEffect(_)
            | ResolutionFrame::CoinFlip(_)
            | ResolutionFrame::DieRoll(_)
            | ResolutionFrame::Proliferate(_)
            | ResolutionFrame::MultiDraw(_)
            | ResolutionFrame::Discard(_)
            | ResolutionFrame::ConniveReentry(_)
            | ResolutionFrame::LifeTotalAssignment(_)
            | ResolutionFrame::SpellResolution(_)
            | ResolutionFrame::UnlessCompletion(_)
            | ResolutionFrame::MutateMerge(_)
            | ResolutionFrame::CipherEncode(_)
            | ResolutionFrame::EntryAttackSeat(_)
            | ResolutionFrame::PostReplacement(_) => None,
        }
    }

    /// Consume exactly the active BatchDelivery owner after its logical group
    /// settles once.
    pub fn take_active_batch_delivery(
        &mut self,
    ) -> Result<Option<PendingBatchDeliveries>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::BatchDelivery(_)) => {
                let ResolutionFrame::BatchDelivery(frame) =
                    self.pop_expected(FrameKind::BatchDelivery)?
                else {
                    unreachable!("checked batch-delivery frame kind must match")
                };
                // Taking the owner leaves its bounded marker detached for this run.
                let top = self.frames.top();
                self.flip_batch_marker_from(
                    frame.logical_zone_change_group.logical_group_id,
                    top,
                    BatchMarkerResidency::Detached,
                );
                Ok(Some(*frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::BatchDelivery,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a complete BatchDelivery owner as the active inner frame.
    pub fn push_batch_delivery(&mut self, pending: PendingBatchDeliveries) {
        self.push_inner(ResolutionFrame::BatchDelivery(Box::new(pending)));
    }

    /// Returns the CounterMoves queue only when its typed frame owns the stack
    /// top. A buried counter queue is a parent dependency, never a fallback.
    pub fn active_counter_moves(&self) -> Option<&PendingCounterMoveQueue> {
        match self.last() {
            Some(ResolutionFrame::CounterMoves(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable top-only access to the active CounterMoves queue.
    pub fn active_counter_moves_mut(&mut self) -> Option<&mut PendingCounterMoveQueue> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::CounterMoves(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active CounterMoves queue after its final entry
    /// settles.
    pub fn take_active_counter_moves(
        &mut self,
    ) -> Result<Option<PendingCounterMoveQueue>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::CounterMoves(_)) => {
                let ResolutionFrame::CounterMoves(frame) =
                    self.pop_expected(FrameKind::CounterMoves)?
                else {
                    unreachable!("checked counter-moves frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CounterMoves,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a new CounterMoves queue as the active inner frame.
    pub fn push_counter_moves(&mut self, pending: PendingCounterMoveQueue) {
        self.push_inner(ResolutionFrame::CounterMoves(pending));
    }

    /// Re-park the active CounterMoves queue after it advances or pauses again.
    pub fn replace_active_counter_moves(
        &mut self,
        pending: PendingCounterMoveQueue,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::CounterMoves(_)) => {
                self.replace_active(ResolutionFrame::CounterMoves(pending))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CounterMoves,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the CounterRemovals queue only when its typed frame owns the
    /// stack top. A buried counter queue is a parent dependency, never a
    /// fallback.
    pub fn active_counter_removals(&self) -> Option<&PendingCounterRemovalQueue> {
        match self.last() {
            Some(ResolutionFrame::CounterRemovals(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable top-only access to the active CounterRemovals queue.
    pub fn active_counter_removals_mut(&mut self) -> Option<&mut PendingCounterRemovalQueue> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::CounterRemovals(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active CounterRemovals queue after its final entry
    /// settles.
    pub fn take_active_counter_removals(
        &mut self,
    ) -> Result<Option<PendingCounterRemovalQueue>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::CounterRemovals(_)) => {
                let ResolutionFrame::CounterRemovals(frame) =
                    self.pop_expected(FrameKind::CounterRemovals)?
                else {
                    unreachable!("checked counter-removals frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CounterRemovals,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a new CounterRemovals queue as the active inner frame.
    pub fn push_counter_removals(&mut self, pending: PendingCounterRemovalQueue) {
        self.push_inner(ResolutionFrame::CounterRemovals(pending));
    }

    /// Re-park the active CounterRemovals queue after it advances or pauses
    /// again.
    pub fn replace_active_counter_removals(
        &mut self,
        pending: PendingCounterRemovalQueue,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::CounterRemovals(_)) => {
                self.replace_active(ResolutionFrame::CounterRemovals(pending))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CounterRemovals,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the CounterAdditions queue only when its typed frame owns the
    /// stack top. A buried counter queue is a parent dependency, never a
    /// fallback.
    pub fn active_counter_additions(&self) -> Option<&PendingCounterAdditionQueue> {
        match self.last() {
            Some(ResolutionFrame::CounterAdditions(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Every parked counter-additions queue, for load migrations that repair a
    /// legacy post-action payload in place.
    pub(crate) fn counter_additions_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut PendingCounterAdditionQueue> {
        self.frames.iter_mut().filter_map(|frame| match frame {
            ResolutionFrame::CounterAdditions(frame) => Some(frame),
            _ => None,
        })
    }

    /// Mutable top-only access to the active CounterAdditions queue.
    pub fn active_counter_additions_mut(&mut self) -> Option<&mut PendingCounterAdditionQueue> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::CounterAdditions(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active CounterAdditions queue after its final entry
    /// and completion settle.
    pub fn take_active_counter_additions(
        &mut self,
    ) -> Result<Option<PendingCounterAdditionQueue>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::CounterAdditions(_)) => {
                let ResolutionFrame::CounterAdditions(frame) =
                    self.pop_expected(FrameKind::CounterAdditions)?
                else {
                    unreachable!("checked counter-additions frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CounterAdditions,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a new CounterAdditions queue as the active inner frame.
    pub fn push_counter_additions(&mut self, pending: PendingCounterAdditionQueue) {
        self.push_inner(ResolutionFrame::CounterAdditions(pending));
    }

    /// Re-park the active CounterAdditions queue after it advances or pauses
    /// again.
    pub fn replace_active_counter_additions(
        &mut self,
        pending: PendingCounterAdditionQueue,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::CounterAdditions(_)) => {
                self.replace_active(ResolutionFrame::CounterAdditions(pending))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CounterAdditions,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the CopyToken owner only when its typed frame owns the stack top.
    pub fn active_copy_token(&self) -> Option<&PendingCopyTokenResolution> {
        match self.last() {
            Some(ResolutionFrame::CopyToken(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable top-only access to the active CopyToken owner.
    pub fn active_copy_token_mut(&mut self) -> Option<&mut PendingCopyTokenResolution> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::CopyToken(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active CopyToken owner after its remaining batches
    /// settle.
    pub fn take_active_copy_token(
        &mut self,
    ) -> Result<Option<PendingCopyTokenResolution>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::CopyToken(_)) => {
                let ResolutionFrame::CopyToken(frame) = self.pop_expected(FrameKind::CopyToken)?
                else {
                    unreachable!("checked copy-token frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CopyToken,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a new CopyToken owner as the active inner frame.
    pub fn push_copy_token(&mut self, pending: PendingCopyTokenResolution) {
        self.push_inner(ResolutionFrame::CopyToken(pending));
    }

    /// Re-park the active CopyToken owner after it advances or pauses again.
    pub fn replace_active_copy_token(
        &mut self,
        pending: PendingCopyTokenResolution,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::CopyToken(_)) => {
                self.replace_active(ResolutionFrame::CopyToken(pending))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CopyToken,
                actual: frame.kind(),
            }),
        }
    }

    /// Insert a CopyToken parent below the complete child stack its batch
    /// created after the producer recorded that stack boundary.
    pub fn insert_copy_token_parent_at_child_boundary(
        &mut self,
        pending: PendingCopyTokenResolution,
        child_stack_start: ChildStackDepth,
    ) -> Result<(), ResolutionStackError> {
        self.insert_parent_at_child_boundary(ResolutionFrame::CopyToken(pending), child_stack_start)
    }

    /// Returns the debug-card batch owner only when it owns the stack top.
    pub fn active_debug_card_entries(&self) -> Option<&PendingDebugCardEntries> {
        match self.last() {
            Some(ResolutionFrame::DebugCardEntries(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume the exact debug-card batch owner after its child entry settles.
    pub fn take_active_debug_card_entries(
        &mut self,
    ) -> Result<Option<PendingDebugCardEntries>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::DebugCardEntries(_)) => {
                let ResolutionFrame::DebugCardEntries(frame) =
                    self.pop_expected(FrameKind::DebugCardEntries)?
                else {
                    unreachable!("checked debug-card frame kind must match")
                };
                Ok(Some(*frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::DebugCardEntries,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a debug-card batch as the active inner frame.
    pub fn push_debug_card_entries(&mut self, pending: PendingDebugCardEntries) {
        self.push_inner(ResolutionFrame::DebugCardEntries(Box::new(pending)));
    }

    /// Insert the debug-card batch below the exact child stack raised by one
    /// card's entry attempt.
    pub fn insert_debug_card_entries_parent_at_child_boundary(
        &mut self,
        pending: PendingDebugCardEntries,
        child_stack_start: ChildStackDepth,
    ) -> Result<(), ResolutionStackError> {
        self.insert_parent_at_child_boundary(
            ResolutionFrame::DebugCardEntries(Box::new(pending)),
            child_stack_start,
        )
    }

    /// Returns the EachPlayerCopyChosen owner only when its typed frame owns
    /// the stack top.
    pub fn active_each_player_copy_chosen(&self) -> Option<&PendingEachPlayerCopyChosen> {
        match self.last() {
            Some(ResolutionFrame::EachPlayerCopyChosen(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable top-only access to the active EachPlayerCopyChosen owner.
    pub fn active_each_player_copy_chosen_mut(
        &mut self,
    ) -> Option<&mut PendingEachPlayerCopyChosen> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::EachPlayerCopyChosen(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active EachPlayerCopyChosen owner after its child
    /// copy or counter work settles.
    pub fn take_active_each_player_copy_chosen(
        &mut self,
    ) -> Result<Option<PendingEachPlayerCopyChosen>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::EachPlayerCopyChosen(_)) => {
                let ResolutionFrame::EachPlayerCopyChosen(frame) =
                    self.pop_expected(FrameKind::EachPlayerCopyChosen)?
                else {
                    unreachable!("checked each-player-copy-chosen frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::EachPlayerCopyChosen,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a new EachPlayerCopyChosen owner as the active inner frame.
    pub fn push_each_player_copy_chosen(&mut self, pending: PendingEachPlayerCopyChosen) {
        self.push_inner(ResolutionFrame::EachPlayerCopyChosen(pending));
    }

    /// Re-park the active EachPlayerCopyChosen owner after it advances or
    /// pauses again.
    pub fn replace_active_each_player_copy_chosen(
        &mut self,
        pending: PendingEachPlayerCopyChosen,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::EachPlayerCopyChosen(_)) => {
                self.replace_active(ResolutionFrame::EachPlayerCopyChosen(pending))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::EachPlayerCopyChosen,
                actual: frame.kind(),
            }),
        }
    }

    /// Insert an EachPlayerCopyChosen parent below the complete child stack
    /// its current copy or counter step created after the producer recorded
    /// that stack boundary.
    pub fn insert_each_player_copy_chosen_parent_at_child_boundary(
        &mut self,
        pending: PendingEachPlayerCopyChosen,
        child_stack_start: ChildStackDepth,
    ) -> Result<(), ResolutionStackError> {
        self.insert_parent_at_child_boundary(
            ResolutionFrame::EachPlayerCopyChosen(pending),
            child_stack_start,
        )
    }

    /// Mutably accesses only the active repeat-until owner.
    pub fn active_repeat_until_mut(&mut self) -> Option<&mut PendingRepeatUntil> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::RepeatUntil(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active repeat-until frame.
    pub fn take_active_repeat_until(
        &mut self,
    ) -> Result<Option<PendingRepeatUntil>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::RepeatUntil(_)) => {
                let ResolutionFrame::RepeatUntil(frame) =
                    self.pop_expected(FrameKind::RepeatUntil)?
                else {
                    unreachable!("checked repeat-until frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::RepeatUntil,
                actual: frame.kind(),
            }),
        }
    }

    /// CR 104.4b + CR 608.2d: a descendant choice belongs to every
    /// unfinished enclosing iteration. This changes evidence, never ownership.
    pub(crate) fn note_repeat_until_descendant_choice(&mut self) {
        for frame in self.frames.iter_mut() {
            if let ResolutionFrame::RepeatUntil(pending) = frame {
                if let Some(witness) = pending.iteration_progress.as_mut() {
                    witness.choice = RepeatIterationChoice::OptionalOffered;
                }
            }
        }
    }

    /// Park a newly active repeat-until owner.
    pub fn push_repeat_until(&mut self, frame: PendingRepeatUntil) {
        self.push_inner(ResolutionFrame::RepeatUntil(frame));
    }

    /// Replace the active repeat-until owner after it re-pauses.
    pub fn replace_active_repeat_until(
        &mut self,
        frame: PendingRepeatUntil,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::RepeatUntil(_)) => {
                self.replace_active(ResolutionFrame::RepeatUntil(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::RepeatUntil,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the repeated optional-payment owner only when it owns the
    /// stack top.
    pub fn active_repeated_optional_payment(&self) -> Option<&RepeatedOptionalPaymentFrame> {
        match self.last() {
            Some(ResolutionFrame::RepeatedOptionalPayment(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active repeated optional-payment owner.
    pub fn active_repeated_optional_payment_mut(
        &mut self,
    ) -> Option<&mut RepeatedOptionalPaymentFrame> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::RepeatedOptionalPayment(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active repeated optional-payment owner.
    pub fn take_active_repeated_optional_payment(
        &mut self,
    ) -> Result<Option<RepeatedOptionalPaymentFrame>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::RepeatedOptionalPayment(_)) => {
                let ResolutionFrame::RepeatedOptionalPayment(frame) =
                    self.pop_expected(FrameKind::RepeatedOptionalPayment)?
                else {
                    unreachable!("checked repeated optional-payment frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::RepeatedOptionalPayment,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a newly active repeated optional-payment owner.
    pub fn push_repeated_optional_payment(&mut self, frame: RepeatedOptionalPaymentFrame) {
        self.push_inner(ResolutionFrame::RepeatedOptionalPayment(frame));
    }

    /// Re-parks the active repeated optional-payment owner after it advances
    /// to the next payment prompt.
    pub fn replace_active_repeated_optional_payment(
        &mut self,
        frame: RepeatedOptionalPaymentFrame,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::RepeatedOptionalPayment(_)) => {
                self.replace_active(ResolutionFrame::RepeatedOptionalPayment(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::RepeatedOptionalPayment,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the optional-effect owner only when it owns the stack top.
    pub fn active_optional_effect(&self) -> Option<&OptionalEffectFrame> {
        match self.last() {
            Some(ResolutionFrame::OptionalEffect(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active optional-effect owner.
    pub fn active_optional_effect_mut(&mut self) -> Option<&mut OptionalEffectFrame> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::OptionalEffect(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active optional-effect frame.
    pub fn take_active_optional_effect(
        &mut self,
    ) -> Result<Option<OptionalEffectFrame>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::OptionalEffect(_)) => {
                let ResolutionFrame::OptionalEffect(frame) =
                    self.pop_expected(FrameKind::OptionalEffect)?
                else {
                    unreachable!("checked optional-effect frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::OptionalEffect,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a newly active optional-effect owner.
    pub fn push_optional_effect(&mut self, frame: OptionalEffectFrame) {
        self.push_inner(ResolutionFrame::OptionalEffect(frame));
    }

    /// Re-parks the active optional-effect owner without an empty-stack interval.
    pub fn replace_active_optional_effect(
        &mut self,
        frame: OptionalEffectFrame,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::OptionalEffect(_)) => {
                self.replace_active(ResolutionFrame::OptionalEffect(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::OptionalEffect,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the coin-flip owner only when it owns the stack top.
    pub fn active_coin_flip(&self) -> Option<&PendingCoinFlip> {
        match self.last() {
            Some(ResolutionFrame::CoinFlip(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active coin-flip owner.
    pub fn active_coin_flip_mut(&mut self) -> Option<&mut PendingCoinFlip> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::CoinFlip(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active coin-flip owner after a kept result is
    /// selected.
    pub fn take_active_coin_flip(
        &mut self,
    ) -> Result<Option<PendingCoinFlip>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::CoinFlip(_)) => {
                let ResolutionFrame::CoinFlip(frame) = self.pop_expected(FrameKind::CoinFlip)?
                else {
                    unreachable!("checked coin-flip frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CoinFlip,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks one Krark's Thumb keep-choice resolution.
    pub fn push_coin_flip(&mut self, frame: PendingCoinFlip) {
        self.push_inner(ResolutionFrame::CoinFlip(frame));
    }

    /// Re-parks the active coin-flip owner without exposing an empty-stack
    /// interval between consecutive keep choices.
    pub fn replace_active_coin_flip(
        &mut self,
        frame: PendingCoinFlip,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::CoinFlip(_)) => {
                self.replace_active(ResolutionFrame::CoinFlip(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CoinFlip,
                actual: frame.kind(),
            }),
        }
    }

    /// CR 706.3a: Returns the die-roll owner only when it owns the stack top.
    pub fn active_die_roll(&self) -> Option<&PendingDieRoll> {
        match self.last() {
            Some(ResolutionFrame::DieRoll(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// CR 706.6: Consumes exactly the active die-roll owner once the roller has
    /// chosen which roll(s) to ignore.
    pub fn take_active_die_roll(&mut self) -> Result<Option<PendingDieRoll>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::DieRoll(_)) => {
                let ResolutionFrame::DieRoll(frame) = self.pop_expected(FrameKind::DieRoll)? else {
                    unreachable!("checked die-roll frame kind must match")
                };
                Ok(Some(*frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::DieRoll,
                actual: frame.kind(),
            }),
        }
    }

    /// CR 706.6: Parks one "ignore the lowest roll" choice.
    pub fn push_die_roll(&mut self, frame: PendingDieRoll) {
        self.push_inner(ResolutionFrame::DieRoll(Box::new(frame)));
    }

    /// CR 706.3a + CR 608.2c: Re-parks the active die-roll owner when a results
    /// branch suspended mid-loop, without exposing an empty-stack interval
    /// between the branch's choice and the rest of the dice. Mirrors
    /// [`Self::replace_active_coin_flip`].
    pub fn replace_active_die_roll(
        &mut self,
        frame: PendingDieRoll,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::DieRoll(_)) => {
                self.replace_active(ResolutionFrame::DieRoll(Box::new(frame)))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::DieRoll,
                actual: frame.kind(),
            }),
        }
    }

    /// Only the owner installed by the producer at this boundary may bind its result.
    pub(crate) fn active_proliferate_at_child_boundary(
        &self,
        child_stack_start: ChildStackDepth,
    ) -> Option<&PendingProliferateActions> {
        if self.frames.slot_at_captured_depth(child_stack_start) != self.frames.top() {
            return None;
        }
        self.active_proliferate()
    }

    /// Returns the proliferate owner only when it owns the stack top.
    pub fn active_proliferate(&self) -> Option<&PendingProliferateActions> {
        match self.last() {
            Some(ResolutionFrame::Proliferate(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active proliferate owner.
    pub fn active_proliferate_mut(&mut self) -> Option<&mut PendingProliferateActions> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::Proliferate(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active proliferate owner after its target choice.
    pub fn take_active_proliferate(
        &mut self,
    ) -> Result<Option<PendingProliferateActions>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::Proliferate(_)) => {
                let ResolutionFrame::Proliferate(frame) =
                    self.pop_expected(FrameKind::Proliferate)?
                else {
                    unreachable!("checked proliferate frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::Proliferate,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks one proliferate target-choice resolution.
    pub fn push_proliferate(&mut self, frame: PendingProliferateActions) {
        self.push_inner(ResolutionFrame::Proliferate(frame));
    }

    /// Re-parks the active proliferate owner without exposing an empty-stack
    /// interval between replacement-produced proliferate choices.
    pub fn replace_active_proliferate(
        &mut self,
        frame: PendingProliferateActions,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::Proliferate(_)) => {
                self.replace_active(ResolutionFrame::Proliferate(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::Proliferate,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the mutate-merge owner only when it owns the stack top.
    pub fn active_mutate_merge(&self) -> Option<&PendingMutateMerge> {
        match self.last() {
            Some(ResolutionFrame::MutateMerge(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active mutate-merge owner.
    pub fn active_mutate_merge_mut(&mut self) -> Option<&mut PendingMutateMerge> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::MutateMerge(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active mutate-merge owner after its controller
    /// chooses which component is on top.
    pub fn take_active_mutate_merge(
        &mut self,
    ) -> Result<Option<PendingMutateMerge>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::MutateMerge(_)) => {
                let ResolutionFrame::MutateMerge(frame) =
                    self.pop_expected(FrameKind::MutateMerge)?
                else {
                    unreachable!("checked mutate-merge frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::MutateMerge,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks one mutate-merge top/bottom choice resolution.
    pub fn push_mutate_merge(&mut self, frame: PendingMutateMerge) {
        self.push_inner(ResolutionFrame::MutateMerge(frame));
    }

    /// CR 702.99a: Consumes exactly the active Cipher encode offer once its
    /// controller has named a host (or declined).
    pub fn take_active_cipher_encode(
        &mut self,
    ) -> Result<Option<PendingCipherEncode>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::CipherEncode(_)) => {
                let ResolutionFrame::CipherEncode(frame) =
                    self.pop_expected(FrameKind::CipherEncode)?
                else {
                    unreachable!("checked cipher-encode frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CipherEncode,
                actual: frame.kind(),
            }),
        }
    }

    /// Reads the active Cipher encode offer without consuming it.
    pub fn active_cipher_encode(&self) -> Option<&PendingCipherEncode> {
        match self.last() {
            Some(ResolutionFrame::CipherEncode(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable access to the active Cipher encode offer, for the parked → armed
    /// transition. Mirrors `active_mutate_merge_mut`.
    pub fn active_cipher_encode_mut(&mut self) -> Option<&mut PendingCipherEncode> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::CipherEncode(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Parks one Cipher encode offer.
    pub fn push_cipher_encode(&mut self, frame: PendingCipherEncode) {
        self.push_inner(ResolutionFrame::CipherEncode(frame));
    }

    /// CR 508.4: Consumes exactly the active entry attack seat, once the entry's
    /// whole child stack has retired.
    pub fn take_active_entry_attack_seat(
        &mut self,
    ) -> Result<Option<PendingEntryAttackSeat>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::EntryAttackSeat(_)) => {
                let ResolutionFrame::EntryAttackSeat(frame) =
                    self.pop_expected(FrameKind::EntryAttackSeat)?
                else {
                    unreachable!("checked entry-attack-seat frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::EntryAttackSeat,
                actual: frame.kind(),
            }),
        }
    }

    /// Reads the active entry attack seat without consuming it.
    pub fn active_entry_attack_seat(&self) -> Option<&PendingEntryAttackSeat> {
        match self.last() {
            Some(ResolutionFrame::EntryAttackSeat(frame)) => Some(frame),
            Some(
                ResolutionFrame::AbilityContinuation(_)
                | ResolutionFrame::RepeatFor(_)
                | ResolutionFrame::RepeatUntil(_)
                | ResolutionFrame::RepeatedOptionalPayment(_)
                | ResolutionFrame::ChangeZone(_)
                | ResolutionFrame::BatchDelivery(_)
                | ResolutionFrame::CounterMoves(_)
                | ResolutionFrame::CounterRemovals(_)
                | ResolutionFrame::CounterAdditions(_)
                | ResolutionFrame::CopyToken(_)
                | ResolutionFrame::DebugCardEntries(_)
                | ResolutionFrame::EachPlayerCopyChosen(_)
                | ResolutionFrame::ChooseOneOf(_)
                | ResolutionFrame::VoteBallot(_)
                | ResolutionFrame::PerPlayerZoneChoice(_)
                | ResolutionFrame::PerCategoryZoneChoice(_)
                | ResolutionFrame::OptionalEffect(_)
                | ResolutionFrame::CoinFlip(_)
                | ResolutionFrame::DieRoll(_)
                | ResolutionFrame::Proliferate(_)
                | ResolutionFrame::MultiDraw(_)
                | ResolutionFrame::Discard(_)
                | ResolutionFrame::ConniveReentry(_)
                | ResolutionFrame::LifeTotalAssignment(_)
                | ResolutionFrame::SpellResolution(_)
                | ResolutionFrame::UnlessCompletion(_)
                | ResolutionFrame::MutateMerge(_)
                | ResolutionFrame::CipherEncode(_)
                | ResolutionFrame::PostReplacement(_),
            )
            | None => None,
        }
    }

    /// Parks one entry attack seat on the stack top. A seat owed beneath a live
    /// child goes through `GameState::park_entry_attack_seat_after_child`.
    pub fn push_entry_attack_seat(&mut self, frame: PendingEntryAttackSeat) {
        self.push_inner(ResolutionFrame::EntryAttackSeat(frame));
    }

    /// CR 603.2 + CR 603.6d: every paused delivery a live logical owner anywhere
    /// on the stack will resume and collect: each `ChangeZone` owner's when its
    /// drain counts the member (the branch that runs custody), and each batch
    /// owner's. A whole-stack reader: the owner can sit beneath the paused
    /// member's `PostReplacement` frame and the frames that frame raised.
    pub(crate) fn paused_owner_delivery_events(&self) -> Vec<GameEvent> {
        let mut held = Vec::new();
        for frame in self.frames.iter() {
            if let ResolutionFrame::ChangeZone(frame) = frame {
                if let Some(paused) = frame
                    .pending
                    .as_ref()
                    .and_then(|pending| pending.paused_current.as_ref())
                    .filter(|paused| {
                        matches!(
                            paused.count,
                            crate::types::game_state::PausedZoneChangeDeliveryCount::NeedsCount
                        )
                    })
                {
                    held.extend(paused.delivery_events.iter().cloned());
                }
            } else if let ResolutionFrame::BatchDelivery(pending) = frame {
                if let Some(paused) = pending.paused_current.as_ref() {
                    held.extend(paused.delivery_events.iter().cloned());
                }
            }
        }
        held
    }

    /// CR 603.6a + CR 614.12a: the change that a parked logical owner anywhere
    /// on the stack is delivering `member` into. The owner can sit beneath the
    /// member's `PostReplacement` frame and the frames it raised.
    pub(crate) fn paused_owner_group_of(
        &self,
        member: ObjectId,
    ) -> Option<&LogicalZoneChangeGroup> {
        self.frames.iter().find_map(|frame| match frame {
            ResolutionFrame::ChangeZone(frame) => frame
                .pending
                .as_ref()
                .filter(|pending| {
                    pending
                        .paused_current
                        .as_ref()
                        .is_some_and(|paused| paused.member.object_id == member)
                })
                .map(|pending| &pending.logical_zone_change_group),
            ResolutionFrame::BatchDelivery(pending) => pending
                .paused_current
                .as_ref()
                .is_some_and(|paused| paused.member.object_id == member)
                .then_some(&pending.logical_zone_change_group),
            ResolutionFrame::AbilityContinuation(_)
            | ResolutionFrame::RepeatFor(_)
            | ResolutionFrame::RepeatUntil(_)
            | ResolutionFrame::RepeatedOptionalPayment(_)
            | ResolutionFrame::CounterMoves(_)
            | ResolutionFrame::CounterRemovals(_)
            | ResolutionFrame::CounterAdditions(_)
            | ResolutionFrame::CopyToken(_)
            | ResolutionFrame::DebugCardEntries(_)
            | ResolutionFrame::EachPlayerCopyChosen(_)
            | ResolutionFrame::ChooseOneOf(_)
            | ResolutionFrame::VoteBallot(_)
            | ResolutionFrame::PerPlayerZoneChoice(_)
            | ResolutionFrame::PerCategoryZoneChoice(_)
            | ResolutionFrame::OptionalEffect(_)
            | ResolutionFrame::CoinFlip(_)
            | ResolutionFrame::DieRoll(_)
            | ResolutionFrame::Proliferate(_)
            | ResolutionFrame::MultiDraw(_)
            | ResolutionFrame::Discard(_)
            | ResolutionFrame::ConniveReentry(_)
            | ResolutionFrame::LifeTotalAssignment(_)
            | ResolutionFrame::SpellResolution(_)
            | ResolutionFrame::UnlessCompletion(_)
            | ResolutionFrame::MutateMerge(_)
            | ResolutionFrame::CipherEncode(_)
            | ResolutionFrame::EntryAttackSeat(_)
            | ResolutionFrame::PostReplacement(_) => None,
        })
    }

    /// CR 603.6d + CR 614.12a: is `entrant` bound to the resident of any
    /// `PostReplacement` frame on the stack, whose dispatch's retirement then
    /// records its entry's completion? A whole-stack reader, matched by
    /// incarnation (CR 400.7).
    pub(crate) fn binds_parked_entrant(&self, entrant: ObjectIncarnationRef) -> bool {
        self.frames.iter().any(|frame| {
            if let ResolutionFrame::PostReplacement(drains) = frame {
                drains
                    .drains()
                    .any(|drain| drain.parked_entrants.contains(&entrant))
            } else {
                false
            }
        })
    }

    /// Re-parks the active mutate-merge owner without exposing an empty-stack
    /// interval.
    pub fn replace_active_mutate_merge(
        &mut self,
        frame: PendingMutateMerge,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::MutateMerge(_)) => {
                self.replace_active(ResolutionFrame::MutateMerge(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::MutateMerge,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns the multi-player choose-one owner only when it owns the stack
    /// top.
    pub fn active_choose_one_of(&self) -> Option<&PendingChooseOneOf> {
        match self.last() {
            Some(ResolutionFrame::ChooseOneOf(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active choose-one-of frame.
    pub fn take_active_choose_one_of(
        &mut self,
    ) -> Result<Option<PendingChooseOneOf>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::ChooseOneOf(_)) => {
                let ResolutionFrame::ChooseOneOf(frame) =
                    self.pop_expected(FrameKind::ChooseOneOf)?
                else {
                    unreachable!("checked choose-one-of frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::ChooseOneOf,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a multi-player choose-one-of frame below its selected branch.
    pub fn push_choose_one_of(&mut self, frame: PendingChooseOneOf) {
        self.push_inner(ResolutionFrame::ChooseOneOf(frame));
    }

    /// Returns the vote-ballot owner only when it owns the stack top.
    pub fn active_vote_ballot(&self) -> Option<&PendingVoteBallotIteration> {
        match self.last() {
            Some(ResolutionFrame::VoteBallot(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Every parked per-ballot vote iteration, for the departure of the player
    /// they record as the vote's controller. It exposes only vote-ballot
    /// payloads.
    pub(crate) fn vote_ballots_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut PendingVoteBallotIteration> {
        self.frames.iter_mut().filter_map(|frame| match frame {
            ResolutionFrame::VoteBallot(frame) => Some(frame),
            _ => None,
        })
    }

    /// The per-ballot vote iteration whose current ballot parked the active
    /// ability continuation directly above it.
    pub(crate) fn vote_ballot_below_active_continuation(
        &self,
    ) -> Option<&PendingVoteBallotIteration> {
        let continuation = self.frames.top()?;
        if !matches!(
            self.frames.get(continuation),
            Some(ResolutionFrame::AbilityContinuation(_))
        ) {
            return None;
        }
        match self.frames.get(self.frames.below(continuation)?) {
            Some(ResolutionFrame::VoteBallot(frame)) => Some(frame),
            _ => None,
        }
    }

    /// Consume exactly the active vote-ballot frame.
    pub fn take_active_vote_ballot(
        &mut self,
    ) -> Result<Option<PendingVoteBallotIteration>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::VoteBallot(_)) => {
                let ResolutionFrame::VoteBallot(frame) =
                    self.pop_expected(FrameKind::VoteBallot)?
                else {
                    unreachable!("checked vote-ballot frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::VoteBallot,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a paused per-ballot vote iteration.
    pub fn push_vote_ballot(&mut self, frame: PendingVoteBallotIteration) {
        self.push_inner(ResolutionFrame::VoteBallot(frame));
    }

    /// Returns the per-player zone-choice owner only when it owns the stack top.
    pub fn active_per_player_zone_choice(&self) -> Option<&PendingPerPlayerZoneChoice> {
        match self.last() {
            Some(ResolutionFrame::PerPlayerZoneChoice(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutable counterpart to [`Self::active_per_player_zone_choice`].
    pub(crate) fn active_per_player_zone_choice_mut(
        &mut self,
    ) -> Option<&mut PendingPerPlayerZoneChoice> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::PerPlayerZoneChoice(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active per-player zone-choice frame.
    pub fn take_active_per_player_zone_choice(
        &mut self,
    ) -> Result<Option<PendingPerPlayerZoneChoice>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::PerPlayerZoneChoice(_)) => {
                let ResolutionFrame::PerPlayerZoneChoice(frame) =
                    self.pop_expected(FrameKind::PerPlayerZoneChoice)?
                else {
                    unreachable!("checked per-player zone-choice frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::PerPlayerZoneChoice,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a per-player zone-choice iteration.
    pub fn push_per_player_zone_choice(&mut self, frame: PendingPerPlayerZoneChoice) {
        self.push_inner(ResolutionFrame::PerPlayerZoneChoice(frame));
    }

    /// Returns the per-category zone-choice owner only when it owns the stack top.
    pub fn active_per_category_zone_choice(&self) -> Option<&PendingPerCategoryZoneChoice> {
        match self.last() {
            Some(ResolutionFrame::PerCategoryZoneChoice(frame)) => Some(&frame.pending),
            Some(_) | None => None,
        }
    }

    /// Consume exactly the active per-category zone-choice frame.
    pub fn take_active_per_category_zone_choice(
        &mut self,
    ) -> Result<Option<PendingPerCategoryZoneChoice>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::PerCategoryZoneChoice(_)) => {
                let ResolutionFrame::PerCategoryZoneChoice(frame) =
                    self.pop_expected(FrameKind::PerCategoryZoneChoice)?
                else {
                    unreachable!("checked per-category zone-choice frame kind must match")
                };
                Ok(Some(frame.pending))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::PerCategoryZoneChoice,
                actual: frame.kind(),
            }),
        }
    }

    /// Park a per-category zone-choice iteration.
    pub fn push_per_category_zone_choice(&mut self, pending: PendingPerCategoryZoneChoice) {
        self.push_inner(ResolutionFrame::PerCategoryZoneChoice(
            PerCategoryZoneChoiceFrame { pending },
        ));
    }

    /// Returns the complete draw authority only when its MultiDraw frame owns
    /// the active stack top.
    pub fn active_multi_draw(&self) -> Option<&MultiDrawFrame> {
        match self.last() {
            Some(ResolutionFrame::MultiDraw(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active MultiDraw frame.
    pub fn active_multi_draw_mut(&mut self) -> Option<&mut MultiDrawFrame> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::MultiDraw(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active MultiDraw frame after all of its draw work
    /// and any embedded connive link have settled.
    pub fn take_active_multi_draw(
        &mut self,
    ) -> Result<Option<MultiDrawFrame>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::MultiDraw(_)) => {
                let ResolutionFrame::MultiDraw(frame) = self.pop_expected(FrameKind::MultiDraw)?
                else {
                    unreachable!("checked multi-draw frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::MultiDraw,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a complete in-flight draw authority as the active inner frame.
    pub fn push_multi_draw(&mut self, frame: MultiDrawFrame) {
        self.observe_draw_sequence_frame_id(frame.draw_sequences.next_frame_id());
        self.push_inner(ResolutionFrame::MultiDraw(frame));
    }

    /// Re-parks the active MultiDraw authority without an empty-stack interval.
    pub fn replace_active_multi_draw(
        &mut self,
        frame: MultiDrawFrame,
    ) -> Result<(), ResolutionStackError> {
        self.observe_draw_sequence_frame_id(frame.draw_sequences.next_frame_id());
        match self.last() {
            Some(ResolutionFrame::MultiDraw(_)) => {
                self.replace_active(ResolutionFrame::MultiDraw(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::MultiDraw,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns a standalone Connive re-entry only when it owns the active
    /// stack top. A re-entry coupled to an active draw belongs in that draw's
    /// `MultiDrawFrame` instead, preserving the draw's parent adjacency.
    pub fn active_connive_reentry(&self) -> Option<&PendingConniveReentry> {
        match self.last() {
            Some(ResolutionFrame::ConniveReentry(pending)) => Some(pending),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only a standalone active Connive re-entry.
    pub fn active_connive_reentry_mut(&mut self) -> Option<&mut PendingConniveReentry> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::ConniveReentry(pending)) => Some(pending),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active standalone Connive re-entry frame.
    pub fn take_active_connive_reentry(
        &mut self,
    ) -> Result<Option<PendingConniveReentry>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::ConniveReentry(_)) => {
                let ResolutionFrame::ConniveReentry(pending) =
                    self.pop_expected(FrameKind::ConniveReentry)?
                else {
                    unreachable!("checked connive re-entry frame kind must match")
                };
                Ok(Some(pending))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::ConniveReentry,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a standalone Connive re-entry when no active draw owns it.
    pub fn push_connive_reentry(&mut self, pending: PendingConniveReentry) {
        self.push_inner(ResolutionFrame::ConniveReentry(pending));
    }

    /// Returns the active discard operation only when it owns the stack top.
    /// Callers cannot recover a buried operation through a nested replacement
    /// choice, preserving LIFO provenance.
    pub fn active_discard(&self) -> Option<&DiscardFrame> {
        match self.last() {
            Some(ResolutionFrame::Discard(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active discard operation's terminal results.
    pub fn active_discard_mut(&mut self) -> Option<&mut DiscardFrame> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::Discard(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active discard frame.
    pub fn take_active_discard(&mut self) -> Result<Option<DiscardFrame>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::Discard(_)) => {
                let ResolutionFrame::Discard(frame) = self.pop_expected(FrameKind::Discard)? else {
                    unreachable!("checked discard frame kind must match")
                };
                Ok(Some(*frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::Discard,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a discard operation before it enters replacement processing.
    pub fn push_discard(&mut self, frame: DiscardFrame) {
        self.observe_discard_frame_id(frame.id);
        self.push_inner(ResolutionFrame::Discard(Box::new(frame)));
    }

    /// Returns a life-total assignment tail only when it owns the active stack
    /// top.
    pub fn active_life_total_assignment(&self) -> Option<&PendingLifeTotalAssignment> {
        match self.last() {
            Some(ResolutionFrame::LifeTotalAssignment(pending)) => Some(pending),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active life-total assignment tail.
    pub fn active_life_total_assignment_mut(&mut self) -> Option<&mut PendingLifeTotalAssignment> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::LifeTotalAssignment(pending)) => Some(pending),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active life-total assignment frame.
    pub fn take_active_life_total_assignment(
        &mut self,
    ) -> Result<Option<PendingLifeTotalAssignment>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::LifeTotalAssignment(_)) => {
                let ResolutionFrame::LifeTotalAssignment(pending) =
                    self.pop_expected(FrameKind::LifeTotalAssignment)?
                else {
                    unreachable!("checked life-total assignment frame kind must match")
                };
                Ok(Some(pending))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::LifeTotalAssignment,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a life-total assignment tail above the replacement choice that
    /// suspended it.
    pub fn push_life_total_assignment(&mut self, pending: PendingLifeTotalAssignment) {
        self.push_inner(ResolutionFrame::LifeTotalAssignment(pending));
    }

    /// Returns permanent-spell completion context only when its frame owns the
    /// active stack top.
    pub fn active_spell_resolution(&self) -> Option<&PendingSpellResolution> {
        match self.last() {
            Some(ResolutionFrame::SpellResolution(pending)) => Some(pending),
            Some(_) | None => None,
        }
    }

    /// Mutably accesses only the active permanent-spell completion context.
    pub fn active_spell_resolution_mut(&mut self) -> Option<&mut PendingSpellResolution> {
        match self.frames.last_mut() {
            Some(ResolutionFrame::SpellResolution(pending)) => Some(pending),
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active permanent-spell completion frame.
    pub fn take_active_spell_resolution(
        &mut self,
    ) -> Result<Option<PendingSpellResolution>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::SpellResolution(_)) => {
                let ResolutionFrame::SpellResolution(pending) =
                    self.pop_expected(FrameKind::SpellResolution)?
                else {
                    unreachable!("checked spell-resolution frame kind must match")
                };
                Ok(Some(pending))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::SpellResolution,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks permanent-spell completion context on the stack TOP. Callers that
    /// follow a producer which may have raised a child frame must go through
    /// `GameState::push_spell_resolution_after_child` instead, which inserts the
    /// parent at the recorded child boundary; a parent above its own live child
    /// makes every top-only resume accessor read `None`.
    pub fn push_spell_resolution(&mut self, pending: PendingSpellResolution) {
        self.push_inner(ResolutionFrame::SpellResolution(pending));
    }

    /// Returns the active general replacement drain. It may be the exact
    /// immediate parent of the active child raised while its continuation
    /// dispatches; there is intentionally no general frame search.
    pub fn active_post_replacement_or_paired_parent(&self) -> Option<&PostReplacementDrainStack> {
        let parent = self.active_post_replacement_parent_slot()?;
        match self.frames.get(parent) {
            Some(ResolutionFrame::PostReplacement(drains)) => Some(drains),
            Some(_) | None => unreachable!("checked post-replacement parent must match"),
        }
    }

    /// How much resolution work is left (see [`ResolutionPosition`]).
    pub(crate) fn position(&self) -> ResolutionPosition {
        ResolutionPosition {
            resolution_depth: self.len(),
            active_post_replacement_drains: self
                .active_post_replacement_or_paired_parent()
                .map_or(0, PostReplacementDrainStack::len),
        }
    }

    /// Mutably accesses the active general drain or its exact immediate parent.
    pub fn active_post_replacement_or_paired_parent_mut(
        &mut self,
    ) -> Option<&mut PostReplacementDrainStack> {
        let parent = self.active_post_replacement_parent_slot()?;
        match self.frames.get_mut(parent) {
            Some(ResolutionFrame::PostReplacement(drains)) => Some(drains),
            Some(_) | None => unreachable!("checked post-replacement parent must match"),
        }
    }

    /// Removes only the active child immediately above a post-replacement
    /// frame. This is the abandonment boundary for work raised by that
    /// dispatch; it never reaches through a child or searches for a buried
    /// parent.
    pub fn take_active_post_replacement_child(&mut self) -> Option<ResolutionFrame> {
        let parent = self.active_post_replacement_parent_slot()?;
        let child = self.frames.top()?;
        if self.frames.above(parent) != Some(child) {
            return None;
        }
        self.frames.pop()
    }

    /// Finds the active post-replacement authority or its one direct child.
    /// The two legal shapes are `[... PostReplacement]` and
    /// `[... PostReplacement, child]`; any deeper relationship is deliberately
    /// invisible here so callers cannot turn this into a generic frame search.
    fn active_post_replacement_parent_slot(&self) -> Option<FrameSlot> {
        let top = self.frames.top()?;
        if matches!(
            self.frames.get(top),
            Some(ResolutionFrame::PostReplacement(_))
        ) {
            return Some(top);
        }

        let below = self.frames.below(top)?;
        matches!(
            self.frames.get(below),
            Some(ResolutionFrame::PostReplacement(_))
        )
        .then_some(below)
    }

    /// CR 614.12a + CR 616.1g: take the active frame's resident continuation and
    /// bind the dispatch to that frame's stable identity.
    ///
    /// Ordering here is load-bearing:
    ///
    ///  * the frame index is resolved through the EXISTING private
    ///    [`Self::active_post_replacement_parent_slot`], which keeps its
    ///    documented "no general frame search" contract and remains the
    ///    mint-time authority — identity addressing is added for the CLEANUP,
    ///    which is the only side that can be reached after the frame has moved;
    ///  * `begin_dispatch()` runs BEFORE any stamping, so a declined dispatch
    ///    (a `Dispatching` or `Paused` resident) consumes no id;
    ///  * the id is bound to the frame at most once, by `stamp_frame_id`, so a
    ///    nested same-frame dispatch reuses it and the outer handle stays valid;
    ///  * the allocator is committed only when the candidate was the id actually
    ///    taken, so no id is ever burned.
    ///
    /// The resulting id is strictly greater than every id already allocated in
    /// this stack and therefore names exactly one frame — on a fresh game, with
    /// no restore and no recovery pass. Legacy and unstamped frames are `None`
    /// and are unaddressable by type.
    pub(crate) fn begin_active_post_replacement_dispatch(
        &mut self,
    ) -> Option<(
        crate::types::ability::PostReplacementContinuation,
        IdentifiedPostReplacementDispatch,
    )> {
        let parent = self.active_post_replacement_parent_slot()?;
        let candidate =
            PostReplacementFrameId(self.last_post_replacement_frame_id.saturating_add(1));
        let Some(ResolutionFrame::PostReplacement(drains)) = self.frames.get_mut(parent) else {
            unreachable!("checked post-replacement parent must match")
        };
        let (continuation, dispatch) = drains.begin_dispatch()?;
        let frame = drains.stamp_frame_id(candidate);
        // Commit the allocation only if this frame actually took the candidate. A
        // nested same-frame dispatch (CR 616.1g) reuses the existing id and leaves
        // the allocator untouched, and a declined `begin_dispatch` returns above
        // without touching it either, so no id is ever burned. The equality test is
        // exact rather than heuristic: every stamped id in this stack is
        // <= `last_post_replacement_frame_id` (enforced by `validate` and by this
        // rule), so a pre-existing id can never equal `last + 1`.
        if frame == candidate {
            self.last_post_replacement_frame_id = candidate.0;
        }
        Some((
            continuation,
            IdentifiedPostReplacementDispatch { frame, dispatch },
        ))
    }

    /// The drain stack of the frame `id` names, if that frame is still resident.
    ///
    /// The identity search itself lives in [`FrameVec::by_id`], which is the
    /// only place in the crate that can turn a match into an addressable
    /// position. This used to be a hand-written `frames.iter().position(..)`
    /// exempted by name from a grep guard; the exemption is gone because the
    /// search is now the only one the type system permits.
    ///
    /// The distinction being drawn is between POSITIONAL or adjacency-inferred
    /// access, which guesses a structural relationship the stack does not
    /// guarantee, and identity-addressed access, which asserts one. The latter
    /// is an established access mode in this codebase, not a carve-out invented
    /// here: [`DrawSequenceStack`]'s `frame_mut` / `active_if` / `pop` address
    /// their frames the same way, resting on the same monotonic-allocator
    /// property — an id is never reissued, so a stale id matches nothing rather
    /// than aliasing a later frame. Unstamped frames carry `None` and can never
    /// match.
    ///
    /// Both halves of that soundness argument are pinned by existing rows rather
    /// than asserted here: `h6a_legacy_id_less_post_replacement_frames_restore_unstamped`
    /// for the unstamped case, and
    /// `v2_reader_recovers_discard_allocator_and_rejects_duplicate_frame_ids`
    /// for the no-reissue case. If either is deleted, identity addressing loses
    /// its basis.
    ///
    /// [`DrawSequenceStack`]: crate::types::game_state::DrawSequenceStack
    fn post_replacement_frame(
        &self,
        id: PostReplacementFrameId,
    ) -> Option<&PostReplacementDrainStack> {
        let slot = self.frames.by_id(id)?;
        match self.frames.get(slot) {
            Some(ResolutionFrame::PostReplacement(drains)) => Some(drains),
            Some(_) | None => {
                unreachable!("the slot came from a matched post-replacement frame")
            }
        }
    }

    /// CR 616.1g: the drain count of the frame `id` names, if it is still
    /// resident. Identity-addressed, like the dispatcher's own cleanup.
    pub(crate) fn post_replacement_frame_drain_count(
        &self,
        id: PostReplacementFrameId,
    ) -> Option<usize> {
        self.post_replacement_frame(id)
            .map(PostReplacementDrainStack::len)
    }

    /// CR 615.5 + CR 608.2c: queue `drain` behind the paused resident of the frame `id` names.
    /// Identity-addressed, like the dispatcher's own cleanup.
    pub(crate) fn install_post_replacement_drain_behind_paused(
        &mut self,
        id: PostReplacementFrameId,
        drain: PostReplacementDrain,
    ) -> Option<PostReplacementDrain> {
        match self.post_replacement_frame_mut(id) {
            Some(drains) => drains.install_behind_paused_resident(drain),
            None => Some(drain),
        }
    }

    /// The mutable twin of [`Self::post_replacement_frame`].
    pub(crate) fn post_replacement_frame_mut(
        &mut self,
        id: PostReplacementFrameId,
    ) -> Option<&mut PostReplacementDrainStack> {
        let slot = self.frames.by_id(id)?;
        match self.frames.get_mut(slot) {
            Some(ResolutionFrame::PostReplacement(drains)) => Some(drains),
            Some(_) | None => {
                unreachable!("the slot came from a matched post-replacement frame")
            }
        }
    }

    /// Report a lookup that found no frame. The frame was consumed by
    /// `GameState::abandon_active_replacement_tails`, so the operation is a
    /// correct no-op — reported rather than silent.
    ///
    /// That is the ONLY consuming path named here because it is the only one
    /// reachable during a live dispatch. `take_active_post_replacement` is this
    /// module's shared primitive, not itself such a path: of its three callers,
    /// `effects::resume_resolution_frames` reaches it only after
    /// `apply_pending_post_replacement_effect` has returned, and
    /// `GameState::remove_empty_active_post_replacement_frame` is gated on
    /// `PostReplacementDrainStack::is_empty`, which counts the still-resident
    /// `Dispatching` entry and so cannot be true of a live frame. The third is
    /// `abandon_active_replacement_tails` itself, which is why the body below
    /// names it alone.
    ///
    /// Reported by `warn!` ALONE, deliberately. This is NOT a proven-impossible
    /// state, so a `debug_assert!(false)` here would panic every dev and test
    /// build on a path that may be legitimate. Only the dispatcher's own live
    /// handle can reach this (a handle is unserialized and dies inside its
    /// synchronous dispatch), so entering it requires the frame to be consumed
    /// DURING that dispatch — and the consuming path is not guarded against
    /// that: `GameState::abandon_active_replacement_tails` pops the top
    /// `PostReplacement` frame unconditionally, with no
    /// `engine_replacement::post_replacement_dispatch_is_live` check of the kind
    /// `effects::sweep_ownerless_post_replacement_strand` carries, and player
    /// elimination (CR 800.4a) reaches it synchronously from a continuation's
    /// own ability chain through `effects::win_lose` (CR 104.2b + CR 104.3e).
    /// What is unsettled is only whether the `state.pending_replacement`
    /// is-some gate on both `elimination.rs` call sites can still hold at that
    /// instant. No test in the suite covers the path either way, so its absence
    /// from a green run is not evidence of unreachability.
    ///
    /// The predecessor returned `None` here silently, so asserting would be a
    /// newly minted panic rather than a preserved invariant. `warn!` is also
    /// what survives the shipped WASM release profile, which is where this
    /// class of bug lives.
    fn report_missing_post_replacement_frame(dispatch: IdentifiedPostReplacementDispatch) {
        tracing::warn!(
            frame = dispatch.frame().0,
            "post-replacement dispatch addressed a frame that is no longer on the resolution stack"
        );
    }

    /// Whether `dispatch` still owns the resident top of its OWN frame.
    pub(crate) fn post_replacement_dispatch_is_resident_top(
        &self,
        dispatch: IdentifiedPostReplacementDispatch,
    ) -> bool {
        let Some(drains) = self.post_replacement_frame(dispatch.frame) else {
            Self::report_missing_post_replacement_frame(dispatch);
            return false;
        };
        drains.dispatch_is_resident_top(dispatch.dispatch)
    }

    /// Park `dispatch`'s exact entry within its own frame.
    pub(crate) fn pause_post_replacement_dispatch(
        &mut self,
        dispatch: IdentifiedPostReplacementDispatch,
    ) -> bool {
        let Some(drains) = self.post_replacement_frame_mut(dispatch.frame) else {
            Self::report_missing_post_replacement_frame(dispatch);
            return false;
        };
        drains.pause_dispatch(dispatch.dispatch)
    }

    /// Retire `dispatch`'s exact entry within its own frame.
    ///
    /// PURE delegation: it removes no frame. Folding frame removal in here would
    /// silently narrow the shipped `GameState::remove_empty_active_post_replacement_frame`
    /// from "any empty `PostReplacement` frame that is now the stack top" to
    /// "the frame this dispatch addressed", which is a second, unrelated
    /// behavioural delta. A buried empty frame is deliberately left in place —
    /// removing a frame from under a live child reorders the stack — and is
    /// removed by the existing `is_empty` block in the priority-boundary sweeper
    /// once its children pop and it becomes the top.
    pub(crate) fn finish_post_replacement_dispatch(
        &mut self,
        dispatch: IdentifiedPostReplacementDispatch,
    ) -> Option<PostReplacementDrain> {
        let Some(drains) = self.post_replacement_frame_mut(dispatch.frame) else {
            Self::report_missing_post_replacement_frame(dispatch);
            return None;
        };
        drains.finish_dispatch(dispatch.dispatch)
    }

    /// CR 603.6d + CR 614.12a: bind `entrant` to the resident of `dispatch`'s own
    /// frame, wherever that frame now sits. That resident is the dispatch itself
    /// or the nested drain that owns the rest of the entry (CR 616.1g). A
    /// consumed frame binds nothing, so the entry stays pending.
    pub(crate) fn bind_parked_entrant(
        &mut self,
        dispatch: IdentifiedPostReplacementDispatch,
        entrant: ObjectIncarnationRef,
    ) -> bool {
        let Some(drains) = self.post_replacement_frame_mut(dispatch.frame) else {
            Self::report_missing_post_replacement_frame(dispatch);
            return false;
        };
        let Some(resident) = drains.resident_mut() else {
            return false;
        };
        resident.parked_entrants.push(entrant);
        true
    }

    /// Returns the active ChangeZone frame, or its exact immediate parent
    /// while a post-replacement child raised by that zone change is active.
    /// This is the one Devour snapshot relationship that survives a paused
    /// as-enters replacement; it deliberately does not search deeper frames.
    pub fn active_change_zone_or_post_replacement_child(&self) -> Option<&ChangeZoneFrame> {
        match self.last() {
            Some(ResolutionFrame::ChangeZone(frame)) => Some(frame),
            Some(ResolutionFrame::PostReplacement(_)) => match self.active_predecessor() {
                Some(ResolutionFrame::ChangeZone(frame)) => Some(frame),
                Some(_) | None => None,
            },
            Some(_) | None => None,
        }
    }

    /// The active BatchDelivery owner, or the one a post-replacement child
    /// raised by its current member's move sits directly on. Mirrors
    /// [`Self::active_change_zone_or_post_replacement_child`]; no deeper search.
    pub fn active_batch_delivery_or_post_replacement_child(
        &self,
    ) -> Option<&PendingBatchDeliveries> {
        match self.last() {
            Some(ResolutionFrame::BatchDelivery(batch)) => Some(batch),
            Some(ResolutionFrame::PostReplacement(_)) => match self.active_predecessor() {
                Some(ResolutionFrame::BatchDelivery(batch)) => Some(batch),
                Some(_) | None => None,
            },
            Some(_) | None => None,
        }
    }

    /// Consumes exactly the active general post-replacement frame.
    pub fn take_active_post_replacement(
        &mut self,
    ) -> Result<Option<PostReplacementDrainStack>, ResolutionStackError> {
        match self.last() {
            None => Ok(None),
            Some(ResolutionFrame::PostReplacement(_)) => {
                let ResolutionFrame::PostReplacement(frame) =
                    self.pop_expected(FrameKind::PostReplacement)?
                else {
                    unreachable!("checked post-replacement frame kind must match")
                };
                Ok(Some(frame))
            }
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::PostReplacement,
                actual: frame.kind(),
            }),
        }
    }

    /// Parks a complete general post-replacement drain as the active inner frame.
    pub fn push_post_replacement(&mut self, frame: PostReplacementDrainStack) {
        self.push_inner(ResolutionFrame::PostReplacement(frame));
    }

    /// Parks and identifies the rider owned by a staged delivery's shuffle capture.
    pub(crate) fn push_identified_post_replacement(
        &mut self,
        mut frame: PostReplacementDrainStack,
    ) -> PostReplacementFrameId {
        let candidate =
            PostReplacementFrameId(self.last_post_replacement_frame_id.saturating_add(1));
        let id = frame.stamp_frame_id(candidate);
        if id == candidate {
            self.last_post_replacement_frame_id = candidate.0;
        }
        self.push_post_replacement(frame);
        id
    }

    /// Re-parks the active general post-replacement frame without clearing its
    /// resident event context.
    pub fn replace_active_post_replacement(
        &mut self,
        frame: PostReplacementDrainStack,
    ) -> Result<(), ResolutionStackError> {
        match self.last() {
            Some(ResolutionFrame::PostReplacement(_)) => {
                self.replace_active(ResolutionFrame::PostReplacement(frame))
            }
            None => Err(ResolutionStackError::Empty),
            Some(frame) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::PostReplacement,
                actual: frame.kind(),
            }),
        }
    }

    /// Returns only the immediate predecessor of the active frame.
    ///
    /// This is intentionally narrower than a frame search: it serves only the
    /// paused-drain/draw adjacency.
    pub fn active_predecessor(&self) -> Option<&ResolutionFrame> {
        let top = self.frames.top()?;
        self.frames.get(self.frames.below(top)?)
    }

    /// True only when the active post-replacement frame is immediately above
    /// the typed Attach-choice child that owns the interrupted operation.
    ///
    /// This is a positional lifecycle predicate, not a search for a buried
    /// continuation. The child must remain marked until both frames retire
    /// together; otherwise the ordinary continuation drain would replay its
    /// already-resolved Attach instruction.
    pub fn has_active_post_replacement_attach_choice_pair(&self) -> bool {
        let Some(post_replacement) = self.frames.top() else {
            return false;
        };
        let Some(attachment_child) = self.frames.below(post_replacement) else {
            return false;
        };
        matches!(
            (self.frames.get(attachment_child), self.frames.get(post_replacement)),
            (
                Some(ResolutionFrame::AbilityContinuation(child)),
                Some(ResolutionFrame::PostReplacement(_)),
            ) if child.pending.attachment_choice.is_some()
        )
    }

    /// CR 608.2c: The continuation that owns the later instructions of the
    /// Attach-choice child that was the active top when `child_boundary` was
    /// captured. The child keeps its slot while the selected Attach runs: every
    /// frame its attach-time choices raise (the post-replacement frame, and a
    /// second choice's parked continuation above it, Psychic Paper) is pushed
    /// or inserted at or above `child_boundary`. Fails closed (`None`) unless
    /// that slot still holds an Attach-choice child and the slot beneath it an
    /// ability continuation.
    ///
    /// The marked-child check is a shape check, not an identity check, so the
    /// depth is sound only when it was captured in the same synchronous call
    /// that spends it; never store it or carry it across a pause.
    pub fn ability_continuation_outside_attachment_choice_child_mut(
        &mut self,
        child_boundary: ChildStackDepth,
    ) -> Option<&mut AbilityContinuationFrame> {
        // The child was the top when the depth was captured: it is still the
        // top when nothing was raised above it, else directly beneath the
        // first frame raised at the captured depth.
        let child = if self.capture_child_boundary() == child_boundary {
            self.frames.top()?
        } else {
            self.frames
                .below(self.frames.slot_at_captured_depth(child_boundary)?)?
        };
        if !matches!(
            self.frames.get(child),
            Some(ResolutionFrame::AbilityContinuation(frame))
                if frame.pending.attachment_choice.is_some()
        ) {
            return None;
        }
        let outer = self.frames.below(child)?;
        match self.frames.get_mut(outer) {
            Some(ResolutionFrame::AbilityContinuation(frame)) => Some(frame),
            Some(_) | None => None,
        }
    }

    /// Retires the exact empty post-replacement/Attach-choice pair at the
    /// active boundary.
    ///
    /// The post-replacement frame is popped first so its marked Attach child
    /// becomes active, then the child is popped before generic continuation
    /// draining can replay the consumed Attach operation. A nonempty drain or
    /// any other frame shape is deliberately left untouched.
    pub fn take_active_empty_post_replacement_attach_choice_pair(&mut self) -> bool {
        if !self.has_active_post_replacement_attach_choice_pair()
            || !self.last().is_some_and(|frame| {
                matches!(
                    frame,
                    ResolutionFrame::PostReplacement(drains) if drains.is_empty()
                )
            })
        {
            return false;
        }

        let _ = self
            .take_active_post_replacement()
            .expect("an empty post-replacement Attach pair must keep its owner active")
            .expect("an empty post-replacement Attach pair must retain its owner");
        let _ = self
            .take_active_attachment_choice_continuation()
            .expect("the post-replacement Attach pair must expose its child")
            .expect("the post-replacement Attach pair must retain its child");
        true
    }

    /// True only for the live general-drain/draw pair at the active stack
    /// boundary. This inspects the top and its exact immediate predecessor; it
    /// is not a search for a buried PostReplacement frame.
    pub fn has_active_post_replacement_draw_pair(&self) -> bool {
        matches!(
            (self.active_predecessor(), self.last()),
            (
                Some(ResolutionFrame::PostReplacement(drains)),
                Some(ResolutionFrame::MultiDraw(_)),
            ) if matches!(
                drains.resident().map(|drain| &drain.status),
                Some(DrainStatus::Paused | DrainStatus::Dispatching)
            )
        )
    }

    /// Returns the continuation immediately outside the active paused
    /// post-replacement/draw pair. This fixed three-frame relationship exists
    /// while a replacement-produced draw is paused for a choice: the
    /// continuation stays outside the pair so `PostReplacement` remains the
    /// draw's exact immediate parent. This is positional access, not a frame
    /// search, and it never authorizes taking the outer continuation early.
    pub fn outer_ability_continuation_of_active_post_replacement_draw_pair(
        &self,
    ) -> Option<&AbilityContinuationFrame> {
        let draw_child = self.frames.top()?;
        let post_replacement = self.frames.below(draw_child)?;
        let continuation = self.frames.below(post_replacement)?;
        match (
            self.frames.get(continuation),
            self.frames.get(post_replacement),
            self.last(),
        ) {
            (
                Some(ResolutionFrame::AbilityContinuation(continuation)),
                Some(ResolutionFrame::PostReplacement(drains)),
                Some(ResolutionFrame::MultiDraw(_)),
            ) if matches!(
                drains.resident().map(|drain| &drain.status),
                Some(DrainStatus::Paused)
            ) =>
            {
                Some(continuation)
            }
            _ => None,
        }
    }

    /// Mutably accesses only the continuation immediately outside the active
    /// paused post-replacement/draw pair. See the immutable companion for the
    /// structural invariant this preserves.
    pub fn outer_ability_continuation_of_active_post_replacement_draw_pair_mut(
        &mut self,
    ) -> Option<&mut AbilityContinuationFrame> {
        // The pair is {draw child, post-replacement parent}; the outer
        // continuation sits immediately beneath both.
        let draw_child = self.frames.top()?;
        let post_replacement = self.frames.below(draw_child)?;
        let continuation = self.frames.below(post_replacement)?;
        self.outer_ability_continuation_of_active_post_replacement_draw_pair()?;
        match self.frames.get_mut(continuation) {
            Some(ResolutionFrame::AbilityContinuation(continuation)) => Some(continuation),
            Some(_) | None => {
                unreachable!("checked paired continuation must retain its frame kind")
            }
        }
    }

    /// Inserts a continuation outside the active general-drain/draw pair.
    ///
    /// The continuation is the draw's later instruction, so it must resume
    /// after the draw while the resident drain still exposes its event context.
    /// Keeping it below the pair preserves the required immediate
    /// `PostReplacement` → `MultiDraw` relationship for the duration of the
    /// paused draw.
    pub fn insert_ability_continuation_outside_active_post_replacement_draw(
        &mut self,
        frame: AbilityContinuationFrame,
    ) -> Result<(), ResolutionStackError> {
        self.insert_outside_active_post_replacement_draw(ResolutionFrame::AbilityContinuation(
            frame,
        ))
    }

    fn insert_outside_active_post_replacement_draw(
        &mut self,
        frame: ResolutionFrame,
    ) -> Result<(), ResolutionStackError> {
        if !self.has_active_post_replacement_draw_pair() {
            return match self.last() {
                None => Err(ResolutionStackError::NoActiveChild),
                Some(actual) => Err(ResolutionStackError::UnexpectedTop {
                    expected: FrameKind::MultiDraw,
                    actual: actual.kind(),
                }),
            };
        }
        let draw_child = self
            .frames
            .top()
            .expect("the checked adjacent pair has a child");
        let post_replacement = self
            .frames
            .below(draw_child)
            .expect("the checked adjacent pair has a parent");
        self.frames.insert_below(post_replacement, frame);
        Ok(())
    }

    /// Where a later instruction parks while a replacement of an unfinished draw
    /// sequence is paused, or `None` when the ordinary placement is right.
    ///
    /// CR 614.11a + CR 121.6b + CR 608.2c: the replacement's own instructions finish
    /// before the sequence resumes, so they stay above the draw; instructions of the
    /// resolution that ordered the draws wait beneath both. `in_replacement_action`
    /// says the parking instruction belongs to a replacement action. It belongs to
    /// this one while this one is running, or when its paused work resumes; it does
    /// not while an enclosing action is running.
    pub(crate) fn tail_placement_around_interrupted_draw(
        &self,
        in_replacement_action: bool,
    ) -> Option<InterruptedDrawTail> {
        let parent = self.interrupted_draw_parent()?;
        let Some(ResolutionFrame::PostReplacement(drains)) = self.frames.get(parent) else {
            return None;
        };
        let own = match drains.resident()?.status {
            DrainStatus::Dispatching => true,
            DrainStatus::Paused => {
                in_replacement_action && !drains.has_dispatching_beneath_resident()
            }
            DrainStatus::Ready(_) => return None,
        };
        match (own, self.last()) {
            (false, _) => Some(InterruptedDrawTail::OutsideDraw),
            (true, Some(ResolutionFrame::MultiDraw(_))) => Some(InterruptedDrawTail::AboveDraw),
            // The replacement's paused child is on top; its parent is above the draw.
            (true, _) => None,
        }
    }

    /// The post-replacement frame whose resident continuation interrupted the
    /// active draw sequence. The stack holds at most one `MultiDraw` frame.
    fn interrupted_draw_parent(&self) -> Option<FrameSlot> {
        let mut slot = self.frames.top();
        while let Some(current) = slot {
            let below = self.frames.below(current);
            if let Some(ResolutionFrame::MultiDraw(draw)) = self.frames.get(current) {
                return below.filter(|parent| {
                    self.frames
                        .get(*parent)
                        .is_some_and(|parent| continuation_interrupted_draw(parent, draw))
                });
            }
            slot = below;
        }
        None
    }

    /// The draw sequence a paused replacement interrupted, whatever part of that
    /// replacement is on top of it.
    pub(crate) fn interrupted_draw(&self) -> Option<&MultiDrawFrame> {
        let draw = self.frames.above(self.interrupted_draw_parent()?)?;
        match self.frames.get(draw) {
            Some(ResolutionFrame::MultiDraw(draw)) => Some(draw),
            Some(_) | None => None,
        }
    }

    /// CR 614.11a: whether the replacement that interrupted a draw holds a
    /// continuation controlled by one of `players`.
    pub(crate) fn interrupted_draw_replacement_belongs_to(
        &self,
        players: &HashSet<PlayerId>,
    ) -> bool {
        self.interrupted_draw_parent().is_some_and(|parent| {
            matches!(
                self.frames.get(parent),
                Some(ResolutionFrame::PostReplacement(drains)) if drains.has_drain_of(players)
            )
        })
    }

    /// CR 800.4a: drops the replacement's own remaining instructions that wait on top
    /// of the draw it interrupted and that `abandoned` names, exposing the draw.
    pub(crate) fn abandon_continuations_above_interrupted_draw(
        &mut self,
        abandoned: impl Fn(&AbilityContinuationFrame) -> bool,
    ) {
        while matches!(
            self.last(),
            Some(ResolutionFrame::AbilityContinuation(frame)) if abandoned(frame)
        ) && self.interrupted_draw_parent().is_some()
        {
            self.frames.pop();
        }
    }

    /// CR 614.11a + CR 608.2c: inserts `frame` beneath the interrupted draw and the
    /// continuation that interrupted it.
    pub(crate) fn insert_ability_continuation_outside_interrupted_draw(
        &mut self,
        frame: AbilityContinuationFrame,
    ) -> Result<(), ResolutionStackError> {
        let parent = self
            .interrupted_draw_parent()
            .ok_or(ResolutionStackError::NoActiveChild)?;
        self.frames
            .insert_below(parent, ResolutionFrame::AbilityContinuation(frame));
        Ok(())
    }

    /// After the active child draw completes, makes its outer continuation the
    /// new active child of the resident post-replacement drain. The operation
    /// is a fixed two-frame swap after the MultiDraw child has been popped; it
    /// never searches the stack or removes the drain.
    pub fn promote_ability_continuation_after_post_replacement_draw(
        &mut self,
    ) -> Result<bool, ResolutionStackError> {
        let post_replacement = self.frames.top().ok_or(ResolutionStackError::Empty)?;
        let Some(continuation) = self.frames.below(post_replacement) else {
            return Ok(false);
        };
        match (
            self.frames.get(continuation),
            self.frames.get(post_replacement),
        ) {
            (
                Some(ResolutionFrame::AbilityContinuation(_)),
                Some(ResolutionFrame::PostReplacement(drains)),
            ) if matches!(
                drains.resident().map(|drain| &drain.status),
                Some(DrainStatus::Paused)
            ) =>
            {
                self.frames.swap(continuation, post_replacement);
                Ok(true)
            }
            (Some(_), Some(ResolutionFrame::PostReplacement(_))) => Ok(false),
            (_, Some(actual)) => Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::PostReplacement,
                actual: actual.kind(),
            }),
            (_, None) => unreachable!("checked active post-replacement slot exists"),
        }
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &ResolutionFrame> {
        self.frames.iter()
    }

    /// Held deliveries in enclosing-to-nested order. A paused member's
    /// delivery_events is a view of the batch, not another occurrence.
    pub(super) fn uncollected_delivery_batches_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut [GameEvent]> {
        self.frames.iter_mut().filter_map(|frame| match frame {
            ResolutionFrame::BatchDelivery(batch) => Some(batch.deferred_events.as_mut_slice()),
            ResolutionFrame::AbilityContinuation(frame) => {
                let batch = frame
                    .pending
                    .chain
                    .context
                    .parked_damage_batch
                    .as_deref_mut()?;
                Some(
                    batch
                        .pending_rider_choices
                        .as_deref_mut()?
                        .deferred_events
                        .as_mut_slice(),
                )
            }
            _ => None,
        })
    }

    pub(crate) fn paused_abilities(&self) -> impl Iterator<Item = &ResolvedAbility> {
        self.frames
            .iter()
            .filter_map(|frame| paused_ability!(frame, as_ref))
    }

    pub(crate) fn paused_abilities_mut(&mut self) -> impl Iterator<Item = &mut ResolvedAbility> {
        self.frames
            .iter_mut()
            .filter_map(|frame| paused_ability!(frame, as_mut))
    }

    /// CR 104.4b + CR 400.7: preserve pending choice membership when
    /// canonicalizing the object incarnations of a suspended resolution.
    pub(crate) fn for_each_choice_result_pin_mut(
        &mut self,
        mut visit: impl FnMut(&mut ObjectIncarnationRef),
    ) {
        for frame in self.frames.iter_mut() {
            let ResolutionFrame::PerPlayerZoneChoice(frame) = frame else {
                continue;
            };
            if let Some(result) = &mut frame.choice_result {
                result
                    .cohort
                    .iter_mut()
                    .chain(&mut result.chosen)
                    .for_each(&mut visit);
            }
        }
    }

    /// CR 104.4b: every trigger event a parked frame retains, in every frame
    /// rather than only the active one — an optional frame's singular and plural
    /// events, a copy-chosen walk's trigger event, and an ability continuation's zone-choice and pending trigger
    /// contexts. Loop normalization's one carrier traversal reads and renumbers
    /// identities through this.
    pub(crate) fn for_each_retained_trigger_event_mut(
        &mut self,
        f: &mut impl FnMut(&mut GameEvent),
    ) {
        for frame in self.frames.iter_mut() {
            match frame {
                ResolutionFrame::OptionalEffect(frame) => {
                    if let Some(event) = frame.trigger_event.as_mut() {
                        f(event);
                    }
                    frame.trigger_events.iter_mut().for_each(&mut *f);
                }
                ResolutionFrame::EachPlayerCopyChosen(pending) => {
                    if let Some(event) = pending.trigger_event.as_mut() {
                        f(event);
                    }
                }
                ResolutionFrame::AbilityContinuation(frame) => {
                    let contexts = frame
                        .choose_zone_trigger_context
                        .iter_mut()
                        .chain(frame.pending.trigger_context.iter_mut());
                    for context in contexts {
                        if let Some(event) = context.event.as_mut() {
                            f(event);
                        }
                        context.events.iter_mut().for_each(&mut *f);
                    }
                }
                ResolutionFrame::CoinFlip(frame) => {
                    if let Some(context) = frame.trigger_context.as_mut() {
                        if let Some(event) = context.event.as_mut() {
                            f(event);
                        }
                        context.events.iter_mut().for_each(&mut *f);
                    }
                }
                ResolutionFrame::DieRoll(frame) => {
                    if let Some(context) = frame.trigger_context.as_mut() {
                        if let Some(event) = context.event.as_mut() {
                            f(event);
                        }
                        context.events.iter_mut().for_each(&mut *f);
                    }
                }
                ResolutionFrame::RepeatFor(frame) => {
                    for copy in frame.staged_copies.iter_mut().flatten() {
                        if let crate::types::game_state::StackEntryKind::TriggeredAbility {
                            trigger_event: Some(event),
                            ..
                        } = &mut copy.entry.kind
                        {
                            f(event);
                        }
                        if let Some(batch) = &mut copy.trigger_event_batch {
                            batch.iter_mut().for_each(&mut *f);
                        }
                    }
                }
                // Exhaustive on purpose: a frame family that starts retaining a
                // trigger event must be visited here.
                ResolutionFrame::RepeatUntil(_)
                | ResolutionFrame::RepeatedOptionalPayment(_)
                | ResolutionFrame::ChangeZone(_)
                | ResolutionFrame::BatchDelivery(_)
                | ResolutionFrame::CounterMoves(_)
                | ResolutionFrame::CounterRemovals(_)
                | ResolutionFrame::CounterAdditions(_)
                | ResolutionFrame::CopyToken(_)
                | ResolutionFrame::DebugCardEntries(_)
                | ResolutionFrame::ChooseOneOf(_)
                | ResolutionFrame::VoteBallot(_)
                | ResolutionFrame::PerPlayerZoneChoice(_)
                | ResolutionFrame::PerCategoryZoneChoice(_)
                | ResolutionFrame::Proliferate(_)
                | ResolutionFrame::MultiDraw(_)
                | ResolutionFrame::Discard(_)
                | ResolutionFrame::ConniveReentry(_)
                | ResolutionFrame::LifeTotalAssignment(_)
                | ResolutionFrame::SpellResolution(_)
                | ResolutionFrame::UnlessCompletion(_)
                | ResolutionFrame::MutateMerge(_)
                | ResolutionFrame::CipherEncode(_)
                | ResolutionFrame::EntryAttackSeat(_)
                | ResolutionFrame::PostReplacement(_) => {}
            }
        }
    }

    /// Park work that is inside the current active operation.
    pub fn push_inner(&mut self, frame: ResolutionFrame) {
        if let ResolutionFrame::MultiDraw(draw) = &frame {
            self.observe_draw_sequence_frame_id(draw.draw_sequences.next_frame_id());
        }
        self.frames.push(frame);
    }

    /// CR 104.1: retire every suspended frame because the game this stack belongs to
    /// has ended; no instruction of a resolution still under way is owed to a
    /// finished game. Frames are dropped through the stack's own `pop` whatever
    /// their kind, so a direct-choice owner and every parent beneath it go together.
    /// The monotonic draw, discard and post-replacement allocators are left as they
    /// are, as for any other abandoned frame.
    pub(crate) fn abandon_all_frames(&mut self) {
        while self.frames.pop().is_some() {}
    }

    /// CR 800.4a: retire every frame above `depth`, the work of an ability whose player
    /// left the game while it was being followed. Everything below stays as it is.
    pub(crate) fn abandon_frames_above(&mut self, depth: usize) {
        while self.len() > depth && self.frames.pop().is_some() {}
    }

    /// Install an outer continuation below the active operation.
    ///
    /// CR 731.3 + CR 608.2c: a merged permanent's component child and the
    /// owner immediately beneath it that announced the departure are one
    /// operation, so an outer continuation goes below that owner; the owner's
    /// own instruction completes before the next instruction begins.
    ///
    /// CR 608.2c: a staged ChangeZone population — its awaiting marker, the one
    /// continuation the delivery spliced above it, and its batch — is one
    /// operation; a later continuation is that operation's parent, so it goes
    /// below the marker and drains after the spliced one, in the order written.
    ///
    /// There is deliberately no fallback insertion position: callers that do
    /// not have an active child must first trace the real nesting relationship.
    pub fn insert_parent_of_active(
        &mut self,
        frame: ResolutionFrame,
    ) -> Result<(), ResolutionStackError> {
        let active = self
            .frames
            .top()
            .ok_or(ResolutionStackError::NoActiveChild)?;
        let operation_root = match self.frames.get(active) {
            Some(ResolutionFrame::BatchDelivery(child)) => {
                let announcing_owner = child.component_delivery_parent.as_ref().and_then(|link| {
                    let below = self.frames.below(active)?;
                    Self::zone_change_owner(self.frames.get(below)?)
                        .is_some_and(|(group, _)| group.logical_group_id == link.parent_group_id)
                        .then_some(below)
                });
                // Only a continuation is the population's parent; any other
                // frame keeps today's placement.
                announcing_owner.or_else(|| {
                    matches!(frame, ResolutionFrame::AbilityContinuation(_))
                        .then(|| {
                            self.staged_marker_beneath_spliced_continuation(
                                active,
                                child.logical_zone_change_group.logical_group_id,
                            )
                        })
                        .flatten()
                })
            }
            _ => None,
        };
        self.frames
            .insert_below(operation_root.unwrap_or(active), frame);
        Ok(())
    }

    /// The post-replacement parent of a complete paused draw pair `active`
    /// either belongs to or rests on, if there is one.
    ///
    /// Adjacent access only: the pair is reached by stepping down from the
    /// located `active` slot, never by searching for a frame kind.
    fn paused_draw_pair_parent(&self, active: FrameSlot) -> Option<FrameSlot> {
        // The pair IS the active operation: the draw child is on top and its
        // post-replacement parent immediately beneath it.
        if self.has_active_post_replacement_draw_pair() {
            return self.frames.below(active);
        }
        // Otherwise the pair may be paused for a player's choice, in which case
        // the frame owning that choice sits above it — the one frame `validate`
        // admits there. Anything else on top means there is no pair to protect.
        if !matches!(
            self.frames.get(active).map(|frame| frame.gate()),
            Some(FrameGate::DirectChoice(_))
        ) {
            return None;
        }
        let child = self.frames.below(active)?;
        let parent = self.frames.below(child)?;
        match (self.frames.get(parent), self.frames.get(child)) {
            (
                Some(ResolutionFrame::PostReplacement(drains)),
                Some(ResolutionFrame::MultiDraw(_)),
            ) if matches!(
                drains.resident().map(|drain| &drain.status),
                Some(DrainStatus::Paused | DrainStatus::Dispatching)
            ) =>
            {
                Some(parent)
            }
            _ => None,
        }
    }

    /// The placement and the slot to insert below, if any.
    ///
    /// There is deliberately no public "where would this go?" companion: no
    /// caller needs to know the position without taking it, and a reader that
    /// could ask separately would invite deciding on the answer elsewhere —
    /// which is the split this whole authority exists to close.
    fn park_target(&self) -> (ParkedFramePlacement, Option<FrameSlot>) {
        let Some(active) = self.frames.top() else {
            return (ParkedFramePlacement::OnlyFrame, None);
        };
        match self.paused_draw_pair_parent(active) {
            Some(parent) => (ParkedFramePlacement::OutsidePausedDrawPair, Some(parent)),
            None => (ParkedFramePlacement::BelowActiveChild, Some(active)),
        }
    }

    /// Park a frame that owns no prompt beneath the frame that owns the live
    /// one, and report where it went.
    ///
    /// Infallible by construction, which is the point: the stack chooses the
    /// position from its own shape rather than accepting one from a caller, so
    /// there is no structural guess left for the caller to recover from. It is
    /// still the caller's job to bring a frame whose gate is not
    /// [`FrameGate::DirectChoice`] — parking a second prompt owner under a live
    /// prompt is rejected by `validate`, and rightly so.
    pub fn park_beneath_live_prompt(&mut self, frame: ResolutionFrame) -> ParkedFramePlacement {
        let (placement, slot) = self.park_target();
        match slot {
            None => self.push_inner(frame),
            Some(slot) => self.frames.insert_below(slot, frame),
        }
        placement
    }

    /// Install an outer frame immediately below the child stack a producer
    /// created after recording its pre-resolution boundary.
    ///
    /// This is structural insertion, not a frame search: the caller supplies
    /// the exact stack depth observed before it invoked the child producer.
    /// The boundary must therefore precede at least one currently active child
    /// frame; a producer with no child parks its frame normally.
    ///
    /// One shape places the frame lower: when the producer's only child is the
    /// draw of an active paused post-replacement/draw pair whose
    /// `PostReplacement` half lies below the boundary, an `AbilityContinuation`
    /// goes outside the whole pair
    /// ([`Self::insert_ability_continuation_outside_active_post_replacement_draw`]),
    /// since only a continuation is promoted back once the draw completes. Any
    /// other frame keeps the boundary placement.
    pub fn insert_parent_at_child_boundary(
        &mut self,
        frame: ResolutionFrame,
        child_stack_start: ChildStackDepth,
    ) -> Result<(), ResolutionStackError> {
        let stack_len = self.frames.len();
        if stack_len == 0 {
            return Err(ResolutionStackError::NoActiveChild);
        }
        // CR 608.2c: a paused post-replacement frame and its multi-draw child are one pair. When a
        // drain that joined a post-replacement frame below the boundary raised only its draw above
        // it, a continuation goes outside the pair, never between its halves, and
        // `promote_ability_continuation_after_post_replacement_draw` lifts it back once the draw
        // completes.
        let frame = match frame {
            parent @ (ResolutionFrame::AbilityContinuation(_)
            | ResolutionFrame::UnlessCompletion(_))
                if self.has_active_post_replacement_draw_pair()
                    && self.frames.slot_at_captured_depth(child_stack_start)
                        == self.frames.top() =>
            {
                return self.insert_outside_active_post_replacement_draw(parent);
            }
            frame => frame,
        };
        if !self
            .frames
            .insert_at_child_boundary(child_stack_start, frame)
        {
            return Err(ResolutionStackError::InvalidChildBoundary {
                child_stack_start,
                stack_len,
            });
        }
        Ok(())
    }

    /// Consume exactly the active frame expected by one direct prompt handler.
    pub fn pop_expected(
        &mut self,
        expected: FrameKind,
    ) -> Result<ResolutionFrame, ResolutionStackError> {
        let actual = self
            .frames
            .last()
            .map(ResolutionFrame::kind)
            .ok_or(ResolutionStackError::Empty)?;
        if actual != expected {
            return Err(ResolutionStackError::UnexpectedTop { expected, actual });
        }
        Ok(self
            .frames
            .pop()
            .expect("checked resolution stack top must still be present"))
    }

    /// Re-park the current operation without exposing an empty-stack interval.
    pub fn replace_active(&mut self, frame: ResolutionFrame) -> Result<(), ResolutionStackError> {
        if let ResolutionFrame::MultiDraw(draw) = &frame {
            self.observe_draw_sequence_frame_id(draw.draw_sequences.next_frame_id());
        }
        let active = self.frames.last_mut().ok_or(ResolutionStackError::Empty)?;
        *active = frame;
        Ok(())
    }

    /// Atomically install the shipped general-drain/draw pair.
    ///
    /// The semantic edge is positional: a paused resident drain must be the
    /// immediate predecessor of the active draw sequence. No designed drain or
    /// draw reference is reconstructed, and neither half is installed on a
    /// failed validation.
    pub fn install_adjacent_post_replacement_draw(
        &mut self,
        parent: ResolutionFrame,
        child: ResolutionFrame,
    ) -> Result<(), ResolutionStackError> {
        validate_shipped_post_replacement_draw_pair(&parent, &child)?;
        let ResolutionFrame::MultiDraw(draw) = &child else {
            unreachable!("validated adjacent child must be multi-draw")
        };
        self.observe_draw_sequence_frame_id(draw.draw_sequences.next_frame_id());
        self.frames.push(parent);
        self.frames.push(child);
        Ok(())
    }

    /// Consume only the active child of an adjacent shipped drain/draw pair.
    ///
    /// The paused drain remains resident and is retired by the existing typed
    /// dispatch handle after the resumed continuation finishes. This method
    /// examines only the top and immediate predecessor; it never searches for a
    /// non-top parent.
    pub fn complete_adjacent_post_replacement_draw(
        &mut self,
    ) -> Result<ResolutionFrame, ResolutionStackError> {
        let child = self.frames.top().ok_or(ResolutionStackError::Empty)?;
        let parent = self
            .frames
            .below(child)
            .ok_or(ResolutionStackError::InvalidAdjacentPair(
                "a multi-draw child has no immediate post-replacement predecessor",
            ))?;
        let (Some(parent_frame), Some(child_frame)) =
            (self.frames.get(parent), self.frames.get(child))
        else {
            unreachable!("both slots were just located in this stack")
        };
        validate_shipped_post_replacement_draw_pair(parent_frame, child_frame)?;
        Ok(self
            .frames
            .pop()
            .expect("checked resolution child must be present"))
    }

    /// CR 616.1 + CR 731.3d: a staged-absent batch delivery paused on a
    /// member, with no terminal for it, while a second batch delivery that is
    /// not linked to it holds the same member paused. Answering the prompt
    /// settles only the frame that owns it; nothing in the payload relates the
    /// other frame to that answer, so its resume can never classify the member.
    /// The predecessor writer produced this shape for a merged commander under a
    /// mass library placement (Hallowed Burial over a mutated commander, paused
    /// at its CR 903.9b choice), and that engine could not finish it either.
    ///
    /// A component child linked to its parent is the supported form of the
    /// same pair (CR 903.9b + CR 903.9c: a merged commander's owner may choose
    /// the command zone for it, and its other components go to the appropriate
    /// zone): the child's
    /// `component_delivery_parent` names the parent's group and the shared
    /// paused member. The link is checked in both traversal directions, so the
    /// pair is accepted whichever frame is inspected first.
    pub(crate) fn unresumable_shared_batch_pause(&self) -> Option<ObjectIncarnationRef> {
        let paused: Vec<&PendingBatchDeliveries> = self
            .frames
            .iter()
            .filter_map(|frame| match frame {
                ResolutionFrame::BatchDelivery(batch) if batch.paused_current.is_some() => {
                    Some(&**batch)
                }
                _ => None,
            })
            .collect();
        paused.iter().enumerate().find_map(|(index, stranded)| {
            let held = stranded.paused_current.as_ref()?;
            if stranded.staged.is_some() || held.terminal_completion.is_some() {
                return None;
            }
            // `child` is the immediate component child of `parent` for this
            // shared paused member.
            let links = |child: &PendingBatchDeliveries, parent: &PendingBatchDeliveries| {
                child
                    .component_delivery_parent
                    .as_ref()
                    .is_some_and(|link| {
                        link.parent_group_id == parent.logical_zone_change_group.logical_group_id
                            && link.member == held.member
                    })
            };
            paused
                .iter()
                .enumerate()
                .any(|(other_index, other)| {
                    other_index != index
                        && other
                            .paused_current
                            .as_ref()
                            .is_some_and(|other_held| other_held.member == held.member)
                        && !links(other, stranded)
                        && !links(stranded, other)
                })
                .then_some(held.member)
        })
    }

    /// Validate a public boundary, where no batch owner may remain detached.
    pub fn validate_at_rest(&self, waiting_for: &WaitingFor) -> Result<(), ResolutionStackError> {
        self.validate(waiting_for)?;
        if self.frames.iter().any(|frame| {
            matches!(frame, ResolutionFrame::ChangeZone(frame)
                if frame.awaiting_batch.is_some_and(|marker| marker.residency == BatchMarkerResidency::Detached))
        }) {
            return Err(ResolutionStackError::InvalidPayload {
                frame: FrameKind::ChangeZone,
                message: "a detached batch marker survived a public boundary".to_string(),
            });
        }
        Ok(())
    }

    /// Validate stack-local structural and prompt coherence invariants.
    pub fn validate(&self, waiting_for: &WaitingFor) -> Result<(), ResolutionStackError> {
        // CR 614.1a: a keep prompt offers a coin of every flip on the table,
        // and an until-loss run flips one at a time.
        if let WaitingFor::CoinFlipKeepChoice { sets, .. } = waiting_for {
            let until_loss = matches!(
                self.last(),
                Some(ResolutionFrame::CoinFlip(pending))
                    if matches!(pending.kind, PendingCoinFlipKind::UntilLoss { .. })
            );
            if sets.is_empty() || sets.iter().any(Vec::is_empty) || (until_loss && sets.len() != 1)
            {
                return Err(ResolutionStackError::InvalidPayload {
                    frame: FrameKind::CoinFlip,
                    message:
                        "a coin keep prompt needs a coin for every flip, and one flip until a loss"
                            .into(),
                });
            }
        }
        let multi_draw_count = self
            .frames
            .iter()
            .filter(|frame| matches!(frame, ResolutionFrame::MultiDraw(_)))
            .count();
        if multi_draw_count > 1 {
            return Err(ResolutionStackError::InvalidPayload {
                frame: FrameKind::MultiDraw,
                message: "multiple multi-draw frames split one draw authority".to_string(),
            });
        }
        let has_multi_draw = multi_draw_count == 1;
        // Structural identity: at most one staged ROOT BatchDelivery owns an
        // action (a linked staged component child is a distinct frame named by
        // its own parent boundary). The elimination/reconcile seam selects the
        // owner by a bounded top/immediate-parent window and matches that exact
        // identity; enforcing root uniqueness here keeps the topology exact
        // instead of incidental.
        let staged_owner_count = self
            .frames
            .iter()
            .filter(|frame| {
                matches!(
                    frame,
                    ResolutionFrame::BatchDelivery(batch)
                        if batch.staged.is_some() && batch.component_delivery_parent.is_none()
                )
            })
            .count();
        if staged_owner_count > 1 {
            return Err(ResolutionStackError::InvalidPayload {
                frame: FrameKind::BatchDelivery,
                message: "multiple staged batch owners in one action".to_string(),
            });
        }
        let mut discard_ids = HashSet::new();
        let mut post_replacement_ids = HashSet::new();
        let mut direct_choice_count = 0;
        let mut buried_direct_choice = None;
        for (index, frame) in self.frames.iter().enumerate() {
            if let ResolutionFrame::RepeatFor(repeat) = frame {
                if repeat.staged_copies.as_ref().is_some_and(|copies| {
                    repeat.total_iterations != repeat.tracked_members.len()
                        || repeat.next_iteration > repeat.total_iterations
                        || copies.len() > repeat.next_iteration
                        || !matches!(
                            repeat.ability.effect,
                            crate::types::ability::Effect::CopySpell { .. }
                        )
                }) {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::RepeatFor,
                        message: "invalid staged spell-copy batch cursor or template".into(),
                    });
                }
                if !repeat.spell_copy_sources.is_empty()
                    && (repeat.staged_copies.is_none()
                        || repeat
                            .spell_copy_sources
                            .windows(2)
                            .any(|pair| pair[0].entry.id >= pair[1].entry.id)
                        || repeat.spell_copy_sources.iter().any(|snapshot| {
                            let spell = snapshot.entry.id;
                            !repeat.tracked_members.contains(&spell)
                                || !snapshot.matches_stack_spell(spell)
                        }))
                {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::RepeatFor,
                        message: "invalid staged spell-copy source snapshot".into(),
                    });
                }
                if let (Some(base_counts), Some(copies)) =
                    (&repeat.spell_copy_base_counts, &repeat.staged_copies)
                {
                    let mut started = HashMap::<ObjectId, usize>::new();
                    for &spell in &repeat.tracked_members[..repeat.next_iteration] {
                        *started.entry(spell).or_default() += 1;
                    }
                    let mut occurrences = HashMap::<ObjectId, usize>::new();
                    for &spell in &repeat.tracked_members {
                        *occurrences.entry(spell).or_default() += 1;
                    }
                    // Supported copy-count replacements only add copies.
                    // Removing each entry also checks that each spell occurs once in base_counts.
                    if base_counts.iter().any(|&(spell, base)| {
                        occurrences
                            .remove(&spell)
                            .is_none_or(|expanded| base > expanded)
                    }) || !occurrences.is_empty()
                    {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::RepeatFor,
                            message: "invalid staged spell-copy base counts".into(),
                        });
                    }
                    for copy in copies {
                        let Some(remaining) =
                            started.get_mut(&copy.original_id).filter(|n| **n > 0)
                        else {
                            return Err(ResolutionStackError::InvalidPayload {
                                frame: FrameKind::RepeatFor,
                                message: "staged spell copy has no current started iteration"
                                    .into(),
                            });
                        };
                        *remaining -= 1;
                    }
                } else if repeat.spell_copy_base_counts.is_some() {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::RepeatFor,
                        message: "invalid staged spell-copy base counts".into(),
                    });
                }
            }
            // CR 603.2c: an owner with no linked component child above it has
            // been handed everything it collected before a departure, so each
            // such record names one of its own occurrences. (A linked child's
            // owner is checked with the child, below.)
            if let Some((group, _)) = Self::zone_change_owner(frame) {
                let linked_child_above = self.frames.iter().nth(index + 1).is_some_and(|above| {
                    matches!(above, ResolutionFrame::BatchDelivery(child)
                    if child.component_delivery_parent.as_ref().is_some_and(|link| {
                        link.parent_group_id == group.logical_group_id
                    }))
                });
                let unknown = group.collected_before_departure.iter().any(|collected| {
                    !group.all_origin_occurrences.iter().any(|occurrence| {
                        crate::types::game_state::CollectedZoneChange::of(&occurrence.event)
                            == Some(*collected)
                    })
                });
                if !linked_child_above && unknown {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::BatchDelivery,
                        message:
                            "a zone-change owner records a departure it does not hold as collected"
                                .into(),
                    });
                }
            }
            if let ResolutionFrame::BatchDelivery(child) = frame {
                // R4b: the staged lifecycle is inert (`None`) for every
                // ordinary batch and legacy save; when present it must be
                // internally coherent before the payload can be saved or
                // resumed.
                child.validate_staged().map_err(|message| {
                    ResolutionStackError::InvalidPayload {
                        frame: FrameKind::BatchDelivery,
                        message,
                    }
                })?;
                if let Some(link) = &child.component_delivery_parent {
                    let owner = index
                        .checked_sub(1)
                        .and_then(|i| self.frames.iter().nth(i))
                        .and_then(Self::zone_change_owner);
                    let Some((owner_group, owner_paused)) = owner else {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::BatchDelivery,
                            message: "component delivery has no immediate announcing owner".into(),
                        });
                    };
                    let owner_batch = index
                        .checked_sub(1)
                        .and_then(|i| self.frames.iter().nth(i))
                        .and_then(|frame| match frame {
                            ResolutionFrame::BatchDelivery(owner) => Some(owner),
                            _ => None,
                        });
                    Self::validate_component_parent(
                        child,
                        owner_group,
                        owner_paused,
                        owner_batch.and_then(|owner| owner.staged.as_ref()),
                    )?;
                    // Structural: a linked staged component child answers to
                    // the single staged ROOT, so the staged lookup population is
                    // exactly {root} ∪ {its linked children} — never a second,
                    // independent owner. A staged component child answers to
                    // exactly one owner: either the staged ROOT of this group,
                    // or the legacy batch whose delivery opened it. A staged
                    // non-root parent would be a second, independent owner.
                    if child.staged.is_some()
                        && owner_batch.is_some_and(|owner| {
                            owner.staged.is_some() && owner.component_delivery_parent.is_some()
                        })
                    {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::BatchDelivery,
                            message: "a staged component child has no staged original owner".into(),
                        });
                    }
                    for id in [
                        link.parent_group_id,
                        child.logical_zone_change_group.logical_group_id,
                    ] {
                        if self
                            .frames
                            .iter()
                            .filter(|frame| {
                                Self::zone_change_owner(frame)
                                    .is_some_and(|(group, _)| group.logical_group_id == id)
                            })
                            .count()
                            != 1
                        {
                            return Err(ResolutionStackError::InvalidPayload {
                                frame: FrameKind::BatchDelivery,
                                message: "duplicate component delivery group".into(),
                            });
                        }
                    }
                }
            }
            if let ResolutionFrame::ChangeZone(change_zone) = frame {
                // Structural: an awaiting-batch marker is the parent frame of
                // one staged batch child and owns no iteration of its own.
                if let Some(marker) = change_zone.awaiting_batch {
                    if change_zone.pending.is_some() {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::ChangeZone,
                            message: "a batch-awaiting ChangeZone frame holds an iteration"
                                .to_string(),
                        });
                    }
                    // Structural: exactly one marker may await one batch, or
                    // retirement would leave a frame that fails the next
                    // validation.
                    if self
                        .frames
                        .iter()
                        .filter(|frame| {
                            matches!(
                                frame,
                                ResolutionFrame::ChangeZone(other)
                                    if other.awaiting_batch.is_some_and(|m| m.group_id == marker.group_id)
                            )
                        })
                        .count()
                        != 1
                    {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::ChangeZone,
                            message: "duplicate batch-awaiting ChangeZone markers".to_string(),
                        });
                    }
                    // R4c addendum (a): the marker need not be the batch's
                    // IMMEDIATE parent. Exactly ONE resolving continuation may
                    // be spliced between them by the delivery chain itself; the
                    // retirement authority
                    // (`take_change_zone_batch_marker_at_top_or_parent`)
                    // recognises the marker at the top or beneath exactly one
                    // continuation, so a second one would strand the marker
                    // after the batch completed. Nothing else may intervene,
                    // and exactly one matching batch must exist above.
                    // Everything above that batch is the batch's own delivery
                    // child stack (a CounterAdditions direct-choice child, a
                    // nested continuation) and is not "between" the marker and
                    // it.
                    // A detached marker has no batch on the
                    // stack; everything above it is the run's child stack.
                    if marker.residency == BatchMarkerResidency::Detached {
                        if self.frames.iter().any(|frame| matches!(frame, ResolutionFrame::BatchDelivery(b) if b.logical_zone_change_group.logical_group_id == marker.group_id)) {
                            return Err(ResolutionStackError::InvalidPayload {
                                frame: FrameKind::ChangeZone,
                                message: "a Detached marker's batch is on the stack".to_string(),
                            });
                        }
                    } else {
                        let mut matching: Option<&PendingBatchDeliveries> = None;
                        let mut reached_child_stack = false;
                        let mut pre_batch_continuations = 0usize;
                        for above in self.frames.iter().skip(index + 1) {
                            match above {
                                ResolutionFrame::BatchDelivery(batch)
                                    if batch.logical_zone_change_group.logical_group_id
                                        == marker.group_id =>
                                {
                                    if matching.is_some() {
                                        return Err(ResolutionStackError::InvalidPayload {
                                        frame: FrameKind::ChangeZone,
                                        message: "a batch-awaiting ChangeZone marker has duplicate matching batches".to_string(),
                                    });
                                    }
                                    matching = Some(batch);
                                    reached_child_stack = true;
                                }
                                ResolutionFrame::AbilityContinuation(_) => {
                                    if !reached_child_stack {
                                        pre_batch_continuations += 1;
                                        if pre_batch_continuations > 1 {
                                            return Err(ResolutionStackError::InvalidPayload {
                                            frame: FrameKind::ChangeZone,
                                            message: "more than one continuation sits between a batch-awaiting ChangeZone marker and its batch".to_string(),
                                        });
                                        }
                                    }
                                }
                                _ if reached_child_stack => {}
                                frame => {
                                    return Err(ResolutionStackError::InvalidPayload {
                                    frame: FrameKind::ChangeZone,
                                    message: format!(
                                        "an unrelated {:?} frame sits between a batch-awaiting ChangeZone marker and its batch",
                                        frame.kind()
                                    ),
                                });
                                }
                            }
                        }
                        let Some(child) = matching else {
                            return Err(ResolutionStackError::InvalidPayload {
                                frame: FrameKind::ChangeZone,
                                message: "a batch-awaiting ChangeZone frame has no batch child"
                                    .to_string(),
                            });
                        };
                        let matches_completion = matches!(
                            child.completion.as_ref(),
                            Some(crate::types::game_state::BatchCompletion::ChangeZonePopulationSettled {
                                tail,
                                ..
                            }) if tail.group_id == marker.group_id
                        );
                        if !matches_completion {
                            return Err(ResolutionStackError::InvalidPayload {
                                frame: FrameKind::ChangeZone,
                                message:
                                    "a batch-awaiting ChangeZone marker has no matching completion"
                                        .to_string(),
                            });
                        }
                    }
                }
            }
            if matches!(frame.gate(), FrameGate::DirectChoice(_)) {
                direct_choice_count += 1;
                if index + 1 != self.frames.len() {
                    buried_direct_choice = Some(frame.kind());
                }
            }
            if let ResolutionFrame::MultiDraw(draw) = frame {
                draw.draw_sequences.validate().map_err(|message| {
                    ResolutionStackError::InvalidPayload {
                        frame: FrameKind::MultiDraw,
                        message,
                    }
                })?;
                if draw.draw_sequences.next_frame_id() > self.next_draw_sequence_frame_id {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::MultiDraw,
                        message: "the resolution-stack draw allocator is behind its active frame"
                            .to_string(),
                    });
                }
            }
            if let ResolutionFrame::Discard(discard) = frame {
                if !discard_ids.insert(discard.id) {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::Discard,
                        message: "duplicate discard frame id".to_string(),
                    });
                }
                if discard.id.0 >= self.next_discard_frame_id {
                    return Err(ResolutionStackError::InvalidPayload {
                        frame: FrameKind::Discard,
                        message:
                            "the resolution-stack discard allocator is behind its active frame"
                                .to_string(),
                    });
                }
            }
            if let ResolutionFrame::PostReplacement(drains) = frame {
                // An unstamped frame is legal in any number: legacy payloads,
                // freshly minted sibling frames and journal-replayed frames all
                // carry `None`, and `None` can never alias a handle's `Some(id)`.
                if let Some(id) = drains.frame_id() {
                    if !post_replacement_ids.insert(id) {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::PostReplacement,
                            message: "duplicate post-replacement frame id".to_string(),
                        });
                    }
                    // `>`, NOT `>=`. The Discard and MultiDraw blocks compare
                    // `>=` because theirs are NEXT allocators whose valid range
                    // is `0..next`; this is a LAST-allocated allocator whose
                    // valid range is `1..=last`, so `>=` would reject every
                    // legal payload — including the one this stack just wrote.
                    if id.0 > self.last_post_replacement_frame_id {
                        return Err(ResolutionStackError::InvalidPayload {
                            frame: FrameKind::PostReplacement,
                            message:
                                "the resolution-stack post-replacement allocator is behind its active frame"
                                    .to_string(),
                        });
                    }
                }
            }
            if has_multi_draw
                && matches!(
                    frame,
                    ResolutionFrame::PostReplacement(drains)
                        if matches!(
                            drains.resident().map(|drain| &drain.status),
                            Some(crate::types::game_state::DrainStatus::Paused)
                        )
                )
            {
                let child = self.frames.frame_at_offset(index + 1).ok_or(
                    ResolutionStackError::InvalidAdjacentPair(
                        "a paused post-replacement drain has no immediate multi-draw child",
                    ),
                )?;
                validate_shipped_post_replacement_draw_pair(frame, child)?;
                // CR 614.11a + CR 121.6b: when a replacement replaces a draw
                // inside a draw sequence, ALL actions the replacement requires
                // are completed before the sequence resumes. If one of those
                // actions is a player's choice, the game necessarily rests on
                // that choice with the draw sequence still parked beneath it —
                // so the paired child is NOT always the stack top.
                //
                // For a SINGLE-card draw — which is what the shipped Zur's
                // Weirding rows drive (`DebugAction::DrawCards { count: 1 }`) —
                // the ordering basis is CR 614.6 + CR 608.2c: the draw never
                // happens and a modified event occurs instead, whose
                // instructions are followed in the order written, so the "may
                // pay 2 life" offer is carried out before the bin-or-draw tail.
                // CR 614.11a covers the multi-draw sequence this same arm also
                // guards (CR 121.2: a multi-card draw is that many individual
                // card draws).
                //
                // The one frame that may sit above it is the frame that owns
                // that choice: `FrameGate::DirectChoice(_)`, the prompt-owning
                // family. No separate citation is carried here: the CR 614.11a /
                // CR 614.6 / CR 608.2c basis stated one paragraph above is what
                // makes a mid-application choice ordinary and is the whole
                // authority for this admission.
                //
                // Unless the resident continuation interrupted this draw (below),
                // the admission is bounded four ways, three of them by rules
                // this function already enforces: exactly one frame may sit
                // above the pair (checked here); it must be a direct-prompt
                // owner (checked here); it must be the ONLY direct-choice owner
                // (`MultipleDirectChoiceOwners`, below); and its gate must match
                // the live `waiting_for` (`PromptMismatch`, below) — so the
                // admitted shape cannot exist at a resting state, only while a
                // player is being asked something. Every `FrameGate::AfterChild`
                // frame is still rejected, which is the shape this guard was
                // written to catch: the draw's own later instruction parked
                // ABOVE the draw instead of outside the pair, where
                // `insert_ability_continuation_outside_active_post_replacement_draw`
                // puts it (CR 608.2c: instructions run in the order written).
                //
                // CR 614.11a: when the resident continuation interrupted this draw
                // sequence, everything above the pair is that continuation's own
                // unfinished work (a paused move and the instruction after it), and
                // all of it is completed before the sequence resumes.
                let interrupted = matches!(
                    child,
                    ResolutionFrame::MultiDraw(draw) if continuation_interrupted_draw(frame, draw)
                );
                let paired_child_is_reachable = match self.frames.frame_at_offset(index + 2) {
                    None => true,
                    Some(_) if interrupted => true,
                    Some(above) => {
                        matches!(above.gate(), FrameGate::DirectChoice(_))
                            && index + 3 == self.frames.len()
                    }
                };
                if !paired_child_is_reachable {
                    return Err(ResolutionStackError::InvalidAdjacentPair(
                        "a paired multi-draw child is buried below frames other than the active direct-choice owner",
                    ));
                }
            }
        }

        if direct_choice_count > 1 {
            return Err(ResolutionStackError::MultipleDirectChoiceOwners);
        }
        if let Some(frame) = buried_direct_choice {
            return Err(ResolutionStackError::InvalidPayload {
                frame,
                message: "a direct-choice owner is buried below another resolution frame"
                    .to_string(),
            });
        }

        let Some(top) = self.frames.last() else {
            return Ok(());
        };
        if let FrameGate::DirectChoice(gate) = top.gate() {
            if !gate.matches(waiting_for) {
                return Err(ResolutionStackError::PromptMismatch {
                    frame: top.kind(),
                    waiting_for: waiting_for.variant_name(),
                });
            }
        }
        // CR 605.3a + CR 608.2d: an offer whose prompt a mana ability owns is
        // waiting on that ability's own question; once the offer is live again
        // its owner must have been handed back. A `ManaAbility` owner at the
        // live offer means a completion path skipped the restoration authority.
        if let ResolutionFrame::OptionalEffect(OptionalEffectFrame {
            prompt_owner: OptionalEffectPromptOwner::ManaAbility,
            ..
        }) = top
        {
            if DirectChoiceGate::OptionalEffect.matches(waiting_for) {
                return Err(ResolutionStackError::PromptMismatch {
                    frame: top.kind(),
                    waiting_for: waiting_for.variant_name(),
                });
            }
        }
        Ok(())
    }
}

/// The full-state resolution wire version for typed [`ResolutionStack`] frames.
///
/// Version 3 distinguishes the current exploited-trigger source/victim roles
/// from the legacy actor fallback stored in `valid_card`. Version 4 requires
/// every draw frame to carry its result owner explicitly, including `null`.
/// Version 5 adds the simultaneous-draw dealer to the draw frame.
/// Version 6 retains deferred Clash bottom choices until the final answer.
/// Version 7 carries each unprocessed member of a parked ChangeZone with the
/// entry modifications resolved before the event's first member moved
/// (`ChangeZoneMemberEntry`) in place of a bare id and the raw entry gates.
/// Version 8 replaces the coin-flip frame's `Single`/`FlipN`/`UntilLose` kinds with `Exactly`/`UntilLoss`; the older kinds are still read losslessly.
/// Version 9 carries the coin-flip branch's inherited resolution context
/// (`PendingCoinFlip.branch_context`).
/// Version 10 retains the owning trigger scope on paused coin and post-roll die frames.
/// Version 11 requires pristine bound coin branches on resolved instructions
/// and parked frames, and preserves unavailable announced bindings through coin
/// outcomes and detached continuations (CR 601.2c + CR 608.2b); coin frames and
/// unresolved coin abilities from earlier versions are refused.
/// Version 12 separates a parked ChangeZone instruction's recorded performer
/// from its family/controller-relative duration authority.
/// Version 13 carries the CR 611.2e with-entry effect (the source, controller
/// and continuous modifications of a same-resolution "is/has" instruction) on a
/// parked ChangeZone (`PendingChangeZoneIteration.with_entry_effect`), a paused
/// `ProposedEvent::ZoneChange` and `WaitingFor::EffectZoneChoice`, omitted when
/// absent; earlier versions decode it as absent, which is what they meant.
/// Version 13 also defines `ZoneChangeRecord.co_entered` (CR 603.6a: the other
/// objects one logical zone-change group moved onto the battlefield), stamped
/// when the group completes and omitted when empty. A paused group's retained
/// occurrences carry it empty until completion, while every copy of a completed
/// group's entry carries it: event buffers, parked trigger events, and the
/// entry's row of the per-turn zone-change ledger, against which a restore binds
/// the copies. Earlier versions decode it as empty.
/// Version 13 also carries each logical zone-change group's `announced_members` (every
/// member as it was when the event began) and stamps a battlefield `ProposedEvent::ZoneChange`
/// of that event with the others (`co_entrants`, CR 614.4 + CR 614.12), each omitted when
/// empty. Earlier versions decode them as empty, and their later members are checked against
/// every permanent on the battlefield.
/// Version 14 preserves the copy-entry continuation's BeforeCounters and
/// ChoiceSettled stages. Earlier readers would silently drop those stages on
/// the existing FinishCopyTargetChoiceEntry tag, so they must refuse this wire.
/// Version 15 retains as-enters dice instructions and parked entry custody.
/// Version 16 makes per-batch token-batch `applied` sets authoritative; v15
/// payloads migrate the event shared set into key-less appended batches.
/// Version 17 lets a draw frame hold `this_way_antecedent_ledger`, omitted when
/// absent; earlier versions decode it as absent.
/// Version 18 lets `PendingDieRoll` carry `chain_tracked_set_id`, omitted when
/// absent; v17 and earlier decode it as `None`. Version 18 predates recorded
/// destruction provenance, so a v18 (or earlier) paused
/// Battlefield-to-Graveyard replacement without recorded destruction or
/// sacrifice authority is refused.
/// Version 19 retains destruction `approved_outer`, optional SBA source,
/// `DestroyEventsOnlySettled`, `StateBasedDestroyPopulationSettled`, and nested
/// `PendingReplacement::destroy_provenance`. Version 19 also retains
/// member-owned armor admissions and inherited request keys. Declared v1-18 and
/// undeclared raw pauses without recorded destruction or sacrifice authority are
/// conservatively refused for live Battlefield-to-Graveyard proposals/boundaries.
/// Version 20 retains occurrence-bound report debt, final-move purpose and
/// explicit mutate report receipts; older prefix publication is migrated.
/// Version 21 records the first entry occurrence still due ordinary observation.
/// Earlier writers observed already delivered entries before parking the owner.
/// Version 22 retains cleanup's choose-all discard cohort and staged settlement.
/// Legacy pre-pick counts migrate explicitly; interrupted legacy deliveries keep
/// their historical continuation without reconstructing missing tail work.
/// Version 23 retains the CR 303.4f host restriction on parked entries; earlier
/// writers have none and an older reader would drop it.
/// Version 24 records coordinated reveal bindings for paused readers.
/// Version 25 reports `LifeChanged.new_total` as `{total, projection}`; earlier
/// writers report a bare integer and an older reader cannot decode the object.
/// A reported or parked life loss may also name its damage source
/// (`damage_source`); an earlier save decodes with none.
/// Version 26 serializes `SettledDiscardReceipt` as `{discards, ledger_binding}`;
/// earlier writers serialize a bare array and decode with `DiscardLedgerBinding::Current`.
/// Version 27 lets a copy-entry continuation's BeforeCounters stage carry the
/// counters card delivery collected before the copied choice paused it
/// (`CopyEntryPendingCounters.delivered_counters`), omitted when absent;
/// earlier versions decode it as absent. An older reader would drop those
/// counters, so it must refuse this wire.
/// Version 28 extends staged approval to the multi-member battlefield batches
/// that earlier writers still delivered one member at a time (a Dig, for
/// example), and records the life totals from before the batch's first choice.
/// An earlier writer's paused unstaged batch whose remaining entrants that
/// order could decide wrongly is refused
/// (`refuse_legacy_unstaged_battlefield_batches`); batches it had already
/// staged still load.
/// Version 29 preserves the call of a paused coin flip in the keep prompt.
/// A v28 reader would drop it and resume a face-only flip with win/loss semantics.
/// Version 30 offers every flip of a batch at one coin keep prompt
/// (`CoinFlipKeepChoice.sets`) and keeps a coin-flip run beneath its paused branch
/// (`PendingCoinFlipKind::Settling` and `Rewards`), which an older reader cannot decode.
/// Earlier writers prompted once per flip with bare booleans, migrated to one set; the
/// flips such a run still owes are flipped together once that prompt is answered.
/// Version 31 moves every member when an untargeted move names the resolution's own
/// tracked set; an earlier writer's save paused at that move's one-card pick is
/// refused (`refuse_legacy_tracked_set_pick`). A forwarded-result marker may carry
/// `source_set`, omitted when absent; an earlier writer's marker never names it, so
/// its save that still owes a return of a tracked set holding a member is refused
/// (`refuse_legacy_tracked_set_return`).
/// Version 32 records the draw sequence a paused replacement interrupted
/// (`PostReplacementDrain.interrupted_draw`), whose instructions wait above that draw;
/// earlier saves decode with none and keep their order.
/// Version 33 keys an activated ability's resolution count by its announced usage key;
/// an earlier writer's slot-keyed count that an activated ability could read is refused
/// (`refuse_legacy_slot_keyed_activated_resolution_counts`).
/// Version 34 records the ballot ledger and remaining result slots on a paused
/// vote. Earlier readers would lose later results or refuse an aggregate slot's
/// explicit null voter. Earlier individual ballots default both lists to empty.
/// Version 35 distinguishes scope-less `PhaseOut`/`PhaseIn` written by current
/// readers (a `Single` event, omitted by serde) from version-34-and-earlier
/// records, where the writer omitted `scope` for both `Single` and mass
/// populations; older versions migrate mass filters to `All` before decoding.
/// Version 36 parks a mana ability whose mana was added while a later instruction waits
/// (`ManaAbilityActivationStage::Produced`), which an older reader cannot decode; earlier
/// writers never record it.
/// Version 37 keeps a departed permanent's resolution counts apart from those of the permanent
/// that returned; earlier counts are split by source or refused if ambiguous and readable
/// (`migrate_shared_resolution_counts`).
pub const RESOLUTION_STATE_WIRE_VERSION: u64 = 37;

/// The last writer sharing a resolution count across source incarnations.
const LEGACY_SHARED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION: u64 = 36;

/// The last writer whose `PhaseOut`/`PhaseIn` records omitted `scope` for both
/// single and mass populations.
const LEGACY_UNSCOPED_PHASE_EFFECT_RESOLUTION_STATE_WIRE_VERSION: u64 = 34;

/// The last writer whose vote frame carried only an individual ballot iteration.
const LEGACY_INDIVIDUAL_BALLOT_RESOLUTION_STATE_WIRE_VERSION: u64 = 33;

/// The last writer that kept every ability's resolution count under its source and slot.
const LEGACY_SLOT_KEYED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION: u64 = 32;

/// The last writer that asked for one card when an untargeted move named the resolution's own tracked set, and the last whose forwarded-result marker named no tracked set.
const LEGACY_TRACKED_SET_PICK_RESOLUTION_STATE_WIRE_VERSION: u64 = 30;

/// The last writer whose coin keep prompt held one flip's coins as booleans.
const LEGACY_SINGLE_FLIP_KEEP_RESOLUTION_STATE_WIRE_VERSION: u64 = 29;

/// The last writer that delivered some multi-member battlefield batches one
/// member at a time, deciding each member's entry replacements after the previous
/// member had entered.
const LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESOLUTION_STATE_WIRE_VERSION: u64 = 27;

/// The last wire version with a writer that did not record a triggered ability
/// leaving the stack without resolving. v0.133.0 and v0.134.0 both write it, and
/// only the later one keeps that record, so it says nothing about which wrote it.
const LEGACY_UNRECORDED_DEPARTED_TRIGGER_RESOLUTION_STATE_WIRE_VERSION: u64 = 16;

/// The last writer without per-reader coordinated reveal bindings.
const LEGACY_COORDINATED_REVEAL_RESOLUTION_STATE_WIRE_VERSION: u64 = 23;

/// Last resolution wire version that predates the cleanup discard cohort.
pub const LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION: u64 = 21;

/// Historical full-state resolution wire version accepted only for migration.
///
/// The reader accepts v1 saves and converts them to typed frames; the writer
/// never emits v1 resolution fields.
const LEGACY_RESOLUTION_STATE_WIRE_VERSION: u64 = 1;

/// Historical typed-frame wire version accepted only for migration.
const LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION: u64 = 2;

/// Last typed-frame wire version written before draw result ownership became
/// part of the required persisted shape.
const LEGACY_RESULT_OWNERSHIP_RESOLUTION_STATE_WIRE_VERSION: u64 = 3;

/// Last wire version written before a draw frame could carry a simultaneous-draw
/// dealer. It is also the first version that requires `delivery_owner`.
const LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION: u64 = 4;

/// Last wire version whose parked ChangeZone carrier held bare member ids
/// with carrier-level entry modifications and gates. Its readers migrate or
/// refuse that carrier before the typed decode
/// (`migrate_legacy_change_zone_member_entries` for v2–v6 frames and the v1
/// reader arm for v1, both through `migrate_legacy_change_zone_carrier`).
const LEGACY_UNRESOLVED_CHANGE_ZONE_MEMBER_RESOLUTION_STATE_WIRE_VERSION: u64 = 6;

/// Last wire version whose coin-flip frame kinds were `Single`/`FlipN`/
/// `UntilLose`; `PendingCoinFlipKindWire` reads them losslessly.
const LEGACY_COIN_FLIP_KIND_RESOLUTION_STATE_WIRE_VERSION: u64 = 7;

/// Last wire version without inherited branch context. Kept for version
/// inference and non-coin migration; parked coin frames from it are refused.
const LEGACY_UNINHERITED_FLIP_BRANCH_RESOLUTION_STATE_WIRE_VERSION: u64 = 8;

/// Last wire version before random-result frames retained their owning trigger scope.
const LEGACY_UNSCOPED_RANDOM_RESULT_RESOLUTION_STATE_WIRE_VERSION: u64 = 9;

/// Last wire version without announcement-time coin-branch bindings or their
/// illegal-announcement absence provenance (#10300's random-result trigger-scope
/// version).
const LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION: u64 = 10;

/// Last wire version whose parked ChangeZone instruction actor was recorded
/// in `controller` rather than an independent `performed_by` field.
const LEGACY_COMBINED_CHANGE_ZONE_ACTOR_RESOLUTION_STATE_WIRE_VERSION: u64 = 11;

/// Last wire version before copy-entry continuations retained their counter
/// plan or settled-choice stage. Missing stages keep their legacy meaning.
const LEGACY_UNSTAGED_COPY_ENTRY_RESOLUTION_STATE_WIRE_VERSION: u64 = 13;

/// Last writer without an explicit prospective-entrant list on logical-zone owners.
const LEGACY_UNRECORDED_PROSPECTIVE_ENTRANTS_RESOLUTION_STATE_WIRE_VERSION: u64 = 14;

/// Last writer whose compound token parks carried only the event shared
/// `applied` set: their appended batches predate the per-batch key, so the
/// reader copies the event set into each key-less batch.
const LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION: u64 = 15;

/// Last writer that published a Mutate report at the offer and stored no participant pins.
const LEGACY_PRE_TERMINAL_REPORT_RESOLUTION_STATE_WIRE_VERSION: u64 = 19;

/// Bound random-result branches identify their v11 format, not unrelated
/// features added to later full-state resolution versions.
const RANDOM_RESULT_BINDING_WIRE_VERSION: u64 =
    LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION + 1;

/// Last wire version whose parked ChangeZone carrier could not carry a
/// with-entry effect (v11 and v12 both lack it). No migration is needed: their
/// frames decode with none, the only reading those writers could mean.
const LEGACY_UNCARRIED_WITH_ENTRY_EFFECT_RESOLUTION_STATE_WIRE_VERSION: u64 = 12;

/// Stable refusal: old coin saves lack the independently announced bindings;
/// neither today's board nor the old flat target vector can reconstruct them.
pub const LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_COIN_BRANCH_BINDINGS: This saved game contains a coin-flip ability whose announced branch bindings were not preserved. Restore a current save or restart the game.";

/// Missing report authority is not reconstructible from a generic graveyard move.
pub const DESTRUCTION_PROVENANCE_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_DESTRUCTION_PROVENANCE: This save contains a paused battlefield-to-graveyard replacement whose destruction or sacrifice authority was not recorded. The move cannot be resumed without risking a missing destruction report.";

fn pending_graveyard_moves(pending: &Value) -> impl Iterator<Item = &Value> {
    [pending.get("proposed"), pending.get("delivery_boundary")]
        .into_iter()
        .flatten()
        .filter_map(|event| event.get("ZoneChange"))
        .filter(|event| event["from"] == "Battlefield" && event["to"] == "Graveyard")
}

fn pending_has_recorded_authority(pending: &Value, approved_member: Option<&Value>) -> bool {
    pending_graveyard_moves(pending).all(|event| {
        let subject = &event["object_id"];
        if !subject.is_u64() {
            return false;
        }
        let destroyed = &pending["destroy_provenance"];
        let sacrificed = &pending["sacrifice_provenance"];
        (destroyed["object_id"] == *subject && destroyed["source_id"] == event["cause"])
            || (sacrificed["object_id"] == *subject && sacrificed["player_id"].is_u64())
            || approved_member.is_some_and(|member| {
                let outer = &member["approved_outer"]["Destroy"];
                member["identity"]["object_id"] == *subject
                    && member["operation"]["Destroy"]["outer"] == "Approved"
                    && outer["object_id"] == *subject
                    && outer["source"] == event["cause"]
            })
    })
}

fn live_batch_owners(value: &Value) -> impl Iterator<Item = &Value> {
    ["resolution_frames", "resolution_stack"]
        .into_iter()
        .filter_map(|key| value.get(key))
        .filter_map(|stack| stack.get("frames").and_then(Value::as_array))
        .flatten()
        .filter(|frame| frame["type"] == "BatchDelivery")
        .filter_map(|frame| frame.get("data"))
        // The legacy delivery roots come from the v1 census, the one place that names them.
        .chain(
            LEGACY_LIVE_ZONE_CHANGED_EVENT_ROOTS
                .iter()
                .filter(|key| key.ends_with("_deliveries"))
                .filter_map(|key| value.get(*key))
                .filter(|owner| !owner.is_null()),
        )
}

/// Only live PendingReplacement carriers are inspected; definitions, history,
/// an owner's expected move alone and other records' provenance are not debt.
fn reject_unrecorded_graveyard_replacement(value: &Value) -> Result<(), String> {
    if let Some(pending) = value
        .get("pending_replacement")
        .filter(|pending| !pending.is_null())
    {
        let boundary = pending
            .get("delivery_boundary")
            .filter(|event| !event.is_null())
            .unwrap_or(&pending["proposed"]);
        let approved_member = live_batch_owners(value).find_map(|owner| {
            let staged = &owner["staged"];
            let paused = &owner["paused_current"];
            if paused["expected_event"] != *boundary || paused["member"] != staged["asking"] {
                return None;
            }
            // A redirected outer Destroy can still own a zone-change pause.
            // Authority below also checks each graveyard move's subject/cause.
            let subject = boundary
                .get("ZoneChange")
                .or_else(|| boundary.get("Destroy"))?
                .get("object_id")?;
            staged["members"].as_array()?.iter().find(|member| {
                member["identity"] == paused["member"]
                    && member["identity"]["object_id"] == *subject
            })
        });
        if !pending_has_recorded_authority(pending, approved_member) {
            return Err(DESTRUCTION_PROVENANCE_RESTORE_ERROR.into());
        }
    }
    for owner in live_batch_owners(value) {
        if let Some(members) = owner["staged"]["members"].as_array() {
            for member in members {
                let held = &member["held_decision"];
                if let Some(pending) = held.get("pending") {
                    let approval = (held["boundary"]["member"] == member["identity"]
                        && held["boundary"]["expected_event"]
                            == *pending
                                .get("delivery_boundary")
                                .filter(|event| !event.is_null())
                                .unwrap_or(&pending["proposed"]))
                    .then_some(member);
                    if !pending_has_recorded_authority(pending, approval) {
                        return Err(DESTRUCTION_PROVENANCE_RESTORE_ERROR.into());
                    }
                }
            }
        }
    }
    for tag in ["ReplacementMayCost", "ReplacementMayCostInnerChoice"] {
        if let Some(pending) = value["pending_cost_move_resume"][tag].get("outer_replacement") {
            if !pending_has_recorded_authority(pending, None) {
                return Err(DESTRUCTION_PROVENANCE_RESTORE_ERROR.into());
            }
        }
    }
    let deferred = &value["pending_deferred_life_cost_resume"];
    if deferred["type"] == "PayAmount" {
        if let Some(pending) = deferred
            .get("pending_entry")
            .filter(|pending| !pending.is_null())
        {
            if !pending_has_recorded_authority(pending, None) {
                return Err(DESTRUCTION_PROVENANCE_RESTORE_ERROR.into());
            }
        }
    }
    if let Some(legs) = value["pending_combat_lifelink"]["replacement"]["resolved"].as_array() {
        for leg in legs {
            if leg["type"] == "AwaitingChoice" {
                if let Some(pending) = leg["data"]["parked"].get("pending") {
                    if !pending_has_recorded_authority(pending, None) {
                        return Err(DESTRUCTION_PROVENANCE_RESTORE_ERROR.into());
                    }
                }
            }
        }
    }
    Ok(())
}

/// Stable, machine-recognizable restore refusal for a v1–v6 save paused inside
/// a multi-object ChangeZone whose unprocessed members' entry modifications
/// depend on an entry gate. CR 603.6a + CR 614.12: each member's gate is read
/// against the board as it was before the event's first member moved, and that
/// board is not in the save, so no member entry can be reconstructed. Player-
/// visible copy (see `reject_viewer_projection_as_authority` for the frames
/// that wrap it): it neither repeats "could not restore" nor announces a new
/// game.
pub const LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_GATED_CHANGE_ZONE_ENTRY: This saved game was paused while several cards were entering the battlefield at once, and whether each remaining card enters with counters, tapped, or attacking depends on the battlefield as it was before any of them entered. That battlefield is not part of the save, so the move cannot be finished as the rules require.";

/// Stable, machine-recognizable restore refusal for a state written before ability onsets were
/// recorded (CR 611.2e). Player-visible; written to read correctly inside the engine-wasm and
/// client frames named at `LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR` (no "could not restore",
/// no "new game").
pub const PRE_ENTRY_ONSET_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_PRE_ENTRY_ONSET: This saved game was made by an earlier version of the game that did not record when some effects apply to a permanent entering the battlefield, so it cannot be continued as the rules require.";

/// CR 611.2e: admits a persisted state's ability onsets. A payload whose `ability_onset_record` is
/// absent or `Unrecorded` was written by an engine that did not stamp `entry_onset`, so every node
/// decodes with the `WhenFollowed` default whether its instruction was "is/has" or not. Admits it,
/// recording `Recorded`, only when no ability node of an onset-admitting kind
/// (`ContinuousEffectOnset::kind_admits_with_entry`) exists anywhere in it; otherwise refuses with
/// [`PRE_ENTRY_ONSET_RESTORE_ERROR`]. A `Recorded` payload is untouched: its `WhenFollowed` nodes
/// are explicit current onsets.
fn admit_entry_onset_record(value: &mut Value) -> Result<(), String> {
    match read_entry_onset_record(value)? {
        Some(AbilityOnsetRecord::Recorded) => return Ok(()),
        Some(AbilityOnsetRecord::Unrecorded) | None => {}
    }
    refuse_onset_undecidable_carrier(value)?;
    let recorded =
        serde_json::to_value(AbilityOnsetRecord::Recorded).map_err(|error| error.to_string())?;
    value
        .as_object_mut()
        .expect("checked above: the resolution state wire is a JSON object")
        .insert(ABILITY_ONSET_RECORD_FIELD.to_string(), recorded);
    Ok(())
}

/// The `ability_onset_record` a resolution state wire was written with; `None` when the key is
/// absent (a writer that predates the record).
fn read_entry_onset_record(wire: &Value) -> Result<Option<AbilityOnsetRecord>, String> {
    wire.as_object()
        .ok_or_else(|| "resolution state wire must be a JSON object".to_string())?
        .get(ABILITY_ONSET_RECORD_FIELD)
        .map(|record| {
            serde_json::from_value::<AbilityOnsetRecord>(record.clone()).map_err(|error| {
                format!("invalid {ABILITY_ONSET_RECORD_FIELD} in persisted state: {error}")
            })
        })
        .transpose()
}

/// CR 611.2e: the refusal of an unrecorded writer's carrier, shared by the in-state admission
/// (`admit_entry_onset_record`) and the detached-carrier admission
/// ([`PersistedEntryOnsetRecord::admit_detached_carrier`]).
fn refuse_onset_undecidable_carrier(carrier: &Value) -> Result<(), String> {
    if holds_onset_undecidable_ability_node(carrier) {
        Err(PRE_ENTRY_ONSET_RESTORE_ERROR.to_string())
    } else {
        Ok(())
    }
}

/// CR 611.2e: the onset record a persisted state's writer wrote, read BEFORE the state is decoded.
///
/// Decoding admits an unrecorded state that holds no onset-admitting node by stamping it
/// `Recorded`, so the decoded state no longer says whether its writer recorded onsets. A
/// persistence boundary that stores an ability carrier detached from the state it was lifted out
/// of (the server's `deck_pools_json` column) reads this record from the serialized state first and
/// admits the carrier against it with [`Self::admit_detached_carrier`] — the refusal the state's
/// own admission (`admit_entry_onset_record`) applies to every carrier still inside it. The field
/// is private, so a boundary cannot supply a record its payload did not carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistedEntryOnsetRecord(Option<AbilityOnsetRecord>);

impl PersistedEntryOnsetRecord {
    /// Reads the record of a serialized `PersistedGameState`, before it is decoded. A trusted
    /// envelope `{state, …}` (the dispatch `PersistedGameState::deserialize` makes) holds it in
    /// `state`; a raw state holds it at its root.
    pub fn of_persisted_state(persisted_state: &Value) -> Result<Self, String> {
        read_entry_onset_record(persisted_state.get("state").unwrap_or(persisted_state)).map(Self)
    }

    /// Admits `carrier`, a serialized ability carrier stored detached from this record's state.
    /// Refuses it with [`PRE_ENTRY_ONSET_RESTORE_ERROR`] exactly when the state's own admission
    /// would have, had the carrier stayed inside it: the record is absent or `Unrecorded` and the
    /// carrier holds an ability node of an onset-admitting kind. A `Recorded` writer's carrier is
    /// admitted untouched — its `WhenFollowed` nodes are explicit current onsets.
    pub fn admit_detached_carrier(self, carrier: &Value) -> Result<(), String> {
        match self.0 {
            Some(AbilityOnsetRecord::Recorded) => Ok(()),
            Some(AbilityOnsetRecord::Unrecorded) | None => {
                refuse_onset_undecidable_carrier(carrier)
            }
        }
    }
}

/// Whether any serialized ability node (`AbilityDefinition` / `ResolvedAbility`, the only shapes
/// with both a `kind` key and an `effect` object) anywhere in `value` has an effect whose tag is an
/// onset-admitting kind. A whole-value walk, so every carrier is covered without enumeration.
/// Unknown tags and legacy aliases are not onset-admitting kinds.
fn holds_onset_undecidable_ability_node(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            let undecidable = object.contains_key("kind")
                && object
                    .get("effect")
                    .and_then(|effect| effect.get("type"))
                    .and_then(|tag| serde_json::from_value::<EffectKind>(tag.clone()).ok())
                    .is_some_and(ContinuousEffectOnset::kind_admits_with_entry);
            undecidable || object.values().any(holds_onset_undecidable_ability_node)
        }
        Value::Array(items) => items.iter().any(holds_onset_undecidable_ability_node),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

/// The `GameState` fields whose serialized form is UNCONDITIONAL: each carries
/// `#[serde(default …)]` but NO `skip_serializing_if`, so the derived
/// `Serialize` emits every one of them for every possible value. Their absence
/// is therefore a fact about the WRITER, not about the values — the only thing
/// that can produce it is an explicit remover.
///
/// The remover is `client_state_wire_value` (`crate::game::derived_views`),
/// which strips exactly these four plus six `skip_serializing_if` siblings.
/// The six siblings are deliberately NOT listed here: their absence is
/// value-dependent, so it proves nothing.
///
/// This is a fact about a MUTABLE removal list, and nothing in the type system
/// ties the two together — the same kind of premise, with the same mitigation,
/// as the `resolution_stack` keep-list documented on
/// [`declare_raw_resolution_wire`]. It is pinned by
/// `client_wire_removes_every_unconditional_projection_field` in
/// `types/game_state.rs`'s `mod tests`, which goes red if the removal list
/// changes. It does NOT catch an added `skip_serializing_if` unconditionally —
/// that detection is VALUE-dependent, and that test's own doc states the exact
/// limit and what its serde-default control does and does not close. Read it
/// there before trusting this list against a serde change. Do not delete it.
///
/// The producer now also writes a positive `wire_projection` mark. This list
/// remains as a legacy fallback for unmarked historical captures, because
/// those bytes cannot be retroactively stamped. The engine's other projection gate,
/// `reject_viewer_projection_as_authority` (`crate::types::game_state`), keys
/// on a `viewer_projection` stamp its writer sets; the principled sibling here
/// is the same thing for the client wire — the `wire_projection` stamp written
/// at `client_state_wire_value` (`crate::game::derived_views`) is checked before
/// any declared-version early return. The absence fingerprint below remains
/// only for legacy unmarked captures.
const CLIENT_WIRE_UNCONDITIONAL_FIELDS: &[&str] = &[
    "next_delayed_trigger_token",
    "next_delayed_trigger_instance",
    "next_resolution_cast_offer_id",
    "resolved_rules_journal",
];

/// Whether an unversioned raw payload was written by the client wire rather
/// than by a raw persistence writer — legacy inference from what that writer
/// removed. New client wires carry the positive `wire_projection` marker and
/// are rejected before this fallback is consulted.
///
/// Conjunctive on purpose. Each field individually went in at a different time
/// — `resolved_rules_journal` in #6331 (2026-07-22), the two allocators in
/// #6842 (2026-08-01), while `resolution_stack` itself landed in #6269
/// (2026-07-21). `next_resolution_cast_offer_id` is newer still, but a genuine
/// save from the 2026-07-21..22 window carries `resolution_stack` and lacks all
/// four legitimately. Requiring all four keeps that window as small as the
/// field history allows. It changes no
/// outcome regardless: every `resolution_stack`-bearing unversioned payload was
/// refused outright before the wire inference existed, so a window save fails
/// either way. Only the wording it receives changes, and the refusal raised by
/// [`declare_raw_resolution_wire`] is deliberately worded to be TRUE of that
/// population as well as of a real projection.
///
/// The conjunction AND each entry of the `const` above are pinned by
/// `redaction_fingerprint_is_conjunctive_over_every_unconditional_field`
/// (`types/game_state.rs` `mod tests`), which decodes four payloads each
/// carrying exactly one of the four keys. A `.any(…)` here, or a dropped
/// `const` entry, reddens it.
fn is_redacted_client_wire_projection(object: &Map<String, Value>) -> bool {
    CLIENT_WIRE_UNCONDITIONAL_FIELDS
        .iter()
        .all(|field| !object.contains_key(*field))
}

/// Presence-aware view of the one runtime field whose serde default would
/// otherwise erase the distinction between an omitted owner and an explicit
/// ownerless (`null`) value at the persistence boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DrawSequenceDeliveryOwnerPresence {
    #[default]
    Missing,
    Present(Option<crate::types::game_state::DrawSequenceFrameId>),
}

impl<'de> Deserialize<'de> for DrawSequenceDeliveryOwnerPresence {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Self::Present(Option::<
            crate::types::game_state::DrawSequenceFrameId,
        >::deserialize(deserializer)?))
    }
}

#[derive(Debug, Deserialize)]
struct DrawSequenceBoundaryFrame {
    #[serde(default)]
    delivery_owner: DrawSequenceDeliveryOwnerPresence,
    #[serde(default)]
    remaining: u32,
}

#[derive(Debug, Deserialize)]
struct DrawSequenceBoundaryStack {
    #[serde(default)]
    frames: Vec<DrawSequenceBoundaryFrame>,
}

#[derive(Debug, Deserialize)]
struct MultiDrawBoundaryFrame {
    draw_sequences: DrawSequenceBoundaryStack,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ResolutionBoundaryFrame {
    MultiDraw {
        data: MultiDrawBoundaryFrame,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct ResolutionBoundaryStack {
    #[serde(default)]
    frames: Vec<ResolutionBoundaryFrame>,
}

fn typed_draw_sequence_frames(value: &Value) -> Result<Vec<DrawSequenceBoundaryFrame>, String> {
    let stack = serde_json::from_value::<ResolutionBoundaryStack>(value.clone())
        .map_err(|error| format!("typed resolution frame boundary is malformed: {error}"))?;
    Ok(stack
        .frames
        .into_iter()
        .filter_map(|frame| match frame {
            ResolutionBoundaryFrame::MultiDraw { data: frame } => Some(frame.draw_sequences.frames),
            ResolutionBoundaryFrame::Other => None,
        })
        .flatten()
        .collect())
}

fn typed_carrier_draw_sequence_frames(
    value: &Value,
    carrier: &str,
) -> Result<Vec<DrawSequenceBoundaryFrame>, String> {
    value
        .get(carrier)
        .map(typed_draw_sequence_frames)
        .unwrap_or_else(|| Ok(Vec::new()))
}

fn has_draw_sequence_delivery_owner(value: &Value) -> Result<bool, String> {
    Ok(typed_draw_sequence_frames(value)?.iter().any(|frame| {
        matches!(
            frame.delivery_owner,
            DrawSequenceDeliveryOwnerPresence::Present(_)
        )
    }))
}

/// One parked ChangeZone member as written by some wire version. Only the shape
/// is inspected: it dates an unversioned payload.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ChangeZoneBoundaryMember {
    /// A v1–v6 bare member id; only the shape is inspected.
    BareId(#[allow(dead_code)] ObjectId),
    /// A v7 `ChangeZoneMemberEntry`; only the shape is inspected.
    Resolved(#[allow(dead_code)] Map<String, Value>),
}

#[derive(Debug, Deserialize)]
struct ChangeZoneBoundaryCarrier {
    #[serde(default)]
    remaining: Vec<ChangeZoneBoundaryMember>,
}

#[derive(Debug, Deserialize)]
struct ChangeZoneBoundaryData {
    #[serde(default)]
    pending: Option<ChangeZoneBoundaryCarrier>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ChangeZoneBoundaryFrame {
    ChangeZone {
        data: ChangeZoneBoundaryData,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct ChangeZoneBoundaryStack {
    #[serde(default)]
    frames: Vec<ChangeZoneBoundaryFrame>,
}

/// Whether any parked ChangeZone carrier in a serialized `ResolutionStack`
/// holds a v7 member record (`ChangeZoneMemberEntry`) rather than a bare id.
fn carries_resolved_change_zone_members(stack: &Value) -> Result<bool, String> {
    let stack = serde_json::from_value::<ChangeZoneBoundaryStack>(stack.clone())
        .map_err(|error| format!("typed resolution frame boundary is malformed: {error}"))?;
    Ok(stack.frames.iter().any(|frame| match frame {
        ChangeZoneBoundaryFrame::ChangeZone { data } => {
            data.pending.as_ref().is_some_and(|carrier| {
                carrier
                    .remaining
                    .iter()
                    .any(|member| matches!(member, ChangeZoneBoundaryMember::Resolved(_)))
            })
        }
        ChangeZoneBoundaryFrame::Other => false,
    }))
}

#[derive(Debug, Deserialize)]
struct RandomResultBoundaryData {
    #[serde(default)]
    branch_context: Option<Map<String, Value>>,
    #[serde(default)]
    bound_branches: Option<Map<String, Value>>,
    #[serde(default)]
    trigger_context: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum RandomResultBoundaryFrame {
    CoinFlip {
        data: RandomResultBoundaryData,
    },
    DieRoll {
        data: RandomResultBoundaryData,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct RandomResultBoundaryStack {
    #[serde(default)]
    frames: Vec<RandomResultBoundaryFrame>,
}

/// Dates an undeclared payload by what its random-result frames carry. The
/// v11 writer introduced `bound_branches`; #10300's v10 writer emits owned
/// trigger scope (including explicit emptiness) on coin and die frames; v9
/// emits coin branch inheritance alone. A coin frame without bindings dates
/// the payload to that older writer even beside newer evidence, and is refused
/// with the stable message (CR 601.2c + CR 608.2b). Die scope decodes identically
/// at v10 and v11, so it retains the v11 binding-era date. Neither marker proves
/// the independent ChangeZone actor shape introduced in v12.
fn random_result_context_version(stack: &Value) -> Result<Option<u64>, String> {
    let stack = serde_json::from_value::<RandomResultBoundaryStack>(stack.clone())
        .map_err(|error| format!("typed resolution frame boundary is malformed: {error}"))?;
    let mut current = false;
    let mut unbound_coin = false;
    let mut legacy = None;
    for frame in stack.frames {
        match frame {
            RandomResultBoundaryFrame::CoinFlip { data } => {
                if data.bound_branches.is_some() {
                    current = true;
                    continue;
                }
                unbound_coin = true;
                if data.trigger_context.is_some() {
                    legacy = legacy.max(Some(
                        LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION,
                    ));
                } else if data.branch_context.is_some() {
                    legacy = legacy.max(Some(
                        LEGACY_UNSCOPED_RANDOM_RESULT_RESOLUTION_STATE_WIRE_VERSION,
                    ));
                }
            }
            RandomResultBoundaryFrame::DieRoll { data } => {
                current |= data.trigger_context.is_some()
            }
            RandomResultBoundaryFrame::Other => {}
        }
    }
    Ok(legacy.or((current && !unbound_coin).then_some(RANDOM_RESULT_BINDING_WIRE_VERSION)))
}

/// Inspect only an active carrier supplied by the persistence boundary.
fn carries_coin_announcement_binding(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object
                .get("coin_branch_slot_base")
                .is_some_and(|base| !base.is_null())
                || object.values().any(carries_coin_announcement_binding)
        }
        Value::Array(values) => values.iter().any(carries_coin_announcement_binding),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

fn validate_draw_sequence_delivery_owner_fields(
    value: &Value,
    version: u64,
    legacy_frames: Option<&[Value]>,
) -> Result<(), String> {
    let frames = if let Some(legacy_frames) = legacy_frames {
        legacy_frames
            .iter()
            .map(|frame| {
                serde_json::from_value::<DrawSequenceBoundaryFrame>(frame.clone())
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, String>>()?
    } else {
        typed_carrier_draw_sequence_frames(value, "resolution_frames")?
    };
    for frame in frames {
        let has_delivery_owner = matches!(
            frame.delivery_owner,
            DrawSequenceDeliveryOwnerPresence::Present(_)
        );
        if version >= LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION && !has_delivery_owner {
            return Err(format!(
                "resolution_state_version {version} draw sequence frame is missing required delivery_owner"
            ));
        }
        if version < LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION && has_delivery_owner {
            return Err(format!(
                "draw sequence delivery_owner requires resolution_state_version {LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION}; found {version}"
            ));
        }
    }
    Ok(())
}

fn reject_ambiguous_legacy_paused_draw_result(value: &Value, version: u64) -> Result<(), String> {
    if !matches!(
        version,
        LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_RESULT_OWNERSHIP_RESOLUTION_STATE_WIRE_VERSION
    ) {
        return Ok(());
    }
    let state = value.get("state").unwrap_or(value);
    let is_waiting_for_replacement = state
        .get("waiting_for")
        .and_then(|waiting_for| waiting_for.get("type"))
        .and_then(Value::as_str)
        == Some("ReplacementChoice");
    if !is_waiting_for_replacement {
        return Ok(());
    }

    let pending_draw_has_applied_count_change = state
        .get("pending_replacement")
        .and_then(|pending| pending.get("proposed"))
        .and_then(|proposed| proposed.get("Draw"))
        .is_some_and(|draw| {
            draw.get("count")
                .and_then(Value::as_u64)
                .is_some_and(|count| count > 1)
                && draw
                    .get("applied")
                    .and_then(Value::as_array)
                    .is_some_and(|applied| !applied.is_empty())
        });
    if !pending_draw_has_applied_count_change {
        return Ok(());
    }

    let Some(frames) = state
        .get("resolution_frames")
        .and_then(|stack| stack.get("frames"))
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    let has_related_post_replacement_continuation = frames.windows(2).any(|pair| {
        let has_ready_rider = pair[0].get("type").and_then(Value::as_str)
            == Some("PostReplacement")
            && pair[0]
                .get("data")
                .and_then(|data| data.get("drains"))
                .and_then(Value::as_array)
                .is_some_and(|drains| {
                    drains.iter().any(|drain| {
                        drain
                            .get("status")
                            .and_then(Value::as_object)
                            .is_some_and(|status| status.contains_key("Ready"))
                    })
                });
        if !has_ready_rider || pair[1].get("type").and_then(Value::as_str) != Some("MultiDraw") {
            return false;
        }

        let Ok(ResolutionBoundaryFrame::MultiDraw { data: frame }) =
            serde_json::from_value::<ResolutionBoundaryFrame>(pair[1].clone())
        else {
            return false;
        };
        frame.draw_sequences.frames.iter().any(|frame| {
            matches!(
                frame.delivery_owner,
                DrawSequenceDeliveryOwnerPresence::Missing
            ) && frame.remaining == 0
        })
    });
    if has_related_post_replacement_continuation {
        return Err(format!(
            "RESTORE_INCOMPATIBLE_MULTI_DRAW: legacy resolution_state_version {version} cannot safely restore a paused multi-draw replacement with a pending post-replacement continuation and no delivery_owner"
        ));
    }
    Ok(())
}

/// The carrier fields a v1–v6 parked ChangeZone wrote and v7 replaced with
/// per-member records.
const LEGACY_CHANGE_ZONE_ENTRY_FIELDS: &[&str] = &[
    "enter_tapped",
    "enters_attacking",
    "enter_with_counters",
    "conditional_enter_with_counters",
    "enters_modified_if",
];

/// The v1–v6 carrier's unprocessed members, written as bare ids.
#[derive(Deserialize)]
struct LegacyChangeZoneMembers {
    remaining: Vec<ObjectId>,
}

/// The v1–v6 carrier-level entry modifications. The gates are read for presence
/// only: their content is the pre-event authority this migration never consults.
#[derive(Deserialize)]
struct LegacyChangeZoneEntrySpec {
    #[serde(default, with = "crate::types::zones::etb_tap_bool_compat")]
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    #[serde(default)]
    enter_with_counters: Vec<(CounterType, u32)>,
    #[serde(default)]
    conditional_enter_with_counters: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    enters_modified_if: Option<serde::de::IgnoredAny>,
}

impl LegacyChangeZoneEntrySpec {
    /// CR 614.12: whether a member's entry depends on a gate verdict. Conditional
    /// counters always do. A rider gate matters only when a rider is set:
    /// `effective_enter_mods` yields `(Unspecified, false)` on a mismatch, so a
    /// gate over default riders gives every member the same entry either way.
    fn entry_depends_on_gate(&self) -> bool {
        !self.conditional_enter_with_counters.is_empty()
            || (self.enters_modified_if.is_some()
                && (!self.enter_tapped.is_unspecified() || self.enters_attacking))
    }
}

/// Rewrites one v1–v6 parked ChangeZone carrier into its v7 shape, or refuses
/// it when its members' entries depend on a gate the save cannot evaluate.
fn migrate_legacy_change_zone_carrier(carrier: &mut Value) -> Result<(), String> {
    let object = carrier
        .as_object_mut()
        .ok_or_else(|| "legacy ChangeZone carrier must be a JSON object".to_string())?;
    let mut entry_fields = Map::new();
    for field in LEGACY_CHANGE_ZONE_ENTRY_FIELDS {
        if let Some(field_value) = object.remove(*field) {
            entry_fields.insert((*field).to_string(), field_value);
        }
    }
    let mut members_value = Map::new();
    if let Some(remaining) = object.get("remaining") {
        members_value.insert("remaining".to_string(), remaining.clone());
    }
    let members = serde_json::from_value::<LegacyChangeZoneMembers>(Value::Object(members_value))
        .map_err(|error| format!("legacy ChangeZone carrier is malformed: {error}"))?
        .remaining;
    // The gate fields only ever drove the per-member loop, so a carrier with no
    // unprocessed member loses nothing when they are dropped.
    if members.is_empty() {
        return Ok(());
    }
    let spec = serde_json::from_value::<LegacyChangeZoneEntrySpec>(Value::Object(entry_fields))
        .map_err(|error| format!("legacy ChangeZone carrier is malformed: {error}"))?;
    if spec.entry_depends_on_gate() {
        // CR 603.6a + CR 614.12: the gate reads the board before the event's
        // first member moved, which the save does not hold.
        return Err(LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR.to_string());
    }
    // CR 614.12: with no gate, each member's entry is the carrier's own
    // modifications, exactly as `resolve_change_zone_member_entry` resolves them.
    let entries = members
        .into_iter()
        .map(|object_id| ChangeZoneMemberEntry {
            object_id,
            enter_with_counters: spec.enter_with_counters.clone(),
            enter_tapped: spec.enter_tapped,
            enters_attacking: spec.enters_attacking,
        })
        .collect::<Vec<_>>();
    object.insert(
        "remaining".to_string(),
        serde_json::to_value(entries).map_err(|error| error.to_string())?,
    );
    Ok(())
}

/// The v2–v6 typed-frame half of the → v7 migration for parked ChangeZone
/// carriers. Runs before any typed carrier decode: every ungated frame carrier
/// is expanded into per-member records from its own fields, and every carrier
/// whose unprocessed members' entries depend on a gate is refused with
/// [`LEGACY_GATED_CHANGE_ZONE_ENTRY_RESTORE_ERROR`]. The v1 top-level carrier
/// is migrated by the v1 reader arm of `ResolutionStateWire::from_value`
/// through the same `migrate_legacy_change_zone_carrier`, which stays the
/// single per-carrier authority. v7 and later already carry resolved members.
fn migrate_legacy_change_zone_member_entries(
    value: &mut Value,
    version: u64,
) -> Result<(), String> {
    // v1 carries its carrier at a top-level v1 key, which only the v1 reader
    // arm of `ResolutionStateWire::from_value` may read; it migrates it there.
    if !(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION
        ..=LEGACY_UNRESOLVED_CHANGE_ZONE_MEMBER_RESOLUTION_STATE_WIRE_VERSION)
        .contains(&version)
    {
        return Ok(());
    }
    let Some(frames) = value
        .get_mut("resolution_frames")
        .and_then(|stack| stack.get_mut("frames"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for frame in frames {
        if frame.get("type").and_then(Value::as_str) != Some("ChangeZone") {
            continue;
        }
        if let Some(carrier) = frame
            .get_mut("data")
            .and_then(|data| data.get_mut("pending"))
            .filter(|carrier| !carrier.is_null())
        {
            migrate_legacy_change_zone_carrier(carrier)?;
        }
    }
    Ok(())
}

fn migrate_legacy_change_zone_performer(carrier: &mut Value) {
    let Some(carrier) = carrier.as_object_mut() else {
        return;
    };
    if carrier.contains_key("performed_by") {
        return;
    }
    if let Some(controller) = carrier.get("controller").and_then(Value::as_u64) {
        carrier.insert("performed_by".to_string(), Value::from(controller));
    }
}

/// Preserve the performer recorded by deployed historical ChangeZone writers:
/// they used their captured controller for both the family and the move actor.
/// Only the absent actor is copied. Controller, duration and replacement anchors
/// stay untouched; admission never reconstructs or corrects historical gameplay.
/// Current carriers must supply their independent actor explicitly.
fn migrate_legacy_change_zone_performers(value: &mut Value, version: u64) {
    if !(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION
        ..=LEGACY_COMBINED_CHANGE_ZONE_ACTOR_RESOLUTION_STATE_WIRE_VERSION)
        .contains(&version)
    {
        return;
    }

    let Some(frames) = value
        .get_mut("resolution_frames")
        .and_then(|stack| stack.get_mut("frames"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for frame in frames {
        if frame.get("type").and_then(Value::as_str) != Some("ChangeZone") {
            continue;
        }
        if let Some(carrier) = frame
            .get_mut("data")
            .and_then(|data| data.get_mut("pending"))
        {
            migrate_legacy_change_zone_performer(carrier);
        }
    }
}

/// Pre-v15 logical-zone owners did not record prospective entrants. Their
/// missing list retains the legacy empty-list meaning; present lists, including
/// malformed ones, remain untouched so the strict group decoder validates them.
fn migrate_legacy_prospective_entrants_owner(owner: &mut Value) {
    if let Some(group) = owner
        .get_mut("logical_zone_change_group")
        .and_then(Value::as_object_mut)
    {
        group
            .entry("prospective_entrants")
            .or_insert_with(|| Value::Array(Vec::new()));
    }
}

/// The v2–v14 half of the prospective-entrant migration: the two owner schemas
/// on the typed frame stack. Their v1 slots are migrated by the v1 reader arm.
fn migrate_legacy_prospective_entrants(value: &mut Value, version: u64) {
    if version > LEGACY_UNRECORDED_PROSPECTIVE_ENTRANTS_RESOLUTION_STATE_WIRE_VERSION {
        return;
    }

    if let Some(frames) = value
        .get_mut("resolution_frames")
        .and_then(|stack| stack.get_mut("frames"))
        .and_then(Value::as_array_mut)
    {
        for frame in frames {
            match frame.get("type").and_then(Value::as_str) {
                Some("ChangeZone") => {
                    if let Some(owner) = frame
                        .get_mut("data")
                        .and_then(|data| data.get_mut("pending"))
                    {
                        migrate_legacy_prospective_entrants_owner(owner);
                    }
                }
                Some("BatchDelivery") => {
                    if let Some(owner) = frame.get_mut("data") {
                        migrate_legacy_prospective_entrants_owner(owner);
                    }
                }
                Some(_) | None => {}
            }
        }
    }
}

/// Pre-v16 compound token parks recorded only the event shared `applied` set:
/// the released writer never emitted the per-batch key, stamping every batch
/// view with the shared set instead. Copy the event-level set into each
/// appended batch that lacks the key (CR 614.5: the shared set already WAS
/// every batch's set). Batches carrying the key — including malformed values —
/// stay untouched so the strict typed decoder validates them.
fn migrate_legacy_token_batch_applied_sets(value: &mut Value, version: u64) {
    if version > LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION {
        return;
    }
    let Some(create_token) = value
        .get_mut("pending_replacement")
        .and_then(|pending| pending.get_mut("proposed"))
        .and_then(|proposed| proposed.get_mut("CreateToken"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let event_applied = match create_token.get("applied") {
        None => Vec::new(),
        Some(Value::Array(keys)) => keys.clone(),
        // A malformed event set is refused by the strict typed decode; leave
        // the batches exactly as saved rather than filling from it.
        Some(_) => return,
    };
    let Some(batches) = create_token
        .get_mut("appended")
        .and_then(Value::as_array_mut)
        .filter(|batches| !batches.is_empty())
    else {
        return;
    };
    for batch in batches {
        let Some(batch) = batch.as_object_mut() else {
            continue;
        };
        if batch.contains_key("applied") {
            continue;
        }
        batch.insert("applied".to_string(), Value::Array(event_applied.clone()));
    }
}

/// CR 614.1a: a coin keep prompt written up to v29 holds one flip's coins as booleans
/// (`results`, true = won or heads) with `keep_count: 1`; it is a prompt with one set. The
/// `call` that v29 added stays as it is, and stays absent in an older prompt.
///
/// Visits the whole payload: besides the open prompt, this turn's rules journal keeps
/// every prompt it opened, answered or not.
///
/// Keyed on the old field names as well as the version, because an undeclared raw
/// payload is dated by other evidence. Every shipped writer kept exactly one coin, so
/// another count is refused rather than guessed at.
fn migrate_legacy_coin_keep_prompt(value: &mut Value, version: u64) -> Result<(), String> {
    if version > LEGACY_SINGLE_FLIP_KEEP_RESOLUTION_STATE_WIRE_VERSION {
        return Ok(());
    }
    match value {
        Value::Array(values) => values
            .iter_mut()
            .try_for_each(|value| migrate_legacy_coin_keep_prompt(value, version)),
        Value::Object(object) => {
            if object.get("type").and_then(Value::as_str) == Some("CoinFlipKeepChoice") {
                if let Some(prompt) = object.get_mut("data").and_then(Value::as_object_mut) {
                    migrate_legacy_coin_keep_prompt_data(prompt)?;
                }
                return Ok(());
            }
            object
                .values_mut()
                .try_for_each(|value| migrate_legacy_coin_keep_prompt(value, version))
        }
        _ => Ok(()),
    }
}

/// One prompt of [`migrate_legacy_coin_keep_prompt`].
fn migrate_legacy_coin_keep_prompt_data(
    prompt: &mut serde_json::Map<String, Value>,
) -> Result<(), String> {
    let Some(results) = prompt.remove("results") else {
        return Ok(());
    };
    if prompt.remove("keep_count") != Some(Value::from(1)) {
        return Err("a legacy coin keep prompt must keep exactly one coin".to_string());
    }
    let coins = serde_json::from_value::<Vec<bool>>(results)
        .map_err(|error| format!("invalid legacy coin keep prompt: {error}"))?
        .into_iter()
        .map(CoinFlipResult::from_won)
        .collect::<Vec<_>>();
    prompt.insert(
        "sets".to_string(),
        serde_json::to_value([coins]).map_err(|error| error.to_string())?,
    );
    Ok(())
}

/// Declares the resolution-wire shape of an UNVERSIONED raw `GameState`
/// payload. The only place in the engine permitted to infer a wire version.
///
/// TWO production writers emit this shape, and the rule must hold for both.
///
/// 1. `GameState`'s derived `Serialize` emits `resolution_stack` exactly when
///    the typed frame stack is non-empty
///    (`skip_serializing_if = "ResolutionStack::is_empty"`). Reached by
///    `phase_ai::saved_state` and by anything handing engine-wasm's
///    `prepare_restored_game_state` a bare object.
/// 2. `client_state_wire_value` (`crate::game::derived_views`) — production
///    Rust, the origin of every payload that crosses the WASM boundary to the
///    client, and therefore of every client debug export. It runs that same
///    derived `Serialize`, writes a positive `wire_projection` marker, and
///    removes the private top-level carriers plus recursive firing data. The
///    shared viewer projection also removes the private `resolution_stack`.
///
///    Writer (2)'s output is refused by the positive marker before any
///    declared-version or unversioned wire inference. Historical unmarked
///    captures still use [`is_redacted_client_wire_projection`] as a
///    compatibility fallback below.
///
///    `phase_ai::saved_state::load_saved_game_state` is a second in-repo
///    consumer of this arm besides a player's restore: it decodes the
///    `.gameState` of the same `{"gameState": …}` envelope a client debug
///    export writes as `PersistedGameState`, i.e. through this exact ingress,
///    so a CLIENT-WIRE capture taken while a game is paused mid-resolution
///    fails there rather than loading a projection. The scope matters: a
///    genuine RAW save taken mid-resolution is what this function now makes
///    restore, and only the fingerprint conjunct separates the two.
///
/// This reader keys on that field, and the mapping holds for both writers.
///
/// For historical writer (2) bytes that agreement is a fact about a MUTABLE
/// removal list, not a structural identity. New bytes do not depend on that
/// premise because the positive marker is checked first. The projection test
/// in `types/game_state.rs` pins that the shared fail-closed redaction removes
/// the private stack and emits the marker.
///
/// The current derived writer emits `delivery_owner` on every draw frame,
/// including an explicit `null`; historical unversioned `resolution_stack`
/// payloads omit that key. That marker selects v4 versus the compatible v3
/// typed-frame reader before the carrier is renamed. Re-derive this mapping if
/// either writer changes shape.
///
/// An undeclared payload carrying BOTH carriers is refused rather than
/// inferred: choosing one would discard the other with no error, at an ingress
/// that takes untrusted uploaded saves.
///
/// `PersistedGameState::Raw` does NOT write this shape: its `Serialize` routes
/// through `ResolutionStateWire::to_value`, which always declares the current
/// version.
///
/// The mapping is structural, not heuristic. #6269 (`f4a6f32b85`, 2026-07-21)
/// added `resolution_stack` and removed all 29 legacy `pending_*` /
/// `post_replacement_*` fields in ONE commit, and no legacy field has been
/// re-added since, so a payload carrying `resolution_stack` is necessarily
/// post-#6269 and never a v1 save. Presence of `delivery_owner` then
/// distinguishes v4 from an older unversioned typed-frame payload, which is
/// read as v3. A payload WITHOUT `resolution_stack` keeps the v1 path. (The
/// three `ResolutionStack` allocators are a separate, pre-existing matter:
/// `is_empty` reads only `frames`, so an empty-frames save omits the whole field
/// and loses them either way.)
///
/// A payload that already declares a version keeps it, and receives exactly the
/// treatment that version gets through any other ingress — there is no
/// origin-dependent behavior anywhere downstream.
///
/// `resolution_stack` and `resolution_frames` carry the same serialized
/// `ResolutionStack`, allocators included: `to_value` builds its frames by
/// copying `state.resolution_stack` (see `canonicalize_legacy_resolution_state`),
/// and the typed-frame branch deserializes the field straight back into
/// `ResolutionStack`.
/// The move below is a rename, not a reinterpretation.
pub(crate) fn declare_raw_resolution_wire(value: &mut Value) -> Result<(), String> {
    reject_wire_projection_marker(value)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| "persisted game state must be a JSON object".to_string())?;
    if object.contains_key("resolution_state_version") {
        return Ok(());
    }
    // An undeclared payload carrying BOTH carriers is ambiguous, and inferring
    // from one would move `resolution_stack` onto the `resolution_frames` key
    // and discard the declared `resolution_frames` silently. Refuse instead.
    if object.contains_key("resolution_stack") && object.contains_key("resolution_frames") {
        return Err(
            "unversioned raw resolution state must not contain both resolution_stack and \
             resolution_frames; the wire shape is inferred from which carrier the payload \
             declares, and this ingress refuses two conflicting carriers rather than choosing \
             one and discarding the other"
                .to_string(),
        );
    }
    // A client-wire payload is a PROJECTION, not a persistence authority, and
    // the engine already refuses the other producer of one:
    // `reject_viewer_projection_as_authority` (`crate::types::game_state`)
    // catches the viewer-FILTERED projection by its `viewer_projection` stamp.
    // `client_state_wire_value(state, None)` leaves no stamp, so the reader has
    // to recognise it by what the writer removed.
    //
    // What it removed is not cosmetic. CR 603.7: `resolved_rules_journal` holds
    // the delayed-install roots `validate_trigger_firing_coherence` checks every
    // `ReceiptEligible` firing against, and `normalize_delayed_trigger_allocators`
    // re-derives both allocators from that same set — so a restored projection
    // can mint a delayed-trigger identity that collides with one the removed
    // journal recorded. The recursive firing sweep additionally resets
    // `PendingContinuation.trigger_firing` to `None` (it is
    // `skip_serializing_if = "Option::is_none"`), which is a CR 603.2 ordinary
    // vs CR 603.7 delayed classification the drain reads back. None of it is
    // reconstructible; a repair could only fabricate rules authority.
    //
    // Placed AFTER the two-carrier refusal above so a payload that is both
    // ambiguous and redacted is named by the ambiguity — the more specific
    // fault. That ordering is a message-accuracy choice, not a fail-open
    // boundary: reversing the two statements produces the OTHER refusal, never
    // an admission. It is pinned by
    // `two_carrier_conflict_outranks_the_projection_refusal`
    // (`tests/integration/raw_resolution_stack_restore.rs`), which is the only
    // row carrying a payload that bears both carriers AND the fingerprint.
    //
    // SCOPED TO THIS ARM ON PURPOSE. A payload WITHOUT `resolution_stack` keeps
    // the legacy v1 resolution-wire treatment even when it bears the
    // fingerprint. The independent exploited-role ambiguity check below can
    // still refuse it because no wire version exists to disambiguate that
    // semantic layout. Those payloads otherwise decode today, their exposure
    // predates the wire inference, and refusing them would be a genuine
    // availability regression for a defect this ingress did not introduce.
    if object.contains_key("resolution_stack") && is_redacted_client_wire_projection(object) {
        return Err(
            // Written to be TRUE of both populations that reach here, not just
            // the client-wire one. A genuine save from the 2026-07-21..22 build
            // window lacks all four fingerprint fields legitimately, and is
            // refused by this same statement; telling that player their file is
            // a debug export would be a false statement of fact about their
            // file. So the first clause states only what is observable of the
            // FILE (the rules record is absent), and the second names the
            // common cause without asserting it of this one.
            "This saved game is missing the private rules record for the \
                    resolution it was paused in — this is what a debug export \
                    of the on-screen state looks like."
                .to_string(),
        );
    }
    reject_unrecorded_graveyard_replacement(value)?;
    let object = value.as_object_mut().expect("checked raw object");
    let unversioned_stack_has_delivery_owner = object
        .get("resolution_stack")
        .map(has_draw_sequence_delivery_owner)
        .transpose()?
        .unwrap_or(false);
    let unversioned_stack_has_resolved_change_zone_members = object
        .get("resolution_stack")
        .map(carries_resolved_change_zone_members)
        .transpose()?
        .unwrap_or(false);
    let unversioned_random_result_context_version = object
        .get("resolution_stack")
        .map(random_result_context_version)
        .transpose()?
        .flatten();
    if crate::types::game_state::contains_ambiguous_serialized_exploited_trigger_definition(value) {
        return Err(
            "RESTORE_INCOMPATIBLE_EXPLOITED_TRIGGER: unversioned raw resolution state contains an Exploited trigger with ambiguous role layout; restore a versioned save"
                .to_string(),
        );
    }
    let object = value
        .as_object_mut()
        .expect("the checked raw resolution state remains an object");
    match object.remove("resolution_stack") {
        Some(frames) => {
            object.insert("resolution_frames".to_string(), frames);
            // A ChangeZone member record is written only by the v7 carrier, so
            // it dates the payload exactly as `delivery_owner` dates v4. A
            // stack written that late also carries `delivery_owner` on every
            // draw frame, which v7 validation still requires. Random-result
            // frames date the payload by evidence; see
            // `random_result_context_version`.
            let declared_version = if let Some(version) = unversioned_random_result_context_version
            {
                version
            } else if unversioned_stack_has_resolved_change_zone_members {
                LEGACY_COIN_FLIP_KIND_RESOLUTION_STATE_WIRE_VERSION
            } else if unversioned_stack_has_delivery_owner {
                LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION
            } else {
                LEGACY_RESULT_OWNERSHIP_RESOLUTION_STATE_WIRE_VERSION
            };
            object.insert(
                "resolution_state_version".to_string(),
                Value::from(declared_version),
            );
        }
        None => {
            object.insert(
                "resolution_state_version".to_string(),
                Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION),
            );
        }
    }
    Ok(())
}

/// Refuses a client projection at any persistence ingress, including a
/// versioned/trusted envelope. Transport decoding intentionally does not call
/// this helper because redacted client state is valid on the wire.
pub(crate) fn reject_wire_projection_marker(value: &Value) -> Result<(), String> {
    if value
        .as_object()
        .is_some_and(|object| object.contains_key("wire_projection"))
    {
        return Err(
            "This saved game is missing the private rules record for the resolution it was paused in — this is what a debug export of the on-screen state looks like."
                .to_string(),
        );
    }
    Ok(())
}

/// V1 suspension carriers that may retain an active `GameEvent::ZoneChanged`.
/// Both provenance materialization and occurrence-key reconciliation must visit
/// this exact legacy surface before it projects into the typed frame stack.
const LEGACY_LIVE_ZONE_CHANGED_EVENT_ROOTS: &[&str] = &[
    "pending_continuation",
    "pending_choose_zone_trigger_context",
    "pending_optional_trigger_event",
    "pending_change_zone_iteration",
    "pending_batch_deliveries",
    "pending_mill_deliveries",
    "pending_each_player_copy_chosen",
];

/// Versioned wire adapter for full game-state persistence and transport.
///
/// This adapter is the persistence seam between v1's legacy-only payloads and
/// typed frames. v1 decoding converts migrated family payloads into the
/// runtime stack; v2-v4 decoding restores those frames directly while retaining
/// legacy slots solely for unmigrated families. The typed-frame versions refuse
/// `CreatureExploited` events that predate authoritative victim records; the
/// version distinguishes frame layouts and cannot safely synthesize event facts.
#[derive(Debug, Clone)]
pub struct ResolutionStateWire {
    state: GameState,
}

#[cfg(test)]
mod replacement_library_placement_versioned_tests {
    use super::*;
    use crate::types::ability::LibraryPosition;
    use crate::types::game_state::replacement_library_placement_wire_tests::{
        assert_placement, change_carriers, nested_states, state_with_pending,
    };
    use crate::types::zones::Zone;

    #[test]
    fn replacement_library_placement_all_supported_versions_preserve_authority() {
        let top = serde_json::to_value(LibraryPosition::Top).unwrap();
        let bottom = serde_json::to_value(LibraryPosition::Bottom).unwrap();
        for state in std::iter::once(state_with_pending()).chain(nested_states()) {
            for version in LEGACY_RESOLUTION_STATE_WIRE_VERSION..=RESOLUTION_STATE_WIRE_VERSION {
                for current in [None, Some(Value::Null), Some(bottom.clone())] {
                    for mirror in [None, Some(Value::Null), Some(top.clone())] {
                        let expected: Option<LibraryPosition> = serde_json::from_value(
                            current
                                .clone()
                                .unwrap_or_else(|| mirror.clone().unwrap_or(Value::Null)),
                        )
                        .unwrap();
                        let mut wire = if version == LEGACY_RESOLUTION_STATE_WIRE_VERSION {
                            serde_json::to_value(&state).unwrap()
                        } else {
                            serde_json::to_value(ResolutionStateWire::from_game_state(
                                state.clone(),
                            ))
                            .unwrap()
                        };
                        wire["resolution_state_version"] = Value::from(version);
                        change_carriers(
                            &mut wire,
                            current.as_ref(),
                            mirror.as_ref(),
                            Zone::Library,
                        );
                        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
                            .unwrap()
                            .into_game_state();
                        assert_placement(&restored, expected);
                        let current_wire = serde_json::to_value(
                            ResolutionStateWire::from_game_state(restored.clone()),
                        )
                        .unwrap();
                        assert_eq!(
                            current_wire["resolution_state_version"],
                            Value::from(RESOLUTION_STATE_WIRE_VERSION)
                        );
                        let again = serde_json::from_value::<ResolutionStateWire>(current_wire)
                            .unwrap()
                            .into_game_state();
                        assert_eq!(restored, again);
                    }
                }
            }
        }
    }

    #[test]
    fn replacement_library_placement_versioned_rejects_invalid_current_and_future_wire() {
        for state in std::iter::once(state_with_pending()).chain(nested_states()) {
            let wire = serde_json::to_value(ResolutionStateWire::from_game_state(state)).unwrap();
            assert!(serde_json::from_value::<ResolutionStateWire>(wire.clone()).is_ok());
            let mut invalid = wire.clone();
            change_carriers(
                &mut invalid,
                Some(&serde_json::json!({"type": "NotAPosition"})),
                Some(&serde_json::json!({"type": "Top"})),
                Zone::Library,
            );
            assert!(serde_json::from_value::<ResolutionStateWire>(invalid).is_err());
            let mut future = wire;
            future["resolution_state_version"] = Value::from(RESOLUTION_STATE_WIRE_VERSION + 1);
            assert!(serde_json::from_value::<ResolutionStateWire>(future).is_err());
        }
    }

    #[test]
    fn replacement_library_placement_keeps_legacy_and_current_parent_frame() {
        for mut state in std::iter::once(state_with_pending()).chain(nested_states()) {
            let spell = crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(3),
                crate::types::player::PlayerId(0),
                "parent spell".into(),
                Zone::Stack,
            );
            let parent = PendingSpellResolution {
                object_id: spell,
                controller: crate::types::player::PlayerId(0),
                casting_variant: crate::types::game_state::CastingVariant::Normal,
                cast_from_zone: None,
                cast_controller: None,
                cast_timing_permission: None,
                spell_targets: Vec::new(),
                actual_mana_spent: 0,
                kickers_paid: Vec::new(),
                additional_cost_payment_count: 0,
                additional_cost_payments: Vec::new(),
                convoked_creatures: Vec::new(),
            };
            let mut legacy = serde_json::to_value(&state).unwrap();
            legacy["pending_spell_resolution"] = serde_json::to_value(&parent).unwrap();
            legacy["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
            state.resolution_stack.push_spell_resolution(parent.clone());
            let current =
                serde_json::to_value(ResolutionStateWire::from_game_state(state)).unwrap();
            for mut wire in [legacy, current] {
                change_carriers(
                    &mut wire,
                    None,
                    Some(&serde_json::json!({"type": "Top"})),
                    Zone::Library,
                );
                let restored = serde_json::from_value::<ResolutionStateWire>(wire)
                    .unwrap()
                    .into_game_state();
                assert_placement(&restored, Some(LibraryPosition::Top));
                assert_eq!(restored.active_spell_resolution(), Some(&parent));
                assert_eq!(restored.resolution_stack.len(), 1);
            }
        }
    }
}

/// Pre-v20 writers published at the mutate offer, before saving the choice.
fn migrate_legacy_merge_reports(value: &mut Value) -> Result<(), String> {
    // Old writers already emitted the ability's terminal event at the offer.
    // Neither their executable payment payloads nor their resolution frames
    // can carry the v20 detached report, even inside a parked cost resume.
    fn has_detached_unless_report(value: &Value) -> bool {
        match value {
            Value::Object(fields) => {
                (fields
                    .get("terminal_report")
                    .is_some_and(|report| !report.is_null())
                    && (fields.contains_key("effect")
                        || fields.contains_key("ability")
                        || fields.contains_key("punishment")))
                    || (fields.get("type").and_then(Value::as_str) == Some("UnlessCompletion")
                        && fields.contains_key("data"))
                    || fields
                        .get("pending_cost_move_resume")
                        .is_some_and(|resume| {
                            resume.get("ChosenDiscardUnlessPayment").is_some()
                                || resume
                                    .get("PlayerScopeUnlessSettlement")
                                    .and_then(|settlement| settlement.get("terminal_report"))
                                    .is_some_and(|report| !report.is_null())
                        })
                    || fields.values().any(has_detached_unless_report)
            }
            Value::Array(values) => values.iter().any(has_detached_unless_report),
            _ => false,
        }
    }
    if has_detached_unless_report(value) {
        return Err("a pre-v20 unless instruction cannot owe a terminal report".into());
    }
    if let Some(frames) = value
        .pointer_mut("/resolution_frames/frames")
        .and_then(Value::as_array_mut)
    {
        for data in frames
            .iter_mut()
            .filter(|frame| frame["type"] == "MutateMerge")
            .filter_map(|frame| frame.get_mut("data")?.as_object_mut())
        {
            if data
                .get("report")
                .is_some_and(|report| report != "Published")
            {
                return Err("a pre-v20 mutate choice cannot owe a terminal report".into());
            }
            data.insert("report".into(), Value::from("Published"));
        }
    }
    Ok(())
}

impl ResolutionStateWire {
    pub fn from_game_state(state: GameState) -> Self {
        Self { state }
    }

    pub fn into_game_state(self) -> GameState {
        self.state
    }

    pub fn game_state(&self) -> &GameState {
        &self.state
    }

    fn to_value(&self) -> Result<Value, String> {
        let frames = canonicalize_legacy_resolution_state(&self.state)?;
        frames
            .validate_at_rest(&self.state.waiting_for)
            .map_err(|error| error.to_string())?;

        let mut value = serde_json::to_value(&self.state).map_err(|error| error.to_string())?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| "GameState must serialize as a JSON object".to_string())?;
        object.remove("resolution_stack");
        remove_resolution_wire_fields(object);
        object.insert(
            "resolution_state_version".to_string(),
            Value::from(RESOLUTION_STATE_WIRE_VERSION),
        );
        object.insert(
            "resolution_frames".to_string(),
            serde_json::to_value(frames).map_err(|error| error.to_string())?,
        );
        Ok(value)
    }

    fn decode_mode_for_version(
        version: u64,
        latest_supported_version: u64,
    ) -> Result<GameStateDecodeMode, String> {
        match version {
            LEGACY_RESOLUTION_STATE_WIRE_VERSION => Ok(GameStateDecodeMode::ResolutionWireV1),
            LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION => {
                Ok(GameStateDecodeMode::ResolutionWireV2)
            }
            LEGACY_RESULT_OWNERSHIP_RESOLUTION_STATE_WIRE_VERSION => {
                Ok(GameStateDecodeMode::ResolutionWireV3)
            }
            LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION
            | 5
            | LEGACY_UNRESOLVED_CHANGE_ZONE_MEMBER_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_COIN_FLIP_KIND_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNINHERITED_FLIP_BRANCH_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNSCOPED_RANDOM_RESULT_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_COMBINED_CHANGE_ZONE_ACTOR_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNCARRIED_WITH_ENTRY_EFFECT_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNSTAGED_COPY_ENTRY_RESOLUTION_STATE_WIRE_VERSION
            | 14
            | LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNRECORDED_DEPARTED_TRIGGER_RESOLUTION_STATE_WIRE_VERSION
            | 17
            | 18
            | LEGACY_PRE_TERMINAL_REPORT_RESOLUTION_STATE_WIRE_VERSION
            | 20
            | LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION
            | 22
            | LEGACY_COORDINATED_REVEAL_RESOLUTION_STATE_WIRE_VERSION
            | 24
            | 25
            | 26
            | LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESOLUTION_STATE_WIRE_VERSION
            | 28
            | LEGACY_SINGLE_FLIP_KEEP_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_TRACKED_SET_PICK_RESOLUTION_STATE_WIRE_VERSION
            | 31
            | LEGACY_SLOT_KEYED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_INDIVIDUAL_BALLOT_RESOLUTION_STATE_WIRE_VERSION
            | LEGACY_UNSCOPED_PHASE_EFFECT_RESOLUTION_STATE_WIRE_VERSION
            | 35
            | LEGACY_SHARED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION
            | RESOLUTION_STATE_WIRE_VERSION
                if version <= latest_supported_version =>
            {
                Ok(GameStateDecodeMode::ResolutionWireV4)
            }
            _ => Err(format!(
                "unsupported resolution_state_version {version}; expected 1..={latest_supported_version}"
            )),
        }
    }

    /// Decodes persisted full-game state at the resolution compatibility boundary.
    ///
    /// Version 1 is read only through the legacy migration path below. Versions
    /// 2 and 3 share the typed-frame reader; versions 4 and later use its common
    /// layout after version-specific preparation, including explicit draw-result
    /// ownership (a version-4 draw frame simply has no dealer). A v2–v6 parked
    /// ChangeZone carrier is migrated or refused by
    /// `migrate_legacy_change_zone_member_entries`; the v1 reader handles its
    /// top-level carrier. Pre-v12 carriers preserve their recorded controller as
    /// the historical actor when `performed_by` is absent. Their family controller,
    /// duration and replacement anchor remain exactly as saved, even when current
    /// rules would attribute that instruction to a different player. Explicit
    /// actors and current carriers retain their independent roles. Admission never
    /// infers authority from a resolving entry, live object or continuation, nor
    /// decides whether begun resolution continues after a player leaves.
    ///
    /// Every version then passes the onset admission (`admit_entry_onset_record`, CR 611.2e): a
    /// payload written before ability onsets were recorded is admitted only when it holds no
    /// ability node of an onset-admitting kind, and is refused with
    /// [`PRE_ENTRY_ONSET_RESTORE_ERROR`] otherwise. It runs after the wire-level legacy refusals
    /// above it and after the provenance migration, so those keep message precedence and the walk
    /// sees the migrated value.
    fn from_value(mut value: Value) -> Result<Self, String> {
        let version = {
            let object = value
                .as_object()
                .ok_or_else(|| "resolution state wire must be a JSON object".to_string())?;
            object
                .get("resolution_state_version")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    "resolution state wire is missing a numeric resolution_state_version"
                        .to_string()
                })?
        };
        // v19 is the first version whose writer records destruction provenance.
        // v18 is main's die-roll-chain version and never recorded it, so a
        // paused graveyard replacement from any earlier writer is ambiguous.
        if (1..=18).contains(&version) {
            reject_unrecorded_graveyard_replacement(&value)?;
        }

        let decode_mode = Self::decode_mode_for_version(version, RESOLUTION_STATE_WIRE_VERSION)?;
        if version <= LEGACY_UNSCOPED_PHASE_EFFECT_RESOLUTION_STATE_WIRE_VERSION {
            crate::types::game_state::migrate_legacy_phase_out_phase_in_scopes(&mut value);
        }
        if version <= LEGACY_PRE_TERMINAL_REPORT_RESOLUTION_STATE_WIRE_VERSION {
            migrate_legacy_merge_reports(&mut value)?;
        }
        migrate_legacy_prospective_entrants(&mut value, version);
        if version != LEGACY_RESOLUTION_STATE_WIRE_VERSION {
            validate_draw_sequence_delivery_owner_fields(&value, version, None)?;
        }
        reject_ambiguous_legacy_paused_draw_result(&value, version)?;
        migrate_legacy_change_zone_member_entries(&mut value, version)?;
        migrate_legacy_change_zone_performers(&mut value, version);
        migrate_legacy_token_batch_applied_sets(&mut value, version);
        migrate_legacy_coin_keep_prompt(&mut value, version)?;
        // `ResolutionStateWire` is a public persistence boundary in its own
        // right. Its historic-shape preparation and raw-state materialization
        // both belong to `GameStateDecode`; no wire branch gets a private
        // `GameState` serde shortcut. Historical externally tagged exploit
        // events are recognized there only to produce the same incompatibility
        // diagnostic; this adapter does not add support for that event codec.
        GameStateDecode::prepare_resolution_wire(&mut value, decode_mode)?;
        if version <= LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION {
            let typed_frame = value
                .get("resolution_frames")
                .map(|frames| serde_json::from_value::<RandomResultBoundaryStack>(frames.clone()))
                .transpose()
                .map_err(|error| error.to_string())?
                .is_some_and(|stack| {
                    stack
                        .frames
                        .iter()
                        .any(|frame| matches!(frame, RandomResultBoundaryFrame::CoinFlip { .. }))
                });
            if typed_frame {
                return Err(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR.to_string());
            }
            // Only active resolution carriers are inspected: an idle card
            // definition containing a coin instruction is not a paused coin.
            // CR 608.2b: a post-coin continuation also needs absence provenance.
            if ["resolution_frames", "resolving_stack_entry"]
                .into_iter()
                .any(|key| {
                    value
                        .get(key)
                        .is_some_and(carries_coin_announcement_binding)
                })
            {
                return Err(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR.to_string());
            }
        }
        let additional_live_event_roots = match decode_mode {
            GameStateDecodeMode::ResolutionWireV1 => LEGACY_LIVE_ZONE_CHANGED_EVENT_ROOTS,
            GameStateDecodeMode::ResolutionWireV2
            | GameStateDecodeMode::ResolutionWireV3
            | GameStateDecodeMode::ResolutionWireV4 => &[],
            GameStateDecodeMode::PersistedRaw
            | GameStateDecodeMode::TrustedEnvelope
            | GameStateDecodeMode::DirectCurrentRaw => {
                return Err("invalid resolution-state wire decode mode".to_string());
            }
        };
        crate::types::game_state::migrate_legacy_zone_change_trigger_provenance(
            &mut value,
            additional_live_event_roots,
        )?;
        admit_entry_onset_record(&mut value)?;

        let decoded = (|| match decode_mode {
            // V1 reader compatibility path: historical keys are consumed here
            // and projected into typed frames before runtime state is restored.
            GameStateDecodeMode::ResolutionWireV1 => {
                // v1 delivery-owner roots: only this reader may name them, so it runs the
                // replacement library-placement migration that associates owners through them.
                crate::types::game_state::migrate_legacy_replacement_library_placement(
                    &mut value,
                    &["pending_batch_deliveries", "pending_change_zone_iteration"],
                )?;
                if value
                    .get("pending_coin_flip")
                    .is_some_and(|frame| !frame.is_null())
                {
                    return Err(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR.to_string());
                }
                // CR 608.2b: a post-coin continuation needs absence provenance;
                // v1 is the only wire that carries these legacy keys.
                if ["pending_continuation", "pending_spell_resolution"]
                    .into_iter()
                    .any(|key| {
                        value
                            .get(key)
                            .is_some_and(carries_coin_announcement_binding)
                    })
                {
                    return Err(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR.to_string());
                }
                // CR 603.6a + CR 614.12: a v1 save paused inside a multi-object
                // ChangeZone wrote bare member ids with carrier-level entry
                // modifications. Migrate (or refuse, when a gate decides the
                // entries) before this arm's validation or the `LegacyChangeZoneWire`
                // decode reads it. Unlike the v2–v6 frame migration, this runs after
                // `prepare_resolution_wire` and the provenance migration. Their
                // whole-value walks reach this carrier, but they only rewrite or
                // refuse shapes a writer never puts in its `remaining` or entry
                // fields, so the migrated result is unchanged.
                // v1 owners never recorded prospective entrants; their missing
                // list keeps its legacy empty meaning.
                for key in [
                    "pending_change_zone_iteration",
                    "pending_batch_deliveries",
                    "pending_mill_deliveries",
                ] {
                    if let Some(owner) = value.get_mut(key) {
                        migrate_legacy_prospective_entrants_owner(owner);
                    }
                }
                if let Some(carrier) = value
                    .get_mut("pending_change_zone_iteration")
                    .filter(|carrier| !carrier.is_null())
                {
                    migrate_legacy_change_zone_carrier(carrier)?;
                    migrate_legacy_change_zone_performer(carrier);
                }
                let legacy_draw_sequence_frames = value
                    .get("draw_sequences")
                    .and_then(|stack| stack.get("frames"))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                validate_draw_sequence_delivery_owner_fields(
                    &value,
                    version,
                    Some(legacy_draw_sequence_frames),
                )?;
                crate::types::game_state::reconcile_persisted_zone_change_occurrences(
                    &mut value,
                    LEGACY_LIVE_ZONE_CHANGED_EVENT_ROOTS,
                )?;
                let object = value
                    .as_object()
                    .expect("the checked resolution state wire remains an object");
                if object.contains_key("resolution_frames") {
                    return Err(
                        "v1 resolution state must not contain resolution_frames".to_string()
                    );
                }
                if object.contains_key("resolution_stack") {
                    return Err("v1 resolution state must not contain resolution_stack".to_string());
                }
                let legacy_ability = LegacyAbilityContinuationWire::from_value(&value)?;
                let legacy_repeat_for = LegacyRepeatForWire::from_value(&value)?;
                let legacy_repeat_until = LegacyRepeatUntilWire::from_value(&value)?;
                let legacy_change_zone = LegacyChangeZoneWire::from_value(&value)?;
                let legacy_batch_delivery = LegacyBatchDeliveryWire::from_value(&value)?;
                let legacy_counter_moves = LegacyCounterMovesWire::from_value(&value)?;
                let legacy_counter_removals = LegacyCounterRemovalsWire::from_value(&value)?;
                let legacy_counter_additions = LegacyCounterAdditionsWire::from_value(&value)?;
                let legacy_copy_token = LegacyCopyTokenWire::from_value(&value)?;
                let legacy_each_player_copy_chosen =
                    LegacyEachPlayerCopyChosenWire::from_value(&value)?;
                let legacy_choose_one_of = LegacyChooseOneOfWire::from_value(&value)?;
                let legacy_vote_ballot = LegacyVoteBallotWire::from_value(&value)?;
                let legacy_per_player_zone_choice =
                    LegacyPerPlayerZoneChoiceWire::from_value(&value)?;
                let legacy_per_category_zone_choice =
                    LegacyPerCategoryZoneChoiceWire::from_value(&value)?;
                let legacy_repeated_optional_payment =
                    LegacyRepeatedOptionalPaymentWire::from_value(&value)?;
                let legacy_optional_effect = LegacyOptionalEffectWire::from_value(&value)?;
                let legacy_coin_flip = LegacyCoinFlipWire::from_value(&value)?;
                let legacy_proliferate = LegacyProliferateWire::from_value(&value)?;
                let legacy_mutate_merge = LegacyMutateMergeWire::from_value(&value)?;
                let legacy_replacement_tails = LegacyReplacementTailsWire::from_value(&value)?;
                let mut legacy_value = value;
                let legacy_object = legacy_value.as_object_mut().expect("checked JSON object");
                legacy_object.remove("pending_continuation");
                legacy_object.remove("search_continuation_attach_host");
                legacy_object.remove("pending_choose_zone_trigger_context");
                legacy_object.remove("pending_repeat_iteration");
                legacy_object.remove("pending_repeat_until");
                legacy_object.remove("pending_change_zone_iteration");
                legacy_object.remove("devour_eligible_snapshot");
                legacy_object.remove("pending_batch_deliveries");
                legacy_object.remove("pending_mill_deliveries");
                legacy_object.remove("pending_counter_moves");
                legacy_object.remove("pending_counter_removals");
                legacy_object.remove("pending_counter_additions");
                legacy_object.remove("pending_copy_token_resolution");
                legacy_object.remove("pending_each_player_copy_chosen");
                legacy_object.remove("pending_choose_one_of");
                legacy_object.remove("pending_vote_ballot_iteration");
                legacy_object.remove("pending_per_player_zone_choice");
                legacy_object.remove("pending_per_category_zone_choice");
                legacy_object.remove("pending_repeated_optional_payment");
                legacy_object.remove("optional_cost_payments_this_resolution");
                legacy_object.remove("pending_optional_effect");
                legacy_object.remove("pending_optional_trigger_event");
                legacy_object.remove("pending_optional_trigger_match_count");
                legacy_object.remove("pending_coin_flip");
                legacy_object.remove("pending_proliferate_actions");
                legacy_object.remove("pending_mutate_merge");
                legacy_object.remove("draw_sequences");
                legacy_object.remove("pending_multi_draw");
                legacy_object.remove("pending_connive_reentry");
                legacy_object.remove("pending_life_total_assignment");
                legacy_object.remove("pending_spell_resolution");
                legacy_object.remove("post_replacement_drains");
                legacy_object.remove("post_replacement_effect");
                legacy_object.remove("post_replacement_resolved_effect");
                legacy_object.remove("post_replacement_continuation");
                legacy_object.remove("post_replacement_source");
                legacy_object.remove("post_replacement_applied");
                legacy_object.remove("post_replacement_event_source");
                legacy_object.remove("post_replacement_event_target");
                let mut legacy = GameStateDecode::materialize_prepared(legacy_value)?;
                if let Some(frame) = legacy_ability.into_frame()? {
                    legacy.push_ability_continuation(frame);
                }
                if let Some(frame) = legacy_repeat_for.into_frame() {
                    legacy.push_repeat_for(frame);
                }
                if let Some(frame) = legacy_repeat_until.into_frame() {
                    legacy.push_repeat_until(frame);
                }
                if let Some(frame) = legacy_change_zone.into_frame() {
                    legacy.push_change_zone_frame(frame);
                }
                if let Some(frame) = legacy_batch_delivery.into_frame() {
                    legacy.push_batch_delivery(frame);
                }
                if let Some(frame) = legacy_counter_moves.into_frame() {
                    legacy.push_counter_moves(frame);
                }
                if let Some(frame) = legacy_counter_removals.into_frame() {
                    legacy.push_counter_removals(frame);
                }
                migrate_legacy_counter_removal_replacement_pause(&mut legacy);
                // A per-player copy walk parks beneath its inner token-copy
                // work, and CopyToken in turn parks beneath an ETB-counter
                // child. Rebuild that exact outer-to-inner order from the v1
                // independent slots before top-only resume dispatch sees it.
                if let Some(frame) = legacy_each_player_copy_chosen.into_frame() {
                    legacy.push_each_player_copy_chosen(frame);
                }
                if let Some(frame) = legacy_copy_token.into_frame() {
                    legacy.push_copy_token(frame);
                }
                if let Some(frame) = legacy_counter_additions.into_frame() {
                    legacy.push_counter_additions(frame);
                }
                if let Some(frame) = legacy_choose_one_of.into_frame() {
                    legacy.push_choose_one_of(frame);
                }
                if let Some(frame) = legacy_vote_ballot.into_frame() {
                    legacy.push_vote_ballot(frame);
                }
                if let Some(frame) = legacy_per_player_zone_choice.into_frame() {
                    legacy.resolution_stack.push_per_player_zone_choice(frame);
                }
                if let Some(frame) = legacy_per_category_zone_choice.into_frame() {
                    legacy.push_per_category_zone_choice(frame);
                }
                if let Some(frame) = legacy_repeated_optional_payment.into_frame() {
                    legacy.push_repeated_optional_payment_frame(frame);
                }
                if let Some(frame) = legacy_optional_effect.into_frame()? {
                    legacy.push_optional_effect_frame(frame);
                }
                if let Some(frame) = legacy_coin_flip.into_frame() {
                    legacy.push_coin_flip_frame(frame);
                }
                if let Some(frame) = legacy_proliferate.into_frame() {
                    legacy.push_proliferate_frame(frame);
                }
                if let Some(mut frame) = legacy_mutate_merge.into_frame() {
                    frame.recover_legacy_pins(&legacy);
                    frame.validate(&legacy)?;
                    if frame.spell_pin.is_some() {
                        legacy.push_mutate_merge_frame(frame);
                    } else {
                        // The historical writer retained no spell identity that
                        // could authorize this already-reported operation.
                        legacy.set_decoded_journaled_prompt(WaitingFor::Priority {
                            player: legacy.active_player,
                        })?;
                    }
                }
                let (tail_frames, next_draw_sequence_frame_id) =
                    legacy_replacement_tails.into_frames()?;
                legacy
                    .resolution_stack
                    .observe_draw_sequence_frame_id(next_draw_sequence_frame_id);
                if let [parent @ ResolutionFrame::PostReplacement(_), child @ ResolutionFrame::MultiDraw(_)] =
                    tail_frames.as_slice()
                {
                    legacy
                        .resolution_stack
                        .install_adjacent_post_replacement_draw(parent.clone(), child.clone())
                        .map_err(|error| error.to_string())?;
                } else {
                    for frame in tail_frames {
                        legacy.resolution_stack.push_inner(frame);
                    }
                }
                normalize_legacy_completed_resolution_carrier(&mut legacy);
                crate::types::game_state::normalize_resolution_cast_offer_allocator(&mut legacy)?;
                crate::types::game_state::normalize_damage_delivery_owners(&mut legacy)?;
                let published = legacy.pending_replacement.is_some()
                    || !matches!(legacy.waiting_for, WaitingFor::Priority { .. });
                legacy
                    .resolution_stack
                    .upgrade_pre_scheduler_staged_owners(published);
                let frames = canonicalize_legacy_resolution_state(&legacy)?;
                frames
                    .validate_at_rest(&legacy.waiting_for)
                    .map_err(|error| error.to_string())?;
                crate::types::game_state::validate_trigger_firing_coherence(&legacy)?;
                crate::types::game_state::validate_owed_spell_final_part_coherence(&legacy)?;
                crate::types::game_state::validate_return_result_occurrence_coherence(&legacy)?;
                #[cfg(debug_assertions)]
                debug_assert_runtime_resolution_invariants(&legacy);
                Ok(Self { state: legacy })
            }
            GameStateDecodeMode::ResolutionWireV2
            | GameStateDecodeMode::ResolutionWireV3
            | GameStateDecodeMode::ResolutionWireV4 => {
                crate::types::game_state::reconcile_persisted_zone_change_occurrences(
                    &mut value,
                    &[],
                )?;
                let object = value
                    .as_object()
                    .expect("the checked resolution state wire remains an object");
                if legacy_resolution_wire_field(object).is_some() {
                    return Err(
                        "typed-frame resolution state must not contain a legacy resolution field"
                            .to_string(),
                    );
                }
                let frames_value = object.get("resolution_frames").ok_or_else(|| {
                    "typed-frame resolution state is missing resolution_frames".to_string()
                })?;
                if has_removed_batched_repeated_optional_payment(frames_value) {
                    return Err(
                        "RESTORE_INCOMPATIBLE_BATCHED_OPTIONAL_PAYMENT: v2 repeated optional-payment snapshot uses removed batched:true flow; restart the game from a current save"
                            .to_string(),
                    );
                }
                let mut frames: ResolutionStack = serde_json::from_value(frames_value.clone())
                    .map_err(|error| error.to_string())?;
                frames.recover_draw_sequence_allocator();
                frames.recover_discard_allocator();
                frames.recover_post_replacement_frame_id_allocator();

                let mut state_value = value;
                let state_object = state_value.as_object_mut().expect("checked JSON object");
                state_object.remove("resolution_state_version");
                state_object.remove("resolution_frames");
                if state_object.remove("resolution_stack").is_some() {
                    return Err(
                        "typed-frame resolution state must not contain runtime resolution_stack"
                            .to_string(),
                    );
                }
                let mut state = GameStateDecode::materialize_prepared(state_value)?;
                if let Some(frame) = frames.active_mutate_merge_mut() {
                    if version <= LEGACY_PRE_TERMINAL_REPORT_RESOLUTION_STATE_WIRE_VERSION {
                        frame.recover_legacy_pins(&state);
                    }
                    frame.validate(&state)?;
                    if frame.report == MergeReport::Published && frame.spell_pin.is_none() {
                        frames
                            .take_active_mutate_merge()
                            .map_err(|error| error.to_string())?;
                        state.set_decoded_journaled_prompt(WaitingFor::Priority {
                            player: state.active_player,
                        })?;
                    }
                }
                frames.upgrade_pre_scheduler_staged_owners(
                    state.pending_replacement.is_some()
                        || !matches!(state.waiting_for, WaitingFor::Priority { .. }),
                );
                frames
                    .validate_at_rest(&state.waiting_for)
                    .map_err(|error| error.to_string())?;
                let projected = project_frames_into_legacy_state(&state, &frames)?;
                let mut projected = projected;
                crate::types::game_state::normalize_resolution_cast_offer_allocator(
                    &mut projected,
                )?;
                crate::types::game_state::normalize_damage_delivery_owners(&mut projected)?;
                let canonical = canonicalize_legacy_resolution_state(&projected)?;
                if canonical != frames {
                    return Err(
                        "typed-frame resolution frames cannot be represented by the legacy runtime slots"
                            .to_string(),
                    );
                }
                crate::types::game_state::validate_trigger_firing_coherence(&projected)?;
                crate::types::game_state::validate_owed_spell_final_part_coherence(&projected)?;
                crate::types::game_state::validate_return_result_occurrence_coherence(&projected)?;
                #[cfg(debug_assertions)]
                debug_assert_runtime_resolution_invariants(&projected);
                Ok(Self { state: projected })
            }
            GameStateDecodeMode::PersistedRaw
            | GameStateDecodeMode::TrustedEnvelope
            | GameStateDecodeMode::DirectCurrentRaw => {
                Err("invalid resolution-state wire decode mode".to_string())
            }
        })();
        decoded
            .and_then(|mut wire: Self| {
                let terminal = wire.state.game_end.is_some()
                    || wire.state.match_phase != crate::types::match_config::MatchPhase::InGame
                    || matches!(
                        wire.state.waiting_for,
                        crate::types::game_state::WaitingFor::GameOver { .. }
                    );
                if version <= LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION && !terminal {
                    crate::game::turns::restore_legacy_cleanup_choices(&mut wire.state)?;
                }
                if version <= LEGACY_COORDINATED_REVEAL_RESOLUTION_STATE_WIRE_VERSION && !terminal {
                    migrate_legacy_coordinated_reveal(&mut wire.state)?;
                }
                if version <= LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESOLUTION_STATE_WIRE_VERSION
                    && !terminal
                {
                    refuse_legacy_unstaged_battlefield_batches(&wire.state)?;
                }
                if version <= LEGACY_TRACKED_SET_PICK_RESOLUTION_STATE_WIRE_VERSION && !terminal {
                    refuse_legacy_tracked_set_pick(&wire.state)?;
                    refuse_legacy_tracked_set_return(&wire.state)?;
                }
                if version <= LEGACY_SLOT_KEYED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION
                    && !terminal
                {
                    refuse_legacy_slot_keyed_activated_resolution_counts(&wire.state)?;
                }
                if version <= LEGACY_SHARED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION {
                    migrate_shared_resolution_counts(&mut wire.state, terminal)?;
                }
                if version <= LEGACY_UNRECORDED_DEPARTED_TRIGGER_RESOLUTION_STATE_WIRE_VERSION
                    && !terminal
                {
                    wire.state
                        .refuse_unproven_legacy_targeting_events(
                            crate::types::game_state::DepartureHistory::Partial,
                        )
                        .map_err(|error| error.to_string())?;
                }
                crate::game::turns::validate_cleanup_prompt(&wire.state)?;
                if version > LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION
                    || wire.state.pending_cleanup_discards.is_some()
                {
                    crate::game::turns::validate_cleanup_ownership(&wire.state)?;
                }
                crate::types::game_state::normalize_stale_kicker_stamps(&mut wire.state);
                crate::types::game_state::validate_restored_event_context_pins(&wire.state)?;
                Ok(wire)
            })
            .map_err(|error: String| {
                if version <= LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION
                    && error.contains("INVALID_COIN_BRANCH_BINDINGS:")
                {
                    LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR.to_string()
                } else {
                    error
                }
            })
    }
}

const LEGACY_COORDINATED_REVEAL_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_COORDINATED_REVEAL: This saved game paused during a two-player reveal and does not identify both revealed cards. The remaining life loss cannot be determined.";

const LEGACY_TRACKED_SET_PICK_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_TRACKED_SET_PICK: This saved game was paused while choosing one card for an effect that moves all of those cards together, and it was made by an earlier version of the game that asked for only one of them. It cannot be continued as the card requires. Load a save from before that spell or ability resolved or start a new game.";

/// CR 608.2c + CR 400.7j: an older writer's one-card pick over the resolution's own tracked set cannot resume as the move of every member the card requires.
fn refuse_legacy_tracked_set_pick(state: &GameState) -> Result<(), String> {
    let crate::types::game_state::WaitingFor::EffectZoneChoice {
        effect_kind: EffectKind::ChangeZone,
        is_cost_payment: false,
        cards,
        ..
    } = &state.waiting_for
    else {
        return Ok(());
    };
    let picks_from_chain_set = state
        .chain_tracked_set_id
        .and_then(|set| state.tracked_object_sets.get(&set))
        .is_some_and(|members| cards.iter().all(|card| members.contains(card)));
    if picks_from_chain_set {
        return Err(LEGACY_TRACKED_SET_PICK_RESTORE_ERROR.to_string());
    }
    Ok(())
}

const LEGACY_TRACKED_SET_RETURN_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_TRACKED_SET_RETURN: This saved game was made by an earlier version of the game while a spell or ability was still going to move a group of cards. That version could include a card whose earlier return was replaced (for example, a card exiled instead of entering), so that card could come back when it should not. Load a save from before that spell or ability resolved or start a new game.";

/// CR 614.6 + CR 406.7: an older writer kept a member whose return was replaced among "those cards", so a pending read of that set could return it.
/// A pending return can sit in any ability carrier, so this reads them all through [`GameState::for_each_loop_ability_carrier`].
fn refuse_legacy_tracked_set_return(state: &GameState) -> Result<(), String> {
    let holds_members = |set: TrackedSetId| {
        state
            .tracked_object_sets
            .get(&set)
            .is_some_and(|members| !members.is_empty())
    };
    let paused_return = state.chain_tracked_set_id.is_some_and(holds_members)
        && state
            .resolution_stack
            .ability_continuations()
            .any(|pending| {
                pending
                    .chain
                    .context
                    .pending_forwarded_zone_result
                    .is_some()
            });
    let mut pending_return = false;
    state.for_each_loop_ability_carrier(&mut |_, ability| {
        pending_return |= ability
            .effect
            .zone_move_tracked_set_id()
            .is_some_and(holds_members);
    });
    if paused_return || pending_return {
        return Err(LEGACY_TRACKED_SET_RETURN_RESTORE_ERROR.to_string());
    }
    Ok(())
}

const LEGACY_SHARED_RESOLUTION_COUNT_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_SHARED_RESOLUTION_COUNT: This saved game was made by an earlier version, which kept one count for a permanent that left and came back. The save does not show how many times its ability resolved before and after it left this turn, so an ability that counts its resolutions would count wrongly. Load a save from before it left or start a new game.";

/// CR 400.7 + CR 113.7a: each resolution belongs to the source that put the
/// ability on the stack, even when it left before the ability resolved.
fn migrate_shared_resolution_counts(state: &mut GameState, terminal: bool) -> Result<(), String> {
    use crate::analysis::resource::{pending_resolution_count_limit, ResolutionCountLimits};
    use crate::game::restrictions::{resolution_identity, resolution_tally_for_source};
    use crate::types::game_state::AbilityResolutionKey;
    use crate::types::resolved_commands::{
        ResolvedLedgerEdit, ResolvedPromptTransition, ResolvedRulesCommand, ResolvedTallyChange,
    };

    if state.ability_resolutions_this_turn.is_empty() {
        return Ok(());
    }
    let mut departed = state.departed_ability_resolutions_this_turn.clone();
    let mut pending = HashSet::new();
    state.for_each_resolution_count_reader(state, |source, ability| {
        if let Some(ResolvedTurnTally::AbilityResolved {
            key,
            departed_incarnation,
        }) = resolution_tally_for_source(state, source, ability)
        {
            if terminal {
                if let (Some(epoch), Some(&count)) = (
                    departed_incarnation,
                    state.ability_resolutions_this_turn.get(&key),
                ) {
                    departed.insert((key, epoch), count);
                }
            } else if pending_resolution_count_limit(ability).is_some() {
                pending.insert(key);
            }
        }
    });
    if terminal {
        state.departed_ability_resolutions_this_turn = departed;
        return Ok(());
    }

    let journal = &state.resolved_rules_journal;
    let mut owners = HashMap::new();
    // A shortcut can retire recorded commands, leaving gaps in the ordinals.
    if journal.entries().len() as u64 == journal.next_command_ordinal().0 {
        let mut last = None;
        for record in journal.entries() {
            let command = match &record.command {
                None => continue,
                Some(ResolvedRulesCommand::PromptTransition(prompt))
                    if matches!(
                        prompt.transition,
                        ResolvedPromptTransition::TopLevelResolutionBegins
                            | ResolvedPromptTransition::EffectAmounts {
                                expected_old: (None, None),
                                resulting: (Some(_), None),
                            }
                    ) =>
                {
                    continue
                }
                Some(ResolvedRulesCommand::StackRemoval(removal)) => {
                    last = removal.entry.ability().and_then(|ability| {
                        let source = ability.source_id;
                        let (key, epoch) = resolution_identity(source, ability)?;
                        let slot = AbilityResolutionKey::Indexed {
                            source,
                            ability_index: ability.ability_index?,
                        };
                        Some(((key, epoch?), slot))
                    });
                    continue;
                }
                Some(command) => command,
            };
            // CR 605.4a: a later mana trigger resolves without a stack removal.
            let candidate = last.take();
            let ResolvedRulesCommand::LedgerEdit(ledger) = command else {
                continue;
            };
            let ResolvedLedgerEdit::TurnTally {
                tally: ResolvedTurnTally::AbilityResolved { key, .. },
                change: ResolvedTallyChange::Increase,
                by,
                ..
            } = &ledger.edit
            else {
                continue;
            };
            // Older writers charged activations to their slot. An unknown
            // owner or excess edit invalidates the whole saved key.
            let split = owners.entry(key).or_insert_with(|| {
                state
                    .ability_resolutions_this_turn
                    .get(key)
                    .map(|&n| (n, HashMap::new()))
            });
            *split = split.take().and_then(|(remaining, mut counts)| {
                let (owner, _) = candidate.filter(|((id, _), slot)| key == id || key == slot)?;
                let remaining = remaining.checked_sub(*by)?;
                *counts.entry(owner).or_insert(0u32) += by;
                Some((remaining, counts))
            });
        }
    }

    // A slot and an identity can both contribute to the same count.
    let mut live = im::HashMap::new();
    let limits = ResolutionCountLimits::new(state);
    for (key, &count) in &state.ability_resolutions_this_turn {
        if let Some((0, split)) = owners.remove(key).flatten() {
            for ((id, epoch), n) in split {
                let total = if state
                    .objects
                    .get(&id.source())
                    .is_some_and(|obj| obj.incarnation == epoch)
                {
                    live.entry(id).or_insert(0u32)
                } else {
                    departed.entry((id, epoch)).or_default()
                };
                *total = total.saturating_add(n);
            }
        } else if count != 0
            && state.zone_changes_this_turn.iter().any(|row| {
                row.object_id == key.source()
                    && row.from_zone.is_some_and(|zone| {
                        // CR 707.5: entering as a copy can replace the ability in this slot.
                        zone == Zone::Battlefield
                            || state
                                .objects
                                .get(&row.object_id)
                                .is_some_and(|obj| obj.name != row.name)
                    })
            })
        {
            if limits.get(key).is_some() || pending.contains(key) {
                return Err(LEGACY_SHARED_RESOLUTION_COUNT_RESTORE_ERROR.to_string());
            }
        } else {
            let total = live.entry(key.clone()).or_default();
            *total = count.saturating_add(*total);
        }
    }
    state.ability_resolutions_this_turn = live;
    state.departed_ability_resolutions_this_turn = departed;
    Ok(())
}

const LEGACY_SLOT_KEYED_RESOLUTION_COUNT_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_SLOT_KEYED_RESOLUTION_COUNT: This saved game was made by an earlier version, which counted an activated ability's resolutions this turn in a form this version cannot attribute to that ability. An ability that counts how many times it has resolved this turn would count wrongly.";

/// CR 611.3b: refuse an older writer's slot-keyed count while the saved game stores, anywhere, an activated ability that reads its own resolution count, since an effect hides that ability only until the effect ends.
fn refuse_legacy_slot_keyed_activated_resolution_counts(state: &GameState) -> Result<(), String> {
    use crate::types::game_state::AbilityResolutionKey;

    // A `Resolved` reader serializes without `tally`, on a sub-ability below the root that carries `"kind": "Activated"`.
    fn holds_activated_reader(value: &Value, in_activated: bool) -> bool {
        match value {
            Value::Object(fields) => {
                let in_activated =
                    in_activated || fields.get("kind").and_then(Value::as_str) == Some("Activated");
                (in_activated
                    && fields.get("type").and_then(Value::as_str)
                        == Some("AbilityUseCountThisTurn")
                    && fields.get("tally").and_then(Value::as_str) != Some("Activated"))
                    || fields
                        .values()
                        .any(|field| holds_activated_reader(field, in_activated))
            }
            Value::Array(items) => items
                .iter()
                .any(|item| holds_activated_reader(item, in_activated)),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
        }
    }

    let slot_keyed = state
        .ability_resolutions_this_turn
        .keys()
        .any(|key| match key {
            AbilityResolutionKey::Activated(_) => false,
            AbilityResolutionKey::Indexed { .. } => true,
        });
    if slot_keyed {
        let saved = serde_json::to_value(state).map_err(|error| error.to_string())?;
        if holds_activated_reader(&saved, false) {
            return Err(LEGACY_SLOT_KEYED_RESOLUTION_COUNT_RESTORE_ERROR.to_string());
        }
    }
    Ok(())
}

const LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESTORE_ERROR: &str = "RESTORE_INCOMPATIBLE_BATTLEFIELD_BATCH: This saved game paused while several cards were entering the battlefield at the same time, and an earlier version decided their entries one card at a time. The board and life totals those entries must be decided against cannot be recovered from this save.";

/// CR 614.12 + CR 614.12a + CR 110.1: refuse an older writer's paused
/// unstaged battlefield batch whose remaining entries cannot be decided
/// correctly from the save.
///
/// Writers up to `LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESOLUTION_STATE_WIRE_VERSION`
/// delivered such a batch one member at a time: each later member's entry
/// replacements were checked after the earlier members had entered, after
/// their life payments (Breeding Pool) and after their post-entry effects
/// (Land Equilibrium's sacrifice). The save records neither the board nor the
/// life totals from before the cards entered together. A remaining member
/// would be decided wrongly by a replacement that
/// [`may_misdecide_legacy_entry`] names, and a member that needs the pre-entry
/// board (Devour, counts of other permanents, Clone) cannot get it when the
/// save captured none. Such a save is refused at load.
///
/// Every other pause resumes unchanged: a lone entrant, a batch whose
/// entrants have all been delivered, or remaining entrants that no such
/// replacement reaches and whose pre-entry board the save already carries (a
/// Devour cohort). Staged batches decide every member before delivery and are
/// not refused; one from an older writer carries no pre-choice life totals, so
/// its remaining conditions read current life, as that writer did.
fn refuse_legacy_unstaged_battlefield_batches(state: &GameState) -> Result<(), String> {
    for frame in state.resolution_stack.frames.iter() {
        let ResolutionFrame::BatchDelivery(batch) = frame else {
            continue;
        };
        if batch.staged.is_some() {
            continue;
        }
        let mut entered: HashSet<ObjectId> = batch
            .logical_zone_change_group
            .all_origin_occurrences
            .iter()
            .map(|occurrence| &occurrence.event)
            .chain(
                batch
                    .paused_current
                    .iter()
                    .flat_map(|paused| paused.delivery_events.iter()),
            )
            .filter_map(|event| match *event {
                GameEvent::ZoneChanged {
                    object_id,
                    from,
                    to: Zone::Battlefield,
                    ..
                } if from != Some(Zone::Battlefield) => Some(object_id),
                _ => None,
            })
            .collect();
        let paused_entrant = batch
            .paused_current
            .as_ref()
            .filter(|paused| {
                paused.terminal_completion.is_none()
                    && matches!(
                        paused.expected_event,
                        ProposedEvent::ZoneChange {
                            to: Zone::Battlefield,
                            ..
                        }
                    )
            })
            .map(|paused| paused.member.object_id);
        if let Some(paused) = paused_entrant {
            entered.remove(&paused);
        }
        let suffix_entrants: Vec<ObjectId> = if batch.requests.is_empty() {
            if batch.destination == Zone::Battlefield {
                batch.remaining.clone()
            } else {
                Vec::new()
            }
        } else {
            batch
                .requests
                .iter()
                .filter(|request| request.destination == Zone::Battlefield)
                .map(|request| request.object_id)
                .collect()
        };
        let undelivered: Vec<ObjectId> =
            paused_entrant.into_iter().chain(suffix_entrants).collect();
        if undelivered.is_empty() || entered.len() + undelivered.len() < 2 {
            continue;
        }
        let co_entrants: HashSet<ObjectId> = entered.iter().chain(&undelivered).copied().collect();
        let co_entrant_decides = co_entrants
            .iter()
            .filter_map(|id| state.objects.get(id))
            .flat_map(|object| object.replacement_definitions.iter_all())
            .any(|def| may_misdecide_legacy_entry(def, LegacyEntrySource::CoEntrant));
        // Every store the replacement lookup reads an entry replacement from:
        // functioning object definitions (battlefield permanents, emblems) and
        // the floating ones a spell or ability installed.
        let resident_decides = crate::game::functioning_abilities::active_replacements(state)
            .filter(|(_, source, def)| {
                crate::game::functioning_abilities::replacement_functions_in_zone(source, def)
            })
            .map(|(_, _, def)| def)
            .chain(crate::game::replacement::live_floating_replacements(state).map(|(_, def)| def))
            .any(|def| may_misdecide_legacy_entry(def, LegacyEntrySource::Resident));
        // CR 614.12 + CR 614.13a: a remaining member that reads the pre-entry
        // board, from a save that never captured it.
        let missing_pre_entry_board = batch.pre_entry_battlefield.is_none()
            && undelivered.iter().any(|id| {
                crate::game::engine_replacement::object_needs_pre_entry_battlefield(state, *id)
            });
        if co_entrant_decides || resident_decides || missing_pre_entry_board {
            return Err(LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESTORE_ERROR.to_string());
        }
    }
    Ok(())
}

/// Where a replacement that could modify a legacy batch's entry comes from.
#[derive(Clone, Copy)]
enum LegacyEntrySource {
    /// A card entering in the batch itself.
    CoEntrant,
    /// A permanent, emblem or floating effect that already existed.
    Resident,
}

/// CR 614.12: whether delivering a legacy batch one member at a time could let
/// `def` decide a remaining member's entry differently from deciding all of
/// them together.
///
/// A co-entrant's replacement for other objects must not reach them at all, and
/// its own condition would see the members delivered before it. An existing
/// source's replacement reaches the members either way, so it matters only when
/// it reads the game state (a condition, or a counter count: Land Equilibrium,
/// Gev, Scaled Scorch). Its self-replacement reaches no member.
fn may_misdecide_legacy_entry(
    def: &crate::types::ability::ReplacementDefinition,
    source: LegacyEntrySource,
) -> bool {
    use crate::types::replacements::ReplacementEvent;
    if !matches!(
        def.event,
        ReplacementEvent::Moved | ReplacementEvent::ChangeZone
    ) || def
        .destination_zone
        .is_some_and(|zone| zone != Zone::Battlefield)
    {
        return false;
    }
    let self_only = def.valid_card == Some(crate::types::ability::TargetFilter::SelfRef);
    match source {
        LegacyEntrySource::CoEntrant => !self_only || def.condition.is_some(),
        LegacyEntrySource::Resident => {
            !self_only
                && (def.condition.is_some()
                    || crate::game::engine_replacement::replacement_puts_dynamic_counters(def))
        }
    }
}

fn legacy_reveal_readers(
    stack: &mut ResolutionStack,
) -> impl Iterator<Item = &mut ResolvedAbility> {
    stack.frames.iter_mut().filter_map(|frame| {
        let ResolutionFrame::AbilityContinuation(frame) = frame else {
            return None;
        };
        let mut node = frame.pending.chain.as_mut();
        loop {
            // The released fan-out appends a narrowed LoseLife -> ChangeZone
            // tail to this frame. An unstarted reveal will bind its own readers.
            if matches!(node.effect, Effect::RevealTop { .. }) {
                return None;
            }
            if node.context.revealed_cards_by_player.is_none()
                && matches!(
                    node.effect,
                    Effect::LoseLife {
                        amount: QuantityExpr::Ref {
                            qty: QuantityRef::ObjectManaValue {
                                scope: ObjectScope::OtherRevealedCard,
                            }
                        },
                        ..
                    }
                )
            {
                return Some(node);
            }
            node = node.sub_ability.as_deref_mut()?;
        }
    })
}

/// CR 608.2c + CR 701.20b: recover a released reveal reader only while the
/// exact first move is still parked and both revealed cards are still the tops
/// of their owners' libraries, in the original APNAP order (CR 101.4 + CR 108.3).
/// The pending move and queued reader independently identify the two cards.
/// The global reveal list alone has no such provenance.
fn migrate_legacy_coordinated_reveal(state: &mut GameState) -> Result<(), String> {
    if legacy_reveal_readers(&mut state.resolution_stack).count() == 0 {
        return Ok(());
    }

    let binding = (|| {
        let pending = state.pending_replacement.as_ref()?;
        let ProposedEvent::ZoneChange {
            object_id,
            from: Zone::Library,
            to: Zone::Hand,
            cause: Some(source),
            ..
        } = &pending.proposed
        else {
            return None;
        };
        let [first, second] = state.last_revealed_ids.as_slice() else {
            return None;
        };
        let other_id = if first == object_id {
            second
        } else if second == object_id {
            first
        } else {
            return None;
        };
        let first = state.objects.get(object_id)?;
        let second = state.objects.get(other_id)?;
        let owners_in_order = crate::game::players::apnap_order(state)
            .into_iter()
            .filter(|owner| [first.owner, second.owner].contains(owner));
        if !owners_in_order.eq([first.owner, second.owner])
            || [first, second].into_iter().any(|card| {
                card.zone != Zone::Library || state.library_of(card.owner).front() != Some(&card.id)
            })
        {
            return None;
        }
        let cards = [first, second]
            .into_iter()
            .map(|card| {
                let snapshot =
                    CostPaidObjectSnapshot::capture(card, card.snapshot_public_characteristics());
                (card.owner, Some(snapshot))
            })
            .collect();
        Some((
            *source,
            second.owner,
            *other_id,
            second.incarnation,
            RevealedCardsByPlayer { cards },
        ))
    })();

    let refusal = || LEGACY_COORDINATED_REVEAL_RESTORE_ERROR.to_string();
    let (source, player, card, incarnation, cards) = binding.ok_or_else(refusal)?;
    let mut readers = legacy_reveal_readers(&mut state.resolution_stack);
    let reader = readers.next().ok_or_else(refusal)?;
    if readers.next().is_some()
        || reader.source_id != source
        || reader.targets != [TargetRef::Player(player), TargetRef::Object(card)]
        || reader.scoped_player.is_some_and(|scoped| {
            scoped != player && Some(scoped) != reader.context.trigger_bound_player
        })
        || reader
            .effect_context_object
            .as_ref()
            .is_none_or(|own| own.object_id != card || own.incarnation != incarnation)
    {
        return Err(refusal());
    }
    // The released phase trigger scoped its whole chain to the turn player.
    // The narrowed reader instead belongs to its saved player target.
    reader.scoped_player = Some(player);
    reader.context.trigger_bound_player = None;
    reader.context.revealed_cards_by_player = Some(Box::new(cards));
    Ok(())
}

/// CR 608.1: a spell or ability resolves once all players have passed in
/// succession, and CR 117.3b hands the active player priority again AFTER that
/// resolution — the rules place a priority window on either side of a
/// resolution, not inside one. CR 608.2g closes the one opening: where an
/// effect lets a player cast a spell DURING a resolution, no player receives
/// priority after it is cast. (CR 117.3a grants the active player priority at
/// the beginning of most steps and phases as well, so CR 117.3b is not the only
/// grant. This argument does not need it to be, and must not be rewritten as if
/// it were — that over-claim has been made and corrected here twice.) So a
/// `WaitingFor::Priority` rest with no typed resolution frame has no remaining
/// resolution owner. CR 608.2n: the resolving object leaves the stack as the
/// final part of its own resolution, so a retained carrier at that rest is
/// incidental last-known information, not live work. Historical v1 snapshots
/// could retain a completed stack entry that way until the next resolution, so
/// restore it as the canonical settled state. A newly announced stack object
/// belongs to the next priority window; it cannot keep the prior resolution
/// carrier alive.
///
/// This is intentionally limited to the v1 projection above. Current
/// snapshots must preserve their exact active carrier and are validated rather
/// than normalized during decode.
fn normalize_legacy_completed_resolution_carrier(state: &mut GameState) {
    if matches!(state.waiting_for, WaitingFor::Priority { .. })
        && state.resolution_stack.is_empty()
        && state.pending_resolution_completion.is_none()
    {
        state.resolving_stack_entry = None;
        state.resolving_trigger_firing = None;
        state.resolving_spell_final_part = None;
        state.resolving_stack_object = None;
        state.resolving_stack_outcome = None;
        state.resolving_stack_metadata = None;
        state.resolution_source_relatch = None;
    }
}

/// CR 122.1 + CR 614.1: v1 counter-removal queues removed the current tuple
/// before a replacement choice but did not serialize it separately. Rebuild
/// that unsettled removal from the parked proposed event so its actual result
/// contributes to the resumed queue's `applied_total`. v1 only retained the
/// queue's original requested total and unconsumed tail, so it cannot recover
/// a replacement-modified actual count for a fully settled prefix. Preserve
/// that format's requested-count semantics by seeding the prefix as
/// `total - remaining requested - current requested`; the reconstructed current
/// removal still contributes its measured actual result after it resumes.
fn migrate_legacy_counter_removal_replacement_pause(state: &mut GameState) {
    let Some((object_id, counter_type, count)) =
        state
            .pending_replacement
            .as_ref()
            .and_then(|pending| match &pending.proposed {
                ProposedEvent::RemoveCounter {
                    object_id,
                    counter_type,
                    count,
                    ..
                } => Some((*object_id, counter_type.clone(), *count)),
                ProposedEvent::ZoneChange { .. }
                | ProposedEvent::Damage { .. }
                | ProposedEvent::Draw { .. }
                | ProposedEvent::SearchFound { .. }
                | ProposedEvent::Scry { .. }
                | ProposedEvent::Mill { .. }
                | ProposedEvent::CoinFlip { .. }
                | ProposedEvent::RollDice { .. }
                | ProposedEvent::Explore { .. }
                | ProposedEvent::Connive { .. }
                | ProposedEvent::Proliferate { .. }
                | ProposedEvent::LifeGain { .. }
                | ProposedEvent::LifeLoss { .. }
                | ProposedEvent::AddCounter { .. }
                | ProposedEvent::MoveCounter { .. }
                | ProposedEvent::CreateToken { .. }
                | ProposedEvent::TokenEntry { .. }
                | ProposedEvent::OutsideGameCardEntry { .. }
                | ProposedEvent::Discard { .. }
                | ProposedEvent::Tap { .. }
                | ProposedEvent::Untap { .. }
                | ProposedEvent::TurnFaceUp { .. }
                | ProposedEvent::Destroy { .. }
                | ProposedEvent::Sacrifice { .. }
                | ProposedEvent::BeginTurn { .. }
                | ProposedEvent::BeginPhase { .. }
                | ProposedEvent::ProduceMana { .. }
                | ProposedEvent::EmptyManaPool { .. }
                | ProposedEvent::Planeswalk { .. }
                | ProposedEvent::Attach { .. } => None,
            })
    else {
        return;
    };
    if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
        return;
    }

    let in_flight = crate::game::effects::counters::begin_in_flight_counter_removal(
        state,
        PendingCounterRemoval {
            object_id,
            counter_type,
            count,
        },
    );
    let Some(queue) = state.active_counter_removals_mut() else {
        return;
    };
    if queue.effect_kind != EffectKind::RemoveCounter
        || queue.in_flight.is_some()
        || !queue
            .remaining
            .iter()
            .all(|removal| removal.object_id == object_id)
    {
        return;
    }

    let remaining_requested = queue
        .remaining
        .iter()
        .map(|removal| removal.count)
        .sum::<u32>();
    // v1 removed the current tuple from `remaining` before it surfaced the
    // replacement choice. Its settled prefix has no actual-count record, so
    // retain the legacy requested-count accounting for that unrecoverable
    // prefix while the in-flight tuple below remains actual-count based.
    queue.applied_total = queue
        .total
        .saturating_sub(remaining_requested.saturating_add(count));
    queue.in_flight = Some(in_flight);
}

impl Serialize for ResolutionStateWire {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_value()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ResolutionStateWire {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Self::from_value(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// The one-dialog repeated-payment experiment serialized a `batched` marker
/// inside its frame. It created a reflexive trigger before payment succeeded,
/// so treating such a snapshot as the sequential flow would change game state
/// mid-resolution. Reject only that obsolete persisted frame explicitly.
fn has_removed_batched_repeated_optional_payment(value: &Value) -> bool {
    match value {
        Value::Array(values) => values
            .iter()
            .any(has_removed_batched_repeated_optional_payment),
        Value::Object(values) => {
            values
                .get("type")
                .and_then(Value::as_str)
                .filter(|kind| *kind == "RepeatedOptionalPayment")
                .and_then(|_| values.get("data"))
                .and_then(Value::as_object)
                .and_then(|frame| frame.get("pending"))
                .and_then(Value::as_object)
                .and_then(|pending| pending.get("batched"))
                .and_then(Value::as_bool)
                .is_some_and(|batched| batched)
                || values
                    .values()
                    .any(has_removed_batched_repeated_optional_payment)
        }
        _ => false,
    }
}

/// Checks the Phase-3 runtime invariants after a restore and after every
/// public action. Migrated families are authoritative in `ResolutionStack`;
/// canonicalization combines those with unmigrated legacy families for the
/// typed-frame wire boundary. Valid in-flight trigger occurrences may intentionally be
/// non-serializable and are checked only structurally at this boundary.
#[cfg(debug_assertions)]
pub(crate) fn debug_assert_runtime_resolution_invariants(state: &GameState) {
    let frames = canonicalize_legacy_resolution_state(state)
        .unwrap_or_else(|error| panic!("resolution state must canonicalize: {error}"));
    frames
        .validate_at_rest(&state.waiting_for)
        .unwrap_or_else(|error| panic!("canonical resolution frames must validate: {error}"));
    assert!(
        state.staged_population_parent.is_none(),
        "public-boundary retirement must clear staged_population_parent before validation"
    );
    assert!(
        state.pending_taps_for_mana_overrides.is_empty(),
        "inline-mana override entries must not survive a public boundary"
    );
    assert!(
        state.current_triggered_mana_override.is_none(),
        "the active inline-mana override must not survive a public boundary"
    );
}

/// Reads one v1 sidecar struct from the whole v1 state document, borrowed.
fn read_legacy_sidecar<'de, T: Deserialize<'de>>(value: &'de Value) -> Result<T, String> {
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_legacy_sidecar_read();
    T::deserialize(value).map_err(|error| error.to_string())
}

/// v1-only continuation fields. Runtime state never carries these names after
/// the AbilityContinuation migration; this adapter is the sole reader for
/// historical saves.
#[derive(Deserialize)]
struct LegacyAbilityContinuationWire {
    #[serde(default)]
    pending_continuation: Option<PendingContinuation>,
    #[serde(default)]
    search_continuation_attach_host: Option<crate::game::game_object::AttachTarget>,
    #[serde(default)]
    pending_choose_zone_trigger_context: Option<ResolvingTriggerContext>,
}

impl LegacyAbilityContinuationWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Result<Option<AbilityContinuationFrame>, String> {
        let Some(mut pending) = self.pending_continuation else {
            if self.search_continuation_attach_host.is_some()
                || self.pending_choose_zone_trigger_context.is_some()
            {
                return Err(
                    "legacy ability-continuation sidecar has no continuation owner".to_string(),
                );
            }
            return Ok(None);
        };

        if let Some(host) = self.search_continuation_attach_host {
            match pending.search_attach_host {
                Some(existing) if existing != host => {
                    return Err("legacy ability-continuation attach hosts disagree".to_string());
                }
                Some(_) => {}
                None => pending.search_attach_host = Some(host),
            }
        }

        Ok(Some(AbilityContinuationFrame {
            pending,
            choose_zone_trigger_context: self.pending_choose_zone_trigger_context,
        }))
    }
}

/// v1-only repeat-for field. Runtime state carries it only as a typed frame.
#[derive(Deserialize)]
struct LegacyRepeatForWire {
    #[serde(default)]
    pending_repeat_iteration: Option<PendingRepeatIteration>,
}

/// v1-only repeat-until field. Runtime state carries it only as a typed frame.
#[derive(Deserialize)]
struct LegacyRepeatUntilWire {
    #[serde(default)]
    pending_repeat_until: Option<PendingRepeatUntil>,
}

/// v1-only ChangeZone fields. The complete logical-zone owner and its Devour
/// snapshot migrated together; runtime state never carries either field.
#[derive(Deserialize)]
struct LegacyChangeZoneWire {
    #[serde(default)]
    pending_change_zone_iteration: Option<PendingChangeZoneIteration>,
    #[serde(default)]
    devour_eligible_snapshot: Option<HashSet<ObjectId>>,
}

impl LegacyChangeZoneWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<ChangeZoneFrame> {
        (self.pending_change_zone_iteration.is_some() || self.devour_eligible_snapshot.is_some())
            .then_some(ChangeZoneFrame {
                pending: self.pending_change_zone_iteration,
                devour_eligible_snapshot: self.devour_eligible_snapshot,
                awaiting_batch: None,
            })
    }
}

/// v1-only BatchDelivery field. Runtime state carries the complete logical
/// owner only in its typed frame.
#[derive(Deserialize)]
struct LegacyBatchDeliveryWire {
    #[serde(default, alias = "pending_mill_deliveries")]
    pending_batch_deliveries: Option<PendingBatchDeliveries>,
}

impl LegacyBatchDeliveryWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingBatchDeliveries> {
        self.pending_batch_deliveries
    }
}

/// v1-only CounterMoves field. Runtime state carries the queue only in its
/// typed frame.
#[derive(Deserialize)]
struct LegacyCounterMovesWire {
    #[serde(default)]
    pending_counter_moves: Option<PendingCounterMoveQueue>,
}

impl LegacyCounterMovesWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingCounterMoveQueue> {
        self.pending_counter_moves
    }
}

/// v1-only CounterRemovals field. Runtime state carries the queue only in its
/// typed frame.
#[derive(Deserialize)]
struct LegacyCounterRemovalsWire {
    #[serde(default)]
    pending_counter_removals: Option<PendingCounterRemovalQueue>,
}

impl LegacyCounterRemovalsWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingCounterRemovalQueue> {
        self.pending_counter_removals
    }
}

/// v1-only CounterAdditions field. Runtime state carries the queue only in its
/// typed frame.
#[derive(Deserialize)]
struct LegacyCounterAdditionsWire {
    #[serde(default)]
    pending_counter_additions: Option<PendingCounterAdditionQueue>,
}

impl LegacyCounterAdditionsWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingCounterAdditionQueue> {
        self.pending_counter_additions
    }
}

/// v1-only CopyToken field. Runtime state carries the owner only in its typed
/// frame.
#[derive(Deserialize)]
struct LegacyCopyTokenWire {
    #[serde(default)]
    pending_copy_token_resolution: Option<PendingCopyTokenResolution>,
}

impl LegacyCopyTokenWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingCopyTokenResolution> {
        self.pending_copy_token_resolution
    }
}

/// v1-only EachPlayerCopyChosen field. Runtime state carries the owner only
/// in its typed frame.
#[derive(Deserialize)]
struct LegacyEachPlayerCopyChosenWire {
    #[serde(default)]
    pending_each_player_copy_chosen: Option<PendingEachPlayerCopyChosen>,
}

impl LegacyEachPlayerCopyChosenWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingEachPlayerCopyChosen> {
        self.pending_each_player_copy_chosen
    }
}

/// v1-only choose-one-of field. Runtime state carries it only as a typed frame.
#[derive(Deserialize)]
struct LegacyChooseOneOfWire {
    #[serde(default)]
    pending_choose_one_of: Option<PendingChooseOneOf>,
}

/// v1-only vote-ballot field. Runtime state carries it only as a typed frame.
#[derive(Deserialize)]
struct LegacyVoteBallotWire {
    #[serde(default)]
    pending_vote_ballot_iteration: Option<PendingVoteBallotIteration>,
}

/// v1-only per-player zone-choice field. Runtime state carries it only as a typed frame.
#[derive(Deserialize)]
struct LegacyPerPlayerZoneChoiceWire {
    #[serde(default)]
    pending_per_player_zone_choice: Option<PendingPerPlayerZoneChoice>,
}

/// v1-only per-category zone-choice field. Runtime state carries it only as a typed frame.
#[derive(Deserialize)]
struct LegacyPerCategoryZoneChoiceWire {
    #[serde(default)]
    pending_per_category_zone_choice: Option<PendingPerCategoryZoneChoice>,
}

/// v1-only repeated optional-payment authority. Runtime state keeps both the
/// current driver and its resolution-local count in one frame.
#[derive(Deserialize)]
struct LegacyRepeatedOptionalPaymentWire {
    #[serde(default)]
    pending_repeated_optional_payment: Option<Box<PendingRepeatedOptionalPayment>>,
    #[serde(default)]
    optional_cost_payments_this_resolution: u32,
}

/// v1-only coin-flip authority. Runtime state keeps the keep-choice resolver
/// in a typed `CoinFlip` frame.
#[derive(Deserialize)]
struct LegacyCoinFlipWire {
    #[serde(default)]
    pending_coin_flip: Option<PendingCoinFlip>,
}

impl LegacyCoinFlipWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingCoinFlip> {
        self.pending_coin_flip
    }
}

/// v1-only proliferate authority. Runtime state keeps the target-choice
/// continuation in a typed `Proliferate` frame.
#[derive(Deserialize)]
struct LegacyProliferateWire {
    #[serde(default)]
    pending_proliferate_actions: Option<PendingProliferateActions>,
}

impl LegacyProliferateWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingProliferateActions> {
        self.pending_proliferate_actions
    }
}

/// v1-only mutate-merge authority. Runtime state keeps the top/bottom choice
/// continuation in a typed `MutateMerge` frame.
#[derive(Deserialize)]
struct LegacyMutateMergeWire {
    #[serde(default)]
    pending_mutate_merge: Option<LegacyMutateMerge>,
}

#[derive(Deserialize)]
struct LegacyMutateMerge {
    merging_id: ObjectId,
    target_id: ObjectId,
    controller: PlayerId,
}

impl LegacyMutateMergeWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingMutateMerge> {
        self.pending_mutate_merge.map(|old| PendingMutateMerge {
            merging_id: old.merging_id,
            target_id: old.target_id,
            controller: old.controller,
            spell_pin: None,
            host_pin: None,
            report: MergeReport::Published,
        })
    }
}

impl LegacyRepeatedOptionalPaymentWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<RepeatedOptionalPaymentFrame> {
        (self.pending_repeated_optional_payment.is_some()
            || self.optional_cost_payments_this_resolution != 0)
            .then_some(RepeatedOptionalPaymentFrame {
                pending: self.pending_repeated_optional_payment,
                optional_cost_payments_this_resolution: self.optional_cost_payments_this_resolution,
            })
    }
}

/// v1-only optional-effect authority. Runtime state keeps the ability and its
/// trigger event/count context together in an `OptionalEffect` frame.
#[derive(Deserialize)]
struct LegacyOptionalEffectWire {
    #[serde(default)]
    pending_optional_effect: Option<Box<ResolvedAbility>>,
    #[serde(default)]
    pending_optional_trigger_event: Option<GameEvent>,
    #[serde(default)]
    pending_optional_trigger_match_count: Option<u32>,
}

impl LegacyOptionalEffectWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Result<Option<OptionalEffectFrame>, String> {
        let Some(ability) = self.pending_optional_effect else {
            if self.pending_optional_trigger_event.is_some()
                || self.pending_optional_trigger_match_count.is_some()
            {
                return Err(
                    "legacy optional-effect trigger context has no optional-effect owner"
                        .to_string(),
                );
            }
            return Ok(None);
        };
        Ok(Some(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability,
            trigger_event: self.pending_optional_trigger_event,
            // Legacy wire predates the plural batch; empty is the correct default
            // (no in-flight reproduction on a legacy-serialized optional frame).
            trigger_events: Vec::new(),
            trigger_match_count: self.pending_optional_trigger_match_count,
            damage_total: None,
            return_result_occurrence: None,
            // v1 wire predates the replacement-action carrier.
            replacement_action: None,
            // v1 wire predates the mana-ability wait.
            prompt_owner: OptionalEffectPromptOwner::Frame,
        }))
    }
}

impl LegacyPerCategoryZoneChoiceWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingPerCategoryZoneChoice> {
        self.pending_per_category_zone_choice
    }
}

impl LegacyPerPlayerZoneChoiceWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingPerPlayerZoneChoice> {
        self.pending_per_player_zone_choice
    }
}

impl LegacyVoteBallotWire {
    /// CR 800.4g: a ballot without `current_voter` can't be reseated if its
    /// chooser leaves, so a save that still has one open is refused.
    fn from_value(value: &Value) -> Result<Self, String> {
        let wire: Self = read_legacy_sidecar(value)?;
        if wire
            .pending_vote_ballot_iteration
            .as_ref()
            .is_some_and(|ballot| ballot.current_voter.is_none())
        {
            return Err(crate::types::game_state::LEGACY_OPEN_VOTE_ERROR.to_string());
        }
        Ok(wire)
    }

    fn into_frame(self) -> Option<PendingVoteBallotIteration> {
        self.pending_vote_ballot_iteration
    }
}

impl LegacyChooseOneOfWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingChooseOneOf> {
        self.pending_choose_one_of
    }
}

impl LegacyRepeatUntilWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingRepeatUntil> {
        self.pending_repeat_until
    }
}

impl LegacyRepeatForWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frame(self) -> Option<PendingRepeatIteration> {
        self.pending_repeat_iteration
    }
}

/// v1-only replacement-tail fields. The shipped model stored the general drain
/// and draw cursor independently, so this reader is the sole place that
/// reconstructs their proven paused-parent adjacency.
#[derive(Deserialize)]
struct LegacyReplacementTailsWire {
    #[serde(default)]
    draw_sequences: DrawSequenceStack,
    #[serde(default)]
    pending_multi_draw: Option<PendingMultiDraw>,
    #[serde(default)]
    pending_connive_reentry: Option<PendingConniveReentry>,
    #[serde(default)]
    pending_life_total_assignment: Option<PendingLifeTotalAssignment>,
    #[serde(default)]
    pending_spell_resolution: Option<PendingSpellResolution>,
    #[serde(default)]
    post_replacement_drains: PostReplacementDrainStack,
    #[serde(default)]
    post_replacement_effect: Option<Box<AbilityDefinition>>,
    #[serde(default)]
    post_replacement_resolved_effect: Option<Box<ResolvedAbility>>,
    #[serde(default)]
    post_replacement_continuation: Option<crate::types::ability::PostReplacementContinuation>,
    #[serde(default)]
    post_replacement_source: Option<ObjectId>,
    #[serde(default)]
    post_replacement_applied: HashSet<crate::types::proposed_event::AppliedReplacementKey>,
    #[serde(default)]
    post_replacement_event_source: Option<ObjectId>,
    #[serde(default)]
    post_replacement_event_target: Option<TargetRef>,
}

impl LegacyReplacementTailsWire {
    fn from_value(value: &Value) -> Result<Self, String> {
        read_legacy_sidecar(value)
    }

    fn into_frames(mut self) -> Result<(Vec<ResolutionFrame>, u64), String> {
        if self.draw_sequences.is_empty() {
            if let Some(pending) = self.pending_multi_draw.take() {
                let frame_id = self.draw_sequences.push(pending.player, pending.remaining);
                self.draw_sequences
                    .active_if(frame_id)
                    .expect("newly restored v1 draw frame must be active")
                    .accumulated = pending.accumulated;
            }
        }

        let continuation = self
            .post_replacement_continuation
            .take()
            .or_else(|| {
                self.post_replacement_resolved_effect
                    .take()
                    .map(crate::types::ability::PostReplacementContinuation::Resolved)
            })
            .or_else(|| {
                self.post_replacement_effect
                    .take()
                    .map(crate::types::ability::PostReplacementContinuation::Template)
            });
        if self.post_replacement_drains.is_empty() {
            if let Some(continuation) = continuation {
                self.post_replacement_drains.install(
                    PostReplacementDrain {
                        status: DrainStatus::Ready(continuation),
                        source: self.post_replacement_source,
                        applied: self.post_replacement_applied,
                        event_source: self.post_replacement_event_source,
                        event_source_incarnation: None,
                        event_target: self.post_replacement_event_target,
                        // The split-slot wire shape predates the CR 614.1a
                        // substitution amount; no damage substitution existed.
                        event_amount: None,
                        damage_offered: None,
                        // The pre-fold split-slot wire shape predates the
                        // CR 109.5 controller slot; a migrated drain falls back
                        // to the affected object's controller, exactly as it did
                        // before the field existed.
                        controller: None,
                        enclosing_discard_receipt: None,
                        parked_entrants: Vec::new(),
                        interrupted_draw: None,
                    },
                    ResidentDrainPolicy::Replace,
                );
            }
        }

        let next_draw_sequence_frame_id = self.draw_sequences.next_frame_id();
        let pending_connive_reentry = self.pending_connive_reentry.take();
        let pending_life_total_assignment = self.pending_life_total_assignment.take();
        let pending_spell_resolution = self.pending_spell_resolution.take();
        if !self.draw_sequences.is_empty() {
            if pending_life_total_assignment.is_some() || pending_spell_resolution.is_some() {
                return Err(
                    "legacy multi-draw state cannot have an independent life-total assignment or spell-resolution tail"
                        .to_string(),
                );
            }
            let child = ResolutionFrame::MultiDraw(MultiDrawFrame {
                draw_sequences: self.draw_sequences,
                connive_reentry: pending_connive_reentry,
            });
            if self.post_replacement_drains.is_empty() {
                return Ok((vec![child], next_draw_sequence_frame_id));
            }

            let parent = ResolutionFrame::PostReplacement(self.post_replacement_drains);
            let ResolutionFrame::PostReplacement(drains) = &parent else {
                unreachable!("post-replacement conversion built the wrong frame kind")
            };
            if !matches!(
                drains.resident().map(|drain| &drain.status),
                Some(DrainStatus::Paused)
            ) {
                return Err(
                    "RESTORE_INCOMPATIBLE_MULTI_DRAW: legacy post-replacement and multi-draw state is ambiguous without a paused resident drain"
                        .to_string(),
                );
            }
            return Ok((vec![parent, child], next_draw_sequence_frame_id));
        }

        let mut frames = Vec::new();
        if !self.post_replacement_drains.is_empty() {
            frames.push(ResolutionFrame::PostReplacement(
                self.post_replacement_drains,
            ));
        }
        if let Some(pending) = pending_connive_reentry {
            frames.push(ResolutionFrame::ConniveReentry(pending));
        }
        if let Some(pending) = pending_life_total_assignment {
            frames.push(ResolutionFrame::LifeTotalAssignment(pending));
        }
        if let Some(pending) = pending_spell_resolution {
            frames.push(ResolutionFrame::SpellResolution(pending));
        }
        Ok((frames, next_draw_sequence_frame_id))
    }
}

pub(crate) fn canonicalize_legacy_resolution_state(
    state: &GameState,
) -> Result<ResolutionStack, String> {
    if let Some(frame) = state.active_mutate_merge_frame() {
        frame.validate(state)?;
    }
    let mut frames = ResolutionStack {
        last_damage_batch_id: state.resolution_stack.last_damage_batch_id,
        ..Default::default()
    };
    frames
        .restore_next_draw_sequence_frame_id(state.resolution_stack.next_draw_sequence_frame_id());
    frames.restore_next_discard_frame_id(state.resolution_stack.next_discard_frame_id());
    // Threaded for the same reason as the two above: this function is both the
    // WRITER's canonicalization (`ResolutionStateWire::to_value`) and the
    // right-hand side of the typed-frame identity gate, and `ResolutionStack` derives
    // `PartialEq`. Without this, every save in which a post-replacement dispatch
    // ever occurred fails that gate on load.
    frames.restore_last_post_replacement_frame_id(
        state.resolution_stack.last_post_replacement_frame_id(),
    );

    for frame in state.resolution_stack.iter() {
        if !frame.is_runtime_stack_resident() {
            return Err(format!(
                "runtime resolution stack contains unmigrated {:?} frame",
                frame.kind()
            ));
        }
        frames.push_inner(frame.clone());
    }
    Ok(frames)
}

fn project_frames_into_legacy_state(
    state: &GameState,
    frames: &ResolutionStack,
) -> Result<GameState, String> {
    let mut projected = state.clone();
    clear_legacy_resolution_slots(&mut projected);
    projected.resolution_stack.last_damage_batch_id = frames.last_damage_batch_id;
    projected
        .resolution_stack
        .restore_next_draw_sequence_frame_id(frames.next_draw_sequence_frame_id());
    projected
        .resolution_stack
        .restore_next_discard_frame_id(frames.next_discard_frame_id());
    // The left-hand side of the typed-frame identity gate. `state` is materialized from a
    // value with `resolution_frames` removed and `resolution_stack` forbidden,
    // so its allocator is `Default` (0); without this restore the projection's
    // allocator stays 0 while `frames` carries N, and the derived `PartialEq`
    // comparison rejects the payload.
    projected
        .resolution_stack
        .restore_last_post_replacement_frame_id(frames.last_post_replacement_frame_id());
    for frame in frames.iter() {
        match frame {
            ResolutionFrame::UnlessCompletion(report) => {
                projected
                    .resolution_stack
                    .push_inner(ResolutionFrame::UnlessCompletion(report.clone()));
            }
            ResolutionFrame::AbilityContinuation(frame) => {
                projected.push_ability_continuation(frame.clone());
            }
            ResolutionFrame::RepeatFor(pending) => projected.push_repeat_for(pending.clone()),
            ResolutionFrame::RepeatUntil(pending) => projected.push_repeat_until(pending.clone()),
            ResolutionFrame::RepeatedOptionalPayment(frame) => {
                projected.push_repeated_optional_payment_frame(frame.clone());
            }
            ResolutionFrame::ChangeZone(frame) => {
                projected
                    .resolution_stack
                    .push_change_zone((**frame).clone());
            }
            ResolutionFrame::BatchDelivery(pending) => {
                projected
                    .resolution_stack
                    .push_batch_delivery((**pending).clone());
            }
            ResolutionFrame::CounterMoves(pending) => {
                projected
                    .resolution_stack
                    .push_counter_moves(pending.clone());
            }
            ResolutionFrame::CounterRemovals(pending) => {
                projected
                    .resolution_stack
                    .push_counter_removals(pending.clone());
            }
            ResolutionFrame::CounterAdditions(pending) => {
                projected
                    .resolution_stack
                    .push_counter_additions(pending.clone());
            }
            ResolutionFrame::CopyToken(pending) => {
                projected.resolution_stack.push_copy_token(pending.clone());
            }
            ResolutionFrame::DebugCardEntries(pending) => {
                projected
                    .resolution_stack
                    .push_debug_card_entries((**pending).clone());
            }
            ResolutionFrame::EachPlayerCopyChosen(pending) => {
                projected
                    .resolution_stack
                    .push_each_player_copy_chosen(pending.clone());
            }
            ResolutionFrame::ChooseOneOf(pending) => projected.push_choose_one_of(pending.clone()),
            ResolutionFrame::VoteBallot(pending) => projected.push_vote_ballot(pending.clone()),
            ResolutionFrame::PerPlayerZoneChoice(pending) => projected
                .resolution_stack
                .push_per_player_zone_choice(pending.clone()),
            ResolutionFrame::PerCategoryZoneChoice(frame) => {
                projected.push_per_category_zone_choice(frame.pending.clone())
            }
            ResolutionFrame::OptionalEffect(frame) => {
                projected.push_optional_effect_frame(frame.clone());
            }
            ResolutionFrame::CoinFlip(pending) => projected.push_coin_flip_frame(pending.clone()),
            ResolutionFrame::DieRoll(pending) => projected.push_die_roll_frame((**pending).clone()),
            ResolutionFrame::Proliferate(pending) => {
                projected.push_proliferate_frame(pending.clone())
            }
            ResolutionFrame::MutateMerge(pending) => {
                projected.push_mutate_merge_frame(pending.clone())
            }
            ResolutionFrame::CipherEncode(pending) => {
                projected.push_cipher_encode_frame(pending.clone())
            }
            ResolutionFrame::EntryAttackSeat(pending) => projected
                .resolution_stack
                .push_entry_attack_seat(pending.clone()),
            ResolutionFrame::MultiDraw(frame) => {
                projected.resolution_stack.push_multi_draw(frame.clone())
            }
            ResolutionFrame::Discard(frame) => {
                projected.resolution_stack.push_discard((**frame).clone())
            }
            ResolutionFrame::ConniveReentry(pending) => projected
                .resolution_stack
                .push_connive_reentry(pending.clone()),
            ResolutionFrame::LifeTotalAssignment(pending) => projected
                .resolution_stack
                .push_life_total_assignment(pending.clone()),
            ResolutionFrame::SpellResolution(pending) => projected
                .resolution_stack
                .push_spell_resolution(pending.clone()),
            ResolutionFrame::PostReplacement(drains) => {
                projected
                    .resolution_stack
                    .push_post_replacement(drains.clone());
            }
        }
    }
    Ok(projected)
}

fn clear_legacy_resolution_slots(state: &mut GameState) {
    *state.resolution_stack = Default::default();
}

fn legacy_resolution_wire_field(object: &Map<String, Value>) -> Option<&str> {
    legacy_resolution_wire_fields()
        .iter()
        .copied()
        .find(|field| object.contains_key(*field))
}

fn remove_resolution_wire_fields(object: &mut Map<String, Value>) {
    for field in legacy_resolution_wire_fields() {
        object.remove(*field);
    }
}

fn legacy_resolution_wire_fields() -> &'static [&'static str] {
    &[
        "pending_continuation",
        "pending_repeat_iteration",
        "pending_repeat_until",
        "pending_repeated_optional_payment",
        "optional_cost_payments_this_resolution",
        "pending_change_zone_iteration",
        "devour_eligible_snapshot",
        "pending_batch_deliveries",
        "pending_mill_deliveries",
        "pending_counter_moves",
        "pending_counter_removals",
        "pending_counter_additions",
        "pending_copy_token_resolution",
        "pending_each_player_copy_chosen",
        "pending_choose_one_of",
        "pending_vote_ballot_iteration",
        "pending_per_player_zone_choice",
        "pending_per_category_zone_choice",
        "pending_choose_zone_trigger_context",
        "pending_optional_effect",
        "pending_optional_trigger_event",
        "pending_optional_trigger_match_count",
        "pending_coin_flip",
        "pending_proliferate_actions",
        "draw_sequences",
        "pending_multi_draw",
        "pending_connive_reentry",
        "pending_life_total_assignment",
        "pending_spell_resolution",
        "pending_mutate_merge",
        "post_replacement_drains",
        "post_replacement_effect",
        "post_replacement_resolved_effect",
        "post_replacement_continuation",
        "post_replacement_source",
        "post_replacement_applied",
        "post_replacement_event_source",
        "post_replacement_event_target",
    ]
}

/// CR 614.11a + CR 121.6b: whether `parent`'s resident continuation interrupted the
/// sequence `draw` is on, rather than ordering that draw itself.
fn continuation_interrupted_draw(parent: &ResolutionFrame, draw: &MultiDrawFrame) -> bool {
    let ResolutionFrame::PostReplacement(drains) = parent else {
        return false;
    };
    drains
        .resident()
        .and_then(|drain| drain.interrupted_draw)
        .is_some_and(|interrupted| {
            draw.draw_sequences
                .active()
                .is_some_and(|sequence| sequence.frame_id == interrupted)
        })
}

fn validate_shipped_post_replacement_draw_pair(
    parent: &ResolutionFrame,
    child: &ResolutionFrame,
) -> Result<(), ResolutionStackError> {
    let ResolutionFrame::PostReplacement(drains) = parent else {
        return Err(ResolutionStackError::InvalidAdjacentPair(
            "the immediate parent is not a post-replacement frame",
        ));
    };
    let ResolutionFrame::MultiDraw(draw) = child else {
        return Err(ResolutionStackError::InvalidAdjacentPair(
            "the immediate child is not a multi-draw frame",
        ));
    };
    if !matches!(
        drains.resident().map(|drain| &drain.status),
        Some(crate::types::game_state::DrainStatus::Paused)
    ) {
        return Err(ResolutionStackError::InvalidAdjacentPair(
            "the parent has no paused resident drain",
        ));
    }
    if draw.draw_sequences.active().is_none() {
        return Err(ResolutionStackError::InvalidAdjacentPair(
            "the child has no active draw sequence",
        ));
    }
    draw.draw_sequences
        .validate()
        .map_err(|message| ResolutionStackError::InvalidPayload {
            frame: FrameKind::MultiDraw,
            message,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::ability_utils::build_resolved_from_def;
    use crate::game::engine::apply_as_current;
    use crate::game::merge::MergeSide;
    use crate::game::object_reads::Reader;
    use crate::game::scenario::{GameRunner, GameScenario, P0};
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, CardSelectionMode, Chooser, CoinFlipRun, CopyChooseScope,
        Duration, Effect, EffectKind, ForEachCategoryAction, IterationCategory, PerPlayerScope,
        PlayerScope, PostReplacementContinuation, QuantityExpr, RepeatContinuation,
        ReplacementDefinition, SpellContext, TargetFilter, TypedFilter, ZoneOwner,
    };
    use crate::types::actions::GameAction;
    use crate::types::game_state::replacement_library_placement_wire_tests::state_with_pending;
    use crate::types::game_state::{
        CastingVariant, CopyChosenStage, DrainStatus, DrawSequenceOrigin, ExiledStopInput, GameRng,
        GameState, OfferedBatchCustody, PendingBatchDeliveries, PendingChooseOneOf,
        PendingComponentDeliveryParent, PendingCopyTokenResolution, PendingCounterAdditionQueue,
        PendingCounterMoveQueue, PendingCounterRemovalQueue, PendingEachPlayerCopyChosen,
        PendingLifeTotalAssignment, PendingPerCategoryZoneChoice, PendingPerPlayerZoneChoice,
        PendingRepeatIteration, PendingRepeatUntil, PendingSpellResolution,
        PendingVoteBallotIteration, PendingZoneChangeDelivery, PersistedGameState,
        PostReplacementDrain, RandomDraw, RepeatUntilStopWitness, ResidentDrainPolicy, StackEntry,
        StackEntryKind, ZoneDeliveryExileTracking, ZoneMoveCompletion,
    };
    use crate::types::mana::ManaCost;
    use crate::types::phase::Phase;
    use rand::Rng;

    use crate::types::identifiers::{
        CardId, LogicalZoneChangeGroupId, ObjectId, ObjectIncarnationRef,
    };
    use crate::types::player::PlayerId;
    use crate::types::proposed_event::{AppliedReplacementKey, ProposedEvent, ReplacementId};
    use crate::types::replacements::ReplacementEvent;
    use crate::types::zones::{EtbTapState, Zone};
    use std::collections::VecDeque;

    #[test]
    fn live_batch_owners_selects_exactly_the_two_legacy_delivery_roots() {
        let value = Value::Object(
            LEGACY_LIVE_ZONE_CHANGED_EVENT_ROOTS
                .iter()
                .map(|key| ((*key).to_owned(), Value::String((*key).to_owned())))
                .collect(),
        );
        assert_eq!(
            live_batch_owners(&value)
                .map(|owner| owner.as_str().expect("legacy root marker"))
                .collect::<Vec<_>>(),
            ["pending_batch_deliveries", "pending_mill_deliveries"]
        );
    }

    fn state_with_recorded_exploit_event() -> (GameState, GameEvent) {
        let mut state = GameState::new_two_player(42);
        let exploiter = crate::game::zones::create_object(
            &mut state,
            CardId(80),
            PlayerId(0),
            "Exploit source".to_string(),
            Zone::Battlefield,
        );
        let victim = crate::game::zones::create_object(
            &mut state,
            CardId(81),
            PlayerId(0),
            "Exploit victim".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&victim)
            .expect("victim exists")
            .is_token = true;
        let mut departure_events = Vec::new();
        crate::game::zones::move_to_zone(
            &mut state,
            victim,
            Zone::Graveyard,
            &mut departure_events,
        );
        let record = departure_events
            .iter()
            .find_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id, record, ..
                } if *object_id == victim => Some(record.clone()),
                _ => None,
            })
            .expect("the fixture emits an authoritative departure record");
        let exploit = GameEvent::CreatureExploited {
            exploiter,
            exploiter_incarnation: None,
            sacrificed: victim,
            record,
        };
        state.deferred_entry_events = vec![crate::types::game_state::ParkedEntry::pending(
            exploit.clone(),
            None,
        )];
        (state, exploit)
    }

    fn strip_delivery_owner_fields(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("delivery_owner");
                for child in object.values_mut() {
                    strip_delivery_owner_fields(child);
                }
            }
            Value::Array(items) => {
                for item in items {
                    strip_delivery_owner_fields(item);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    fn v1_wire_value(state: GameState) -> Value {
        let mut value = serde_json::to_value(state).expect("state serializes");
        strip_delivery_owner_fields(&mut value);
        let object = value.as_object_mut().expect("state is an object");
        object.remove("resolution_stack");
        object.insert(
            "resolution_state_version".to_string(),
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION),
        );
        value
    }

    fn v2_wire_value(state: GameState) -> Value {
        let mut value = ResolutionStateWire::from_game_state(state)
            .to_value()
            .expect("current wire serializes before fixture downgrade");
        strip_delivery_owner_fields(&mut value);
        value["resolution_state_version"] =
            Value::from(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION);
        value
    }

    #[test]
    fn malformed_unversioned_draw_carrier_preserves_boundary_error() {
        let mut value = serde_json::json!({
            "next_delayed_trigger_token": 0,
            "resolution_stack": {
                "frames": [{"type": "MultiDraw", "data": {"draw_sequences": {"frames": "invalid"}}}]
            }
        });
        let error = declare_raw_resolution_wire(&mut value).unwrap_err();
        assert!(error.contains("typed resolution frame boundary is malformed"));
        assert!(value.get("resolution_state_version").is_none());
    }

    /// CR 616.1g: a binding lands on the resident of the dispatch's own frame,
    /// which is the nested drain that owns the rest of the entry, beside any
    /// binding that drain already holds. A consumed frame binds nothing.
    #[test]
    fn a_bind_lands_on_the_nested_drain_that_owns_the_rest_of_the_entry() {
        let inert = || {
            PostReplacementDrain::ready(PostReplacementContinuation::Template(Box::new(
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::unimplemented("nested", "park-binding fixture"),
                ),
            )))
        };
        let mut state = GameState::new_two_player(42);
        state.install_post_replacement_drain(inert(), ResidentDrainPolicy::Replace);
        let (_, outer) = state
            .begin_post_replacement_dispatch()
            .expect("the outer drain dispatches");
        let nested = PostReplacementDrain {
            status: DrainStatus::Paused,
            ..inert()
        };
        state
            .active_post_replacement_drains_mut()
            .expect("the frame")
            .install(nested, ResidentDrainPolicy::Replace);
        assert!(!state.post_replacement_dispatch_is_resident_top(outer));
        state
            .finish_post_replacement_dispatch(outer)
            .expect("the outer drain retires");

        let first = ObjectIncarnationRef::of(ObjectId(1), 1);
        let second = ObjectIncarnationRef::of(ObjectId(2), 1);
        assert!(state.bind_parked_entrant(outer, first));
        assert!(state.bind_parked_entrant(outer, second));
        assert_eq!(
            state
                .active_post_replacement_drains()
                .and_then(PostReplacementDrainStack::resident)
                .expect("the nested drain")
                .parked_entrants,
            vec![first, second]
        );

        let _ = state
            .resolution_stack
            .take_active_post_replacement()
            .expect("the frame is active");
        assert!(!state.bind_parked_entrant(outer, first));
    }

    #[test]
    fn exploit_victim_record_survives_v1_and_v2_resolution_wires() {
        let (state, expected) = state_with_recorded_exploit_event();
        let wires = [v1_wire_value(state.clone()), v2_wire_value(state)];

        for wire in wires {
            let restored: ResolutionStateWire =
                serde_json::from_value(wire).expect("complete exploit evidence restores");
            assert_eq!(
                restored
                    .game_state()
                    .parked_entry_events()
                    .collect::<Vec<_>>(),
                vec![&expected]
            );
        }
    }

    #[test]
    fn v1_and_v2_resolution_wires_reject_recordless_exploit_events() {
        let (state, _) = state_with_recorded_exploit_event();
        let mut wires = [v1_wire_value(state.clone()), v2_wire_value(state)];

        for wire in &mut wires {
            wire["deferred_entry_events"][0]["event"]["data"]
                .as_object_mut()
                .expect("event data is an object")
                .remove("record");
            let error = serde_json::from_value::<ResolutionStateWire>(wire.clone())
                .expect_err("recordless exploit evidence must refuse the full wire")
                .to_string();
            assert!(
                error.contains(
                    "RESTORE_INCOMPATIBLE_EXPLOIT_EVIDENCE: CreatureExploited snapshot lacks authoritative victim record; restore a save that contains the exploit departure record"
                ),
                "{error}"
            );
            assert!(
                error.contains("$.deferred_entry_events[0].event.data"),
                "{error}"
            );
        }
    }

    #[test]
    fn removed_batched_repeated_payment_snapshot_is_detected() {
        assert!(has_removed_batched_repeated_optional_payment(
            &serde_json::json!([{
                "type": "RepeatedOptionalPayment",
                "data": { "pending": { "batched": true } }
            }])
        ));
        assert!(!has_removed_batched_repeated_optional_payment(
            &serde_json::json!([{
                "type": "RepeatedOptionalPayment",
                "data": { "pending": { "batched": false } }
            }])
        ));
    }

    #[test]
    fn removed_batched_repeated_payment_snapshot_is_refused_as_an_earlier_versions() {
        let state = GameState::new_two_player(80);
        let mut wire = serde_json::to_value(ResolutionStateWire::from_game_state(state)).unwrap();
        wire["resolution_frames"]["frames"] = serde_json::json!([{
            "type": "RepeatedOptionalPayment",
            "data": { "pending": { "batched": true } }
        }]);
        let error = serde_json::from_value::<ResolutionStateWire>(wire)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_BATCHED_OPTIONAL_PAYMENT"),
            "{error}"
        );
    }

    #[test]
    fn v1_restore_clears_completed_carrier_before_a_new_stack_object() {
        let mut state = GameState::new_two_player(81);
        let completed = StackEntry {
            id: ObjectId(81),
            source_id: ObjectId(81),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(81),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        };
        let next = StackEntry {
            id: ObjectId(82),
            source_id: ObjectId(82),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(82),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        };
        state.resolving_stack_entry = Some(completed);
        state.resolving_stack_outcome =
            Some(crate::types::game_state::StackReportDebt::Instructions {
                entry: ObjectId(81),
            });
        state.stack.push_back(next);

        normalize_legacy_completed_resolution_carrier(&mut state);

        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_trigger_firing.is_none());
        assert!(state.resolving_spell_final_part.is_none());
        assert!(state.resolving_stack_outcome.is_none());
        assert!(state.resolving_stack_object.is_none());
        assert!(state.resolution_source_relatch.is_none());
        assert_eq!(state.stack.len(), 1);
    }

    #[test]
    fn v1_settled_priority_clears_report_debt_without_normalizing_current_debt() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::Priority { player: P0 };
        let completed = StackEntry {
            id: ObjectId(81),
            source_id: ObjectId(81),
            controller: P0,
            kind: StackEntryKind::Spell {
                card_id: CardId(81),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        };
        let mut next = completed.clone();
        next.id = ObjectId(82);
        state.stack.push_back(next.clone());
        state.resolving_stack_entry = Some(completed);
        state.resolving_stack_outcome =
            Some(crate::types::game_state::StackReportDebt::Instructions {
                entry: ObjectId(81),
            });
        let current = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
        assert_eq!(
            current["state"]["resolution_state_version"],
            RESOLUTION_STATE_WIRE_VERSION
        );
        assert!(
            serde_json::from_value::<PersistedGameState>(current.clone())
                .map_err(|error| error.to_string())
                .and_then(|saved| saved.into_game_state().map_err(|error| error.to_string()))
                .is_err()
        );
        let mut v1 = current;
        v1["state"]["resolution_state_version"] = Value::from(1);
        v1["state"]
            .as_object_mut()
            .unwrap()
            .remove("resolution_frames");
        assert_eq!(v1["state"]["resolution_state_version"], 1);
        assert_eq!(v1["state"]["resolving_stack_entry"]["id"], 81);
        assert_eq!(
            v1["state"]["resolving_stack_outcome"]["Instructions"]["entry"],
            81
        );
        let restored = serde_json::from_value::<PersistedGameState>(v1.clone())
            .unwrap()
            .into_game_state()
            .unwrap();
        assert!(restored.resolving_stack_entry.is_none());
        assert!(restored.resolving_trigger_firing.is_none());
        assert!(restored.resolving_spell_final_part.is_none());
        assert!(restored.resolving_stack_outcome.is_none());
        assert!(restored.resolving_stack_object.is_none());
        assert!(restored.resolution_source_relatch.is_none());
        assert_eq!(restored.stack.back(), Some(&next));

        v1["state"]["resolving_stack_outcome"] = Value::from("Resolved");
        assert!(serde_json::from_value::<PersistedGameState>(v1)
            .map_err(|error| error.to_string())
            .and_then(|saved| saved.into_game_state().map_err(|error| error.to_string()))
            .is_err());
    }

    fn resolved_draw(source_id: u64) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(source_id),
            PlayerId(0),
        )
    }

    fn resolved_effect(source_id: u64, effect: Effect) -> ResolvedAbility {
        ResolvedAbility::new(effect, Vec::new(), ObjectId(source_id), PlayerId(0))
    }

    fn continuation_frame(source_id: u64) -> ResolutionFrame {
        let state = GameState::new_two_player(source_id);
        ResolutionFrame::AbilityContinuation(AbilityContinuationFrame {
            pending: PendingContinuation::new(Box::new(resolved_draw(source_id)), &state),
            choose_zone_trigger_context: None,
        })
    }

    fn batch_delivery_frame(seed: u64) -> ResolutionFrame {
        let mut state = GameState::new_two_player(seed);
        let mut logical_zone_change_group = state.allocate_logical_zone_change_group(&[]);
        logical_zone_change_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("empty batch group retains its pre-delivery latch");
        ResolutionFrame::BatchDelivery(Box::new(PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        }))
    }

    fn component_batch_pair(
        seed: u64,
    ) -> (
        ResolutionStack,
        crate::types::identifiers::ObjectIncarnationRef,
        ProposedEvent,
    ) {
        let mut state = GameState::new_two_player(seed);
        let object = crate::game::zones::create_object(
            &mut state,
            CardId(seed),
            PlayerId(0),
            "component".to_string(),
            Zone::Battlefield,
        );
        let identity = ObjectIncarnationRef::of(object, state.objects[&object].incarnation);
        let event = ProposedEvent::zone_change(object, Zone::Battlefield, Zone::Library, None);
        let mut parent_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[object], Zone::Library),
        );
        parent_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("parent group latches");
        let parent_group_id = parent_group.logical_group_id;
        let mut child_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[object], Zone::Library),
        );
        child_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("child group latches");
        let batch = |group, paused_current, relation| PendingBatchDeliveries {
            library_reorder: None,
            component_delivery_parent: relation,
            logical_zone_change_group: group,
            paused_current,
            remaining: Vec::new(),
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        };
        let parent = batch(
            parent_group,
            Some(PendingZoneChangeDelivery::new(identity, event.clone())),
            None,
        );
        let child = batch(
            child_group,
            None,
            Some(PendingComponentDeliveryParent {
                parent_group_id,
                member: identity,
                expected_event: event.clone(),
                inherited_arrangements: Vec::new(),
            }),
        );
        let mut stack = ResolutionStack::default();
        stack.push_inner(ResolutionFrame::BatchDelivery(Box::new(parent)));
        stack.push_inner(ResolutionFrame::BatchDelivery(Box::new(child)));
        (stack, identity, event)
    }

    #[test]
    fn nested_component_groups_restore_independent_entry_ordinals() {
        use crate::types::{events::GameEvent, game_state::ZoneChangeRecord};
        let (mut stack, _, _) = component_batch_pair(309);
        let mut child = stack.take_active_batch_delivery().unwrap().unwrap();
        let parent = stack.active_batch_delivery_mut().unwrap();
        let event = |id| GameEvent::ZoneChanged {
            object_id: ObjectId(id),
            from: Some(Zone::Hand),
            to: Zone::Exile,
            record: Box::new(ZoneChangeRecord::test_minimal(
                ObjectId(id),
                Some(Zone::Hand),
                Zone::Exile,
            )),
        };
        parent
            .logical_zone_change_group
            .append_delivery_events(&[event(10)])
            .unwrap();
        child
            .logical_zone_change_group
            .append_delivery_events(&[event(11), event(12)])
            .unwrap();
        stack.push_batch_delivery(child);
        let mut wire = serde_json::to_value(stack).unwrap();
        for frame in wire["frames"].as_array_mut().unwrap() {
            frame["data"]["logical_zone_change_group"]
                .as_object_mut()
                .unwrap()
                .remove("first_unobserved_entry_ordinal")
                .unwrap();
        }
        let mut restored: ResolutionStack = serde_json::from_value(wire).unwrap();
        restored
            .validate(&WaitingFor::Priority {
                player: PlayerId(0),
            })
            .unwrap();
        restored
            .active_batch_delivery_mut()
            .unwrap()
            .logical_zone_change_group
            .append_delivery_events(&[event(13)])
            .unwrap();
        let mut reloaded: ResolutionStack =
            serde_json::from_slice(&serde_json::to_vec(&restored).unwrap()).unwrap();
        let child = reloaded.take_active_batch_delivery().unwrap().unwrap();
        let parent = reloaded.active_batch_delivery().unwrap();
        for (group, floor, retained) in [
            (&parent.logical_zone_change_group, 1, 1),
            (&child.logical_zone_change_group, 2, 3),
        ] {
            assert_eq!(group.first_unobserved_entry_ordinal, floor);
            assert_eq!(group.all_origin_occurrences.len(), retained);
        }
    }

    #[test]
    fn component_delivery_relation_requires_exact_parent_and_member() {
        let waiting = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let (valid, identity, event) = component_batch_pair(310);
        valid
            .validate(&waiting)
            .expect("the exact parent/child relation validates");

        let (mut wrong_event, _, _) = component_batch_pair(311);
        wrong_event
            .active_batch_delivery_mut()
            .expect("child owns the top")
            .component_delivery_parent
            .as_mut()
            .expect("child retains its relation")
            .expected_event = ProposedEvent::zone_change(
            crate::types::identifiers::ObjectId(9_998),
            Zone::Battlefield,
            Zone::Graveyard,
            None,
        );
        assert!(
            wrong_event.validate(&waiting).is_err(),
            "a different expected event does not identify the parent boundary"
        );

        let (mut wrong_incarnation, _, _) = component_batch_pair(312);
        wrong_incarnation
            .active_batch_delivery_mut()
            .expect("child owns the top")
            .component_delivery_parent
            .as_mut()
            .expect("child retains its relation")
            .member = crate::types::identifiers::ObjectIncarnationRef::of(
            identity.object_id,
            identity.incarnation + 1,
        );
        assert!(
            wrong_incarnation.validate(&waiting).is_err(),
            "a same-id new incarnation cannot stand in for the parked member"
        );

        let (mut missing_parent, _, _) = component_batch_pair(314);
        let child = missing_parent
            .take_active_batch_delivery()
            .expect("child owns the top")
            .expect("child frame exists");
        let mut lone_child = ResolutionStack::default();
        lone_child.push_batch_delivery(child);
        assert!(
            lone_child.validate(&waiting).is_err(),
            "a relation without its immediate batch parent is rejected"
        );

        let (mut duplicate_group, _, _) = component_batch_pair(315);
        let owner = duplicate_group
            .batch_delivery_owner_mut(
                duplicate_group
                    .active_batch_delivery()
                    .expect("child owns the top")
                    .component_delivery_parent
                    .as_ref()
                    .expect("child retains its relation")
                    .parent_group_id,
            )
            .expect("the parent is addressable")
            .clone();
        duplicate_group.push_batch_delivery(owner);
        assert!(
            duplicate_group.validate(&waiting).is_err(),
            "one logical component group cannot be installed twice"
        );

        let (mut mismatched_member, _, _) = component_batch_pair(316);
        let parent_group = mismatched_member
            .active_batch_delivery()
            .expect("child owns the top")
            .component_delivery_parent
            .as_ref()
            .expect("child retains its relation")
            .parent_group_id;
        let mismatched_owner = crate::types::identifiers::ObjectIncarnationRef::of(
            event_object_id(&event),
            identity.incarnation + 1,
        );
        mismatched_member
            .batch_delivery_owner_mut(parent_group)
            .expect("the parent is addressable")
            .paused_current = Some(PendingZoneChangeDelivery::new(mismatched_owner, event));
        assert!(
            mismatched_member.validate(&waiting).is_err(),
            "the parent's paused member must be the delegated incarnation"
        );

        fn event_object_id(event: &ProposedEvent) -> crate::types::identifiers::ObjectId {
            match event {
                ProposedEvent::ZoneChange { object_id, .. } => *object_id,
                _ => unreachable!(),
            }
        }
    }

    /// Synthetic stack-corruption fixtures: no printed card supplies an invalid
    /// owner edge. The nearest entry analogue is Genesis Ultimatum delivering
    /// Ascendant Acolyte and Clone; linked departures model a merged commander.
    fn retained_component_fixture(seed: u64) -> (ResolutionStack, RetainedBatchOwner) {
        let (mut stack, _, _) = component_batch_pair(seed);
        let child = stack.take_active_batch_delivery().unwrap().unwrap();
        let group = stack
            .active_batch_delivery()
            .unwrap()
            .logical_zone_change_group
            .logical_group_id;
        let owner = stack.capture_retained_batch_owner(group).unwrap();
        stack.push_batch_delivery(child);
        (stack, owner)
    }

    #[test]
    fn retained_batch_owner_preserves_ordinary_child_order() {
        let mut stack = ResolutionStack::default();
        stack.push_inner(batch_delivery_frame(330));
        let pending = stack.active_batch_delivery().unwrap().clone();
        let group = pending.logical_zone_change_group.logical_group_id;
        stack.batch_delivery_owner_mut(group).unwrap();
        stack.park_batch_owner(pending.clone()).unwrap();
        let owner = stack.capture_retained_batch_owner(group).unwrap();
        stack.push_inner(continuation_frame(331));
        stack.push_inner(continuation_frame(332));
        let before = stack.clone();
        assert!(stack.batch_delivery_owner_mut(group).is_err());
        assert!(stack.park_batch_owner(pending.clone()).is_err());
        assert_eq!(stack, before, "a group census cannot select a buried owner");
        assert_eq!(
            stack.retained_batch_delivery_owner(&owner).unwrap(),
            &pending
        );

        let mut replacement = pending.clone();
        replacement.attempted.push(ObjectId(42));
        stack
            .repark_retained_batch_owner(replacement.clone(), &owner)
            .unwrap();
        assert_eq!(
            stack.retained_batch_delivery_owner(&owner).unwrap(),
            &replacement
        );
        stack
            .retained_batch_delivery_owner_mut(&owner)
            .unwrap()
            .attempted
            .clear();
        assert_eq!(
            stack, before,
            "both children remain in their original order"
        );
    }

    #[test]
    fn retained_batch_owner_checks_component_edge_beneath_extra_children() {
        let (mut valid, owner) = retained_component_fixture(333);
        let pending = valid.retained_batch_delivery_owner(&owner).unwrap().clone();
        valid.push_inner(continuation_frame(334));
        let before = valid.clone();
        valid.retained_batch_delivery_owner_mut(&owner).unwrap();
        valid.repark_retained_batch_owner(pending, &owner).unwrap();
        assert_eq!(valid, before);

        for corruption in 0..4 {
            let (mut stack, owner) = retained_component_fixture(335 + corruption);
            let pending = stack.retained_batch_delivery_owner(&owner).unwrap().clone();
            let child = stack.active_batch_delivery_mut().unwrap();
            let child_group = child.logical_zone_change_group.logical_group_id;
            let link = child.component_delivery_parent.as_mut().unwrap();
            match corruption {
                0 => link.parent_group_id = child_group,
                1 => link.member.incarnation += 1,
                2 => {
                    link.expected_event = ProposedEvent::zone_change(
                        link.member.object_id,
                        Zone::Battlefield,
                        Zone::Graveyard,
                        None,
                    )
                }
                3 => child
                    .logical_zone_change_group
                    .prospective_battlefield_members
                    .clear(),
                _ => unreachable!(),
            }
            stack.push_inner(continuation_frame(340));
            let before = stack.clone();
            assert!(stack.retained_batch_delivery_owner(&owner).is_err());
            assert!(stack.retained_batch_delivery_owner_mut(&owner).is_err());
            assert!(stack.repark_retained_batch_owner(pending, &owner).is_err());
            assert_eq!(
                stack, before,
                "invalid buried edge {corruption} cannot mutate"
            );
        }
    }

    #[test]
    fn retained_batch_owner_rejects_wrong_group_stale_boundary_and_duplicates() {
        let (mut stack, owner) = retained_component_fixture(341);
        let pending = stack.retained_batch_delivery_owner(&owner).unwrap().clone();
        let child = stack.take_active_batch_delivery().unwrap().unwrap();
        let child_group = child.logical_zone_change_group.logical_group_id;
        let before = stack.clone();
        assert!(stack.capture_retained_batch_owner(child_group).is_err());
        assert!(stack
            .repark_retained_batch_owner(child.clone(), &owner)
            .is_err());
        assert_eq!(stack, before, "a witness cannot authorize another group");

        let mut duplicate = stack.clone();
        duplicate.push_batch_delivery(pending.clone());
        let before = duplicate.clone();
        assert!(duplicate.retained_batch_delivery_owner(&owner).is_err());
        assert!(duplicate.retained_batch_delivery_owner_mut(&owner).is_err());
        assert!(duplicate.batch_delivery_owner_mut(owner.group).is_err());
        assert!(duplicate.park_batch_owner(pending.clone()).is_err());
        assert!(duplicate
            .repark_retained_batch_owner(pending.clone(), &owner)
            .is_err());
        assert_eq!(
            duplicate, before,
            "duplicates reject even an active matching owner"
        );

        stack.take_active_batch_delivery().unwrap().unwrap();
        let before = stack.clone();
        assert!(stack.retained_batch_delivery_owner(&owner).is_err());
        assert!(stack
            .repark_retained_batch_owner(pending.clone(), &owner)
            .is_err());
        assert_eq!(stack, before, "a missing retained owner never inserts");

        stack.push_inner(continuation_frame(342));
        stack.push_batch_delivery(pending.clone());
        let before = stack.clone();
        assert!(stack.retained_batch_delivery_owner(&owner).is_err());
        assert!(stack
            .repark_retained_batch_owner(pending.clone(), &owner)
            .is_err());
        assert_eq!(
            stack, before,
            "a displaced owner cannot be recovered by scanning"
        );

        let mut wrong_slot = ResolutionStack::default();
        wrong_slot.push_batch_delivery(child);
        wrong_slot.push_batch_delivery(pending.clone());
        let before = wrong_slot.clone();
        assert!(wrong_slot.retained_batch_delivery_owner(&owner).is_err());
        assert!(wrong_slot
            .repark_retained_batch_owner(pending, &owner)
            .is_err());
        assert_eq!(
            wrong_slot, before,
            "a different group at the captured slot rejects"
        );
    }

    #[test]
    fn new_batch_owner_inserts_only_an_absent_valid_linked_parent() {
        let (mut stack, _, _) = component_batch_pair(343);
        let child = stack.take_active_batch_delivery().unwrap().unwrap();
        let pending = stack.take_active_batch_delivery().unwrap().unwrap();
        stack.push_batch_delivery(child.clone());
        stack.park_batch_owner(pending.clone()).unwrap();
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.active_batch_delivery().unwrap(), &child);
        stack
            .batch_delivery_owner_mut(pending.logical_zone_change_group.logical_group_id)
            .unwrap();

        let mut invalid = ResolutionStack::default();
        let mut child = child;
        child
            .component_delivery_parent
            .as_mut()
            .unwrap()
            .member
            .incarnation += 1;
        invalid.push_batch_delivery(child);
        let before = invalid.clone();
        assert!(invalid.park_batch_owner(pending).is_err());
        assert_eq!(
            invalid, before,
            "invalid insertion validates before any mutation"
        );
    }

    #[test]
    fn detached_batch_parking_checks_the_component_child_before_inserting() {
        let (mut stack, _, _) = component_batch_pair(344);
        let mut child = stack.take_active_batch_delivery().unwrap().unwrap();
        let owner = stack.take_active_batch_delivery().unwrap().unwrap();
        let boundary = stack.capture_child_boundary();
        stack.push_batch_delivery(child.clone());
        stack.push_inner(continuation_frame(345));
        stack
            .park_batch_owner_below_children(owner.clone(), boundary)
            .unwrap();
        stack
            .validate(&WaitingFor::Priority {
                player: PlayerId(0),
            })
            .unwrap();

        child
            .component_delivery_parent
            .as_mut()
            .unwrap()
            .member
            .incarnation += 1;
        let mut invalid = ResolutionStack::default();
        invalid.push_batch_delivery(child);
        invalid.push_inner(continuation_frame(345));
        let before = invalid.clone();
        assert!(invalid
            .park_batch_owner_below_children(owner, boundary)
            .is_err());
        assert_eq!(invalid, before, "a wrong child edge cannot park an owner");
    }

    /// Synthetic two-member handoff: the installed pause still names A while
    /// the current delivery delegates B, as in a later merged commander member.
    fn retained_next_member_fixture(
        seed: u64,
    ) -> (ResolutionStack, RetainedBatchOwner, PendingBatchDeliveries) {
        let mut state = GameState::new_two_player(seed);
        let a = crate::game::zones::create_object(
            &mut state,
            CardId(seed),
            PlayerId(0),
            "member A".into(),
            Zone::Battlefield,
        );
        let b = crate::game::zones::create_object(
            &mut state,
            CardId(seed + 1),
            PlayerId(0),
            "member B".into(),
            Zone::Battlefield,
        );
        let a_ref = ObjectIncarnationRef::of(a, state.objects[&a].incarnation);
        let b_ref = ObjectIncarnationRef::of(b, state.objects[&b].incarnation);
        let a_event = ProposedEvent::zone_change(a, Zone::Battlefield, Zone::Library, None);
        let b_event = ProposedEvent::zone_change(b, Zone::Battlefield, Zone::Library, None);
        let mut group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[a, b], Zone::Library),
        );
        group
            .latch_immediately_before(Vec::new(), Vec::new())
            .unwrap();
        let mut child_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[b], Zone::Library),
        );
        child_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .unwrap();

        let (mut templates, _, _) = component_batch_pair(seed);
        let mut child = templates.take_active_batch_delivery().unwrap().unwrap();
        let mut parent = templates.take_active_batch_delivery().unwrap().unwrap();
        parent.logical_zone_change_group = group;
        parent.paused_current = Some(PendingZoneChangeDelivery::new(a_ref, a_event));
        parent.pre_entry_battlefield = Some(HashSet::from([a, b]));
        let mut replacement = parent.clone();
        replacement
            .logical_zone_change_group
            .record_delivery_completion(a, crate::types::game_state::ZoneMoveCompletion::Moved)
            .unwrap();
        replacement.paused_current = Some(PendingZoneChangeDelivery::new(b_ref, b_event.clone()));
        replacement.pre_entry_battlefield = None;
        child.logical_zone_change_group = child_group;
        child.component_delivery_parent = Some(PendingComponentDeliveryParent {
            parent_group_id: parent.logical_zone_change_group.logical_group_id,
            member: b_ref,
            expected_event: b_event,
            inherited_arrangements: Vec::new(),
        });
        let mut stack = ResolutionStack::default();
        stack.push_batch_delivery(parent);
        let owner = stack
            .capture_retained_batch_owner(replacement.logical_zone_change_group.logical_group_id)
            .unwrap();
        stack.push_batch_delivery(child);
        (stack, owner, replacement)
    }

    #[test]
    fn retained_repark_validates_new_member_before_preserving_snapshot() {
        let (mut stack, owner, replacement) = retained_next_member_fixture(344);
        let snapshot = match stack
            .frames
            .get(stack.frames.below(stack.frames.top().unwrap()).unwrap())
        {
            Some(ResolutionFrame::BatchDelivery(parent)) => parent.pre_entry_battlefield.clone(),
            _ => unreachable!(),
        };
        assert!(snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.len() == 2));
        let child = stack.active_batch_delivery().unwrap().clone();
        stack.push_inner(continuation_frame(345));
        let before = stack.clone();
        assert!(
            stack.retained_batch_delivery_owner(&owner).is_err(),
            "ordinary reads validate installed pause A, not delegated member B"
        );
        assert_eq!(stack, before);
        stack
            .repark_retained_batch_owner(replacement.clone(), &owner)
            .unwrap();
        let installed = stack.retained_batch_delivery_owner(&owner).unwrap();
        let mut expected = replacement;
        expected.pre_entry_battlefield = snapshot;
        assert_eq!(
            installed, &expected,
            "the new pause keeps the original snapshot"
        );
        assert_eq!(
            stack.frames.iter().nth(1),
            Some(&ResolutionFrame::BatchDelivery(Box::new(child)))
        );
        assert_eq!(
            stack.last(),
            before.last(),
            "the extra child remains on top"
        );
        stack.retained_batch_delivery_owner_mut(&owner).unwrap();
    }

    #[test]
    fn retained_repark_invalid_new_member_leaves_snapshot_and_stack_unchanged() {
        let (mut stack, owner, replacement) = retained_next_member_fixture(346);
        stack
            .active_batch_delivery_mut()
            .unwrap()
            .component_delivery_parent
            .as_mut()
            .unwrap()
            .member
            .incarnation += 1;
        stack.push_inner(continuation_frame(347));
        let before = stack.clone();
        assert!(stack
            .repark_retained_batch_owner(replacement, &owner)
            .is_err());
        assert_eq!(
            stack, before,
            "invalid B cannot transfer the snapshot or replace A"
        );
    }

    /// A `BatchDelivery` owner parked on the resumed member's pre-choice key.
    fn paused_batch_delivery_frame(
        seed: u64,
        member: ObjectIncarnationRef,
        expected: &ProposedEvent,
    ) -> ResolutionFrame {
        let mut frame = batch_delivery_frame(seed);
        match &mut frame {
            ResolutionFrame::BatchDelivery(batch) => {
                batch.paused_current =
                    Some(PendingZoneChangeDelivery::new(member, expected.clone()));
            }
            other => unreachable!("batch_delivery_frame builds a BatchDelivery, got {other:?}"),
        }
        frame
    }

    /// The approved resume event for `expected`: the same pre-move occurrence
    /// (object, origin) with a CR 614.6 destination redirect; the entry counter
    /// stands in for any other replacement-controlled modifier (CR 614.1c /
    /// CR 614.1d) the key must also ignore.
    fn approved_with_redirect(expected: &ProposedEvent, destination: Zone) -> ProposedEvent {
        let mut approved = expected.clone();
        match &mut approved {
            ProposedEvent::ZoneChange {
                to,
                enter_with_counters,
                ..
            } => {
                *to = destination;
                *enter_with_counters = vec![(CounterType::Plus1Plus1, 1)];
            }
            other => unreachable!("fixture builds a ZoneChange, got {other:?}"),
        }
        approved
    }

    /// Stack: the paused `BatchDelivery` owner, then the counter-ordering park a
    /// tail park pushes above it, then one more non-batch frame. Neither fixed
    /// accessor can reach the owner from this shape.
    fn state_with_buried_paused_owner(
        member: ObjectIncarnationRef,
        expected: &ProposedEvent,
    ) -> GameState {
        let mut state = GameState::new_two_player(7);
        state
            .resolution_stack
            .push_inner(paused_batch_delivery_frame(7, member, expected));
        state
            .resolution_stack
            .push_inner(ResolutionFrame::CounterAdditions(
                PendingCounterAdditionQueue {
                    remaining: Vec::new(),
                    completion: None,
                },
            ));
        state.resolution_stack.push_inner(continuation_frame(7));
        state
    }

    fn buried_owner_terminal(state: &GameState) -> Option<ZoneMoveCompletion> {
        state
            .resolution_stack
            .iter()
            .find_map(|frame| match frame {
                ResolutionFrame::BatchDelivery(batch) => batch.paused_current.as_ref(),
                _ => None,
            })
            .expect("the paused owner is resident")
            .terminal_completion
    }

    // CR 400.7 + CR 614.6 + CR 616.1: typed-invariant row. No printed card
    // currently reaches a destination redirect under a buried BatchDelivery
    // owner: Obstinate Baloth-class discard redirects are owned by
    // PendingDiscardBatch/PendingSingleDiscard, and a Containment Priest exile
    // redirect of a reveal-until entrant has no ETB tail park, so the fixed
    // relation captures it. Both directions are exercised so the predicate is
    // proven to ignore `to`.
    #[test]
    fn resumed_lookup_matches_a_buried_owner_by_pre_move_occurrence_across_a_destination_redirect()
    {
        let member = ObjectIncarnationRef::of(ObjectId(40), 3);
        let source = ObjectId(41);
        for (from, to, redirected_to) in [
            (Zone::Hand, Zone::Graveyard, Zone::Battlefield),
            (Zone::Library, Zone::Battlefield, Zone::Exile),
        ] {
            let expected = ProposedEvent::zone_change(member.object_id, from, to, Some(source));
            let approved = approved_with_redirect(&expected, redirected_to);
            let mut state = state_with_buried_paused_owner(member, &expected);

            // Reach guard: neither fixed relation can see the buried owner, so
            // only the whole-stack walk can match it.
            assert!(state.resolution_stack.active_batch_delivery().is_none());
            assert!(
                state
                    .resolution_stack
                    .active_batch_delivery_or_post_replacement_child_mut()
                    .is_none(),
                "the fixed parent/child relation does not reach a twice-buried owner"
            );
            assert_eq!(buried_owner_terminal(&state), None);

            assert!(
                state.capture_resumed_paused_zone_change_delivery(
                    member,
                    &approved,
                    &[],
                    ZoneMoveCompletion::Moved,
                ),
                "{from:?} -> {to:?} redirected to {redirected_to:?} still names the same occurrence"
            );
            assert_eq!(
                buried_owner_terminal(&state),
                Some(ZoneMoveCompletion::Moved),
                "the buried owner records the resumed terminal completion"
            );
        }
    }

    // Hostile siblings of the redirect row. Each negative is paired with the
    // positive control on the same fixture, so it cannot pass by missing the
    // owner for an unrelated reason.
    #[test]
    fn resumed_lookup_still_rejects_a_different_origin_or_a_later_incarnation() {
        let member = ObjectIncarnationRef::of(ObjectId(40), 3);
        let expected = ProposedEvent::zone_change(
            member.object_id,
            Zone::Hand,
            Zone::Graveyard,
            Some(ObjectId(41)),
        );
        let approved = approved_with_redirect(&expected, Zone::Battlefield);
        let mut state = state_with_buried_paused_owner(member, &expected);

        // Different origin zone: not the same pre-move occurrence.
        let other_origin = ProposedEvent::zone_change(
            member.object_id,
            Zone::Library,
            Zone::Graveyard,
            Some(ObjectId(41)),
        );
        let other_origin = approved_with_redirect(&other_origin, Zone::Battlefield);
        assert!(!state.capture_resumed_paused_zone_change_delivery(
            member,
            &other_origin,
            &[],
            ZoneMoveCompletion::Moved,
        ));
        assert_eq!(buried_owner_terminal(&state), None);

        // Same object, later incarnation (CR 400.7): a different member.
        let later = ObjectIncarnationRef::of(member.object_id, member.incarnation + 1);
        assert!(!state.capture_resumed_paused_zone_change_delivery(
            later,
            &approved,
            &[],
            ZoneMoveCompletion::Moved,
        ));
        assert_eq!(buried_owner_terminal(&state), None);

        // Positive control on the identical fixture.
        assert!(state.capture_resumed_paused_zone_change_delivery(
            member,
            &approved,
            &[],
            ZoneMoveCompletion::Moved,
        ));
        assert_eq!(
            buried_owner_terminal(&state),
            Some(ZoneMoveCompletion::Moved)
        );
    }

    // The unique-owner ambiguity rejection is preserved: two parked owners that
    // both match the resumed member fail closed, and neither records.
    #[test]
    fn resumed_lookup_rejects_two_matching_owners_and_accepts_a_single_owner() {
        let member = ObjectIncarnationRef::of(ObjectId(40), 3);
        let expected = ProposedEvent::zone_change(
            member.object_id,
            Zone::Hand,
            Zone::Graveyard,
            Some(ObjectId(41)),
        );
        let approved = approved_with_redirect(&expected, Zone::Battlefield);

        let mut ambiguous = GameState::new_two_player(7);
        ambiguous
            .resolution_stack
            .push_inner(paused_batch_delivery_frame(7, member, &expected));
        ambiguous
            .resolution_stack
            .push_inner(paused_batch_delivery_frame(8, member, &expected));
        ambiguous.resolution_stack.push_inner(continuation_frame(7));
        assert!(
            ambiguous
                .resolution_stack
                .paused_delivery_mut_for_member(member, &approved)
                .is_none(),
            "two matching owners are ambiguous"
        );
        assert!(!ambiguous.capture_resumed_paused_zone_change_delivery(
            member,
            &approved,
            &[],
            ZoneMoveCompletion::Moved,
        ));
        assert!(
            ambiguous.resolution_stack.iter().all(|frame| match frame {
                ResolutionFrame::BatchDelivery(batch) => batch
                    .paused_current
                    .as_ref()
                    .is_some_and(|paused| paused.terminal_completion.is_none()),
                _ => true,
            }),
            "neither ambiguous owner records a completion"
        );

        // Positive control: a freshly built state with exactly one owner.
        let mut single = state_with_buried_paused_owner(member, &expected);
        assert!(
            single
                .resolution_stack
                .paused_delivery_mut_for_member(member, &approved)
                .is_some(),
            "a single matching owner is found"
        );
        assert!(single.capture_resumed_paused_zone_change_delivery(
            member,
            &approved,
            &[],
            ZoneMoveCompletion::Moved,
        ));
        assert_eq!(
            buried_owner_terminal(&single),
            Some(ZoneMoveCompletion::Moved)
        );
    }

    #[test]
    fn take_continuation_preserves_an_active_batch_delivery_child() {
        let mut stack = ResolutionStack::default();
        stack.push_inner(continuation_frame(1));
        stack.push_inner(batch_delivery_frame(1));

        assert!(
            stack
                .take_active_ability_continuation_or_batch_delivery_child()
                .expect("the direct batch-child relation is consumable")
                .is_some(),
            "the direct continuation parent is removed"
        );
        assert!(
            matches!(stack.last(), Some(ResolutionFrame::BatchDelivery(_))),
            "the unrelated active batch remains available for its delivery drain"
        );

        let mut unrelated_child = ResolutionStack::default();
        unrelated_child.push_inner(continuation_frame(2));
        unrelated_child.push_inner(change_zone_frame(2));
        assert!(
            matches!(
                unrelated_child.take_active_ability_continuation_or_batch_delivery_child(),
                Err(ResolutionStackError::UnexpectedTop {
                    expected: FrameKind::AbilityContinuation,
                    actual: FrameKind::ChangeZone,
                })
            ),
            "the helper does not search through an arbitrary child frame"
        );
    }

    #[test]
    fn active_discard_parent_of_active_ability_continuation_is_direct_and_id_bound() {
        let mut active = ResolutionStack::default();
        let active_id = active.begin_discard(None);
        assert!(
            active
                .active_discard_or_direct_continuation_parent_mut(active_id)
                .is_some(),
            "an active discard owns terminal delivery before a continuation is parked"
        );

        let mut direct = ResolutionStack::default();
        let direct_id = direct.begin_discard(None);
        direct.push_inner(continuation_frame(1));
        direct
            .active_discard_parent_of_active_ability_continuation_mut(direct_id)
            .expect("the direct discard parent is mutable")
            .source_id = Some(ObjectId(1));
        assert_eq!(
            match direct
                .iter()
                .next()
                .expect("the discard parent is resident")
            {
                ResolutionFrame::Discard(frame) => frame.source_id,
                other => panic!("expected discard parent, got {other:?}"),
            },
            Some(ObjectId(1)),
            "the helper mutates the direct discard parent"
        );

        let mut mismatched = ResolutionStack::default();
        let wrong_id = mismatched.begin_discard(None);
        let matching_id = mismatched.begin_discard(None);
        mismatched.push_inner(continuation_frame(2));
        assert!(
            mismatched
                .active_discard_parent_of_active_ability_continuation_mut(wrong_id)
                .is_none(),
            "a sibling discard ID must not bind to the active continuation"
        );
        assert!(
            mismatched
                .active_discard_parent_of_active_ability_continuation_mut(matching_id)
                .is_some(),
            "the immediate discard parent remains available by its exact ID"
        );

        let mut buried = ResolutionStack::default();
        let buried_id = buried.begin_discard(None);
        buried.push_inner(continuation_frame(3));
        buried.push_inner(change_zone_frame(3));
        assert!(
            buried
                .active_discard_parent_of_active_ability_continuation_mut(buried_id)
                .is_none(),
            "a discard below an active child must not be recovered by a stack search"
        );
        assert!(
            buried
                .active_discard_or_direct_continuation_parent_mut(buried_id)
                .is_none(),
            "terminal delivery may not recover a discard below another active frame"
        );
    }

    fn change_zone_frame(group_seed: u64) -> ResolutionFrame {
        let mut state = GameState::new_two_player(group_seed);
        let mut logical_zone_change_group = state.allocate_logical_zone_change_group(&[]);
        logical_zone_change_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("empty logical group still needs its pre-delivery latch");
        ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
            pending: Some(PendingChangeZoneIteration {
                library_reorder: None,
                pending_return_result_producer: None,
                logical_zone_change_group,
                paused_current: None,
                remaining: Vec::new(),
                source_id: ObjectId(group_seed),
                controller: PlayerId(0),
                performed_by: PlayerId(0),
                origin: None,
                destination: Zone::Battlefield,
                enter_transformed: false,
                enters_under_player: None,
                duration: None,
                track_exiled_by_source: false,
                face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                moved_count: None,
                face_down_profile: None,
                with_entry_effect: None,
                host_restriction: None,
                library_placement: None,
                library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                enter_attached_to: None,
                effect_kind: EffectKind::ChangeZone,
            }),
            devour_eligible_snapshot: None,
            awaiting_batch: None,
        }))
    }

    /// R4c addendum (a): a marker frame plus a matching staged ChangeZone
    /// batch, built with the same seed so both name the same logical group.
    fn marker_and_batch(
        seed: u64,
    ) -> (
        ResolutionFrame,
        ResolutionFrame,
        crate::types::identifiers::LogicalZoneChangeGroupId,
    ) {
        let ResolutionFrame::ChangeZone(original) = change_zone_frame(seed) else {
            unreachable!()
        };
        let group_id = original
            .pending
            .as_ref()
            .expect("base frame carries an iteration")
            .logical_zone_change_group
            .logical_group_id;
        let marker = ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
            pending: None,
            devour_eligible_snapshot: None,
            awaiting_batch: Some(ChangeZoneBatchMarker {
                group_id,
                residency: Default::default(),
            }),
        }));
        let ResolutionFrame::BatchDelivery(mut batch) = batch_delivery_frame(seed) else {
            unreachable!()
        };
        assert_eq!(
            batch.logical_zone_change_group.logical_group_id, group_id,
            "fixture premise: same seed names the same group"
        );
        batch.completion = Some(
            crate::types::game_state::BatchCompletion::ChangeZonePopulationSettled {
                tail: Box::new(crate::types::game_state::ChangeZoneBatchTail {
                    group_id,
                    effect_kind: EffectKind::ChangeZone,
                    source_id: ObjectId(1),
                    controller: PlayerId(0),
                    destination: Zone::Graveyard,
                    count: crate::types::game_state::ChangeZoneCountPolicy::MassAllMembers,
                    pending_return_result_producer: None,
                    own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
                    entry_collector: Default::default(),
                    arrangement:
                        crate::types::game_state::ChangeZoneArrangementPlan::OrdinaryDelivery,
                }),
                settled: None,
            },
        );
        (marker, ResolutionFrame::BatchDelivery(batch), group_id)
    }

    fn marker_stack(marker: ResolutionFrame) -> ResolutionStack {
        let mut stack = ResolutionStack::default();
        stack.push_inner(marker);
        stack
    }

    fn priority() -> WaitingFor {
        WaitingFor::Priority {
            player: PlayerId(0),
        }
    }

    /// CR 605.3a + CR 608.2d: an optional offer's frame owns its prompt only
    /// while no mana ability activated at the offer is asking its own
    /// question. A `ManaAbility` owner waits on that child prompt (any prompt
    /// validates beneath it) and is refused at the live offer, so a completion
    /// path that forgot to hand the prompt back fails loudly; the default
    /// `Frame` owner stays off the wire.
    #[test]
    fn optional_effect_prompt_owner_decides_who_owns_the_offer_prompt() {
        let stack_with = |prompt_owner| {
            let mut stack = ResolutionStack::default();
            stack.push_optional_effect(OptionalEffectFrame {
                ability: Box::new(resolved_draw(7)),
                trigger_event: None,
                trigger_events: Vec::new(),
                trigger_match_count: None,
                damage_total: None,
                return_result_occurrence: None,
                replacement_action: None,
                completed_look: Default::default(),
                parked_poll: None,
                prompt_owner,
            });
            stack
        };
        let offer = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            decision_subject_id: None,
            source_id: ObjectId(7),
            source_display_name: Default::default(),
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        // Stand-in for the mana ability's own question: any prompt other than
        // the offer.
        let child = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let owned = stack_with(OptionalEffectPromptOwner::Frame);
        owned
            .validate(&offer)
            .expect("the frame owns its live offer");
        assert!(
            matches!(
                owned.validate(&child),
                Err(ResolutionStackError::PromptMismatch { .. })
            ),
            "a frame-owned offer refuses any other prompt"
        );

        let waiting = stack_with(OptionalEffectPromptOwner::ManaAbility);
        waiting
            .validate(&child)
            .expect("the offer waits on the mana ability's own question");
        assert!(
            matches!(
                waiting.validate(&offer),
                Err(ResolutionStackError::PromptMismatch { .. })
            ),
            "a live offer still marked as owned by a mana ability is refused"
        );

        let frame_wire = serde_json::to_value(&owned).expect("frame-owned stack serializes");
        assert!(
            !frame_wire.to_string().contains("prompt_owner"),
            "the default owner stays off the wire: {frame_wire}"
        );
        let waiting_wire = serde_json::to_value(&waiting).expect("waiting stack serializes");
        let restored: ResolutionStack =
            serde_json::from_value(waiting_wire).expect("waiting stack decodes");
        assert_eq!(restored, waiting, "a mana-ability owner survives a save");
    }

    #[test]
    fn batch_marker_residency_tolerated_mid_action_rejected_at_rest() {
        let (mut marker, batch, _) = marker_and_batch(331);
        let parked_wire = serde_json::to_value(&marker).expect("parked marker serializes");
        assert!(parked_wire["data"]["awaiting_batch"]
            .get("residency")
            .is_none());
        let ResolutionFrame::ChangeZone(frame) = &mut marker else {
            unreachable!()
        };
        frame.awaiting_batch.as_mut().unwrap().residency = BatchMarkerResidency::Detached;
        let mut stack = marker_stack(marker.clone());
        stack.push_inner(ResolutionFrame::OptionalEffect(OptionalEffectFrame {
            ability: Box::new(resolved_draw(6)),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            completed_look: Default::default(),
            parked_poll: None,
            prompt_owner: OptionalEffectPromptOwner::Frame,
        }));
        let waiting = WaitingFor::OpponentMayChoice {
            player: PlayerId(1),
            source_id: ObjectId(6),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            remaining: Vec::new(),
        };
        stack
            .validate(&waiting)
            .expect("a detached run may own a direct-choice child");
        assert!(stack.validate_at_rest(&waiting).is_err());
        let mut state = GameState::new_two_player(331);
        *state.resolution_stack = stack;
        state.waiting_for = waiting;
        assert!(ResolutionStateWire::from_game_state(state.clone())
            .to_value()
            .is_err());
        let mut wire = ResolutionStateWire::from_game_state(GameState::new_two_player(331))
            .to_value()
            .expect("idle state serializes");
        wire["resolution_frames"] = serde_json::to_value(&state.resolution_stack).unwrap();
        wire["waiting_for"] = serde_json::to_value(&state.waiting_for).unwrap();
        assert!(ResolutionStateWire::from_value(wire).is_err());

        let mut invalid = marker_stack(marker);
        invalid.push_inner(batch);
        assert!(
            invalid.validate(&priority()).is_err(),
            "detached cannot retain its same-group owner"
        );
        let (marker, _, _) = marker_and_batch(332);
        assert!(
            marker_stack(marker).validate(&priority()).is_err(),
            "parked requires its owner"
        );
    }

    #[test]
    fn batch_awaiting_marker_accepts_a_continuation_between_it_and_its_batch() {
        let (marker, batch, _) = marker_and_batch(311);
        let mut stack = marker_stack(marker);
        stack.push_inner(continuation_frame(311));
        stack.push_inner(batch);
        assert!(
            stack.validate(&priority()).is_ok(),
            "the delivery chain's own continuation may sit between marker and batch"
        );
    }

    #[test]
    fn batch_awaiting_marker_rejects_a_second_pre_batch_continuation() {
        let (marker, batch, seed) = marker_and_batch(317);
        let mut stack = marker_stack(marker);
        stack.push_inner(continuation_frame(seed.0));
        stack.push_inner(continuation_frame(seed.0 + 1));
        stack.push_inner(batch);
        assert!(
            stack.validate(&priority()).is_err(),
            "the marker retirement authority only reaches one continuation above the batch; a second would strand the marker"
        );
    }

    /// Bottom-to-top projection of a stack: each continuation by its chain's
    /// source, every other frame by its kind.
    fn frame_labels(stack: &ResolutionStack) -> Vec<String> {
        stack
            .iter()
            .map(|frame| match frame {
                ResolutionFrame::AbilityContinuation(continuation) => {
                    format!("continuation {}", continuation.pending.chain.source_id.0)
                }
                other => format!("{:?}", other.kind()),
            })
            .collect()
    }

    /// CR 608.2c: once a staged population's spliced slot holds the
    /// delivery's own continuation, a later parent continuation goes below the
    /// marker, and the spliced continuation drains first once the batch settles.
    #[test]
    fn staged_population_parent_continuation_goes_below_an_occupied_marker() {
        let (marker, batch, group_id) = marker_and_batch(320);
        let spliced = group_id.0;
        let later = group_id.0 + 1;
        let mut stack = marker_stack(marker);
        stack.push_inner(continuation_frame(spliced));
        stack.push_inner(batch);

        stack
            .insert_parent_of_active(continuation_frame(later))
            .expect("the staged population accepts its parent continuation");

        assert_eq!(stack.validate(&priority()), Ok(()));
        assert_eq!(
            frame_labels(&stack),
            [
                format!("continuation {later}"),
                "ChangeZone".to_string(),
                format!("continuation {spliced}"),
                "BatchDelivery".to_string(),
            ]
        );
        assert!(stack.frames.pop().is_some(), "the batch settles");
        assert!(stack.take_change_zone_batch_marker_at_top_or_parent(group_id));
        assert_eq!(
            frame_labels(&stack),
            [
                format!("continuation {later}"),
                format!("continuation {spliced}"),
            ],
            "the spliced continuation is on top and drains first"
        );
    }

    /// CR 608.2c: with the spliced slot still free, a parent continuation
    /// keeps today's placement directly below the batch.
    #[test]
    fn staged_population_parent_continuation_fills_a_free_spliced_slot() {
        let (marker, batch, group_id) = marker_and_batch(321);
        let mut stack = marker_stack(marker);
        stack.push_inner(batch);

        stack
            .insert_parent_of_active(continuation_frame(group_id.0))
            .expect("the batch accepts its parent continuation");

        assert_eq!(stack.validate(&priority()), Ok(()));
        assert_eq!(
            frame_labels(&stack),
            [
                "ChangeZone".to_string(),
                format!("continuation {}", group_id.0),
                "BatchDelivery".to_string(),
            ]
        );
    }

    /// CR 608.2c: only a continuation is placed below the marker; any other
    /// parent frame keeps today's placement, which the marker block rejects.
    #[test]
    fn staged_population_parent_rule_is_continuation_only() {
        let (marker, batch, group_id) = marker_and_batch(322);
        let mut stack = marker_stack(marker);
        stack.push_inner(continuation_frame(group_id.0));
        stack.push_inner(batch);

        stack
            .insert_parent_of_active(ResolutionFrame::PostReplacement(
                PostReplacementDrainStack::default(),
            ))
            .expect("the active batch accepts an immediate parent");

        assert!(
            stack.validate(&priority()).is_err(),
            "a non-continuation parent still lands between marker and batch"
        );
    }

    #[test]
    fn batch_awaiting_marker_accepts_continuations_above_the_batch() {
        let (marker, batch, seed) = marker_and_batch(318);
        let mut stack = marker_stack(marker);
        stack.push_inner(continuation_frame(seed.0));
        stack.push_inner(batch);
        stack.push_inner(continuation_frame(seed.0 + 1));
        assert!(
            stack.validate(&priority()).is_ok(),
            "frames above the batch are its own delivery child stack, not 'between'"
        );
    }

    /// CR 608.2c: an awaiting-batch marker is retained state. Two
    /// stacks that differ only in marker presence or group must not compare
    /// equal; only a Devour-only sidecar stays excluded from `GameState`
    /// equality.
    #[test]
    fn game_state_eq_includes_awaiting_batch_markers() {
        let (marker, _batch, seed) = marker_and_batch(319);
        let bare = ResolutionStack::default();
        let with_marker = marker_stack(marker);
        assert!(
            !bare.game_state_eq(&with_marker),
            "a retained marker is not equal to no marker"
        );
        assert!(!with_marker.game_state_eq(&bare));

        let other_group = ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
            pending: None,
            devour_eligible_snapshot: None,
            awaiting_batch: Some(ChangeZoneBatchMarker {
                group_id: crate::types::identifiers::LogicalZoneChangeGroupId(seed.0 + 1),
                residency: Default::default(),
            }),
        }));
        assert!(
            !marker_stack(other_group).game_state_eq(&with_marker),
            "markers of different groups are different states"
        );

        // The legacy Devour-only sidecar keeps its exclusion.
        let mut sidecar = ResolutionStack::default();
        sidecar.push_inner(ResolutionFrame::ChangeZone(Box::new(ChangeZoneFrame {
            pending: None,
            devour_eligible_snapshot: Some(HashSet::from([ObjectId(1)])),
            awaiting_batch: None,
        })));
        assert!(
            bare.game_state_eq(&sidecar),
            "a Devour-only sidecar remains excluded from equality"
        );
    }

    #[test]
    fn batch_awaiting_marker_accepts_the_immediate_batch() {
        let (marker, batch, _) = marker_and_batch(312);
        let mut stack = marker_stack(marker);
        stack.push_inner(batch);
        assert!(stack.validate(&priority()).is_ok());
    }

    #[test]
    fn batch_awaiting_marker_rejects_an_unrelated_intervening_frame() {
        let (marker, batch, seed) = marker_and_batch(313);
        let mut stack = marker_stack(marker);
        stack.push_inner(change_zone_frame(seed.0 + 1));
        stack.push_inner(batch);
        assert!(
            stack.validate(&priority()).is_err(),
            "only delivery-chain frames may sit between marker and batch"
        );
    }

    #[test]
    fn batch_awaiting_marker_rejects_a_wrong_group() {
        let (marker, _batch, seed) = marker_and_batch(314);
        let mut stack = marker_stack(marker);
        stack.push_inner(batch_delivery_frame(seed.0 + 1));
        assert!(
            stack.validate(&priority()).is_err(),
            "a batch of another group cannot satisfy the marker"
        );
    }

    #[test]
    fn batch_awaiting_marker_rejects_duplicate_matching_batches() {
        let (marker, batch, _) = marker_and_batch(315);
        let mut stack = marker_stack(marker);
        stack.push_inner(batch.clone());
        stack.push_inner(batch);
        assert!(
            stack.validate(&priority()).is_err(),
            "duplicate matching batches are ambiguous"
        );
    }

    #[test]
    fn batch_awaiting_marker_rejects_a_mismatched_completion() {
        let (marker, mut batch, seed) = marker_and_batch(316);
        let ResolutionFrame::BatchDelivery(owner) = &mut batch else {
            unreachable!()
        };
        owner.completion = Some(
            crate::types::game_state::BatchCompletion::ChangeZonePopulationSettled {
                tail: Box::new(crate::types::game_state::ChangeZoneBatchTail {
                    group_id: crate::types::identifiers::LogicalZoneChangeGroupId(seed.0 + 1),
                    effect_kind: EffectKind::ChangeZone,
                    source_id: ObjectId(1),
                    controller: PlayerId(0),
                    destination: Zone::Graveyard,
                    count: crate::types::game_state::ChangeZoneCountPolicy::MassAllMembers,
                    pending_return_result_producer: None,
                    own_exile_links: crate::types::game_state::OwnExileLinkSettlement::Retain,
                    entry_collector: Default::default(),
                    arrangement:
                        crate::types::game_state::ChangeZoneArrangementPlan::OrdinaryDelivery,
                }),
                settled: None,
            },
        );
        let mut stack = marker_stack(marker);
        stack.push_inner(batch);
        assert!(
            stack.validate(&priority()).is_err(),
            "the completion must name the marker's group"
        );
    }

    /// Constructed older carrier shapes pin the versioned ingress contract;
    /// the deployed-v11 integration fixtures separately pin real writer output.
    #[test]
    fn legacy_change_zone_actor_wire_admission_preserves_recorded_roles() {
        let duration = Some(Duration::UntilNextTurnOf {
            player: PlayerScope::Controller,
        });
        for version in 1..=11 {
            let mut state = GameState::new_two_player(55);
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            let ResolutionFrame::ChangeZone(mut owner) = change_zone_frame(55) else {
                unreachable!("the fixture constructs a ChangeZone owner")
            };
            let pending = owner.pending.as_mut().unwrap();
            pending.controller = PlayerId(1);
            pending.performed_by = PlayerId(1);
            pending.destination = Zone::Exile;
            pending.effect_kind = EffectKind::ChangeZoneAll;
            pending.duration = duration.clone();
            state.next_logical_zone_change_group_id =
                pending.logical_zone_change_group.logical_group_id.0 + 1;
            let mut frames = ResolutionStack::default();
            frames.push_inner(ResolutionFrame::ChangeZone(owner));
            let mut wire = v2_fixture_with_frames(state, frames);
            wire["resolution_state_version"] = Value::from(version);
            let carrier = wire["resolution_frames"]["frames"][0]["data"]["pending"]
                .as_object_mut()
                .unwrap();
            carrier.remove("performed_by");
            if version <= 6 {
                carrier.insert("enter_tapped".to_string(), Value::Bool(false));
                carrier.insert("enters_attacking".to_string(), Value::Bool(false));
            }
            if version == 1 {
                let object = wire.as_object_mut().unwrap();
                let frames = object.remove("resolution_frames").unwrap();
                object.insert(
                    "pending_change_zone_iteration".to_string(),
                    frames["frames"][0]["data"]["pending"].clone(),
                );
            }
            let restored = serde_json::from_value::<ResolutionStateWire>(wire)
                .unwrap_or_else(|error| panic!("constructed recorded-role v{version}: {error}"))
                .into_game_state();
            let pending = restored
                .active_change_zone_frame()
                .and_then(|frame| frame.pending.as_ref())
                .expect("the recorded family remains parked without a continuation");
            assert_eq!(pending.controller, PlayerId(1), "v{version}");
            assert_eq!(pending.performed_by, PlayerId(1), "v{version}");
            assert_eq!(pending.duration, duration, "v{version}");
        }
    }
    fn paused_post_replacement_frame() -> ResolutionFrame {
        let mut drains = PostReplacementDrainStack::default();
        let installed = drains.install(
            PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
                resolved_draw(81),
            ))),
            ResidentDrainPolicy::KeepResident,
        );
        assert!(installed);
        let (_, dispatch) = drains
            .begin_dispatch()
            .expect("ready drain must begin dispatching");
        assert!(drains.pause_dispatch(dispatch));
        assert!(matches!(
            drains.resident().map(|drain| &drain.status),
            Some(DrainStatus::Paused)
        ));
        ResolutionFrame::PostReplacement(drains)
    }

    fn active_multi_draw_frame() -> ResolutionFrame {
        let mut draw_sequences = DrawSequenceStack::default();
        draw_sequences.push(PlayerId(0), 1);
        ResolutionFrame::MultiDraw(MultiDrawFrame {
            draw_sequences,
            connive_reentry: None,
        })
    }

    fn restore_v1_optional_effect_fixture(
        state: GameState,
        frame: OptionalEffectFrame,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_optional_effect"] =
            serde_json::to_value(frame.ability).expect("legacy optional effect serializes");
        v1["pending_optional_trigger_event"] =
            serde_json::to_value(frame.trigger_event).expect("legacy optional event serializes");
        v1["pending_optional_trigger_match_count"] =
            serde_json::to_value(frame.trigger_match_count)
                .expect("legacy optional count serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        let wire: ResolutionStateWire = serde_json::from_value(v1)
            .expect("v1 optional-effect fixture converts through the wire");
        let current = serde_json::to_value(&wire).expect("converted fixture serializes");
        assert_eq!(
            current["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(current.get("resolution_frames").is_some());
        for field in legacy_resolution_wire_fields() {
            assert!(
                current.get(*field).is_none(),
                "current fixture must not write legacy field {field}"
            );
        }

        serde_json::from_value::<ResolutionStateWire>(current)
            .expect("current optional-effect fixture restores for the runtime action path")
            .into_game_state()
    }

    fn restore_v1_repeated_optional_payment_fixture(
        state: GameState,
        frame: RepeatedOptionalPaymentFrame,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_repeated_optional_payment"] =
            serde_json::to_value(frame.pending).expect("legacy repeated-payment serializes");
        v1["optional_cost_payments_this_resolution"] =
            Value::from(frame.optional_cost_payments_this_resolution);
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        let wire: ResolutionStateWire = serde_json::from_value(v1)
            .expect("v1 repeated-payment fixture converts through the wire");
        let current = serde_json::to_value(&wire).expect("converted fixture serializes");
        assert_eq!(
            current["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(current.get("resolution_frames").is_some());
        for field in legacy_resolution_wire_fields() {
            assert!(
                current.get(*field).is_none(),
                "current fixture must not write legacy field {field}"
            );
        }

        serde_json::from_value::<ResolutionStateWire>(current)
            .expect("current repeated-payment fixture restores for the runtime action path")
            .into_game_state()
    }

    fn restore_current_coin_flip_fixture(
        mut state: GameState,
        pending: PendingCoinFlip,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        state.push_coin_flip_frame(pending);
        let current = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("current coin fixture serializes");
        serde_json::from_value::<ResolutionStateWire>(current)
            .expect("current coin-flip fixture restores for the runtime action path")
            .into_game_state()
    }

    fn restore_v1_proliferate_fixture(
        state: GameState,
        pending: PendingProliferateActions,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_proliferate_actions"] =
            serde_json::to_value(pending).expect("legacy proliferate serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        let wire: ResolutionStateWire =
            serde_json::from_value(v1).expect("v1 proliferate fixture converts through the wire");
        let current = serde_json::to_value(&wire).expect("converted fixture serializes");
        assert_eq!(
            current["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(current.get("resolution_frames").is_some());
        for field in legacy_resolution_wire_fields() {
            assert!(
                current.get(*field).is_none(),
                "current fixture must not write legacy field {field}"
            );
        }

        serde_json::from_value::<ResolutionStateWire>(current)
            .expect("current proliferate fixture restores for the runtime action path")
            .into_game_state()
    }

    fn restore_v1_mutate_merge_fixture(state: GameState, pending: PendingMutateMerge) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut typed = state.clone();
        typed.push_mutate_merge_frame(pending.clone());
        let typed = serde_json::to_value(ResolutionStateWire::from_game_state(typed)).unwrap();
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_mutate_merge"] =
            serde_json::to_value(pending).expect("legacy mutate-merge serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        for save in [&v1, &typed] {
            for allocator in ["next_command_ordinal", "next_settlement_node_ordinal"] {
                let mut exhausted = save.clone();
                exhausted["resolved_rules_journal"][allocator] = u64::MAX.into();
                let error = serde_json::from_value::<ResolutionStateWire>(exhausted).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("persisted resolved-rules journal is exhausted"),
                    "{error}"
                );
            }
        }
        let mut retired = serde_json::from_value::<ResolutionStateWire>(typed)
            .unwrap()
            .into_game_state();
        assert_eq!(
            retired.waiting_for,
            WaitingFor::Priority {
                player: retired.active_player
            }
        );
        assert!(retired.active_mutate_merge_frame().is_none());
        let before = retired.clone();
        apply_as_current(
            &mut retired,
            GameAction::ChooseMutateMergeSide {
                side: MergeSide::Top,
            },
        )
        .expect_err("the pinless typed choice is stale");
        assert_eq!(retired, before);

        let wire: ResolutionStateWire =
            serde_json::from_value(v1).expect("v1 mutate-merge fixture converts through the wire");
        let current = serde_json::to_value(&wire).expect("converted fixture serializes");
        assert_eq!(
            current["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(current.get("resolution_frames").is_some());
        for field in legacy_resolution_wire_fields() {
            assert!(
                current.get(*field).is_none(),
                "current fixture must not write legacy field {field}"
            );
        }

        serde_json::from_value::<ResolutionStateWire>(current)
            .expect("current mutate-merge fixture restores for the runtime action path")
            .into_game_state()
    }

    fn restore_v1_batch_delivery_fixture(
        state: GameState,
        pending: PendingBatchDeliveries,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_batch_deliveries"] =
            serde_json::to_value(pending).expect("legacy batch delivery serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 batch delivery fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_counter_moves_fixture(
        state: GameState,
        pending: PendingCounterMoveQueue,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_counter_moves"] =
            serde_json::to_value(pending).expect("legacy counter-moves serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 counter-moves fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_counter_removals_fixture(
        state: GameState,
        pending: PendingCounterRemovalQueue,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_counter_removals"] =
            serde_json::to_value(pending).expect("legacy counter-removals serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 counter-removals fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_counter_additions_fixture(
        state: GameState,
        pending: PendingCounterAdditionQueue,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_counter_additions"] =
            serde_json::to_value(pending).expect("legacy counter-additions serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 counter-additions fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_copy_token_fixture(
        state: GameState,
        pending: PendingCopyTokenResolution,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_copy_token_resolution"] =
            serde_json::to_value(pending).expect("legacy copy-token serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 copy-token fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_each_player_copy_chosen_fixture(
        state: GameState,
        pending: PendingEachPlayerCopyChosen,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_each_player_copy_chosen"] =
            serde_json::to_value(pending).expect("legacy each-player-copy-chosen serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 each-player-copy-chosen fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_ability_fixture(state: GameState, frame: AbilityContinuationFrame) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_continuation"] =
            serde_json::to_value(frame.pending).expect("legacy continuation serializes");
        if let Some(context) = frame.choose_zone_trigger_context {
            v1["pending_choose_zone_trigger_context"] =
                serde_json::to_value(context).expect("legacy trigger context serializes");
        }
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 ability fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_repeat_for_fixture(
        state: GameState,
        pending: PendingRepeatIteration,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_repeat_iteration"] =
            serde_json::to_value(pending).expect("legacy repeat-for serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 repeat-for fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_repeat_until_fixture(state: GameState, pending: PendingRepeatUntil) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_repeat_until"] =
            serde_json::to_value(pending).expect("legacy repeat-until serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 repeat-until fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_change_zone_fixture(
        state: GameState,
        pending: Option<PendingChangeZoneIteration>,
        devour_eligible_snapshot: Option<HashSet<ObjectId>>,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        if let Some(pending) = pending {
            v1["pending_change_zone_iteration"] =
                serde_json::to_value(pending).expect("legacy ChangeZone owner serializes");
        }
        if let Some(snapshot) = devour_eligible_snapshot {
            v1["devour_eligible_snapshot"] =
                serde_json::to_value(snapshot).expect("legacy Devour snapshot serializes");
        }
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 ChangeZone fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_choose_one_of_fixture(
        state: GameState,
        pending: PendingChooseOneOf,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_choose_one_of"] =
            serde_json::to_value(pending).expect("legacy choose-one-of serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 choose-one-of fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_vote_ballot_fixture(
        state: GameState,
        pending: PendingVoteBallotIteration,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_vote_ballot_iteration"] =
            serde_json::to_value(pending).expect("legacy vote-ballot serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 vote-ballot fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_per_player_zone_choice_fixture(
        state: GameState,
        pending: PendingPerPlayerZoneChoice,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_per_player_zone_choice"] =
            serde_json::to_value(pending).expect("legacy per-player choice serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 per-player choice fixture converts through the wire")
            .into_game_state()
    }

    fn restore_v1_per_category_zone_choice_fixture(
        state: GameState,
        pending: PendingPerCategoryZoneChoice,
    ) -> GameState {
        assert!(state.resolution_stack.is_empty());
        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_per_category_zone_choice"] =
            serde_json::to_value(pending).expect("legacy per-category choice serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 per-category choice fixture converts through the wire")
            .into_game_state()
    }

    fn assert_reserializes_current_only(state: GameState) {
        let current = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("resumed fixture serializes through the current resolution wire");
        assert_eq!(
            current["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(current.get("resolution_frames").is_some());
        for field in legacy_resolution_wire_fields() {
            assert!(
                current.get(*field).is_none(),
                "resumed current fixture must not write legacy field {field}"
            );
        }
    }

    fn v2_fixture_with_frames(state: GameState, frames: ResolutionStack) -> Value {
        let mut v2 = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("empty current fixture serializes");
        v2["resolution_state_version"] =
            Value::from(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION);
        v2["resolution_frames"] = serde_json::to_value(frames).expect("fixture frames serialize");
        strip_delivery_owner_fields(&mut v2);
        v2
    }

    #[test]
    fn dispatcher_resumes_only_the_active_frame() {
        let ResolutionFrame::MultiDraw(draw) = active_multi_draw_frame() else {
            unreachable!("helper constructs a multi-draw frame")
        };
        let mut state = GameState::new_two_player(157);
        state.park_ability_continuation(PendingContinuation::new(
            Box::new(resolved_draw(157)),
            &state,
        ));
        state.resolution_stack.push_multi_draw(draw);

        crate::game::effects::resume_resolution_frames(&mut state, &mut Vec::new());

        assert!(state.active_draw_sequence().is_none());
        assert!(
            state.active_ability_continuation().is_some(),
            "the dispatcher must not search below the active multi-draw frame"
        );
    }

    #[test]
    fn dispatcher_resumes_the_shipped_paused_draw_pair_without_popping_generically() {
        let ResolutionFrame::PostReplacement(drains) = paused_post_replacement_frame() else {
            unreachable!("helper constructs a post-replacement frame")
        };
        let ResolutionFrame::MultiDraw(draw) = active_multi_draw_frame() else {
            unreachable!("helper constructs a multi-draw frame")
        };
        let mut state = GameState::new_two_player(158);
        state
            .resolution_stack
            .install_adjacent_post_replacement_draw(
                ResolutionFrame::PostReplacement(drains),
                ResolutionFrame::MultiDraw(draw),
            )
            .expect("fixture installs the shipped adjacent pair");
        crate::game::effects::resume_resolution_frames(&mut state, &mut Vec::new());

        assert!(state.active_draw_sequence().is_none());
        assert!(
            state.resolution_stack.is_empty(),
            "the draw authority retires only its completed child and paused parent"
        );
    }

    fn resume_priority_fixture(mut state: GameState) -> GameState {
        apply_as_current(&mut state, GameAction::PassPriority)
            .expect("priority action resumes the legacy resolution drain");
        state
    }

    #[test]
    fn structural_operations_are_top_only_and_full_drain_is_explicit() {
        let mut stack = ResolutionStack::default();
        assert!(stack.is_empty());
        assert_eq!(
            stack.insert_parent_of_active(continuation_frame(1)),
            Err(ResolutionStackError::NoActiveChild)
        );
        let empty_boundary = stack.capture_child_boundary();
        assert_eq!(
            stack.insert_parent_at_child_boundary(continuation_frame(1), empty_boundary),
            Err(ResolutionStackError::NoActiveChild)
        );

        stack.push_inner(ResolutionFrame::PostReplacement(
            PostReplacementDrainStack::default(),
        ));
        stack.push_inner(continuation_frame(2));
        stack
            .insert_parent_of_active(ResolutionFrame::PostReplacement(
                PostReplacementDrainStack::default(),
            ))
            .expect("active child accepts an immediate parent");
        assert_eq!(
            stack.iter().map(ResolutionFrame::kind).collect::<Vec<_>>(),
            vec![
                FrameKind::PostReplacement,
                FrameKind::PostReplacement,
                FrameKind::AbilityContinuation,
            ]
        );
        let at_top = stack.capture_child_boundary();
        assert_eq!(
            stack.insert_parent_at_child_boundary(continuation_frame(3), at_top),
            Err(ResolutionStackError::InvalidChildBoundary {
                child_stack_start: at_top,
                stack_len: stack.len(),
            })
        );

        assert_eq!(
            stack.pop_expected(FrameKind::CoinFlip),
            Err(ResolutionStackError::UnexpectedTop {
                expected: FrameKind::CoinFlip,
                actual: FrameKind::AbilityContinuation,
            })
        );
        stack
            .replace_active(ResolutionFrame::PostReplacement(
                PostReplacementDrainStack::default(),
            ))
            .expect("top frame can be re-parked atomically");
        while !stack.is_empty() {
            let kind = stack.last().expect("non-empty stack has top").kind();
            stack
                .pop_expected(kind)
                .expect("full drain consumes only the top frame");
        }
        assert_eq!(
            stack.pop_expected(FrameKind::CoinFlip),
            Err(ResolutionStackError::Empty)
        );
    }

    /// A producer whose only child is the draw of an active paused
    /// post-replacement/draw pair (the `PostReplacement` half below its
    /// boundary): a continuation parent goes outside the whole pair, and any
    /// other parent keeps the boundary placement, between the halves.
    #[test]
    fn a_boundary_child_draw_of_a_paused_pair_moves_only_a_continuation_outside_it() {
        let paired_stack = || {
            let mut stack = ResolutionStack::default();
            stack.push_inner(paused_post_replacement_frame());
            let boundary = stack.capture_child_boundary();
            stack.push_inner(active_multi_draw_frame());
            assert!(stack.has_active_post_replacement_draw_pair());
            (stack, boundary)
        };

        let (mut stack, boundary) = paired_stack();
        stack
            .insert_parent_at_child_boundary(continuation_frame(1), boundary)
            .expect("a continuation parent is placed outside the pair");
        assert_eq!(
            stack.iter().map(ResolutionFrame::kind).collect::<Vec<_>>(),
            vec![
                FrameKind::AbilityContinuation,
                FrameKind::PostReplacement,
                FrameKind::MultiDraw,
            ]
        );
        assert!(stack.has_active_post_replacement_draw_pair());

        let (mut stack, boundary) = paired_stack();
        stack
            .insert_parent_at_child_boundary(batch_delivery_frame(2), boundary)
            .expect("a non-continuation parent keeps the boundary placement");
        assert_eq!(
            stack.iter().map(ResolutionFrame::kind).collect::<Vec<_>>(),
            vec![
                FrameKind::PostReplacement,
                FrameKind::BatchDelivery,
                FrameKind::MultiDraw,
            ]
        );
    }

    #[test]
    fn direct_choice_gate_must_match_the_waiting_prompt() {
        let frame = ResolutionFrame::CoinFlip(PendingCoinFlip {
            source_id: ObjectId(5),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        });
        let mut stack = ResolutionStack::default();
        stack.push_inner(frame);
        stack
            .validate(&WaitingFor::CoinFlipKeepChoice {
                player: PlayerId(0),
                sets: vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]],
                call: None,
            })
            .expect("coin-flip frame owns its coin-flip prompt");
        assert_eq!(
            stack.validate(&WaitingFor::Priority {
                player: PlayerId(0),
            }),
            Err(ResolutionStackError::PromptMismatch {
                frame: FrameKind::CoinFlip,
                waiting_for: "Priority",
            })
        );

        let mut optional_effect = ResolutionStack::default();
        optional_effect.push_inner(ResolutionFrame::OptionalEffect(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(resolved_draw(6)),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: OptionalEffectPromptOwner::Frame,
        }));
        optional_effect
            .validate(&WaitingFor::OpponentMayChoice {
                player: PlayerId(1),
                source_id: ObjectId(6),
                source_display_name: Default::default(),
                decision_subject_id: None,
                description: None,
                remaining: Vec::new(),
            })
            .expect("optional-effect frame owns an opponent-may prompt");
        optional_effect.push_inner(continuation_frame(7));
        assert_eq!(
            optional_effect.validate(&WaitingFor::OpponentMayChoice {
                player: PlayerId(1),
                source_id: ObjectId(6),
                source_display_name: Default::default(),
                decision_subject_id: None,
                description: None,
                remaining: Vec::new(),
            }),
            Err(ResolutionStackError::InvalidPayload {
                frame: FrameKind::OptionalEffect,
                message: "a direct-choice owner is buried below another resolution frame"
                    .to_string(),
            })
        );
        optional_effect
            .pop_expected(FrameKind::AbilityContinuation)
            .expect("test continuation restores the direct-choice top");
        optional_effect.push_inner(ResolutionFrame::CoinFlip(PendingCoinFlip {
            source_id: ObjectId(6),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        }));
        assert_eq!(
            optional_effect.validate(&WaitingFor::CoinFlipKeepChoice {
                player: PlayerId(0),
                sets: vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]],
                call: None,
            }),
            Err(ResolutionStackError::MultipleDirectChoiceOwners)
        );
    }

    #[test]
    fn v2_replayed_resolution_optional_payment_prompt_requires_optional_effect_frame() {
        let waiting_for = WaitingFor::ResolutionOptionalPaymentChoice {
            player: PlayerId(0),
            source_id: ObjectId(8),
            costs: Vec::new(),
        };

        let mut repeated_state = GameState::new_two_player(8);
        repeated_state.waiting_for = waiting_for.clone();
        let mut repeated_frames = ResolutionStack::default();
        repeated_frames.push_inner(ResolutionFrame::RepeatedOptionalPayment(
            RepeatedOptionalPaymentFrame {
                pending: Some(Box::new(PendingRepeatedOptionalPayment {
                    payment_unit: Box::new(resolved_draw(8)),
                    reflexive: Box::new(resolved_draw(9)),
                    remaining: 1,
                })),
                optional_cost_payments_this_resolution: 0,
            },
        ));
        let repeated_payload = v2_fixture_with_frames(repeated_state, repeated_frames);
        let error = serde_json::from_value::<ResolutionStateWire>(repeated_payload)
            .expect_err("a replayed repeated-payment frame cannot own the Phase 1 prompt");
        assert!(
            error
                .to_string()
                .contains("ResolutionOptionalPaymentChoice"),
            "the wire rejection must identify the mismatched prompt: {error}"
        );

        let mut optional_state = GameState::new_two_player(10);
        optional_state.waiting_for = waiting_for;
        let mut optional_frames = ResolutionStack::default();
        optional_frames.push_inner(ResolutionFrame::OptionalEffect(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(resolved_draw(10)),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: OptionalEffectPromptOwner::Frame,
        }));
        let optional_payload = v2_fixture_with_frames(optional_state, optional_frames);
        let restored: ResolutionStateWire = serde_json::from_value(optional_payload)
            .expect("an OptionalEffect frame owns the Phase 1 prompt after deserialize");
        let replayed = serde_json::to_value(restored).expect("restored state reserializes");
        serde_json::from_value::<ResolutionStateWire>(replayed)
            .expect("the accepted OptionalEffect prompt remains valid on replay");
    }

    #[test]
    fn serde_round_trip_preserves_adjacent_and_separated_same_kind_frames() {
        let mut stack = ResolutionStack::default();
        stack.push_inner(change_zone_frame(1));
        stack.push_inner(change_zone_frame(2));
        stack.push_inner(continuation_frame(3));
        stack.push_inner(ResolutionFrame::PostReplacement(
            PostReplacementDrainStack::default(),
        ));
        stack.push_inner(continuation_frame(4));

        let encoded = serde_json::to_value(&stack).expect("typed stack serializes");
        let decoded: ResolutionStack =
            serde_json::from_value(encoded).expect("typed stack deserializes");
        assert_eq!(
            decoded
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::ChangeZone,
                FrameKind::ChangeZone,
                FrameKind::AbilityContinuation,
                FrameKind::PostReplacement,
                FrameKind::AbilityContinuation,
            ]
        );
        decoded
            .validate(&WaitingFor::Priority {
                player: PlayerId(0),
            })
            .expect("after-child frames are valid at their resumable boundary");
    }

    #[test]
    fn shipped_paused_drain_and_active_draw_install_and_complete_as_an_adjacent_pair() {
        let parent = paused_post_replacement_frame();
        let child = active_multi_draw_frame();
        let mut stack = ResolutionStack::default();
        stack
            .install_adjacent_post_replacement_draw(parent, child)
            .expect("paused drain and active draw form the shipped adjacent pair");
        assert_eq!(
            stack.iter().map(ResolutionFrame::kind).collect::<Vec<_>>(),
            vec![FrameKind::PostReplacement, FrameKind::MultiDraw]
        );
        let encoded = serde_json::to_value(&stack).expect("paired stack serializes");
        let decoded: ResolutionStack =
            serde_json::from_value(encoded).expect("paired stack deserializes");
        assert_eq!(decoded, stack);

        let completed = stack
            .complete_adjacent_post_replacement_draw()
            .expect("completion inspects only the active child and its predecessor");
        assert_eq!(completed.kind(), FrameKind::MultiDraw);
        assert_eq!(
            stack.last().map(ResolutionFrame::kind),
            Some(FrameKind::PostReplacement)
        );
    }

    fn parked_cipher_encode_frame() -> ResolutionFrame {
        ResolutionFrame::CipherEncode(PendingCipherEncode {
            stage: CipherEncodeStage::Parked,
            card_id: ObjectId(41),
            controller: PlayerId(0),
            creatures: vec![ObjectId(42)],
        })
    }

    fn opponent_may_owner_frame() -> ResolutionFrame {
        ResolutionFrame::OptionalEffect(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(resolved_draw(7)),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: OptionalEffectPromptOwner::Frame,
        })
    }

    fn opponent_may_prompt() -> WaitingFor {
        WaitingFor::OpponentMayChoice {
            player: PlayerId(1),
            source_id: ObjectId(7),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            remaining: Vec::new(),
        }
    }

    /// Parking answers from the stack's shape, and every shape has an answer.
    ///
    /// The three placements are exhaustive over what can be beneath a live
    /// prompt: no frame at all (a discard prompt owns none), an ordinary active
    /// child, or a paused post-replacement/draw pair whose adjacency
    /// `validate` protects (CR 614.11a + CR 121.6b).
    #[test]
    fn parking_beneath_a_live_prompt_places_a_frame_by_stack_shape() {
        let mut empty = ResolutionStack::default();
        assert_eq!(
            empty.park_beneath_live_prompt(parked_cipher_encode_frame()),
            ParkedFramePlacement::OnlyFrame
        );
        assert_eq!(
            empty.iter().map(ResolutionFrame::kind).collect::<Vec<_>>(),
            vec![FrameKind::CipherEncode]
        );

        let mut ordinary = ResolutionStack::default();
        ordinary.push_inner(opponent_may_owner_frame());
        assert_eq!(
            ordinary.park_beneath_live_prompt(parked_cipher_encode_frame()),
            ParkedFramePlacement::BelowActiveChild
        );
        assert_eq!(
            ordinary
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![FrameKind::CipherEncode, FrameKind::OptionalEffect],
            "the ordinary case still parks immediately below the active child"
        );
        ordinary
            .validate(&opponent_may_prompt())
            .expect("a parked frame owns no prompt, so the live one keeps its owner");
    }

    /// The shape the #7496 review named: the pair must not be split.
    ///
    /// Both admitted forms are covered — the pair as the active operation, and
    /// the pair beneath the single direct-choice owner `validate` allows above
    /// it. The second is the one a "below the top" insert gets wrong, and the
    /// last assertion measures exactly that rather than asserting it.
    #[test]
    fn parking_stays_outside_a_paused_post_replacement_draw_pair() {
        let mut pair_active = ResolutionStack::default();
        pair_active
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("the fixture is the shipped adjacent pair");
        assert_eq!(
            pair_active.park_beneath_live_prompt(parked_cipher_encode_frame()),
            ParkedFramePlacement::OutsidePausedDrawPair
        );
        assert_eq!(
            pair_active
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::CipherEncode,
                FrameKind::PostReplacement,
                FrameKind::MultiDraw
            ],
            "the parked frame goes beneath the pair, never between its halves"
        );

        let mut pair_under_owner = ResolutionStack::default();
        pair_under_owner
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("the fixture is the shipped adjacent pair");
        pair_under_owner.push_inner(opponent_may_owner_frame());
        assert_eq!(
            pair_under_owner.park_beneath_live_prompt(parked_cipher_encode_frame()),
            ParkedFramePlacement::OutsidePausedDrawPair
        );
        assert_eq!(
            pair_under_owner
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::CipherEncode,
                FrameKind::PostReplacement,
                FrameKind::MultiDraw,
                FrameKind::OptionalEffect
            ]
        );
        pair_under_owner
            .validate(&opponent_may_prompt())
            .expect("parking outside the pair leaves both the pair and the prompt intact");

        // What the placement is FOR: the same frame inserted below the top
        // instead lands between the pair's halves, and the stack rejects it.
        let mut naive = ResolutionStack::default();
        naive
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("the fixture is the shipped adjacent pair");
        naive.push_inner(opponent_may_owner_frame());
        naive
            .insert_parent_of_active(parked_cipher_encode_frame())
            .expect("the structural insert itself succeeds — it is validation that refuses");
        assert!(
            matches!(
                naive.validate(&opponent_may_prompt()),
                Err(ResolutionStackError::InvalidAdjacentPair(_))
            ),
            "inserting below the top splits the pair, which is why placement is the \
             stack's decision and not the caller's"
        );
    }

    /// CR 614.11a + CR 121.6b: the frames of a replacement that interrupted a draw
    /// sequence sit above the draw and finish first; the drawing resolution's own
    /// later instruction waits beneath both. A drain that made the draw itself keeps
    /// its later instruction outside the pair.
    #[test]
    fn an_interrupted_draw_waits_beneath_its_replacement() {
        let pair = |interrupted: bool| {
            let draw = active_multi_draw_frame();
            let ResolutionFrame::MultiDraw(sequences) = &draw else {
                unreachable!("the fixture is a multi-draw frame")
            };
            let draw_id = sequences.draw_sequences.active().map(|draw| draw.frame_id);
            let mut parent = paused_post_replacement_frame();
            let ResolutionFrame::PostReplacement(drains) = &mut parent else {
                unreachable!("the fixture is a post-replacement frame")
            };
            drains
                .resident_mut()
                .expect("the fixture has a paused resident")
                .interrupted_draw = draw_id.filter(|_| interrupted);
            let mut stack = ResolutionStack::default();
            stack.push_inner(parent);
            stack.push_inner(draw);
            stack
        };
        let priority = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let mut replacement = pair(true);
        assert_eq!(
            replacement.tail_placement_around_interrupted_draw(true),
            Some(InterruptedDrawTail::AboveDraw)
        );
        replacement.push_inner(continuation_frame(9));
        replacement
            .validate(&priority)
            .expect("the replacement's own instruction may wait above the draw");
        assert_eq!(
            replacement.tail_placement_around_interrupted_draw(true),
            None,
            "the replacement's own frames nest as usual"
        );
        assert_eq!(
            replacement.tail_placement_around_interrupted_draw(false),
            Some(InterruptedDrawTail::OutsideDraw)
        );
        let ResolutionFrame::AbilityContinuation(later) = continuation_frame(10) else {
            unreachable!("the fixture is a continuation frame")
        };
        replacement
            .insert_ability_continuation_outside_interrupted_draw(later)
            .expect("the interrupted draw keeps its parent");
        assert_eq!(
            replacement
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::AbilityContinuation,
                FrameKind::PostReplacement,
                FrameKind::MultiDraw,
                FrameKind::AbilityContinuation,
            ]
        );
        replacement
            .validate(&priority)
            .expect("a later instruction beneath the pair leaves it intact");

        let mut own_draw = pair(false);
        assert_eq!(own_draw.tail_placement_around_interrupted_draw(true), None);
        own_draw.push_inner(continuation_frame(9));
        assert!(matches!(
            own_draw.validate(&priority),
            Err(ResolutionStackError::InvalidAdjacentPair(_))
        ));
    }

    #[test]
    fn adjacent_pair_operations_never_search_for_a_non_top_parent() {
        let mut stack = ResolutionStack::default();
        stack.push_inner(paused_post_replacement_frame());
        stack.push_inner(continuation_frame(9));
        stack.push_inner(active_multi_draw_frame());
        let before = stack.clone();
        let error = stack
            .complete_adjacent_post_replacement_draw()
            .expect_err("a non-adjacent parent must not be discovered by search");
        assert!(matches!(
            error,
            ResolutionStackError::InvalidAdjacentPair(_)
        ));
        assert_eq!(stack, before, "failed paired completion is atomic");

        let mut empty = ResolutionStack::default();
        let before = empty.clone();
        assert!(empty
            .install_adjacent_post_replacement_draw(
                ResolutionFrame::PostReplacement(PostReplacementDrainStack::default()),
                active_multi_draw_frame(),
            )
            .is_err());
        assert_eq!(empty, before, "failed paired installation is atomic");
    }

    // Real cards: wire/persistence test, not a card-behavior test. Persistence/wire test: a Krark's
    // Thumb keep-choice coin frame with no branches, written as v1 legacy pending_coin_flip without
    // bindings, is refused; the current frame-stack wire restores it. The in-flight card state it
    // persists: Krark's Thumb ("If you would flip a coin, instead flip two coins and ignore one.").
    #[test]
    fn resolution_state_wire_refuses_v1_coin_without_legacy_projection() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::CoinFlipKeepChoice {
            player: PlayerId(0),
            sets: vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]],
            call: None,
        };
        let pending = PendingCoinFlip {
            source_id: ObjectId(5),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        };

        let mut v1 = serde_json::to_value(&state).expect("legacy state serializes");
        v1["pending_coin_flip"] =
            serde_json::to_value(&pending).expect("legacy coin flip serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        v1["pending_coin_flip"]
            .as_object_mut()
            .unwrap()
            .remove("bound_branches");
        let error = serde_json::from_value::<ResolutionStateWire>(v1)
            .expect_err("even an old bare coin frame is refused")
            .to_string();
        assert!(
            error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
            "{error}"
        );
        state.push_coin_flip_frame(pending.clone());
        let current = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("current wire serializes");
        assert_eq!(
            current["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(current.get("resolution_frames").is_some());
        assert!(current.get("pending_coin_flip").is_none());

        let restored: ResolutionStateWire = serde_json::from_value(current)
            .expect("current frame state restores for the runtime action");
        assert_eq!(
            restored.into_game_state().active_coin_flip_frame(),
            Some(&pending)
        );
    }

    #[test]
    fn resolution_state_wire_refuses_v1_coin_bound_legacy_carriers() {
        let state = GameState::new_two_player(42);
        let mut chain = resolved_draw(5);
        chain.context.coin_branch_slot_base = Some(Vec::new());
        let bound_carrier = serde_json::to_value(PendingContinuation::new(Box::new(chain), &state))
            .expect("the bound continuation serializes");
        let mut v1 = serde_json::to_value(&state).expect("legacy state serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        for key in ["pending_continuation", "pending_spell_resolution"] {
            // Inspect raw bindings before attempting either legacy carrier decode.
            let mut bound = v1.clone();
            bound[key] = bound_carrier.clone();
            let error = serde_json::from_value::<ResolutionStateWire>(bound)
                .expect_err("a legacy carrier cannot recover announcement provenance")
                .to_string();
            assert!(
                error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
                "{key}: {error}"
            );
        }

        for null_carriers in [false, true] {
            let mut idle = v1.clone();
            if null_carriers {
                idle["pending_continuation"] = Value::Null;
                idle["pending_spell_resolution"] = Value::Null;
            }
            let restored = serde_json::from_value::<ResolutionStateWire>(idle)
                .expect("absent or null legacy carriers do not imply coin bindings")
                .into_game_state();
            assert_eq!(restored, state);
        }
    }

    /// Legacy kind syntax is recognized independently of frame restorability.
    #[test]
    fn coin_flip_kind_reader_maps_every_legacy_kind() {
        let read = |json: Value| {
            serde_json::from_value::<PendingCoinFlipKind>(json)
                .expect("every coin-flip kind shape is readable")
        };

        // Legacy kinds map totally and losslessly.
        assert_eq!(
            read(serde_json::json!("Single")),
            PendingCoinFlipKind::Exactly { remaining: 0 }
        );
        assert_eq!(
            read(serde_json::json!({ "FlipN": { "remaining": 2 } })),
            PendingCoinFlipKind::Exactly { remaining: 2 }
        );
        assert_eq!(
            read(serde_json::json!({ "UntilLose": { "wins_so_far": 0 } })),
            PendingCoinFlipKind::UntilLoss { wins_so_far: 0 }
        );
        assert_eq!(
            read(serde_json::json!({ "UntilLose": { "wins_so_far": 3 } })),
            PendingCoinFlipKind::UntilLoss { wins_so_far: 3 }
        );

        // Positive control: the current kinds round-trip, and are written in the current shape.
        for kind in [
            PendingCoinFlipKind::Exactly { remaining: 4 },
            PendingCoinFlipKind::UntilLoss { wins_so_far: 7 },
        ] {
            let written = serde_json::to_value(&kind).expect("current kind serializes");
            assert_eq!(read(written.clone()), kind);
            assert!(
                written.get("Exactly").is_some() || written.get("UntilLoss").is_some(),
                "current kinds are written as named-field variants, got {written}"
            );
        }

        // A v1 `pending_coin_flip` carrying the legacy `Single` kind converts through
        // `ResolutionStateWire` onto the current frame.
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::CoinFlipKeepChoice {
            player: PlayerId(0),
            sets: vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]],
            call: None,
        };
        let expected = PendingCoinFlip {
            source_id: ObjectId(5),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        };
        let mut v1 = serde_json::to_value(&state).expect("legacy state serializes");
        let mut legacy_frame = serde_json::to_value(&expected).expect("frame serializes");
        legacy_frame["kind"] = serde_json::json!("Single");
        v1["pending_coin_flip"] = legacy_frame;
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        v1["pending_coin_flip"]
            .as_object_mut()
            .unwrap()
            .remove("bound_branches");
        let error = serde_json::from_value::<ResolutionStateWire>(v1)
            .expect_err("a legacy Single frame cannot recover bindings")
            .to_string();
        assert!(
            error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
            "{error}"
        );
    }

    /// A v29 prompt offered the coins of one flip as booleans; it restores as one set with
    /// its call (CR 705.2), a v27 prompt restores without one, and the frame keeps the flips
    /// the run still owes. A payload of the current version with
    /// the old fields, a prompt without a set or with an empty one, and an old prompt that
    /// keeps two coins are refused.
    #[test]
    fn a_single_flip_coin_keep_prompt_restores_as_one_set() {
        let mut state = GameState::new_two_player(42);
        let sets = vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]];
        state
            .install_direct_choice_frame(
                ResolutionFrame::CoinFlip(PendingCoinFlip {
                    source_id: ObjectId(5),
                    controller: PlayerId(0),
                    flipper: PlayerId(0),
                    win_effect: None,
                    lose_effect: None,
                    kind: PendingCoinFlipKind::Exactly { remaining: 2 },
                    chain_root_targets: Vec::new(),
                    branch_context: FlipBranchContext::default(),
                    trigger_context: None,
                }),
                WaitingFor::CoinFlipKeepChoice {
                    player: PlayerId(0),
                    sets: sets.clone(),
                    call: None,
                },
            )
            .expect("the prompt owns its frame");
        let current = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("the parked run serializes");
        let read = |wire: Value| serde_json::from_value::<ResolutionStateWire>(wire);
        let mut v27 = current.clone();
        v27["resolution_state_version"] = Value::from(27);
        v27["waiting_for"]["data"] =
            serde_json::json!({ "player": 0, "results": [true, false], "keep_count": 1 });

        let mut v29 = v27.clone();
        v29["resolution_state_version"] = Value::from(29);
        v29["waiting_for"]["data"]["call"] = Value::from("FaceOnly");

        for (wire, call) in [
            (current.clone(), None),
            (v27.clone(), None),
            (v29, Some(CoinFlipCall::FaceOnly)),
        ] {
            let restored = read(wire).expect("the prompt restores").into_game_state();
            assert_eq!(
                restored.waiting_for,
                WaitingFor::CoinFlipKeepChoice {
                    player: PlayerId(0),
                    sets: sets.clone(),
                    call,
                }
            );
            assert_eq!(
                restored
                    .active_coin_flip_frame()
                    .map(|frame| frame.kind.clone()),
                Some(PendingCoinFlipKind::Exactly { remaining: 2 })
            );
        }

        let mut mislabelled = v27.clone();
        mislabelled["resolution_state_version"] = current["resolution_state_version"].clone();
        let mut two_kept = v27;
        two_kept["waiting_for"]["data"]["keep_count"] = Value::from(2);
        let mut no_set = current.clone();
        no_set["waiting_for"]["data"]["sets"] = serde_json::json!([]);
        let mut empty_set = current;
        empty_set["waiting_for"]["data"]["sets"] = serde_json::json!([["Won", "Lost"], []]);
        for (label, wire) in [
            ("old fields under the current version", mislabelled),
            ("two kept coins", two_kept),
            ("no set", no_set),
            ("an empty set", empty_set),
        ] {
            assert!(read(wire).is_err(), "{label} must be refused");
        }
    }

    /// A run beneath a paused branch waits for its child, not for a keep prompt, even when
    /// it owes nothing but its end.
    #[test]
    fn a_coin_run_beneath_a_branch_waits_for_its_child() {
        for (kind, owes_work) in [
            (
                PendingCoinFlipKind::Settling {
                    kept: vec![CoinFlipResult::Won],
                    remaining: 0,
                    indicated: None,
                    call: Some(CoinFlipCall::FaceOnly),
                },
                true,
            ),
            (
                PendingCoinFlipKind::Settling {
                    kept: Vec::new(),
                    remaining: 0,
                    indicated: Some(CoinFlipResult::Won),
                    call: None,
                },
                false,
            ),
            (PendingCoinFlipKind::Rewards { owed_wins: 2 }, true),
            (PendingCoinFlipKind::Rewards { owed_wins: 0 }, false),
        ] {
            let written = serde_json::to_value(&kind).expect("the kind serializes");
            assert_eq!(
                serde_json::from_value::<PendingCoinFlipKind>(written).expect("the kind reads"),
                kind
            );
            assert_eq!(kind.owes_work_after_branch(), owes_work);
            let frame = ResolutionFrame::CoinFlip(PendingCoinFlip {
                source_id: ObjectId(5),
                controller: PlayerId(0),
                flipper: PlayerId(0),
                win_effect: None,
                lose_effect: None,
                kind,
                chain_root_targets: Vec::new(),
                branch_context: FlipBranchContext::default(),
                trigger_context: None,
            });
            assert!(matches!(frame.gate(), FrameGate::AfterChild));
        }
    }

    #[test]
    fn resolution_wire_keeps_all_legacy_readers_available() {
        let state = GameState::new_two_player(57);
        for version in 1..=LEGACY_UNCARRIED_WITH_ENTRY_EFFECT_RESOLUTION_STATE_WIRE_VERSION {
            let mut value = if version == LEGACY_RESOLUTION_STATE_WIRE_VERSION {
                serde_json::to_value(&state).unwrap()
            } else {
                serde_json::to_value(ResolutionStateWire::from_game_state(state.clone())).unwrap()
            };
            value["resolution_state_version"] = Value::from(version);
            let restored = serde_json::from_value::<ResolutionStateWire>(value)
                .expect("every historical reader remains available")
                .into_game_state();
            assert_eq!(restored.players, state.players);
            assert!(restored.resolution_stack.is_empty());
        }
    }

    #[test]
    fn resolution_state_wire_keeps_choose_from_zone_context_with_its_continuation() {
        let state = GameState::new_two_player(43);
        let context = ResolvingTriggerContext {
            event: None,
            events: Vec::new(),
            match_count: Some(2),
            damage_total: None,
            die_result: None,
        };
        let restored = restore_v1_ability_fixture(
            state,
            AbilityContinuationFrame {
                pending: PendingContinuation::new(
                    Box::new(resolved_draw(43)),
                    &GameState::new_two_player(43),
                ),
                choose_zone_trigger_context: Some(context.clone()),
            },
        );
        let wire = ResolutionStateWire::from_game_state(restored);
        let current = serde_json::to_value(&wire).expect("current wire serializes");
        assert!(current.get("pending_choose_zone_trigger_context").is_none());

        let restored: ResolutionStateWire = serde_json::from_value(current)
            .expect("current continuation sidecar projects for runtime");
        assert_eq!(
            restored
                .into_game_state()
                .active_ability_continuation_frame()
                .and_then(|frame| frame.choose_zone_trigger_context.clone()),
            Some(context)
        );
    }

    #[test]
    fn captured_child_boundaries_order_by_stack_growth() {
        let mut stack = ResolutionStack::default();
        let empty = stack.capture_child_boundary();

        stack.push_inner(continuation_frame(1));
        let after_push = stack.capture_child_boundary();
        assert!(after_push > empty);

        stack
            .pop_expected(FrameKind::AbilityContinuation)
            .expect("the pushed continuation is the top frame");
        assert_eq!(stack.capture_child_boundary(), empty);
    }

    #[test]
    fn change_zone_repark_keeps_a_distinct_nested_change_zone_child() {
        let ResolutionFrame::ChangeZone(outer) = change_zone_frame(160) else {
            unreachable!("helper constructs a ChangeZone frame")
        };
        let mut replacement = outer
            .pending
            .clone()
            .expect("helper constructs a parked ChangeZone iteration");
        replacement.source_id = ObjectId(162);

        let ResolutionFrame::ChangeZone(mut child) = change_zone_frame(161) else {
            unreachable!("helper constructs a ChangeZone frame")
        };
        child
            .pending
            .as_mut()
            .expect("helper constructs a parked ChangeZone iteration")
            .logical_zone_change_group
            .logical_group_id = LogicalZoneChangeGroupId(161);

        let mut stack = ResolutionStack::default();
        stack.push_inner(ResolutionFrame::ChangeZone(outer));
        let boundary = stack.capture_child_boundary();
        stack.push_inner(ResolutionFrame::ChangeZone(child));

        stack
            .replace_change_zone_parent_at_child_boundary(replacement, boundary)
            .expect("the outer ChangeZone owner remains immediately below its child");

        let frames = stack.iter().collect::<Vec<_>>();
        assert!(matches!(
            frames.as_slice(),
            [ResolutionFrame::ChangeZone(outer), ResolutionFrame::ChangeZone(child)]
                if outer.pending.as_ref().is_some_and(|pending| pending.source_id == ObjectId(162))
                    && child.pending.as_ref().is_some_and(|pending| pending.source_id == ObjectId(161))
        ));
    }

    #[test]
    fn resolution_state_wire_keeps_devour_snapshot_without_a_change_zone_iteration() {
        let state = GameState::new_two_player(44);
        let snapshot = HashSet::from([ObjectId(7), ObjectId(8)]);
        let restored = restore_v1_change_zone_fixture(state, None, Some(snapshot.clone()));
        let wire = ResolutionStateWire::from_game_state(restored);
        let current = serde_json::to_value(&wire).expect("current wire serializes");
        assert!(current.get("devour_eligible_snapshot").is_none());

        let restored: ResolutionStateWire =
            serde_json::from_value(current).expect("current devour sidecar projects for runtime");
        assert_eq!(
            restored.into_game_state().active_devour_eligible_snapshot(),
            Some(&snapshot)
        );
    }

    #[test]
    fn resolution_state_wire_keeps_payment_count_after_its_driver_has_finished() {
        let state = GameState::new_two_player(45);

        let mut v1 = serde_json::to_value(&state).expect("legacy state serializes");
        v1["optional_cost_payments_this_resolution"] = Value::from(2);
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let wire: ResolutionStateWire =
            serde_json::from_value(v1).expect("v1 payment count converts through frames");
        let current = serde_json::to_value(&wire).expect("current wire serializes");
        assert!(current
            .get("optional_cost_payments_this_resolution")
            .is_none());

        let restored: ResolutionStateWire =
            serde_json::from_value(current).expect("current payment count projects for runtime");
        assert_eq!(
            restored
                .into_game_state()
                .active_repeated_optional_payment_frame()
                .map(|frame| frame.optional_cost_payments_this_resolution),
            Some(2)
        );
    }

    #[test]
    fn resolution_state_wire_converts_the_shipped_paused_drain_pair_atomically() {
        let ResolutionFrame::PostReplacement(drains) = paused_post_replacement_frame() else {
            unreachable!("test helper constructs a post-replacement frame")
        };
        let ResolutionFrame::MultiDraw(draw) = active_multi_draw_frame() else {
            unreachable!("test helper constructs a multi-draw frame")
        };
        let mut v1 = serde_json::to_value(GameState::new_two_player(42))
            .expect("legacy paired state serializes");
        v1["post_replacement_drains"] =
            serde_json::to_value(drains).expect("paused drain serializes");
        let mut draw_sequences =
            serde_json::to_value(draw.draw_sequences).expect("active draw serializes");
        strip_delivery_owner_fields(&mut draw_sequences);
        v1["draw_sequences"] = draw_sequences;
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        let wire: ResolutionStateWire =
            serde_json::from_value(v1).expect("paused drain and draw become one adjacent pair");
        let current = serde_json::to_value(&wire).expect("converted pair serializes");
        let frames: ResolutionStack = serde_json::from_value(current["resolution_frames"].clone())
            .expect("frame payload parses");
        assert_eq!(
            frames.iter().map(ResolutionFrame::kind).collect::<Vec<_>>(),
            vec![FrameKind::PostReplacement, FrameKind::MultiDraw]
        );
    }

    #[test]
    fn resolution_state_wire_rejects_missing_unknown_and_mixed_versions() {
        let state = GameState::new_two_player(42);
        let wire = ResolutionStateWire::from_game_state(state);
        let current = serde_json::to_value(wire).expect("current wire serializes");

        let mut missing = current.clone();
        missing
            .as_object_mut()
            .expect("wire is an object")
            .remove("resolution_state_version");
        assert!(serde_json::from_value::<ResolutionStateWire>(missing).is_err());

        let mut unknown = current.clone();
        unknown["resolution_state_version"] = Value::from(99);
        assert!(serde_json::from_value::<ResolutionStateWire>(unknown).is_err());

        let mut mixed = current;
        mixed["pending_coin_flip"] = Value::Null;
        assert!(serde_json::from_value::<ResolutionStateWire>(mixed).is_err());
    }

    #[test]
    fn validation_rejects_a_paused_drain_pair_buried_below_another_frame() {
        let mut stack = ResolutionStack::default();
        stack
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("pair installs");
        stack.push_inner(continuation_frame(9));
        assert!(matches!(
            stack.validate(&WaitingFor::Priority {
                player: PlayerId(0)
            }),
            Err(ResolutionStackError::InvalidAdjacentPair(_))
        ));
    }

    /// **U3-a — discriminating(U3).** CR 614.11a + CR 121.6b: a replaced draw
    /// inside a draw sequence completes every action the replacement requires
    /// before the sequence resumes. When one of those actions is a player's
    /// choice, the game rests on that choice with the draw sequence still parked
    /// beneath it — so the paired multi-draw child legitimately sits one below the
    /// stack top while the frame that owns the live prompt sits on it.
    ///
    /// The paired negative is the shipped
    /// `validation_rejects_a_paused_drain_pair_buried_below_another_frame`, which
    /// buries the same pair below an `AbilityContinuation` (a
    /// `FrameGate::AfterChild` frame) and must stay red — that is the shape this
    /// guard exists to catch: the draw's own later instruction parked ABOVE the
    /// draw instead of outside the pair.
    #[test]
    fn validation_admits_the_live_direct_choice_owner_above_a_paused_drain_pair() {
        let optional_effect_frame = || {
            ResolutionFrame::OptionalEffect(OptionalEffectFrame {
                completed_look: Default::default(),
                parked_poll: None,
                ability: Box::new(resolved_draw(81)),
                trigger_event: None,
                trigger_events: Vec::new(),
                trigger_match_count: None,
                damage_total: None,
                return_result_occurrence: None,
                replacement_action: None,
                prompt_owner: OptionalEffectPromptOwner::Frame,
            })
        };
        let opponent_may = WaitingFor::OpponentMayChoice {
            player: PlayerId(1),
            source_id: ObjectId(81),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            remaining: Vec::new(),
        };

        // (1) ACCEPT: the prompt owner directly above the paired child.
        let mut admitted = ResolutionStack::default();
        admitted
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("pair installs");
        admitted
            .validate(&opponent_may)
            .expect("reach-guard: the bare pair is well formed before anything is stacked on it");
        admitted.push_inner(optional_effect_frame());
        admitted
            .validate(&opponent_may)
            .expect("the live direct-choice owner may sit above the paused pair");

        // (2) The admitted shape is bound to the LIVE prompt: at a resting
        // `Priority` the same stack is still rejected, by `PromptMismatch`.
        assert!(matches!(
            admitted.validate(&WaitingFor::Priority {
                player: PlayerId(0)
            }),
            Err(ResolutionStackError::PromptMismatch { .. })
        ));

        // (3) Exactly ONE frame is admitted, and only a direct-choice one. Both
        // two-frame burials stay rejected, in either order.
        let mut continuation_then_prompt = ResolutionStack::default();
        continuation_then_prompt
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("pair installs");
        continuation_then_prompt.push_inner(continuation_frame(9));
        continuation_then_prompt.push_inner(optional_effect_frame());
        assert!(matches!(
            continuation_then_prompt.validate(&opponent_may),
            Err(ResolutionStackError::InvalidAdjacentPair(_))
        ));

        let mut prompt_then_continuation = ResolutionStack::default();
        prompt_then_continuation
            .install_adjacent_post_replacement_draw(
                paused_post_replacement_frame(),
                active_multi_draw_frame(),
            )
            .expect("pair installs");
        prompt_then_continuation.push_inner(optional_effect_frame());
        prompt_then_continuation.push_inner(continuation_frame(9));
        assert!(matches!(
            prompt_then_continuation.validate(&opponent_may),
            Err(ResolutionStackError::InvalidAdjacentPair(_))
        ));

        // (4) The admitted shape also survives the v2 wire gate, which runs
        // `canonicalize` + `validate` on BOTH the write and the read side.
        let mut state = GameState::new_two_player(81);
        state.waiting_for = opponent_may.clone();
        serde_json::from_value::<ResolutionStateWire>(v2_fixture_with_frames(state, admitted))
            .expect("the admitted arrangement round-trips through the v2 wire gate");
    }

    #[test]
    fn validation_keeps_an_independent_paused_drain_without_a_draw_frame() {
        let mut stack = ResolutionStack::default();
        stack.push_inner(paused_post_replacement_frame());
        stack
            .validate(&WaitingFor::Priority {
                player: PlayerId(0),
            })
            .expect("a non-draw paused drain remains an independent post-replacement frame");
    }

    #[test]
    fn v1_direct_choice_fixtures_resume_on_the_real_action_path() {
        let mut repeated = GameState::new_two_player(100);
        repeated.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        let mut repeated = restore_v1_repeated_optional_payment_fixture(
            repeated,
            RepeatedOptionalPaymentFrame {
                pending: Some(Box::new(PendingRepeatedOptionalPayment {
                    payment_unit: Box::new(resolved_draw(100)),
                    reflexive: Box::new(resolved_draw(101)),
                    remaining: 0,
                })),
                optional_cost_payments_this_resolution: 0,
            },
        );
        apply_as_current(
            &mut repeated,
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("repeated-payment fixture resumes through the real optional-choice action");
        assert!(repeated.active_repeated_optional_payment_frame().is_none());
        assert_reserializes_current_only(repeated);

        let mut optional = GameState::new_two_player(102);
        optional.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(102),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        let mut optional = restore_v1_optional_effect_fixture(
            optional,
            OptionalEffectFrame {
                completed_look: Default::default(),
                parked_poll: None,
                ability: Box::new(resolved_draw(102)),
                trigger_event: None,
                trigger_events: Vec::new(),
                trigger_match_count: None,
                damage_total: None,
                return_result_occurrence: None,
                replacement_action: None,
                prompt_owner: OptionalEffectPromptOwner::Frame,
            },
        );
        apply_as_current(
            &mut optional,
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("optional-effect fixture resumes through the real optional-choice action");
        assert!(optional.active_optional_effect_frame().is_none());
        assert_reserializes_current_only(optional);

        let mut coin = GameState::new_two_player(103);
        coin.waiting_for = WaitingFor::CoinFlipKeepChoice {
            player: PlayerId(0),
            sets: vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]],
            call: None,
        };
        let mut coin = restore_current_coin_flip_fixture(
            coin,
            PendingCoinFlip {
                source_id: ObjectId(103),
                controller: PlayerId(0),
                flipper: PlayerId(0),
                win_effect: None,
                lose_effect: None,
                kind: PendingCoinFlipKind::Exactly { remaining: 0 },
                chain_root_targets: Vec::new(),
                branch_context: FlipBranchContext::default(),
                trigger_context: None,
            },
        );
        apply_as_current(
            &mut coin,
            GameAction::SelectCoinFlips {
                keep_indices: vec![0],
            },
        )
        .expect("coin-flip fixture resumes through the real keep-choice action");
        assert!(coin.active_coin_flip_frame().is_none());
        assert_reserializes_current_only(coin);

        let mut proliferate = GameState::new_two_player(104);
        proliferate.waiting_for = WaitingFor::ProliferateChoice {
            player: PlayerId(0),
            eligible: Vec::new(),
        };
        let mut proliferate = restore_v1_proliferate_fixture(
            proliferate,
            PendingProliferateActions {
                actor: PlayerId(0),
                source_id: ObjectId(104),
                referent_set: None,
                remaining: 0,
            },
        );
        apply_as_current(
            &mut proliferate,
            GameAction::SelectTargets {
                targets: Vec::new(),
            },
        )
        .expect("proliferate fixture resumes through the real target-choice action");
        assert!(proliferate.active_proliferate_frame().is_none());
        assert_reserializes_current_only(proliferate);

        let mut scenario = GameScenario::new();
        let merging_id = scenario.add_creature(PlayerId(0), "Rider", 4, 4).id();
        let target_id = scenario.add_creature(PlayerId(0), "Host", 2, 2).id();
        let mut mutate = scenario.state;
        mutate.waiting_for = WaitingFor::MutateMergeChoice {
            player: PlayerId(0),
            merging_id,
            target_id,
        };
        let mut mutate = restore_v1_mutate_merge_fixture(
            mutate,
            PendingMutateMerge {
                merging_id,
                target_id,
                controller: PlayerId(0),
                spell_pin: None,
                host_pin: None,
                report: MergeReport::Published,
            },
        );
        assert!(matches!(mutate.waiting_for, WaitingFor::Priority { .. }));
        let before = mutate.clone();
        apply_as_current(
            &mut mutate,
            GameAction::ChooseMutateMergeSide {
                side: MergeSide::Top,
            },
        )
        .expect_err("a pinless legacy choice was retired on restore");
        assert_eq!(mutate, before);
        assert!(mutate.active_mutate_merge_frame().is_none());
        assert_eq!(
            mutate
                .objects
                .get(&target_id)
                .expect("merged target remains in the object map")
                .merged_components,
            Vec::<ObjectId>::new()
        );
        assert!(mutate.objects[&merging_id].merged_components.is_empty());
        assert_reserializes_current_only(mutate);
    }

    /// CR 104.4b: save-compat for the `stop_progress` progress witness.
    ///
    /// A v1 `RepeatUntil` payload predates the field entirely, so it must
    /// deserialize to `None` — "no baseline recorded", which can never cause a
    /// stop and costs at most one extra iteration, the safe direction to fail.
    /// Mirrors the `forwarded_result_context` discipline in `types/ability.rs`.
    #[test]
    fn v1_repeat_until_payload_without_stop_progress_restores_as_no_baseline() {
        let mut repeat_ability = resolved_draw(212);
        repeat_ability.repeat_until = Some(RepeatContinuation::UntilStopConditions {
            stop_on_put_to_hand: true,
            stop_on_duplicate_exiled_names: true,
        });

        let legacy = serde_json::json!({
            "ability": serde_json::to_value(&repeat_ability).expect("ability serializes"),
        });
        let restored: PendingRepeatUntil =
            serde_json::from_value(legacy).expect("v1 payload without stop_progress deserializes");
        assert_eq!(
            restored.stop_progress, None,
            "a legacy payload carries no baseline, and `None` can never stop the repeat"
        );
        assert_eq!(restored.iteration_progress, None);
        // Positive reach-guard: the payload really parsed — the frame's ability
        // survived intact, so `stop_progress == None` is not a parse failure.
        assert_eq!(
            *restored.ability, repeat_ability,
            "the legacy fixture must deserialize its ability, proving it parsed at all"
        );

        // Both ledger vecs carry a row, and DIFFERENT rows, so a round trip
        // that dropped or conflated either one is visible.
        let witness = RepeatUntilStopWitness {
            exiled_this_turn: vec![ExiledStopInput {
                object_id: ObjectId(212),
                zone: Zone::Exile,
                controller: PlayerId(0),
                name: "Exiled This Way".to_string(),
            }],
            linked: vec![ExiledStopInput {
                object_id: ObjectId(213),
                zone: Zone::Hand,
                controller: PlayerId(1),
                name: "Linked This Way".to_string(),
            }],
        };
        let frame = PendingRepeatUntil {
            ability: Box::new(repeat_ability),
            stop_progress: Some(witness.clone()),
            iteration_progress: Some(crate::types::game_state::RepeatUntilIterationWitness {
                choice: RepeatIterationChoice::MandatoryOnly(
                    crate::types::game_state::RepeatIterationMovement::Stationary,
                ),
                zone_changes_before: 3,
            }),
        };
        let round_tripped: PendingRepeatUntil =
            serde_json::from_str(&serde_json::to_string(&frame).expect("frame serializes"))
                .expect("frame round-trips");
        assert_eq!(
            round_tripped.stop_progress,
            Some(witness),
            "a recorded baseline must survive a save/restore round trip"
        );
        assert_eq!(round_tripped, frame);
    }

    #[test]
    fn v1_after_child_fixtures_resume_on_the_real_priority_drain() {
        let continuation = GameState::new_two_player(110);
        let pending = PendingContinuation::new(Box::new(resolved_draw(110)), &continuation);
        let continuation = resume_priority_fixture(restore_v1_ability_fixture(
            continuation,
            AbilityContinuationFrame {
                pending,
                choose_zone_trigger_context: None,
            },
        ));
        assert!(continuation.active_ability_continuation().is_none());
        assert_reserializes_current_only(continuation);

        let repeat_for = GameState::new_two_player(111);
        let repeat_for = resume_priority_fixture(restore_v1_repeat_for_fixture(
            repeat_for,
            PendingRepeatIteration {
                ability: Box::new(resolved_draw(111)),
                tracked_members: Vec::new(),
                iterated_counter_kinds: Vec::new(),
                next_iteration: 0,
                total_iterations: 0,
                order_fixed: None,
                staged_copies: None,
                spell_copy_sources: Default::default(),
                spell_copy_base_counts: None,
                created_tokens: None,
            },
        ));
        assert!(repeat_for.active_repeat_for().is_none());
        assert_reserializes_current_only(repeat_for);

        let repeat_until = GameState::new_two_player(112);
        let mut repeat_ability = resolved_draw(112);
        repeat_ability.repeat_until = Some(RepeatContinuation::ControllerChoice);
        let mut repeat_until = resume_priority_fixture(restore_v1_repeat_until_fixture(
            repeat_until,
            PendingRepeatUntil {
                ability: Box::new(repeat_ability),
                stop_progress: None,
                iteration_progress: None,
            },
        ));
        assert!(matches!(
            repeat_until.waiting_for,
            WaitingFor::RepeatDecision { .. }
        ));
        apply_as_current(
            &mut repeat_until,
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("repeat-until fixture resumes through the real repeat decision");
        assert!(repeat_until.active_repeat_until().is_none());
        assert_reserializes_current_only(repeat_until);

        let ResolutionFrame::ChangeZone(change_zone_frame) = change_zone_frame(113) else {
            unreachable!("helper constructs a change-zone frame")
        };
        let change_zone = GameState::new_two_player(113);
        let change_zone = resume_priority_fixture(restore_v1_change_zone_fixture(
            change_zone,
            change_zone_frame.pending,
            Some(HashSet::from([ObjectId(113)])),
        ));
        assert!(change_zone.active_change_zone_frame().is_none());
        assert_reserializes_current_only(change_zone);

        let counter_moves = GameState::new_two_player(114);
        let counter_moves = resume_priority_fixture(restore_v1_counter_moves_fixture(
            counter_moves,
            PendingCounterMoveQueue {
                remaining: Vec::new(),
                effect_kind: EffectKind::MoveCounters,
                source_id: ObjectId(114),
            },
        ));
        assert!(counter_moves.active_counter_moves().is_none());
        assert_reserializes_current_only(counter_moves);

        let counter_removals = GameState::new_two_player(115);
        let counter_removals = resume_priority_fixture(restore_v1_counter_removals_fixture(
            counter_removals,
            PendingCounterRemovalQueue {
                remaining: std::collections::VecDeque::new(),
                effect_kind: EffectKind::RemoveCounter,
                source_ability_id: ObjectId(115),
                total: 0,
                applied_total: 0,
                in_flight: None,
                result_producer: None,
            },
        ));
        assert!(counter_removals.active_counter_removals().is_none());
        assert_reserializes_current_only(counter_removals);

        let counter_additions = GameState::new_two_player(116);
        let counter_additions = resume_priority_fixture(restore_v1_counter_additions_fixture(
            counter_additions,
            PendingCounterAdditionQueue {
                remaining: Vec::new(),
                completion: None,
            },
        ));
        assert!(counter_additions.active_counter_additions().is_none());
        assert_reserializes_current_only(counter_additions);
    }

    #[test]
    fn v1_batch_and_copy_token_fixtures_resume_via_their_production_drains() {
        let mut batch = GameState::new_two_player(120);
        let mut logical_zone_change_group = batch.allocate_logical_zone_change_group(&[]);
        logical_zone_change_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("empty batch group retains its pre-delivery latch");
        let pending = PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: batch.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        };
        let mut batch = restore_v1_batch_delivery_fixture(batch, pending.clone());
        crate::game::zone_pipeline::drain_pending_batch_deliveries(&mut batch, &mut Vec::new());
        assert!(batch.active_batch_delivery().is_none());
        assert_reserializes_current_only(batch);

        let alias_state = GameState::new_two_player(120);
        let mut v1 = serde_json::to_value(alias_state).expect("legacy alias fixture serializes");
        v1["pending_mill_deliveries"] =
            serde_json::to_value(pending).expect("legacy mill alias serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let alias = serde_json::from_value::<ResolutionStateWire>(v1)
            .expect("v1 pending_mill_deliveries alias restores")
            .into_game_state();
        assert!(alias.active_batch_delivery().is_some());
        assert_reserializes_current_only(alias);

        let mut copy_token = restore_v1_copy_token_fixture(
            GameState::new_two_player(121),
            PendingCopyTokenResolution {
                created_ids: Vec::new(),
                remaining: VecDeque::new(),
                effect_kind: EffectKind::CopyTokenOf,
                source_id: ObjectId(121),
                referent_set: None,
                offered_batch: OfferedBatchCustody::Settled,
            },
        );
        crate::game::effects::token_copy::drain_pending_copy_token_resolution(
            &mut copy_token,
            &mut Vec::new(),
        );
        assert!(copy_token.active_copy_token().is_none());
        assert_reserializes_current_only(copy_token);
    }

    #[test]
    fn v1_nested_each_player_copy_and_counter_fixture_preserves_child_order() {
        let state = GameState::new_two_player(122);
        let each_player = PendingEachPlayerCopyChosen {
            stage: CopyChosenStage::AwaitingCopy,
            player: PlayerId(0),
            chosen: Vec::new(),
            remaining_choices: Vec::new(),
            choose_filter: TargetFilter::Controller,
            min: 0,
            max: 0,
            copy_modifications: Vec::new(),
            scale: None,
            choose_scope: CopyChooseScope::Chooser,
            source_id: ObjectId(122),
            source_controller: PlayerId(0),
            scoped_players: Vec::new(),
            trigger_event: None,
        };
        let copy_token = PendingCopyTokenResolution {
            created_ids: Vec::new(),
            remaining: VecDeque::new(),
            effect_kind: EffectKind::CopyTokenOf,
            source_id: ObjectId(122),
            referent_set: None,
            offered_batch: OfferedBatchCustody::Settled,
        };
        let counter_additions = PendingCounterAdditionQueue {
            remaining: Vec::new(),
            completion: None,
        };

        let mut v1 = serde_json::to_value(state).expect("legacy fixture serializes");
        v1["pending_each_player_copy_chosen"] =
            serde_json::to_value(each_player).expect("legacy each-player owner serializes");
        v1["pending_copy_token_resolution"] =
            serde_json::to_value(copy_token).expect("legacy copy-token child serializes");
        v1["pending_counter_additions"] =
            serde_json::to_value(counter_additions).expect("legacy counter child serializes");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);

        let wire: ResolutionStateWire =
            serde_json::from_value(v1).expect("v1 nested pause converts through the wire");
        let current =
            serde_json::to_value(&wire).expect("nested pause serializes as current frames");
        for field in legacy_resolution_wire_fields() {
            assert!(
                current.get(*field).is_none(),
                "nested current fixture must not write legacy field {field}"
            );
        }

        let mut state = wire.into_game_state();
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![
                FrameKind::EachPlayerCopyChosen,
                FrameKind::CopyToken,
                FrameKind::CounterAdditions,
            ],
            "v1 nested parent/child slots must restore outer-to-inner"
        );

        let mut events = Vec::new();
        for _ in 0..3 {
            crate::game::effects::resume_resolution_frames(&mut state, &mut events);
        }
        assert!(state.active_each_player_copy_chosen().is_none());
        assert!(state.active_copy_token().is_none());
        assert!(state.active_counter_additions().is_none());
        assert_reserializes_current_only(state);
    }

    #[test]
    fn v1_choice_iteration_fixtures_resume_via_their_production_drains() {
        let mut each_player_copy = restore_v1_each_player_copy_chosen_fixture(
            GameState::new_two_player(130),
            PendingEachPlayerCopyChosen {
                stage: CopyChosenStage::AwaitingCounters,
                player: PlayerId(0),
                chosen: Vec::new(),
                remaining_choices: Vec::new(),
                choose_filter: TargetFilter::Controller,
                min: 0,
                max: 0,
                copy_modifications: Vec::new(),
                scale: None,
                choose_scope: CopyChooseScope::Chooser,
                source_id: ObjectId(130),
                source_controller: PlayerId(0),
                scoped_players: Vec::new(),
                trigger_event: None,
            },
        );
        crate::game::effects::each_player_copy_chosen::drain_pending(
            &mut each_player_copy,
            &mut Vec::new(),
        );
        assert!(each_player_copy.active_each_player_copy_chosen().is_none());
        assert_reserializes_current_only(each_player_copy);

        let choose_one_of = GameState::new_two_player(131);
        let mut choose_one_of = restore_v1_choose_one_of_fixture(
            choose_one_of,
            PendingChooseOneOf {
                controller: PlayerId(0),
                source_id: ObjectId(131),
                branches: Vec::new(),
                parent_occurrences: Default::default(),
                context: Box::new(SpellContext::default()),
                continuation: None,
                replacement_applied: HashSet::new(),
                remaining_players: Vec::new(),
                trigger_context: None,
            },
        );
        crate::game::effects::choose_one_of::resume_pending(&mut choose_one_of, &mut Vec::new());
        assert!(choose_one_of.active_choose_one_of().is_none());
        assert_reserializes_current_only(choose_one_of);

        let vote = GameState::new_two_player(132);
        let mut vote = restore_v1_vote_ballot_fixture(
            vote,
            PendingVoteBallotIteration {
                ability_template: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::NoOp,
                )),
                current_voter: Some(PlayerId(0)),
                ballots: Default::default(),
                remaining_slots: Vec::new(),
                remaining_voters: Vec::new(),
                source_id: ObjectId(132),
                controller: PlayerId(0),
                chain_root_targets: Vec::new(),
            },
        );
        crate::game::effects::vote::drain_active_vote_ballot(&mut vote, &mut Vec::new());
        assert!(vote.active_vote_ballot().is_none());
        assert_reserializes_current_only(vote);

        let choose_from_zone = resolved_effect(
            133,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Graveyard,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Each(PerPlayerScope::AllPlayers),
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                selection: CardSelectionMode::Chosen,
                constraint: None,
            },
        );
        let per_player = GameState::new_two_player(133);
        let mut per_player = restore_v1_per_player_zone_choice_fixture(
            per_player,
            PendingPerPlayerZoneChoice {
                completed_players: Vec::new(),
                deferred_substitutes: Default::default(),
                prior_choices: Default::default(),
                ability: Box::new(choose_from_zone),
                remaining_players: Vec::new(),
                accumulated: false,
                current: None,
                nominee: None,
                tracked_pool: None,
                choice_result: None,
            },
        );
        crate::game::effects::choose_from_zone::drain_active_per_player_zone_choice(
            &mut per_player,
            None,
            &mut Vec::new(),
        );
        assert!(per_player.active_per_player_zone_choice().is_none());
        assert_reserializes_current_only(per_player);

        let for_each_category = resolved_effect(
            134,
            Effect::ForEachCategory {
                category: IterationCategory::Color,
                chooser: Chooser::Controller,
                action: ForEachCategoryAction::ExileFromPool {
                    zone: Zone::Graveyard,
                    up_to: true,
                },
            },
        );
        let per_category = GameState::new_two_player(134);
        let mut per_category = restore_v1_per_category_zone_choice_fixture(
            per_category,
            PendingPerCategoryZoneChoice {
                ability: Box::new(for_each_category),
                pool: Vec::new(),
                remaining_member_filters: Vec::new(),
            },
        );
        let _ = crate::game::effects::choose_from_zone::drain_active_per_category_zone_choice(
            &mut per_category,
            &[],
            &mut Vec::new(),
        );
        assert!(per_category.active_per_category_zone_choice().is_none());
        assert_reserializes_current_only(per_category);
    }

    #[test]
    fn v2_reader_honors_outer_draw_allocator_and_recovers_legacy_allocator_forms() {
        let mut state = GameState::new_two_player(139);
        let captured = state.push_draw_sequence_with_origin(
            PlayerId(0),
            1,
            HashSet::new(),
            DrawSequenceOrigin::Plain,
        );
        let mut v2 = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("v2 active draw fixture serializes");
        strip_delivery_owner_fields(&mut v2);
        v2["resolution_state_version"] =
            Value::from(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION);
        let mut with_outer_allocator = v2.clone();
        with_outer_allocator["resolution_frames"]["next_draw_sequence_frame_id"] = Value::from(99);
        let restored_with_outer =
            serde_json::from_value::<ResolutionStateWire>(with_outer_allocator)
                .expect("v2 payload with an outer allocator restores")
                .into_game_state();
        assert_eq!(
            restored_with_outer
                .resolution_stack
                .next_draw_sequence_frame_id(),
            99,
            "the shipped reader must honor an explicit outer allocator"
        );
        assert!(
            restored_with_outer
                .resolution_stack
                .next_draw_sequence_frame_id()
                >= restored_with_outer
                    .active_multi_draw_frame()
                    .expect("restored multi-draw frame remains active")
                    .draw_sequences
                    .next_frame_id(),
            "every successful load leaves the stack allocator at or above the active frame allocator"
        );

        let mut stale_outer_allocator = v2.clone();
        stale_outer_allocator["resolution_frames"]["next_draw_sequence_frame_id"] = Value::from(0);
        let restored_stale_outer =
            serde_json::from_value::<ResolutionStateWire>(stale_outer_allocator)
                .expect("stale outer allocator is repaired from the active frame")
                .into_game_state();
        assert_eq!(
            restored_stale_outer
                .resolution_stack
                .next_draw_sequence_frame_id(),
            restored_stale_outer
                .active_multi_draw_frame()
                .expect("restored multi-draw frame remains active")
                .draw_sequences
                .next_frame_id(),
            "the shipped reader clamps an explicit stale allocator to the active frame allocator"
        );
        assert!(
            restored_stale_outer
                .resolution_stack
                .next_draw_sequence_frame_id()
                >= restored_stale_outer
                    .active_multi_draw_frame()
                    .expect("restored multi-draw frame remains active")
                    .draw_sequences
                    .next_frame_id(),
            "the shipped reader clamps an explicit stale allocator to the active frame allocator"
        );

        let mut without_outer_allocator = v2;
        without_outer_allocator["resolution_frames"]
            .as_object_mut()
            .expect("resolution frames serialize as an object")
            .remove("next_draw_sequence_frame_id");

        let mut restored = serde_json::from_value::<ResolutionStateWire>(without_outer_allocator)
            .expect("older v2 active-draw payload restores")
            .into_game_state();
        assert_eq!(
            restored.resolution_stack.next_draw_sequence_frame_id(),
            restored
                .active_multi_draw_frame()
                .expect("restored multi-draw frame remains active")
                .draw_sequences
                .next_frame_id(),
            "a missing outer allocator recovers exactly from the active frame"
        );
        assert!(
            restored.resolution_stack.next_draw_sequence_frame_id()
                >= restored
                    .active_multi_draw_frame()
                    .expect("restored multi-draw frame remains active")
                    .draw_sequences
                    .next_frame_id(),
            "missing outer allocator recovers from the active frame"
        );
        restored.abandon_active_replacement_tails();
        let later = restored.push_draw_sequence_with_origin(
            PlayerId(0),
            1,
            HashSet::new(),
            DrawSequenceOrigin::Plain,
        );

        assert!(
            later > captured,
            "the recovered allocator must not reuse an ID captured by the abandoned draw frame"
        );
    }

    #[test]
    fn v2_reader_recovers_discard_allocator_and_rejects_duplicate_frame_ids() {
        let mut state = GameState::new_two_player(140);
        let captured = state.resolution_stack.begin_discard(None);
        let mut v2 = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("v2 active discard fixture serializes");
        v2["resolution_state_version"] =
            Value::from(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION);

        let mut stale_outer_allocator = v2.clone();
        stale_outer_allocator["resolution_frames"]["next_discard_frame_id"] = Value::from(0);
        let mut restored = serde_json::from_value::<ResolutionStateWire>(stale_outer_allocator)
            .expect("stale discard allocator is repaired from the active frame")
            .into_game_state();
        assert!(
            restored.resolution_stack.next_discard_frame_id() > captured.0,
            "a restored discard allocator must remain above every live frame id"
        );
        let retired = restored
            .resolution_stack
            .take_active_discard()
            .expect("restored discard frame must be active")
            .expect("restored discard frame remains addressable");
        assert_eq!(retired.id, captured);
        assert!(
            restored.resolution_stack.begin_discard(None) > captured,
            "the recovered allocator must not reuse an abandoned discard frame id"
        );

        let mut duplicate_frames = ResolutionStack::default();
        let _duplicate_id = duplicate_frames.begin_discard(None);
        let duplicate = duplicate_frames
            .active_discard()
            .expect("new discard frame exists")
            .clone();
        duplicate_frames.push_discard(duplicate);
        let duplicate_wire =
            v2_fixture_with_frames(GameState::new_two_player(141), duplicate_frames);
        assert!(
            serde_json::from_value::<ResolutionStateWire>(duplicate_wire).is_err(),
            "a wire payload with duplicate discard frame ids must be rejected"
        );
    }

    // -----------------------------------------------------------------------
    // Identity-addressed post-replacement dispatch rows.
    //
    // HANDLE-PROVENANCE RULE, and it is load-bearing: these rows live inside the
    // module that defines `IdentifiedPostReplacementDispatch`, so they COULD
    // write a struct literal. They must not. Every handle below comes from
    // `begin_active_post_replacement_dispatch`, because a hand-built literal
    // bypasses the stamp and the allocator commit and would make the row green
    // for the wrong reason under exactly the mutations it exists to catch.
    // -----------------------------------------------------------------------

    fn ready_post_replacement_frame() -> PostReplacementDrainStack {
        let mut drains = PostReplacementDrainStack::default();
        assert!(
            drains.install(
                PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
                    resolved_draw(81)
                ))),
                ResidentDrainPolicy::KeepResident,
            ),
            "the fixture's ready drain installs"
        );
        drains
    }

    fn frame_id_at(stack: &ResolutionStack, index: usize) -> Option<PostReplacementFrameId> {
        match stack.iter().nth(index) {
            Some(ResolutionFrame::PostReplacement(drains)) => drains.frame_id(),
            other => panic!("expected a post-replacement frame at {index}, got {other:?}"),
        }
    }

    fn drain_count_at(stack: &ResolutionStack, index: usize) -> usize {
        match stack.iter().nth(index) {
            Some(ResolutionFrame::PostReplacement(drains)) => serde_json::to_value(drains)
                .expect("a drain stack serializes")["drains"]
                .as_array()
                .map_or(0, Vec::len),
            other => panic!("expected a post-replacement frame at {index}, got {other:?}"),
        }
    }

    /// **G1 — discriminating(U2).** CR 616.1g: a live dispatch survives a
    /// parent-of-active insert that slides a frame in ABOVE its own frame.
    ///
    /// This is the one shipped insert that genuinely defeats the two-deep
    /// positional accessor. The `PostReplacement` frame's absolute index never
    /// changes — it stays 0 throughout; what changes is its distance from the
    /// top, from 1 to 2. Production route:
    /// `effects::append_to_pending_continuation` / `prepend_to_pending_continuation`
    /// branch 3 and `effects::counters`'s counter-additions insert →
    /// `GameState::insert_ability_continuation_parent_of_active` /
    /// `insert_counter_additions_parent_of_active` →
    /// `ResolvedFrameTransition::InsertParentOfActive` →
    /// `ResolutionStack::insert_parent_of_active`. The child frames here are
    /// `AbilityContinuation` helpers while branch 3's production children are its
    /// own gated kinds; the accessor's geometry is frame-kind-agnostic (it
    /// `matches!`es only `PostReplacement` at both probes), so the child kind is
    /// immaterial and this is a stack-primitive unit row.
    ///
    /// Revert-failing assertion: `finish_post_replacement_dispatch(handle)`
    /// returns `Some`. Resolved positionally the lookup returns `None` — the row
    /// itself asserts that, at step 5 — so the call removes nothing and the entry
    /// stays `Dispatching`.
    #[test]
    fn g1_a_parent_of_active_insert_does_not_detach_a_live_dispatch() {
        let mut stack = ResolutionStack::default();
        assert_eq!(
            stack.last_post_replacement_frame_id(),
            0,
            "a fresh stack has allocated nothing"
        );

        stack.push_post_replacement(ready_post_replacement_frame());
        let (_, handle) = stack
            .begin_active_post_replacement_dispatch()
            .expect("ready drain begins dispatching");
        assert_eq!(
            frame_id_at(&stack, 0),
            Some(PostReplacementFrameId(1)),
            "pre-increment allocation gives the first frame id 1, with no recovery pass"
        );
        assert_eq!(stack.last_post_replacement_frame_id(), 1);

        stack.push_inner(continuation_frame(1));
        // Positive reach-guard: the POSITIONAL accessor still resolves here, so
        // the row is not passing merely because positional addressing was
        // already broken before the insert.
        assert!(
            stack.active_post_replacement_parent_slot().is_some(),
            "reach-guard: distance from the top is 1 before the insert"
        );

        let frames_before = stack.len();
        stack
            .insert_parent_of_active(continuation_frame(2))
            .expect("active child accepts an immediate parent");

        // The three-part "distance changed while the absolute index did not"
        // claim, asserted at the exact function a positional cleanup restores.
        assert_eq!(stack.len(), frames_before + 1, "the insert added a frame");
        assert_eq!(
            frame_id_at(&stack, 0),
            Some(PostReplacementFrameId(1)),
            "the PostReplacement frame's ABSOLUTE index is still 0"
        );
        assert!(
            stack.active_post_replacement_parent_slot().is_none(),
            "reach-guard: the frame has left the two-deep positional window"
        );

        let retired = stack.finish_post_replacement_dispatch(handle);
        assert!(
            retired.is_some(),
            "CR 616.1g: the dispatch retires its exact entry wherever its frame now sits"
        );
        assert_eq!(
            drain_count_at(&stack, 0),
            0,
            "the entry was removed from the ORIGINAL frame at index 0"
        );
        assert_eq!(
            stack.len(),
            frames_before + 1,
            "a buried empty frame is left in place — removing it would reorder the stack"
        );
    }

    /// **G2 — discriminating(U2).** On a FRESH stack that never restored, an
    /// outer dispatch never resolves to a sibling `PostReplacement` frame.
    ///
    /// This is the Outcome-B aliasing shape: while an outer frame is buried,
    /// `GameState::install_post_replacement_drain`'s accessor misses and mints a
    /// SIBLING frame above it. Burying `F1` at least two deep first is what makes
    /// production take that new-frame branch at all, and it is what makes a
    /// positional cleanup resolve the outer handle to `F2`.
    ///
    /// Revert-failing assertion: the outer finish removes `F1`'s entry while
    /// `F2`'s `Ready` drain is untouched. Resolved positionally the lookup lands
    /// on `F2`, whose slot is `Ready` — and `finish_dispatch` removes only a
    /// `Dispatching` slot — so it returns `None`, removes nothing, and `F1`'s
    /// entry survives `Dispatching`.
    #[test]
    fn g2_an_outer_dispatch_never_aliases_a_sibling_post_replacement_frame() {
        let mut stack = ResolutionStack::default();
        assert_eq!(
            stack.last_post_replacement_frame_id(),
            0,
            "no recovery pass ran: this is a fresh stack"
        );

        stack.push_post_replacement(ready_post_replacement_frame());
        let (_, handle_outer) = stack
            .begin_active_post_replacement_dispatch()
            .expect("F1's ready drain begins dispatching");
        assert_eq!(frame_id_at(&stack, 0), Some(PostReplacementFrameId(1)));
        assert_eq!(stack.last_post_replacement_frame_id(), 1);

        stack.push_inner(continuation_frame(1));
        stack.push_inner(continuation_frame(2));
        assert!(
            stack.active_post_replacement_parent_slot().is_none(),
            "reach-guard: F1 is buried, which is the precondition under which \
             install_post_replacement_drain mints a sibling in production"
        );

        // The new-frame branch's non-MultiDraw arm.
        stack.push_post_replacement(ready_post_replacement_frame());
        let sibling_index = stack.len() - 1;
        assert_eq!(
            frame_id_at(&stack, sibling_index),
            None,
            "a freshly minted sibling frame is unstamped and unaddressable by type"
        );

        let retired = stack.finish_post_replacement_dispatch(handle_outer);
        assert!(
            retired.is_some(),
            "the outer dispatch retires ITS OWN entry, not the sibling's"
        );
        assert_eq!(drain_count_at(&stack, 0), 0, "F1's entry is gone");
        assert_eq!(
            drain_count_at(&stack, sibling_index),
            1,
            "F2's Ready drain is untouched"
        );

        let (_, handle_sibling) = stack
            .begin_active_post_replacement_dispatch()
            .expect("F2's ready drain begins dispatching");
        assert_eq!(
            handle_sibling.frame(),
            PostReplacementFrameId(2),
            "the sibling takes the NEXT id, distinct from F1's"
        );
    }

    /// **H6(a) — legacy half.** Restored id-less `PostReplacement` frames read
    /// `None`, the allocator stays 0, and the first mint yields `Some(1)` from
    /// the PRE-INCREMENT — not from the recovery pass.
    ///
    /// Precondition: the TOP restored frame must hold a `Ready` drain, or
    /// `begin_dispatch` declines and the "first mint yields 1" assertion is
    /// vacuous.
    #[test]
    fn h6a_legacy_id_less_post_replacement_frames_restore_unstamped() {
        let mut frames = ResolutionStack::default();
        frames.push_post_replacement(PostReplacementDrainStack::default());
        frames.push_post_replacement(ready_post_replacement_frame());

        let wire = v2_fixture_with_frames(GameState::new_two_player(142), frames);
        let mut restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a legacy id-less v2 payload decodes")
            .into_game_state();

        assert_eq!(restored.resolution_stack.len(), 2, "both frames restored");
        assert_eq!(frame_id_at(&restored.resolution_stack, 0), None);
        assert_eq!(frame_id_at(&restored.resolution_stack, 1), None);
        assert_eq!(
            restored.resolution_stack.last_post_replacement_frame_id(),
            0,
            "no persisted id means nothing for the recovery pass to raise"
        );

        let (_, handle) = restored
            .resolution_stack
            .begin_active_post_replacement_dispatch()
            .expect("the top restored frame holds a Ready drain");
        assert_eq!(handle.frame(), PostReplacementFrameId(1));
        assert_eq!(
            frame_id_at(&restored.resolution_stack, 1),
            Some(PostReplacementFrameId(1)),
            "the id landed on the TOP frame specifically"
        );
        assert_eq!(frame_id_at(&restored.resolution_stack, 0), None);
    }

    /// **H6(b) — recovery half.** A payload whose frames carry ids 4 and 7 with
    /// the outer allocator absent decodes, and the allocator is raised to 7 so
    /// the next mint cannot reuse a persisted id.
    ///
    /// The mint-yields-8 claim cannot be asserted against the restored frames
    /// themselves: both their residents are `Paused`, so `begin_dispatch`
    /// declines, and an already-stamped frame would return its own id WITHOUT
    /// committing the allocator. So a fresh unstamped `Ready` frame is pushed and
    /// the mint runs against that.
    #[test]
    fn h6b_the_v2_reader_recovers_the_post_replacement_allocator() {
        let mut frames = ResolutionStack::default();
        for id in [4u64, 7] {
            let ResolutionFrame::PostReplacement(mut drains) = paused_post_replacement_frame()
            else {
                unreachable!("helper constructs a post-replacement frame")
            };
            assert_eq!(
                drains.stamp_frame_id(PostReplacementFrameId(id)),
                PostReplacementFrameId(id)
            );
            frames.push_post_replacement(drains);
        }
        // `stamp_frame_id` deliberately does not touch the allocator, which is
        // exactly the payload this half needs — stamped frames, allocator 0.
        assert_eq!(frames.last_post_replacement_frame_id(), 0);

        let wire = v2_fixture_with_frames(GameState::new_two_player(143), frames);
        let mut restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a stamped payload with an absent outer allocator decodes")
            .into_game_state();
        assert_eq!(
            restored.resolution_stack.last_post_replacement_frame_id(),
            7,
            "the recovery pass raises the allocator to the maximum persisted id"
        );
        assert_eq!(
            frame_id_at(&restored.resolution_stack, 0),
            Some(PostReplacementFrameId(4))
        );
        assert_eq!(
            frame_id_at(&restored.resolution_stack, 1),
            Some(PostReplacementFrameId(7))
        );

        restored
            .resolution_stack
            .push_post_replacement(ready_post_replacement_frame());
        let (_, handle) = restored
            .resolution_stack
            .begin_active_post_replacement_dispatch()
            .expect("the fresh unstamped frame holds a Ready drain");
        assert_eq!(
            handle.frame(),
            PostReplacementFrameId(8),
            "the recovered allocator cannot reuse a persisted id"
        );
        assert_eq!(
            restored.resolution_stack.last_post_replacement_frame_id(),
            8
        );
    }

    /// **H6(c) — validate half.** Duplicate ids are rejected; any number of
    /// unstamped frames is legal; a stamped payload whose MAXIMUM id equals
    /// the allocator is accepted — that assertion is what pins the
    /// comparison as `>` rather than `>=`, because this allocator holds the LAST
    /// id allocated, not the next — and a stamped id ABOVE the allocator is
    /// rejected, which is the branch's own negative case and the only half that
    /// fails if the comparison is deleted outright rather than merely loosened.
    ///
    /// Rejection expectations are matched by SUBSTRING: `InvalidPayload` Displays
    /// as `"invalid embedded {frame:?} frame: {message}"`.
    #[test]
    fn h6c_validate_rejects_duplicate_post_replacement_ids_and_admits_legal_ones() {
        let mut duplicates = ResolutionStack::default();
        for _ in 0..2 {
            let ResolutionFrame::PostReplacement(mut drains) = paused_post_replacement_frame()
            else {
                unreachable!("helper constructs a post-replacement frame")
            };
            drains.stamp_frame_id(PostReplacementFrameId(4));
            duplicates.push_post_replacement(drains);
        }
        let wire = v2_fixture_with_frames(GameState::new_two_player(144), duplicates);
        let error = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect_err("a payload with duplicate post-replacement frame ids is rejected")
            .to_string();
        assert!(
            error.contains("duplicate post-replacement frame id"),
            "unexpected rejection message: {error}"
        );

        let mut unstamped = ResolutionStack::default();
        for _ in 0..3 {
            unstamped.push_post_replacement(PostReplacementDrainStack::default());
        }
        let wire = v2_fixture_with_frames(GameState::new_two_player(145), unstamped);
        assert!(
            serde_json::from_value::<ResolutionStateWire>(wire).is_ok(),
            "any number of unstamped frames is legal — that is the carve-out"
        );

        let mut at_the_allocator = ResolutionStack::default();
        let ResolutionFrame::PostReplacement(mut drains) = paused_post_replacement_frame() else {
            unreachable!("helper constructs a post-replacement frame")
        };
        drains.stamp_frame_id(PostReplacementFrameId(1));
        at_the_allocator.push_post_replacement(drains);
        at_the_allocator.restore_last_post_replacement_frame_id(1);
        let wire = v2_fixture_with_frames(GameState::new_two_player(146), at_the_allocator);
        assert!(
            serde_json::from_value::<ResolutionStateWire>(wire).is_ok(),
            "a LAST-allocated allocator's valid range is 1..=last: id == allocator is legal"
        );

        // The rejection half of that same `>`: a stamped id ABOVE the allocator.
        //
        // Driven at `validate` DIRECTLY, and that is not a shortcut — it is the
        // only place the branch is reachable. Through the v2 READ path it is
        // dead: `recover_post_replacement_frame_id_allocator` runs FIRST and
        // raises the allocator to the maximum persisted id, so no decoded
        // payload can present this shape. `validate` is still called with no
        // such recovery in front of it by the runtime invariant check
        // (`debug_assert_runtime_resolution_invariants`, after a restore and
        // after every public action) and by the current WRITE side
        // (`ResolutionStateWire::to_value`), which is what this exercises.
        //
        // Constructed identically to `at_the_allocator` above except that the
        // allocator sits one BELOW the stamped id, so a failure here can only be
        // this branch and not some unrelated structural check.
        let mut behind_the_allocator = ResolutionStack::default();
        let ResolutionFrame::PostReplacement(mut drains) = paused_post_replacement_frame() else {
            unreachable!("helper constructs a post-replacement frame")
        };
        drains.stamp_frame_id(PostReplacementFrameId(1));
        behind_the_allocator.push_post_replacement(drains);
        behind_the_allocator.restore_last_post_replacement_frame_id(0);
        let state = GameState::new_two_player(149);
        let error = behind_the_allocator
            .validate(&state.waiting_for)
            .expect_err("a stamped id above the allocator is rejected")
            .to_string();
        assert!(
            error.contains(
                "the resolution-stack post-replacement allocator is behind its active frame"
            ),
            "unexpected rejection message: {error}"
        );
    }

    /// **H6(d) — round-trip half.** The allocator survives the real current
    /// write followed by the v2 compatibility read and identity gate.
    ///
    /// Deliberately goes through the WRITE side (`to_value` → `canonicalize` →
    /// `validate`) rather than through `v2_fixture_with_frames`, because the
    /// writer is half of what the round-trip threading breaks.
    #[test]
    fn h6d_the_post_replacement_allocator_survives_current_write_and_v2_read() {
        let mut state = GameState::new_two_player(147);
        state
            .resolution_stack
            .push_post_replacement(ready_post_replacement_frame());
        let (_, handle) = state
            .resolution_stack
            .begin_active_post_replacement_dispatch()
            .expect("ready drain begins dispatching");
        assert!(state
            .resolution_stack
            .pause_post_replacement_dispatch(handle));

        // NON-VACUITY CONTROL. Without a NONZERO allocator and a STAMPED frame,
        // this row round-trips cleanly even with the threading removed — a 0/0
        // comparison passes the identity gate. It also catches the construction
        // error of building the frame with a bare `drains.begin_dispatch()`,
        // which does not stamp.
        assert_eq!(
            state.resolution_stack.last_post_replacement_frame_id(),
            1,
            "non-vacuity: the allocator must be nonzero before serializing"
        );
        assert_eq!(
            frame_id_at(&state.resolution_stack, 0),
            Some(PostReplacementFrameId(1)),
            "non-vacuity: the frame must be stamped before serializing"
        );

        let mut v2 = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("current writer serializes the fixture before its v2 downgrade");
        strip_delivery_owner_fields(&mut v2);
        v2["resolution_state_version"] =
            Value::from(LEGACY_TYPED_FRAME_RESOLUTION_STATE_WIRE_VERSION);
        let restored = serde_json::from_value::<ResolutionStateWire>(v2)
            .expect("stamped v2 payload decodes")
            .into_game_state();

        assert_eq!(
            restored.resolution_stack.last_post_replacement_frame_id(),
            1,
            "the allocator crossed the wire and both sides of the identity gate"
        );
        assert_eq!(
            frame_id_at(&restored.resolution_stack, 0),
            Some(PostReplacementFrameId(1)),
            "the frame kept its identity across the round trip"
        );
    }

    #[test]
    fn v1_remaining_resolution_frames_resume_via_shipped_authorities() {
        let mut draw_sequences = DrawSequenceStack::default();
        let outer = draw_sequences.push(PlayerId(0), 0);
        let inner = draw_sequences.push(PlayerId(0), 0);
        let mut multi_draw = serde_json::to_value(GameState::new_two_player(140))
            .expect("legacy multi-draw fixture serializes");
        let mut draw_wire =
            serde_json::to_value(draw_sequences).expect("legacy draw sequences serialize");
        strip_delivery_owner_fields(&mut draw_wire);
        multi_draw["draw_sequences"] = draw_wire;
        multi_draw["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let mut multi_draw = serde_json::from_value::<ResolutionStateWire>(multi_draw)
            .expect("v1 nested multi-draw fixture restores")
            .into_game_state();
        let _ = crate::game::effects::draw::resume_draw_sequence(
            &mut multi_draw,
            inner,
            &mut Vec::new(),
        );
        let _ = crate::game::effects::draw::resume_draw_sequence(
            &mut multi_draw,
            outer,
            &mut Vec::new(),
        );
        assert!(multi_draw.active_draw_sequence().is_none());
        assert_reserializes_current_only(multi_draw);

        let mut connive = GameScenario::new();
        let conniver = connive.add_creature(PlayerId(0), "Conniver", 1, 1).id();
        let connive = connive.state;
        let pending_connive_reentry = PendingConniveReentry {
            conniver: connive
                .capture_connive_subject(conniver)
                .expect("fixture conniver exists"),
            count: 0,
            applied: HashSet::new(),
        };
        let mut connive = serde_json::to_value(connive).expect("legacy connive fixture serializes");
        connive["pending_connive_reentry"] =
            serde_json::to_value(pending_connive_reentry).expect("legacy connive tail serializes");
        connive["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let mut connive = serde_json::from_value::<ResolutionStateWire>(connive)
            .expect("v1 connive fixture restores")
            .into_game_state();
        let pending = connive
            .take_active_connive_reentry()
            .expect("v1 fixture restores the exact connive subject");
        crate::game::effects::connive::propose_connive(
            &mut connive,
            pending.conniver,
            pending.count,
            pending.applied,
            &mut Vec::new(),
        )
        .expect("connive fixture re-enters through the production proposer");
        assert!(connive.active_connive_reentry().is_none());
        assert_reserializes_current_only(connive);

        let life = GameState::new_two_player(141);
        let pending_life_total_assignment = PendingLifeTotalAssignment {
            completion_player: PlayerId(0),
            remaining: Vec::new(),
            completion: None,
        };
        let mut life = serde_json::to_value(life).expect("legacy life fixture serializes");
        life["pending_life_total_assignment"] = serde_json::to_value(pending_life_total_assignment)
            .expect("legacy life tail serializes");
        life["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let mut life = serde_json::from_value::<ResolutionStateWire>(life)
            .expect("v1 life fixture restores")
            .into_game_state();
        crate::game::effects::life::drain_pending_life_total_assignment(&mut life, &mut Vec::new());
        assert!(life.active_life_total_assignment().is_none());
        assert_reserializes_current_only(life);

        let mut spell = GameState::new_two_player(142);
        let spell_id = crate::game::zones::create_object(
            &mut spell,
            CardId(142),
            PlayerId(0),
            "Paused spell".to_string(),
            Zone::Stack,
        );
        let bear = crate::game::zones::create_object(
            &mut spell,
            CardId(143),
            PlayerId(0),
            "Regenerating bear".to_string(),
            Zone::Battlefield,
        );
        spell
            .objects
            .get_mut(&bear)
            .expect("fixture bear exists")
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Destroy)
            .regeneration_shield()
            .description("Regenerate".to_string())]
        .into();
        let pending_spell_resolution = PendingSpellResolution {
            object_id: spell_id,
            controller: PlayerId(0),
            casting_variant: CastingVariant::Normal,
            cast_from_zone: None,
            cast_controller: None,
            cast_timing_permission: None,
            spell_targets: Vec::new(),
            actual_mana_spent: 0,
            kickers_paid: Vec::new(),
            additional_cost_payment_count: 0,
            additional_cost_payments: Vec::new(),
            convoked_creatures: Vec::new(),
        };
        spell.pending_replacement = Some(crate::types::game_state::PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Destroy {
                object_id: bear,
                source: None,
                cant_regenerate: false,
                applied: HashSet::new(),
            },
            token_substitute: None,
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: vec![ReplacementId {
                source: bear,
                index: 0,
            }],
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        });
        spell.waiting_for =
            crate::game::replacement::replacement_choice_waiting_for(PlayerId(0), &spell);
        let mut spell = serde_json::to_value(spell).expect("legacy spell fixture serializes");
        spell["pending_spell_resolution"] =
            serde_json::to_value(pending_spell_resolution).expect("legacy spell tail serializes");
        spell["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let mut spell = serde_json::from_value::<ResolutionStateWire>(spell)
            .expect("v1 spell fixture restores")
            .into_game_state();
        apply_as_current(&mut spell, GameAction::ChooseReplacement { index: 0 })
            .expect("spell fixture resumes through the real replacement action");
        assert!(spell.active_spell_resolution().is_none());
        assert_reserializes_current_only(spell);

        let mut drains = PostReplacementDrainStack::default();
        assert!(drains.install(
            PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
                resolved_draw(144),
            ))),
            ResidentDrainPolicy::KeepResident,
        ));
        let mut post_replacement = serde_json::to_value(GameState::new_two_player(144))
            .expect("legacy post-replacement fixture serializes");
        post_replacement["post_replacement_drains"] =
            serde_json::to_value(drains).expect("legacy post-replacement drains serialize");
        post_replacement["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let mut post_replacement = serde_json::from_value::<ResolutionStateWire>(post_replacement)
            .expect("v1 post-replacement fixture restores")
            .into_game_state();
        assert!(
            crate::game::engine_replacement::apply_pending_post_replacement_effect(
                &mut post_replacement,
                None,
                None,
                None,
                &mut Vec::new(),
            )
            .is_none()
        );
        assert!(post_replacement.active_post_replacement_drains().is_none());
        assert_reserializes_current_only(post_replacement);
    }

    #[test]
    fn v1_paired_post_replacement_and_multi_draw_fixture_resumes_as_one_resident_pair() {
        let ResolutionFrame::PostReplacement(drains) = paused_post_replacement_frame() else {
            unreachable!("helper constructs a post-replacement frame")
        };
        let ResolutionFrame::MultiDraw(draw) = active_multi_draw_frame() else {
            unreachable!("helper constructs a multi-draw frame")
        };
        let frame_id = draw
            .draw_sequences
            .active()
            .expect("fixture draw frame is active")
            .frame_id;
        let mut paired = serde_json::to_value(GameState::new_two_player(145))
            .expect("legacy paired fixture serializes");
        paired["post_replacement_drains"] =
            serde_json::to_value(drains).expect("paused drain serializes");
        let mut draw_sequences =
            serde_json::to_value(draw.draw_sequences).expect("active draw serializes");
        strip_delivery_owner_fields(&mut draw_sequences);
        paired["draw_sequences"] = draw_sequences;
        paired["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let mut paired = serde_json::from_value::<ResolutionStateWire>(paired)
            .expect("v1 paired fixture restores")
            .into_game_state();
        let _ = crate::game::effects::draw::resume_draw_sequence(
            &mut paired,
            frame_id,
            &mut Vec::new(),
        );
        assert!(paired.active_draw_sequence().is_none());
        assert!(paired.active_post_replacement_drains().is_none());
        assert_reserializes_current_only(paired);
    }

    #[test]
    fn resolution_state_wire_rejects_translated_ambiguous_and_invalid_frame_shapes() {
        let base = GameState::new_two_player(150);
        let current = serde_json::to_value(ResolutionStateWire::from_game_state(base.clone()))
            .expect("base current fixture serializes");

        let mut current_missing_frames = current.clone();
        current_missing_frames
            .as_object_mut()
            .expect("current fixture is an object")
            .remove("resolution_frames");
        assert!(serde_json::from_value::<ResolutionStateWire>(current_missing_frames).is_err());

        let mut current_with_legacy = current.clone();
        current_with_legacy["pending_coin_flip"] = Value::Null;
        assert!(serde_json::from_value::<ResolutionStateWire>(current_with_legacy).is_err());

        let mut v1_with_frames = serde_json::to_value(base.clone()).expect("v1 serializes");
        v1_with_frames["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        v1_with_frames["resolution_frames"] = Value::Array(Vec::new());
        assert!(serde_json::from_value::<ResolutionStateWire>(v1_with_frames).is_err());

        let mut invalid_version_type = current.clone();
        invalid_version_type["resolution_state_version"] = Value::from("two");
        assert!(serde_json::from_value::<ResolutionStateWire>(invalid_version_type).is_err());

        let multiple_direct = GameState::new_two_player(151);
        let pending_coin_flip = PendingCoinFlip {
            source_id: ObjectId(151),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        };
        let mut multiple_direct = serde_json::to_value(multiple_direct).expect("v1 serializes");
        multiple_direct["pending_coin_flip"] =
            serde_json::to_value(pending_coin_flip).expect("legacy coin flip serializes");
        multiple_direct["pending_proliferate_actions"] =
            serde_json::to_value(PendingProliferateActions {
                actor: PlayerId(0),
                source_id: ObjectId(151),
                referent_set: None,
                remaining: 0,
            })
            .expect("legacy proliferate serializes");
        multiple_direct["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        assert!(serde_json::from_value::<ResolutionStateWire>(multiple_direct).is_err());

        let mut buried_optional = GameState::new_two_player(151);
        buried_optional.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(151),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        let mut buried_optional_frames = ResolutionStack::default();
        buried_optional_frames.push_inner(ResolutionFrame::OptionalEffect(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(resolved_draw(151)),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: OptionalEffectPromptOwner::Frame,
        }));
        buried_optional_frames.push_inner(continuation_frame(151));
        assert!(
            serde_json::from_value::<ResolutionStateWire>(v2_fixture_with_frames(
                buried_optional,
                buried_optional_frames,
            ))
            .is_err()
        );

        let orphan_context = ResolvingTriggerContext {
            event: None,
            events: Vec::new(),
            match_count: None,
            damage_total: None,
            die_result: None,
        };
        let mut orphan_choose_context =
            serde_json::to_value(GameState::new_two_player(152)).expect("v1 serializes");
        orphan_choose_context["pending_choose_zone_trigger_context"] =
            serde_json::to_value(orphan_context).expect("legacy trigger context serializes");
        orphan_choose_context["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        assert!(serde_json::from_value::<ResolutionStateWire>(orphan_choose_context).is_err());

        let mut orphan_optional_context =
            serde_json::to_value(GameState::new_two_player(153)).expect("v1 serializes");
        orphan_optional_context["pending_optional_trigger_match_count"] = Value::from(1);
        orphan_optional_context["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        assert!(serde_json::from_value::<ResolutionStateWire>(orphan_optional_context).is_err());

        let ResolutionFrame::PostReplacement(ready_drains) = ({
            let mut drains = PostReplacementDrainStack::default();
            assert!(drains.install(
                PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
                    resolved_draw(154),
                ))),
                ResidentDrainPolicy::KeepResident,
            ));
            ResolutionFrame::PostReplacement(drains)
        }) else {
            unreachable!("fixture constructs a post-replacement frame")
        };
        let ResolutionFrame::MultiDraw(draw) = active_multi_draw_frame() else {
            unreachable!("fixture constructs a multi-draw frame")
        };
        let mut ambiguous_legacy_pair =
            serde_json::to_value(GameState::new_two_player(154)).expect("v1 serializes");
        ambiguous_legacy_pair["post_replacement_drains"] =
            serde_json::to_value(ready_drains).expect("ready drain serializes");
        let mut draw_sequences =
            serde_json::to_value(draw.draw_sequences).expect("draw serializes");
        strip_delivery_owner_fields(&mut draw_sequences);
        ambiguous_legacy_pair["draw_sequences"] = draw_sequences;
        ambiguous_legacy_pair["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let error = serde_json::from_value::<ResolutionStateWire>(ambiguous_legacy_pair)
            .expect_err("a ready resident drain is ambiguous beside a legacy multi-draw");
        assert!(
            error
                .to_string()
                .contains("ambiguous without a paused resident drain"),
            "the translated paused-drain ambiguity must reject at the legacy converter"
        );

        let ResolutionFrame::MultiDraw(draw) = active_multi_draw_frame() else {
            unreachable!("fixture constructs a multi-draw frame")
        };
        let mut draw_sequences =
            serde_json::to_value(draw.draw_sequences).expect("draw sequences serialize");
        strip_delivery_owner_fields(&mut draw_sequences);

        let mut draw_with_life_tail =
            serde_json::to_value(GameState::new_two_player(155)).expect("v1 serializes");
        draw_with_life_tail["draw_sequences"] = draw_sequences.clone();
        draw_with_life_tail["pending_life_total_assignment"] =
            serde_json::to_value(PendingLifeTotalAssignment {
                completion_player: PlayerId(0),
                remaining: Vec::new(),
                completion: None,
            })
            .expect("legacy life-total tail serializes");
        draw_with_life_tail["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let error = serde_json::from_value::<ResolutionStateWire>(draw_with_life_tail)
            .expect_err("legacy draw state cannot be paired with an independent life-total tail");
        assert!(
            error.to_string().contains(
                "legacy multi-draw state cannot have an independent life-total assignment or spell-resolution tail"
            ),
            "the legacy converter must reject the translated life-total ambiguity"
        );

        let mut draw_with_spell_tail =
            serde_json::to_value(GameState::new_two_player(156)).expect("v1 serializes");
        draw_with_spell_tail["draw_sequences"] = draw_sequences;
        draw_with_spell_tail["pending_spell_resolution"] =
            serde_json::to_value(PendingSpellResolution {
                object_id: ObjectId(156),
                controller: PlayerId(0),
                casting_variant: CastingVariant::Normal,
                cast_from_zone: None,
                cast_controller: None,
                cast_timing_permission: None,
                spell_targets: Vec::new(),
                actual_mana_spent: 0,
                kickers_paid: Vec::new(),
                additional_cost_payment_count: 0,
                additional_cost_payments: Vec::new(),
                convoked_creatures: Vec::new(),
            })
            .expect("legacy spell-resolution tail serializes");
        draw_with_spell_tail["resolution_state_version"] =
            Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        let error = serde_json::from_value::<ResolutionStateWire>(draw_with_spell_tail).expect_err(
            "legacy draw state cannot be paired with an independent spell-resolution tail",
        );
        assert!(
            error.to_string().contains(
                "legacy multi-draw state cannot have an independent life-total assignment or spell-resolution tail"
            ),
            "the legacy converter must reject the translated spell-resolution ambiguity"
        );

        let mut duplicate_draw = ResolutionStack::default();
        duplicate_draw.push_inner(active_multi_draw_frame());
        duplicate_draw.push_inner(active_multi_draw_frame());
        assert!(
            serde_json::from_value::<ResolutionStateWire>(v2_fixture_with_frames(
                base.clone(),
                duplicate_draw,
            ))
            .is_err()
        );

        let mut mismatched_gate = ResolutionStack::default();
        mismatched_gate.push_inner(ResolutionFrame::CoinFlip(PendingCoinFlip {
            source_id: ObjectId(155),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context: FlipBranchContext::default(),
            trigger_context: None,
        }));
        assert!(
            serde_json::from_value::<ResolutionStateWire>(v2_fixture_with_frames(
                base.clone(),
                mismatched_gate,
            ))
            .is_err()
        );

        let mut nonadjacent_pair = ResolutionStack::default();
        nonadjacent_pair.push_inner(paused_post_replacement_frame());
        nonadjacent_pair.push_inner(continuation_frame(156));
        nonadjacent_pair.push_inner(active_multi_draw_frame());
        assert!(
            serde_json::from_value::<ResolutionStateWire>(v2_fixture_with_frames(
                base.clone(),
                nonadjacent_pair,
            ))
            .is_err()
        );

        let mut reordered_pair = ResolutionStack::default();
        reordered_pair.push_inner(active_multi_draw_frame());
        reordered_pair.push_inner(paused_post_replacement_frame());
        assert!(
            serde_json::from_value::<ResolutionStateWire>(v2_fixture_with_frames(
                base,
                reordered_pair,
            ))
            .is_err()
        );
    }

    fn state_with_dealer_frame(dealer: bool) -> GameState {
        use crate::types::game_state::{
            DrawDealer, DrawDealerSeat, DrawDealerStage, DrawSequenceOrigin,
        };
        let mut state = GameState::new_two_player(42);
        let id = state.push_draw_sequence_with_origin(
            PlayerId(0),
            2,
            std::collections::HashSet::new(),
            DrawSequenceOrigin::Plain,
        );
        if dealer {
            let seat = |player, accumulated| DrawDealerSeat {
                player: PlayerId(player),
                count: 2,
                applied: std::collections::HashSet::new(),
                accumulated,
            };
            state.draw_sequence_frame_mut(id).expect("frame").dealer = Some(DrawDealer {
                stage: DrawDealerStage::Dealing {
                    schedule: vec![PlayerId(0), PlayerId(1)],
                },
                seats: vec![seat(0, 0), seat(1, 1)],
            });
        }
        state
    }

    #[test]
    fn a_parked_dealer_frame_survives_the_resolution_wire() {
        let state = state_with_dealer_frame(true);
        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("wire serializes");
        assert_eq!(
            wire["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(wire.to_string().contains("\"dealer\""), "reach: written");

        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("current wire restores")
            .into_game_state();
        assert_eq!(
            restored.active_draw_sequence().map(|frame| &frame.dealer),
            state.active_draw_sequence().map(|frame| &frame.dealer),
            "the dealer's stage, schedule and seats round-trip"
        );
        assert!(restored
            .active_draw_sequence()
            .is_some_and(|frame| frame.dealer.is_some()));
    }

    #[test]
    fn a_frame_without_a_dealer_writes_no_dealer_key() {
        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(
            state_with_dealer_frame(false),
        ))
        .expect("wire serializes");
        assert!(
            wire.to_string().contains("delivery_owner"),
            "reach: a draw frame"
        );
        assert!(!wire.to_string().contains("\"dealer\""));
    }

    fn logical_zone_owner_wire(batch: bool) -> Value {
        let mut state = GameState::new_two_player(55);
        state.next_logical_zone_change_group_id = 2;
        state.resolution_stack.push_inner(if batch {
            batch_delivery_frame(55)
        } else {
            change_zone_frame(55)
        });
        serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("an actual logical-zone owner serializes")
    }

    fn logical_zone_owner_group(wire: &mut Value, batch: bool) -> &mut Map<String, Value> {
        let data = &mut wire["resolution_frames"]["frames"][0]["data"];
        let owner = if batch { data } else { &mut data["pending"] };
        owner["logical_zone_change_group"]
            .as_object_mut()
            .expect("both owner schemas carry a logical-zone group")
    }

    #[test]
    fn v1_logical_zone_owners_restore_missing_prospective_entrants() {
        for (key, batch) in [
            ("pending_change_zone_iteration", false),
            ("pending_batch_deliveries", true),
            ("pending_mill_deliveries", true),
        ] {
            let current = logical_zone_owner_wire(batch);
            let data = &current["resolution_frames"]["frames"][0]["data"];
            let mut owner = if batch { data } else { &data["pending"] }.clone();
            assert!(owner["logical_zone_change_group"]
                .as_object_mut()
                .expect("the legacy owner carries a logical-zone group")
                .remove("prospective_entrants")
                .is_some());

            let mut state = GameState::new_two_player(55);
            state.next_logical_zone_change_group_id = 2;
            let mut wire = v1_wire_value(state);
            assert_eq!(
                wire["resolution_state_version"],
                Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION)
            );
            wire[key] = owner;
            let restored = serde_json::from_value::<ResolutionStateWire>(wire)
                .unwrap_or_else(|error| panic!("v1 {key}: {error}"));
            let mut rewritten = serde_json::to_value(restored).expect("restored owner writes");
            assert_eq!(
                logical_zone_owner_group(&mut rewritten, batch)["prospective_entrants"],
                serde_json::json!([]),
                "v1 {key}: missing entrants retain their empty-list meaning"
            );
        }
    }

    #[test]
    fn legacy_logical_zone_owners_restore_missing_prospective_entrants() {
        for batch in [false, true] {
            for version in [11, 14] {
                let mut wire = logical_zone_owner_wire(batch);
                wire["resolution_state_version"] = Value::from(version);
                assert!(logical_zone_owner_group(&mut wire, batch)
                    .remove("prospective_entrants")
                    .is_some());
                let restored = serde_json::from_value::<ResolutionStateWire>(wire)
                    .unwrap_or_else(|error| panic!("v{version}, batch={batch}: {error}"));
                let mut rewritten = serde_json::to_value(restored).expect("restored owner writes");
                assert_eq!(
                    logical_zone_owner_group(&mut rewritten, batch)["prospective_entrants"],
                    serde_json::json!([]),
                    "legacy missing entrants retain their empty-list meaning"
                );
            }
        }
    }

    #[test]
    fn current_logical_zone_owners_require_prospective_entrants() {
        for batch in [false, true] {
            let mut wire = logical_zone_owner_wire(batch);
            assert_eq!(
                wire["resolution_state_version"],
                Value::from(RESOLUTION_STATE_WIRE_VERSION)
            );
            serde_json::from_value::<ResolutionStateWire>(wire.clone())
                .expect("reach: the complete current owner restores");
            logical_zone_owner_group(&mut wire, batch).remove("prospective_entrants");
            let error = serde_json::from_value::<ResolutionStateWire>(wire)
                .expect_err("current owners cannot omit the recorded entrant list")
                .to_string();
            assert!(
                error.contains("missing field `prospective_entrants`"),
                "{error}"
            );
        }
    }

    #[test]
    fn legacy_logical_zone_owners_do_not_default_malformed_prospective_entrants() {
        for batch in [false, true] {
            for malformed in [Value::Null, Value::Bool(false)] {
                let mut wire = logical_zone_owner_wire(batch);
                wire["resolution_state_version"] = Value::from(11);
                logical_zone_owner_group(&mut wire, batch)
                    .insert("prospective_entrants".to_string(), malformed);
                assert!(serde_json::from_value::<ResolutionStateWire>(wire).is_err());
            }
        }
    }

    /// A decode-valid `TokenSpec` payload for migration fixtures: only the
    /// required keys, since every consumer here reads `applied` sets.
    fn legacy_token_spec_json(name: &str) -> Value {
        serde_json::json!({
            "characteristics": {
                "display_name": name,
                "power": 1,
                "toughness": 1,
                "core_types": ["Creature"],
                "subtypes": [name],
                "supertypes": [],
                "colors": ["White"],
                "keywords": [],
            },
            "script_name": name,
            "static_abilities": [],
            "enter_with_counters": [],
            "tapped": false,
            "enters_attacking": false,
            "sacrifice_at": null,
            "source_id": 7,
            "controller": 0,
        })
    }

    fn legacy_applied_key_json(source: u64, index: u64) -> Value {
        serde_json::to_value(AppliedReplacementKey::object(ObjectId(source), index))
            .expect("an applied key serializes")
    }

    /// A legacy compound `CreateToken` proposal: the event shared set plus one
    /// appended payload per `batches` entry (`(name, owner, applied)`, where a
    /// `None` applied omits the key exactly as the released writer did).
    fn legacy_compound_proposed_json(
        event_applied: Option<Value>,
        batches: Vec<(&str, u8, Option<Value>)>,
    ) -> Value {
        let mut create_token = serde_json::Map::new();
        create_token.insert("owner".to_string(), Value::from(0));
        create_token.insert("spec".to_string(), legacy_token_spec_json("Soldier"));
        create_token.insert("count".to_string(), Value::from(2));
        if let Some(applied) = event_applied {
            create_token.insert("applied".to_string(), applied);
        }
        let appended = batches
            .into_iter()
            .map(|(name, owner, applied)| {
                let mut batch = serde_json::Map::new();
                batch.insert("owner".to_string(), Value::from(owner));
                batch.insert("spec".to_string(), legacy_token_spec_json(name));
                batch.insert("count".to_string(), Value::from(2));
                if let Some(applied) = applied {
                    batch.insert("applied".to_string(), applied);
                }
                Value::Object(batch)
            })
            .collect::<Vec<_>>();
        create_token.insert("appended".to_string(), Value::Array(appended));
        let mut proposed = serde_json::Map::new();
        proposed.insert("CreateToken".to_string(), Value::Object(create_token));
        Value::Object(proposed)
    }

    /// A current wire parked on a replacement choice whose proposal is
    /// `proposed`, stamped with `version`. Prompt and candidates come from the
    /// shared pending fixture; only the proposal is replaced.
    fn legacy_compound_wire(proposed: Value, version: u64) -> Value {
        let mut wire =
            serde_json::to_value(ResolutionStateWire::from_game_state(state_with_pending()))
                .expect("a parked replacement serializes");
        wire["pending_replacement"]["proposed"] = proposed;
        wire["resolution_state_version"] = Value::from(version);
        wire
    }

    fn restored_pending_create_token(restored: &ResolutionStateWire) -> Value {
        serde_json::to_value(restored).expect("the restored park writes")["pending_replacement"]
            ["proposed"]["CreateToken"]
            .clone()
    }

    #[test]
    fn legacy_compound_token_batches_inherit_the_event_shared_applied_set() {
        let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
        let wire = legacy_compound_wire(
            legacy_compound_proposed_json(Some(event_applied.clone()), vec![("Squirrel", 0, None)]),
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a v15 compound park restores");
        assert_eq!(
            restored_pending_create_token(&restored)["appended"][0]["applied"],
            event_applied,
            "the key-less batch inherits the event shared set (CR 614.5)"
        );
    }

    #[test]
    fn compound_token_batches_with_an_applied_key_are_untouched() {
        // Multi-authority hostile: the first batch carries its own set
        // (current-writer authority) while its sibling omits the key (legacy
        // authority) — each keeps/fills independently.
        let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
        let own_set = Value::Array(vec![legacy_applied_key_json(11, 3)]);
        let wire = legacy_compound_wire(
            legacy_compound_proposed_json(
                Some(event_applied.clone()),
                vec![("Squirrel", 0, Some(own_set.clone())), ("Food", 0, None)],
            ),
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a v15 mixed compound park restores");
        let create_token = restored_pending_create_token(&restored);
        assert_eq!(
            create_token["appended"][0]["applied"], own_set,
            "a present key keeps its own set"
        );
        assert_eq!(
            create_token["appended"][1]["applied"], event_applied,
            "the key-less sibling still inherits the event set"
        );
    }

    #[test]
    fn legacy_compound_token_batch_migration_is_idempotent() {
        let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
        let mut value = serde_json::json!({
            "pending_replacement": {
                "proposed": legacy_compound_proposed_json(
                    Some(event_applied),
                    vec![("Squirrel", 0, None)],
                ),
            },
        });
        migrate_legacy_token_batch_applied_sets(
            &mut value,
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        let once = value.clone();
        assert!(
            once["pending_replacement"]["proposed"]["CreateToken"]["appended"][0]
                .get("applied")
                .is_some(),
            "reach: the first run fills the key-less batch"
        );
        migrate_legacy_token_batch_applied_sets(
            &mut value,
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        assert_eq!(value, once, "the second run is a fixed point");
    }

    #[test]
    fn legacy_compound_token_batches_fill_empty_when_the_event_set_is_absent() {
        // The migration itself never refuses: an absent event set fills empty.
        // (The strict typed decode still requires the event key; this row pins
        // the migration's half only.)
        let mut value = serde_json::json!({
            "pending_replacement": {
                "proposed": legacy_compound_proposed_json(None, vec![("Squirrel", 0, None)]),
            },
        });
        migrate_legacy_token_batch_applied_sets(
            &mut value,
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        assert_eq!(
            value["pending_replacement"]["proposed"]["CreateToken"]["appended"][0]["applied"],
            serde_json::json!([]),
        );
    }

    #[test]
    fn legacy_compound_token_batches_do_not_default_malformed_applied_keys() {
        for malformed in [Value::Null, Value::Bool(false)] {
            let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
            let wire = legacy_compound_wire(
                legacy_compound_proposed_json(
                    Some(event_applied),
                    vec![("Squirrel", 0, Some(malformed))],
                ),
                LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
            );
            // A fill would make this decode; the error proves the present key
            // — however malformed — was left for the strict decoder to refuse.
            assert!(
                serde_json::from_value::<ResolutionStateWire>(wire).is_err(),
                "a malformed present key is refused, not defaulted"
            );
        }
    }

    #[test]
    fn legacy_token_batch_migration_skips_non_compound_parks() {
        let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
        // A non-compound CreateToken (empty appended) restores without batches.
        let wire = legacy_compound_wire(
            legacy_compound_proposed_json(Some(event_applied.clone()), vec![]),
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        let create_token = restored_pending_create_token(
            &serde_json::from_value::<ResolutionStateWire>(wire)
                .expect("a v15 non-compound park restores"),
        );
        assert!(
            create_token
                .get("appended")
                .is_none_or(|batches| { batches.as_array().is_some_and(Vec::is_empty) }),
            "no batches are invented"
        );
        // A missing appended key decodes through its serde default.
        let mut proposed =
            legacy_compound_proposed_json(Some(event_applied.clone()), vec![("Squirrel", 0, None)]);
        proposed["CreateToken"]
            .as_object_mut()
            .expect("a CreateToken object")
            .remove("appended");
        let wire = legacy_compound_wire(
            proposed,
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a v15 park without appended restores");
        // A non-CreateToken proposal is not a compound park.
        let wire = legacy_compound_wire(
            serde_json::json!({"Destroy": {
                "object_id": 7,
                "source": null,
                "cant_regenerate": false,
                "applied": [],
            }}),
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        serde_json::from_value::<ResolutionStateWire>(wire).expect("a v15 Destroy park restores");
        // A null or absent pending_replacement has no root to visit.
        for null_pending in [true, false] {
            let mut wire = legacy_compound_wire(
                legacy_compound_proposed_json(Some(event_applied.clone()), vec![]),
                LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
            );
            if null_pending {
                wire["pending_replacement"] = Value::Null;
            } else {
                wire.as_object_mut()
                    .expect("a wire object")
                    .remove("pending_replacement");
            }
            serde_json::from_value::<ResolutionStateWire>(wire)
                .expect("a v15 wire without a park restores");
        }
    }

    #[test]
    fn current_wire_version_and_supported_predecessors() {
        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(
            GameState::new_two_player(42),
        ))
        .expect("wire serializes");
        assert_eq!(RESOLUTION_STATE_WIRE_VERSION, 37);
        assert_eq!(
            wire["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        for version in [
            16,
            17,
            18,
            19,
            20,
            LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION,
            22,
            LEGACY_COORDINATED_REVEAL_RESOLUTION_STATE_WIRE_VERSION,
            24,
            25,
            26,
            LEGACY_UNSTAGED_BATTLEFIELD_BATCH_RESOLUTION_STATE_WIRE_VERSION,
            28,
            LEGACY_SINGLE_FLIP_KEEP_RESOLUTION_STATE_WIRE_VERSION,
            LEGACY_TRACKED_SET_PICK_RESOLUTION_STATE_WIRE_VERSION,
            31,
            LEGACY_SLOT_KEYED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION,
            LEGACY_INDIVIDUAL_BALLOT_RESOLUTION_STATE_WIRE_VERSION,
            LEGACY_UNSCOPED_PHASE_EFFECT_RESOLUTION_STATE_WIRE_VERSION,
            35,
            LEGACY_SHARED_RESOLUTION_COUNT_RESOLUTION_STATE_WIRE_VERSION,
        ] {
            let mut predecessor = wire.clone();
            predecessor["resolution_state_version"] = Value::from(version);
            serde_json::from_value::<ResolutionStateWire>(predecessor)
                .expect("a supported predecessor still decodes");
        }
        let mut future = wire;
        future["resolution_state_version"] = Value::from(RESOLUTION_STATE_WIRE_VERSION + 1);
        let error = serde_json::from_value::<ResolutionStateWire>(future)
            .expect_err("an unknown version is refused")
            .to_string();
        assert!(
            error.contains("unsupported resolution_state_version"),
            "{error}"
        );
    }

    #[test]
    fn current_wire_round_trips_and_reports_the_approved_destruction() {
        use crate::game::scenario::{GameScenario, P0, P1};
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let aura = scenario.add_enchantment_from_oracle(P0, "Hyena Umbra",
            "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)")
            .with_subtypes(vec!["Aura"]).id();
        scenario.add_enchantment_from_oracle(P1, "Rest in Peace",
            "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.");
        scenario.add_enchantment_from_oracle(P1, "Leyline of the Void",
            "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.");
        let day = scenario
            .add_spell_to_hand_from_oracle(P0, "Day of Judgment", false, "Destroy all creatures.")
            .id();
        let mut runner = scenario.build();
        crate::game::effects::attach::attach_to(runner.state_mut(), aura, host);
        crate::game::layers::flush_layers(runner.state_mut());
        runner.cast(day).resolve();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        // CR 701.8a + CR 614.5: current children own exact outer approval.
        let approval = |state: &GameState| {
            state
                .active_batch_delivery()
                .unwrap()
                .staged
                .as_ref()
                .unwrap()
                .members
                .iter()
                .find(|member| member.identity.object_id == aura)
                .unwrap()
                .approved_outer
                .clone()
                .unwrap()
        };
        let expected = approval(runner.state());
        assert!(
            matches!(&expected, ProposedEvent::Destroy { object_id, source, applied, .. }
            if *object_id == aura && *source == Some(day)
                && applied.contains(&crate::types::proposed_event::AppliedReplacementKey::object(aura, u64::MAX - 2)))
        );
        let wire =
            serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
                .expect("wire serializes");
        assert_eq!(
            wire["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        let current = serde_json::from_value::<ResolutionStateWire>(wire.clone())
            .expect("current pause decodes")
            .into_game_state();
        assert_eq!(approval(&current), expected);
        let mut restored = crate::game::scenario::GameRunner::from_state(current);
        let mut events = Vec::new();
        for _ in 0..16 {
            let action = match &restored.state().waiting_for {
                WaitingFor::ReplacementChoice { .. } => {
                    crate::types::actions::GameAction::ChooseReplacement { index: 0 }
                }
                WaitingFor::Priority { .. }
                    if restored.state().stack.is_empty()
                        && restored.state().resolution_stack.is_empty() =>
                {
                    break
                }
                WaitingFor::Priority { .. } => crate::types::actions::GameAction::PassPriority,
                other => panic!("unexpected current restore prompt {other:?}"),
            };
            events.extend(restored.act(action).unwrap().events);
        }
        assert!(restored.state().stack.is_empty() && restored.state().resolution_stack.is_empty());
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == aura && *source == day)).count(), 1);
        assert!(restored.state().pending_replacement.is_none());
        assert_eq!(
            restored.state().objects[&host].zone,
            crate::types::zones::Zone::Battlefield
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::ZoneChanged {
                    object_id,
                    from: Some(crate::types::zones::Zone::Battlefield),
                    to: crate::types::zones::Zone::Exile,
                    ..
                } if *object_id == aura))
                .count(),
            1
        );
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::CreatureDestroyed { object_id, .. } if *object_id == host
        )));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::EffectResolved {
                    kind: EffectKind::DestroyAll,
                    source_id,
                    ..
                } if *source_id == day))
                .count(),
            1
        );
        let mut future = wire;
        future["resolution_state_version"] = Value::from(RESOLUTION_STATE_WIRE_VERSION + 1);
        let error = serde_json::from_value::<ResolutionStateWire>(future)
            .expect_err("an unknown version is refused")
            .to_string();
        assert!(
            error.contains("unsupported resolution_state_version"),
            "{error}"
        );
    }

    #[test]
    fn released_v17_armor_pause_is_refused_at_every_persistence_ingress() {
        let wire: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/pr11565_v013800_aura_inner_pause_wire.json"
        ))
        .unwrap();
        assert_eq!(wire["resolution_state_version"], 17);
        assert_eq!(
            wire["pending_replacement"]["proposed"]["ZoneChange"]["object_id"],
            3
        );
        assert!(wire["pending_replacement"]
            .get("destroy_provenance")
            .is_none());
        assert!(wire["pending_replacement"]["sacrifice_provenance"].is_null());
        assert_eq!(
            ResolutionStateWire::from_value(wire.clone()).unwrap_err(),
            DESTRUCTION_PROVENANCE_RESTORE_ERROR
        );
        for payload in [
            wire,
            serde_json::from_str(include_str!(
                "../../tests/fixtures/pr11565_v013800_aura_inner_pause_raw.json"
            ))
            .unwrap(),
            serde_json::from_str(include_str!(
                "../../tests/fixtures/pr11565_v013800_aura_inner_pause_envelope.json"
            ))
            .unwrap(),
        ] {
            let error =
                serde_json::from_value::<crate::types::game_state::PersistedGameState>(payload)
                    .unwrap_err()
                    .to_string();
            assert!(
                error.contains(DESTRUCTION_PROVENANCE_RESTORE_ERROR),
                "{error}"
            );
        }
        let idle = serde_json::from_str::<ResolutionStateWire>(include_str!(
            "../../tests/fixtures/pr11565_v013800_idle_wire.json"
        ))
        .unwrap();
        assert!(idle.into_game_state().pending_replacement.is_none());
    }

    /// Main's v18 writer added `PendingDieRoll::chain_tracked_set_id` but had
    /// not yet recorded destruction provenance, so its paused
    /// Battlefield-to-Graveyard replacement is ambiguous and refused.
    #[test]
    fn main_v18_armor_pause_is_refused_at_every_persistence_ingress() {
        use crate::types::game_state::PersistedGameState;
        let wire: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/pr11565_main_v18_aura_inner_pause_wire.json"
        ))
        .unwrap();
        assert_eq!(wire["resolution_state_version"], 18);
        assert_eq!(
            wire["pending_replacement"]["proposed"]["ZoneChange"]["object_id"],
            3
        );
        assert!(wire["pending_replacement"]["destroy_provenance"].is_null());
        assert!(wire["pending_replacement"]["sacrifice_provenance"].is_null());
        assert_eq!(
            ResolutionStateWire::from_value(wire.clone()).unwrap_err(),
            DESTRUCTION_PROVENANCE_RESTORE_ERROR
        );
        for payload in [
            wire,
            serde_json::from_str(include_str!(
                "../../tests/fixtures/pr11565_main_v18_aura_inner_pause_raw.json"
            ))
            .unwrap(),
            serde_json::from_str(include_str!(
                "../../tests/fixtures/pr11565_main_v18_aura_inner_pause_envelope.json"
            ))
            .unwrap(),
        ] {
            let error = serde_json::from_value::<PersistedGameState>(payload)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(DESTRUCTION_PROVENANCE_RESTORE_ERROR),
                "{error}"
            );
        }
        let idle = serde_json::from_str::<ResolutionStateWire>(include_str!(
            "../../tests/fixtures/pr11565_main_v18_idle_wire.json"
        ))
        .unwrap();
        assert!(idle.into_game_state().pending_replacement.is_none());
    }

    #[test]
    fn graveyard_pause_eligibility_is_record_local_and_checks_its_own_boundary() {
        let pending = serde_json::json!({
            "proposed": {"ZoneChange": {"object_id": 3, "from": "Battlefield", "to": "Graveyard", "cause": 6}}
        });
        let refuse = |pending: Value| {
            assert_eq!(
                reject_unrecorded_graveyard_replacement(
                    &serde_json::json!({"pending_replacement": pending})
                )
                .unwrap_err(),
                DESTRUCTION_PROVENANCE_RESTORE_ERROR
            );
        };
        refuse(pending.clone());
        for authority in [
            Value::Null,
            serde_json::json!({"object_id": 4, "player_id": 0}),
        ] {
            let mut wrong = pending.clone();
            wrong["sacrifice_provenance"] = authority;
            refuse(wrong);
        }
        let mut sacrifice = pending.clone();
        sacrifice["sacrifice_provenance"] = serde_json::json!({"object_id": 3, "player_id": 0});
        reject_unrecorded_graveyard_replacement(
            &serde_json::json!({"pending_replacement": sacrifice.clone()}),
        )
        .unwrap();
        for (from, to) in [
            ("Battlefield", "Library"),
            ("Battlefield", "Hand"),
            ("Battlefield", "Exile"),
            ("Graveyard", "Exile"),
            ("Library", "Graveyard"),
        ] {
            let mut control = pending.clone();
            control["proposed"]["ZoneChange"]["from"] = from.into();
            control["proposed"]["ZoneChange"]["to"] = to.into();
            reject_unrecorded_graveyard_replacement(
                &serde_json::json!({"pending_replacement": control.clone()}),
            )
            .unwrap();
            control["delivery_boundary"] = pending["proposed"].clone();
            refuse(control);
        }
        for carrier in ["ReplacementMayCost", "ReplacementMayCostInnerChoice"] {
            let mut value = serde_json::json!({"pending_replacement": sacrifice});
            value["pending_cost_move_resume"] =
                serde_json::json!({(carrier): {"outer_replacement": pending}});
            assert_eq!(
                reject_unrecorded_graveyard_replacement(&value).unwrap_err(),
                DESTRUCTION_PROVENANCE_RESTORE_ERROR
            );
            value["pending_cost_move_resume"][carrier]["outer_replacement"]
                ["sacrifice_provenance"] = serde_json::json!({"object_id": 3, "player_id": 0});
            reject_unrecorded_graveyard_replacement(&value).unwrap();
        }
        for mut value in [
            serde_json::json!({"pending_batch_deliveries": {"staged": {"members": [{"held_decision": {"pending": pending}}]}}}),
            serde_json::json!({"pending_deferred_life_cost_resume": {"type": "PayAmount", "pending_entry": pending}}),
            serde_json::json!({"pending_combat_lifelink": {"replacement": {"resolved": [{"type": "AwaitingChoice", "data": {"parked": {"pending": pending}}}]}}}),
        ] {
            assert_eq!(
                reject_unrecorded_graveyard_replacement(&value).unwrap_err(),
                DESTRUCTION_PROVENANCE_RESTORE_ERROR
            );
            let local = if value.get("pending_batch_deliveries").is_some() {
                &mut value["pending_batch_deliveries"]["staged"]["members"][0]["held_decision"]
                    ["pending"]
            } else if value.get("pending_deferred_life_cost_resume").is_some() {
                &mut value["pending_deferred_life_cost_resume"]["pending_entry"]
            } else {
                &mut value["pending_combat_lifelink"]["replacement"]["resolved"][0]["data"]
                    ["parked"]["pending"]
            };
            local["sacrifice_provenance"] = serde_json::json!({"object_id": 3, "player_id": 0});
            reject_unrecorded_graveyard_replacement(&value).unwrap();
            value["pending_replacement"] = pending.clone();
            assert_eq!(
                reject_unrecorded_graveyard_replacement(&value).unwrap_err(),
                DESTRUCTION_PROVENANCE_RESTORE_ERROR
            );
        }
    }

    #[test]
    fn current_declared_pause_and_sacrifice_raw_ingress_keep_distinct_contracts() {
        use crate::types::game_state::{
            PendingReplacement, PendingSacrificeProvenance, PersistedGameState,
        };
        let captured: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/pr11565_main_v18_aura_inner_pause_wire.json"
        ))
        .unwrap();
        let idle = serde_json::from_str::<ResolutionStateWire>(include_str!(
            "../../tests/fixtures/pr11565_main_v18_idle_wire.json"
        ))
        .unwrap()
        .into_game_state();
        let mut state = idle;
        let mut pending: PendingReplacement =
            serde_json::from_value(captured["pending_replacement"].clone()).unwrap();
        pending.destroy_provenance = None;
        state.pending_replacement = Some(pending);
        state.waiting_for = serde_json::from_value(captured["waiting_for"].clone()).unwrap();
        // An empty raw stack is omitted by serde. Retain an unrelated
        // continuation so this control exercises typed-carrier inference.
        state.resolution_stack.push_inner(continuation_frame(6));
        let wire = ResolutionStateWire::from_game_state(state.clone())
            .to_value()
            .unwrap();
        let decoded = ResolutionStateWire::from_value(wire)
            .unwrap()
            .into_game_state();
        assert_eq!(decoded.pending_replacement, state.pending_replacement);
        assert_eq!(decoded.resolution_stack, state.resolution_stack);
        let raw = serde_json::to_value(&state).unwrap();
        assert!(raw.get("resolution_stack").is_some());
        assert!(serde_json::from_value::<PersistedGameState>(raw)
            .unwrap_err()
            .to_string()
            .contains(DESTRUCTION_PROVENANCE_RESTORE_ERROR));
        state
            .pending_replacement
            .as_mut()
            .unwrap()
            .sacrifice_provenance = Some(PendingSacrificeProvenance {
            object_id: ObjectId(3),
            player_id: PlayerId(0),
        });
        let raw = serde_json::to_value(&state).unwrap();
        let decoded = serde_json::from_value::<PersistedGameState>(raw)
            .unwrap()
            .into_game_state()
            .unwrap();
        assert_eq!(decoded.pending_replacement, state.pending_replacement);
        assert_eq!(decoded.resolution_stack, state.resolution_stack);
        let mut legacy = ResolutionStateWire::from_game_state(state.clone())
            .to_value()
            .unwrap();
        legacy["resolution_state_version"] = 17.into();
        assert_eq!(
            ResolutionStateWire::from_value(legacy)
                .unwrap()
                .into_game_state()
                .pending_replacement,
            state.pending_replacement
        );
    }

    /// Codec eligibility controls, not claimed historical-writer output.
    #[test]
    fn v1_battlefield_graveyard_replacement_requires_recorded_authority() {
        use crate::types::game_state::{
            PendingReplacement, PendingSacrificeProvenance, ZoneChangeAnnouncement,
        };
        use crate::types::zones::Zone;
        let capture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/pr11565_main_v18_aura_inner_pause_wire.json"
        ))
        .unwrap();
        let idle = serde_json::from_str::<ResolutionStateWire>(include_str!(
            "../../tests/fixtures/pr11565_main_v18_idle_wire.json"
        ))
        .unwrap()
        .into_game_state();
        for carrier in [
            None,
            Some("pending_batch_deliveries"),
            Some("pending_mill_deliveries"),
            Some("pending_change_zone_iteration"),
        ] {
            let mut state = idle.clone();
            let mut pending: PendingReplacement =
                serde_json::from_value(capture["pending_replacement"].clone()).unwrap();
            pending.destroy_provenance = None;
            state.waiting_for = serde_json::from_value(capture["waiting_for"].clone()).unwrap();
            let subject = ObjectId(3);
            let identity = ObjectIncarnationRef::from_object(&state.objects[&subject]);
            let expected = pending.delivery_boundary_event().clone();
            let group = crate::game::triggers::allocate_logical_zone_change_group(
                &mut state,
                &ZoneChangeAnnouncement::all(&[subject], Zone::Graveyard),
            );
            state.pending_replacement = Some(pending);
            let mut wire = v1_wire_value(state.clone());
            assert!(
                wire.get("resolution_stack").is_none() && wire.get("resolution_frames").is_none()
            );
            if let Some(carrier) = carrier {
                if carrier == "pending_change_zone_iteration" {
                    let ResolutionFrame::ChangeZone(mut frame) = change_zone_frame(6) else {
                        unreachable!()
                    };
                    let owner = frame.pending.as_mut().unwrap();
                    owner.source_id = ObjectId(6);
                    owner.origin = Some(Zone::Battlefield);
                    owner.destination = Zone::Graveyard;
                    owner.logical_zone_change_group = group;
                    owner.paused_current =
                        Some(PendingZoneChangeDelivery::new(identity, expected.clone()));
                    wire[carrier] = serde_json::to_value(owner).unwrap();
                } else {
                    let ResolutionFrame::BatchDelivery(mut owner) =
                        paused_batch_delivery_frame(6, identity, &expected)
                    else {
                        unreachable!()
                    };
                    owner.logical_zone_change_group = group;
                    owner.destination = Zone::Graveyard;
                    owner.source_id = Some(ObjectId(6));
                    owner.attempted = vec![subject];
                    owner.remaining.clear();
                    owner.requests.clear();
                    wire[carrier] = serde_json::to_value(owner).unwrap();
                }
            }
            assert_eq!(
                ResolutionStateWire::from_value(wire.clone()).unwrap_err(),
                DESTRUCTION_PROVENANCE_RESTORE_ERROR
            );
            let provenance = PendingSacrificeProvenance {
                object_id: subject,
                player_id: PlayerId(0),
            };
            wire["pending_replacement"]["sacrifice_provenance"] =
                serde_json::to_value(provenance).unwrap();
            let restored = ResolutionStateWire::from_value(wire.clone())
                .unwrap()
                .into_game_state();
            let pending = restored.pending_replacement.as_ref().unwrap();
            assert_eq!(pending.sacrifice_provenance, Some(provenance));
            assert_eq!(pending.delivery_boundary_event(), &expected);
            assert_eq!(
                pending.proposed,
                state.pending_replacement.as_ref().unwrap().proposed
            );
            // One authorized record never exempts an unrelated held record.
            let unrecorded = capture["pending_replacement"].clone();
            let mut unrecorded = unrecorded;
            unrecorded
                .as_object_mut()
                .unwrap()
                .remove("destroy_provenance");
            wire["pending_batch_deliveries"] = serde_json::json!({"staged": {"members": [{
                "held_decision": {"pending": unrecorded}
            }]}});
            assert_eq!(
                ResolutionStateWire::from_value(wire).unwrap_err(),
                DESTRUCTION_PROVENANCE_RESTORE_ERROR
            );
        }
    }

    #[test]
    fn decode_mode_for_version_admits_recent_predecessors_as_v4_and_refuses_the_next_version() {
        for version in 17..=36 {
            assert!(matches!(
                ResolutionStateWire::decode_mode_for_version(
                    version,
                    RESOLUTION_STATE_WIRE_VERSION
                ),
                Ok(GameStateDecodeMode::ResolutionWireV4)
            ));
        }
        assert!(ResolutionStateWire::decode_mode_for_version(18, 17).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(20, 19).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(21, 20).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(22, 21).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(23, 22).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(24, 23).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(25, 24).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(26, 25).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(27, 26).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(28, 27).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(29, 28).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(30, 29).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(31, 30).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(32, 31).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(33, 32).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(34, 33).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(35, 34).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(36, 35).is_err());
        assert!(ResolutionStateWire::decode_mode_for_version(37, 36).is_err());
        let error = ResolutionStateWire::decode_mode_for_version(
            RESOLUTION_STATE_WIRE_VERSION + 1,
            RESOLUTION_STATE_WIRE_VERSION,
        )
        .expect_err("the next version is refused");
        assert!(
            error.contains("unsupported resolution_state_version"),
            "{error}"
        );
    }

    #[test]
    fn pending_die_roll_tracked_set_round_trips_current_and_v18_and_defaults_none_on_v17() {
        let mut state = GameState::new_two_player(42);
        state.push_die_roll_frame(PendingDieRoll {
            source_id: ObjectId(7),
            controller: PlayerId(0),
            roller: PlayerId(0),
            quantity_controller: None,
            scoped_player: None,
            targets: vec![],
            sides: 1,
            results: vec![1, 1],
            ignore_rules: vec![crate::types::ability::DieRollIgnoreRule::Lowest],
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
            declared_capture: None,
            local_target_pins: vec![],
            keyed_target_incarnations: vec![],
            declared_player: None,
            chain_tracked_set_id: Some(TrackedSetId(7)),
        });
        state.waiting_for = WaitingFor::DieKeepChoice {
            player: PlayerId(0),
            results: vec![1, 1],
            ignorable_indices: vec![0, 1],
            ignore_count: 1,
        };

        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("current wire serializes");
        assert_eq!(
            wire["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );

        let restored_current = serde_json::from_value::<ResolutionStateWire>(wire.clone())
            .expect("current wire restores");
        let current_state = restored_current.into_game_state();
        assert_eq!(
            current_state
                .resolution_stack
                .active_die_roll()
                .expect("parked die roll survives current round-trip")
                .chain_tracked_set_id,
            Some(TrackedSetId(7))
        );

        // Main's v18 writer already emitted `chain_tracked_set_id`; a declared
        // v18 payload keeps it.
        let mut v18_wire = wire.clone();
        v18_wire["resolution_state_version"] = Value::from(18);
        let restored_v18 =
            serde_json::from_value::<ResolutionStateWire>(v18_wire).expect("v18 wire restores");
        assert_eq!(
            restored_v18
                .into_game_state()
                .resolution_stack
                .active_die_roll()
                .expect("parked die roll survives v18 decode")
                .chain_tracked_set_id,
            Some(TrackedSetId(7))
        );

        let mut v17_wire = wire;
        v17_wire["resolution_state_version"] = Value::from(17);
        let mut stripped = false;
        if let Some(frames) = v17_wire
            .get_mut("resolution_frames")
            .and_then(|rf| rf.get_mut("frames"))
            .and_then(Value::as_array_mut)
        {
            for frame in frames {
                if frame.get("type").and_then(Value::as_str) == Some("DieRoll") {
                    if let Some(data) = frame.get_mut("data").and_then(Value::as_object_mut) {
                        if data.remove("chain_tracked_set_id").is_some() {
                            stripped = true;
                        }
                    }
                }
            }
        }
        assert!(
            stripped,
            "current wire must serialize chain_tracked_set_id on DieRoll frame"
        );
        let restored_v17 =
            serde_json::from_value::<ResolutionStateWire>(v17_wire).expect("v17 wire restores");
        let v17_state = restored_v17.into_game_state();
        assert_eq!(
            v17_state
                .resolution_stack
                .active_die_roll()
                .expect("parked die roll survives v17 decode")
                .chain_tracked_set_id,
            None
        );
    }

    #[test]
    fn current_compound_parks_with_empty_batch_sets_are_not_rewritten() {
        // The discriminator protects current data: a current (v16 or later) payload whose batches
        // genuinely omit the key (empty sets) keeps them absent.
        let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
        let wire = legacy_compound_wire(
            legacy_compound_proposed_json(Some(event_applied), vec![("Squirrel", 0, None)]),
            RESOLUTION_STATE_WIRE_VERSION,
        );
        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a current compound park restores");
        assert!(
            restored_pending_create_token(&restored)["appended"][0]
                .get("applied")
                .is_none(),
            "the v16 gate leaves genuinely-empty batch sets absent"
        );
    }

    /// A canonical `ZoneChange` event payload: built from the typed
    /// constructor so the writer's re-emitted default keys are already
    /// present and byte-identity assertions hold.
    fn legacy_zone_change_json(object_id: u64) -> Value {
        serde_json::to_value(ProposedEvent::zone_change(
            ObjectId(object_id),
            Zone::Battlefield,
            Zone::Graveyard,
            None,
        ))
        .expect("a zone change serializes")
    }

    #[test]
    fn sibling_proposal_carriers_pass_the_token_batch_migration_byte_identical() {
        // Boundedness: the walk visits exactly `pending_replacement.proposed`.
        // Every other carrier of a ProposedEvent/PendingReplacement below (the
        // plan's carrier census) is byte-identical after a v15 decode, while
        // the compound root itself is migrated (the paired positive control).
        // PendingReplacement WRAPPERS are asserted at their `proposed` subtree:
        // the writer emits defaulted keys (`is_optional: false`) the legacy
        // fixture omits, a pre-existing normalization unrelated to this fix.
        let event_applied = Value::Array(vec![legacy_applied_key_json(9, 0)]);
        let mut wire = legacy_compound_wire(
            legacy_compound_proposed_json(Some(event_applied.clone()), vec![("Squirrel", 0, None)]),
            LEGACY_SHARED_TOKEN_BATCH_APPLIED_RESOLUTION_STATE_WIRE_VERSION,
        );
        // Post-accept substitute parks carry the compound event at the delivery
        // boundary too; the migration must not touch it.
        wire["pending_replacement"]["delivery_boundary"] =
            serde_json::json!({"Draw": {"player_id": 0, "count": 1, "applied": []}});
        // DeferredLifeCostResume::PayAmount.pending_entry: entry proposals only.
        wire["pending_deferred_life_cost_resume"] = serde_json::json!({
            "type": "PayAmount",
            "player": 0,
            "total": 2,
            "resume_at_resolution_depth": 0,
            "pending_entry": {
                "proposed": {"Draw": {"player_id": 0, "count": 1, "applied": []}},
                "candidates": [],
                "depth": 0,
            },
        });
        // ReplacementMayCost re-park outer: a recorded sacrifice move. The
        // legacy ingress requires its own authority independently of the
        // token-batch migration whose boundedness this fixture exercises.
        wire["pending_cost_move_resume"] = serde_json::json!({
            "ReplacementMayCostInnerChoice": {
                "outer_replacement": {
                    "proposed": legacy_zone_change_json(7),
                    "sacrifice_provenance": serde_json::to_value(
                        crate::types::game_state::PendingSacrificeProvenance {
                            object_id: ObjectId(7),
                            player_id: PlayerId(0),
                        },
                    ).unwrap(),
                    "candidates": [],
                    "depth": 0,
                },
            },
        });
        // Combat batch: an Unstarted Damage leg plus a Phase C survivor leg.
        let combat_ctx = serde_json::json!({
            "source_id": 7,
            "controller": 0,
            "source_is_creature": true,
            "has_deathtouch": false,
            "has_lifelink": false,
            "has_wither": false,
            "has_infect": false,
            "combat_damage_poison": 0,
        });
        wire["pending_combat_lifelink"] = serde_json::json!({
            "remaining": [],
            "batch_events": [],
            "damage_to_players": [],
            "prevention_tally": [],
            "sub_step": "Regular",
            "replacement": {
                "entries": [
                    {
                        "context": combat_ctx,
                        "source_is_commander": false,
                        "target": {"Player": 1},
                        "lifelink_controller": null,
                    },
                ],
                "resolved": [
                    {"type": "Unstarted", "data": {
                        "Damage": {
                            "source_id": 7,
                            "target": {"Player": 1},
                            "amount": 2,
                            "is_combat": true,
                            "applied": [],
                        },
                    }},
                ],
            },
            "phase_c_remnant": {
                "remaining": [
                    {
                        "ctx": combat_ctx,
                        "source_is_commander": false,
                        "target": {"Player": 1},
                        "survivor": {"Damage": {
                            "source_id": 7,
                            "target": {"Player": 1},
                            "amount": 2,
                            "is_combat": true,
                            "applied": [],
                        }},
                    },
                ],
                "lifelink_by_source": [],
                "combat_damage_to_players": [],
                "source_incarnations": [],
            },
        });
        // A BatchDelivery frame carrying a paused zone-change delivery plus two
        // staged members: a consulting member holding a replacement decision
        // and an approved member carrying its approved event. A consulting
        // member cannot carry an approval, and the pause captures the asking
        // member, so the held decision (with its own boundary) and the
        // approval live on separate members.
        let mut frame = serde_json::to_value(batch_delivery_frame(55)).expect("a frame serializes");
        frame["data"]["paused_current"] = serde_json::json!({
            "member": {"object_id": 8, "incarnation": 1},
            "expected_event": legacy_zone_change_json(8),
            "delivery_events": [],
            "terminal_completion": null,
            "count": "NeedsCount",
        });
        frame["data"]["attempted"] = serde_json::json!([7, 8]);
        frame["data"]["staged"] = serde_json::json!({
            "stage": "Approving",
            "members": [
                {
                    "announcement_index": 0,
                    "request": {
                        "object_id": 7,
                        "destination": "Graveyard",
                        "cause": {"type": "state_based_action"},
                    },
                    "identity": {"object_id": 7, "incarnation": 1},
                    "owner": 0,
                    "state": "InnerConsulting",
                    "held_decision": {
                        "pending": {
                            "proposed": {"Draw": {"player_id": 0, "count": 1, "applied": []}},
                            "candidates": [],
                            "depth": 0,
                        },
                        "chooser": 0,
                        "prompt": "Replacement",
                        "boundary": {
                            "member": {"object_id": 7, "incarnation": 1},
                            "expected_event": legacy_zone_change_json(7),
                            "delivery_events": [],
                            "terminal_completion": null,
                            "count": "NeedsCount",
                        },
                    },
                },
                {
                    "announcement_index": 1,
                    "request": {
                        "object_id": 8,
                        "destination": "Graveyard",
                        "cause": {"type": "state_based_action"},
                    },
                    "identity": {"object_id": 8, "incarnation": 1},
                    "owner": 0,
                    "state": "Approved",
                    "approved_event": legacy_zone_change_json(8),
                },
            ],
            "cursor": 2,
            "asking": {"object_id": 8, "incarnation": 1},
            "arrangements": [],
            "arrangement_cursor": 0,
        });
        wire["resolution_frames"]["frames"]
            .as_array_mut()
            .expect("a typed frame stack")
            .push(frame);

        let boundary = wire["pending_replacement"]["delivery_boundary"].clone();
        let pending_entry =
            wire["pending_deferred_life_cost_resume"]["pending_entry"]["proposed"].clone();
        let outer = wire["pending_cost_move_resume"]["ReplacementMayCostInnerChoice"]
            ["outer_replacement"]["proposed"]
            .clone();
        let sacrifice = wire["pending_cost_move_resume"]["ReplacementMayCostInnerChoice"]
            ["outer_replacement"]["sacrifice_provenance"]
            .clone();
        let combat_replacement = wire["pending_combat_lifelink"]["replacement"].clone();
        let combat_remnant = wire["pending_combat_lifelink"]["phase_c_remnant"].clone();
        let paused = wire["resolution_frames"]["frames"][0]["data"]["paused_current"].clone();
        let staged_members =
            wire["resolution_frames"]["frames"][0]["data"]["staged"]["members"].clone();
        let approved = staged_members[1]["approved_event"].clone();
        let held = staged_members[0]["held_decision"]["pending"]["proposed"].clone();
        let held_boundary = staged_members[0]["held_decision"]["boundary"].clone();

        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("a v15 wire with sibling carriers restores");
        let rewritten = serde_json::to_value(restored).expect("the restored wire writes");
        assert_eq!(
            rewritten["pending_replacement"]["proposed"]["CreateToken"]["appended"][0]["applied"],
            event_applied,
            "reach: the compound root itself is migrated"
        );
        assert_eq!(
            rewritten["pending_replacement"]["delivery_boundary"], boundary,
            "delivery_boundary is untouched"
        );
        assert_eq!(
            rewritten["pending_deferred_life_cost_resume"]["pending_entry"]["proposed"],
            pending_entry,
            "PayAmount.pending_entry is untouched"
        );
        assert_eq!(
            rewritten["pending_cost_move_resume"]["ReplacementMayCostInnerChoice"]
                ["outer_replacement"]["proposed"],
            outer,
            "the MayCost outer is untouched"
        );
        assert_eq!(
            rewritten["pending_cost_move_resume"]["ReplacementMayCostInnerChoice"]
                ["outer_replacement"]["sacrifice_provenance"],
            sacrifice,
            "the MayCost outer keeps its independent sacrifice authority"
        );
        assert_eq!(
            rewritten["pending_combat_lifelink"]["replacement"], combat_replacement,
            "the combat Unstarted leg is untouched"
        );
        assert_eq!(
            rewritten["pending_combat_lifelink"]["phase_c_remnant"], combat_remnant,
            "the Phase C survivor leg is untouched"
        );
        let frame = &rewritten["resolution_frames"]["frames"][0]["data"];
        assert_eq!(
            frame["paused_current"], paused,
            "paused_current is untouched"
        );
        assert_eq!(
            frame["staged"]["members"][1]["approved_event"], approved,
            "the staged approved_event is untouched"
        );
        assert_eq!(
            frame["staged"]["members"][0]["held_decision"]["pending"]["proposed"], held,
            "the staged held_decision is untouched"
        );
        assert_eq!(
            frame["staged"]["members"][0]["held_decision"]["boundary"], held_boundary,
            "the held decision's boundary is untouched"
        );
    }

    #[test]
    fn copy_entry_resume_stages_require_a_version_the_previous_reader_refuses() {
        // Version 14's reader accepts 1 through 14 before materializing state.
        // Exercise that same admission gate with its historical ceiling: serde
        // must never get a chance to discard an unsupported resume_stage.
        const PREVIOUS_READER_VERSION: u64 = 14;
        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(
            GameState::new_two_player(42),
        ))
        .expect("wire serializes");
        let version = wire["resolution_state_version"].as_u64().unwrap();
        assert_eq!(version, RESOLUTION_STATE_WIRE_VERSION);
        let error = ResolutionStateWire::decode_mode_for_version(version, PREVIOUS_READER_VERSION)
            .expect_err("the previous reader must refuse before state decoding or dispatch");
        assert!(
            error.contains(&format!("unsupported resolution_state_version {version}")),
            "{error}"
        );
        assert!(ResolutionStateWire::decode_mode_for_version(
            PREVIOUS_READER_VERSION,
            PREVIOUS_READER_VERSION,
        )
        .is_ok());

        let mut legacy = wire;
        legacy["resolution_state_version"] = Value::from(PREVIOUS_READER_VERSION);
        serde_json::from_value::<ResolutionStateWire>(legacy)
            .expect("the current reader still accepts version 12");
    }

    #[test]
    fn the_dealerless_version_still_decodes_and_the_next_one_is_refused() {
        let current = serde_json::to_value(ResolutionStateWire::from_game_state(
            state_with_dealer_frame(false),
        ))
        .expect("wire serializes");

        let mut dealerless = current.clone();
        dealerless["resolution_state_version"] =
            Value::from(LEGACY_DEALERLESS_RESOLUTION_STATE_WIRE_VERSION);
        let restored = serde_json::from_value::<ResolutionStateWire>(dealerless)
            .expect("a version-4 payload decodes")
            .into_game_state();
        assert!(restored
            .active_draw_sequence()
            .is_some_and(|frame| frame.dealer.is_none()));

        let mut future = current;
        future["resolution_state_version"] = Value::from(RESOLUTION_STATE_WIRE_VERSION + 1);
        let error = serde_json::from_value::<ResolutionStateWire>(future)
            .expect_err("an unknown version is refused")
            .to_string();
        assert!(
            error.contains("unsupported resolution_state_version"),
            "{error}"
        );
    }

    /// A Krark's-Thumb-parked coin flip over `branch_context`.
    fn state_with_parked_coin_flip(branch_context: FlipBranchContext) -> GameState {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::CoinFlipKeepChoice {
            player: PlayerId(0),
            sets: vec![vec![CoinFlipResult::Won, CoinFlipResult::Lost]],
            call: None,
        };
        state.push_coin_flip_frame(PendingCoinFlip {
            source_id: ObjectId(7),
            controller: PlayerId(0),
            flipper: PlayerId(0),
            win_effect: None,
            lose_effect: None,
            kind: PendingCoinFlipKind::Exactly { remaining: 0 },
            chain_root_targets: Vec::new(),
            branch_context,
            trigger_context: None,
        });
        state
    }

    /// The serialized `data` of the wire's one coin-flip frame.
    fn coin_flip_frame_data(wire: &Value) -> &Map<String, Value> {
        wire["resolution_frames"]["frames"]
            .as_array()
            .and_then(|frames| frames.iter().find(|frame| frame["type"] == "CoinFlip"))
            .and_then(|frame| frame["data"].as_object())
            .expect("premise: a parked coin-flip frame")
    }

    fn non_empty_branch_context(state: &GameState) -> FlipBranchContext {
        FlipBranchContext {
            chosen_players: vec![PlayerId(1)],
            parent_occurrences: ParentTargetOccurrences::default(),
            parent_target_missing_reason: None,
            forwarded_result_context: Some(Box::new(ForwardedResultContext::from_object_ids(
                state,
                &[],
            ))),
        }
    }

    /// U-E2b: a parked coin flip whose branch inherits something writes the
    /// current version and the `branch_context` key, and round-trips equal.
    /// REVERT: dropping the field, or keeping the writer at 8, fails the
    /// version, key or equality assertion.
    #[test]
    fn a_parked_coin_flip_branch_context_survives_the_current_wire() {
        let branch_context = non_empty_branch_context(&GameState::new_two_player(42));
        let state = state_with_parked_coin_flip(branch_context.clone());

        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("wire serializes");
        assert_eq!(
            wire["resolution_state_version"],
            Value::from(RESOLUTION_STATE_WIRE_VERSION)
        );
        assert!(coin_flip_frame_data(&wire).contains_key("branch_context"));

        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("current wire restores")
            .into_game_state();
        assert_eq!(
            restored
                .active_coin_flip_frame()
                .map(|frame| &frame.branch_context),
            Some(&branch_context)
        );
    }

    // Real cards: wire/persistence test, not a card-behavior test. Persistence/wire test: a
    // Krark's-Thumb-parked coin frame with no branches restores at the current version but is
    // refused at every legacy version 2..10 once bound_branches is stripped. The in-flight card
    // state it persists: Krark's Thumb ("If you would flip a coin, instead flip two coins and
    // ignore one.").
    /// Old parked frames are refused even when the flip has no branches.
    #[test]
    fn legacy_coin_flip_frames_are_refused_but_current_empty_payload_restores() {
        let default_wire = serde_json::to_value(ResolutionStateWire::from_game_state(
            state_with_parked_coin_flip(FlipBranchContext::default()),
        ))
        .expect("wire serializes");
        assert!(
            !coin_flip_frame_data(&default_wire).contains_key("branch_context"),
            "reach: the default context is skipped, so a v8 writer's frame has the same shape"
        );

        serde_json::from_value::<ResolutionStateWire>(default_wire.clone())
            .expect("positive control: current bare frame restores");
        for version in 2..=LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION {
            let mut legacy = default_wire.clone();
            legacy["resolution_state_version"] = Value::from(version);
            legacy["resolution_frames"]["frames"][0]["data"]
                .as_object_mut()
                .unwrap()
                .remove("bound_branches");
            let error = serde_json::from_value::<ResolutionStateWire>(legacy)
                .expect_err("old frame lacks required bindings")
                .to_string();
            assert!(
                error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
                "{error}"
            );
        }
    }

    // A raw save's unchanged random-result fields retain their historical era:
    // bound branches identify v11, coin trigger scope v10, branch inheritance v9.
    // Krark's Thumb: "If you would flip a coin, instead flip two coins and ignore one."
    #[test]
    fn unversioned_coin_binding_shape_dates_v11_v10_and_v9() {
        let raw = serde_json::to_value(state_with_parked_coin_flip(non_empty_branch_context(
            &GameState::new_two_player(42),
        )))
        .expect("raw");

        // A newer raw writer still emits the same v11 bound-branch shape.
        let mut current = raw.clone();
        declare_raw_resolution_wire(&mut current).expect("current version inferred");
        assert_eq!(current["resolution_state_version"], Value::from(11_u64));
        serde_json::from_value::<ResolutionStateWire>(current)
            .expect("positive control: a bare current payload restores");

        // #10300's v10 writer: owned trigger scope, no bindings.
        let mut v10 = raw.clone();
        let data = v10["resolution_stack"]["frames"][0]["data"]
            .as_object_mut()
            .unwrap();
        data.remove("bound_branches");
        data.insert(
            "trigger_context".to_string(),
            serde_json::to_value(ResolvingTriggerContext {
                event: None,
                events: vec![],
                match_count: None,
                damage_total: None,
                die_result: None,
            })
            .unwrap(),
        );
        let mut scoped = v10.clone();
        declare_raw_resolution_wire(&mut scoped).expect("v10 version inferred");
        assert_eq!(
            scoped["resolution_state_version"],
            Value::from(LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION)
        );
        let error = serde_json::from_value::<ResolutionStateWire>(scoped)
            .expect_err("v10 coin scope does not imply bindings")
            .to_string();
        assert!(
            error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
            "{error}"
        );

        // A die frame's current-looking scope never promotes an unbound coin frame.
        let mut die_state = GameState::new_two_player(42);
        push_parked_die_roll(
            &mut die_state,
            Some(ResolvingTriggerContext {
                event: None,
                events: vec![],
                match_count: None,
                damage_total: None,
                die_result: None,
            }),
        );
        let die_frame =
            serde_json::to_value(&die_state).unwrap()["resolution_stack"]["frames"][0].clone();
        let mut mixed = v10;
        mixed["resolution_stack"]["frames"]
            .as_array_mut()
            .unwrap()
            .push(die_frame);
        declare_raw_resolution_wire(&mut mixed).expect("mixed version inferred");
        assert_eq!(
            mixed["resolution_state_version"],
            Value::from(LEGACY_UNBOUND_COIN_BRANCH_RESOLUTION_STATE_WIRE_VERSION)
        );
        let error = serde_json::from_value::<ResolutionStateWire>(mixed)
            .expect_err("an unbound coin frame beside a die frame is still refused")
            .to_string();
        assert!(
            error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
            "{error}"
        );

        // v9: branch inheritance alone.
        let mut legacy = raw;
        legacy["resolution_stack"]["frames"][0]["data"]
            .as_object_mut()
            .unwrap()
            .remove("bound_branches");
        declare_raw_resolution_wire(&mut legacy).expect("legacy version inferred");
        assert_eq!(legacy["resolution_state_version"], Value::from(9));
        let error = serde_json::from_value::<ResolutionStateWire>(legacy)
            .expect_err("v9 context does not imply bindings")
            .to_string();
        assert!(
            error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
            "{error}"
        );
    }

    /// A parked die roll over `context`, as the post-roll keep prompt leaves it.
    fn push_parked_die_roll(state: &mut GameState, context: Option<ResolvingTriggerContext>) {
        state.push_die_roll_frame(PendingDieRoll {
            source_id: ObjectId(7),
            controller: PlayerId(0),
            roller: PlayerId(0),
            quantity_controller: None,
            scoped_player: None,
            targets: vec![],
            sides: 1,
            results: vec![1, 1],
            ignore_rules: vec![crate::types::ability::DieRollIgnoreRule::Lowest],
            results_table: vec![],
            modifier: None,
            die_result: None,
            next_index: 0,
            running_total: 0,
            rolled_any: false,
            rolled_results: Vec::new(),
            forced_ignored: vec![],
            chain_root_targets: vec![],
            trigger_context: context,
            illegal_target_slots: vec![],
            chain_root_target_pins: vec![],
            declared_capture: None,
            local_target_pins: vec![],
            keyed_target_incarnations: vec![],
            declared_player: None,
            chain_tracked_set_id: None,
        });
        state.waiting_for = WaitingFor::DieKeepChoice {
            player: PlayerId(0),
            results: vec![1, 1],
            ignorable_indices: vec![0, 1],
            ignore_count: 1,
        };
    }

    #[test]
    fn an_unversioned_coin_flip_branch_context_dates_the_payload_to_version_9() {
        let declared_version = |branch_context: FlipBranchContext| {
            let mut raw =
                serde_json::to_value(state_with_parked_coin_flip(branch_context)).expect("raw");
            assert!(
                raw.get("resolution_state_version").is_none()
                    && raw.get("resolution_stack").is_some(),
                "premise: an unversioned payload carrying the frame stack"
            );
            // A v9-or-older writer never emitted announcement-time bindings (CR 601.2c).
            raw["resolution_stack"]["frames"][0]["data"]
                .as_object_mut()
                .unwrap()
                .remove("bound_branches");
            declare_raw_resolution_wire(&mut raw).expect("the payload declares a version");
            raw["resolution_state_version"].clone()
        };

        assert_eq!(
            declared_version(non_empty_branch_context(&GameState::new_two_player(42))),
            Value::from(LEGACY_UNSCOPED_RANDOM_RESULT_RESOLUTION_STATE_WIRE_VERSION)
        );
        assert_eq!(
            declared_version(FlipBranchContext::default()),
            Value::from(LEGACY_RESULT_OWNERSHIP_RESOLUTION_STATE_WIRE_VERSION),
            "the same frame without the key is not dated to the current version"
        );
    }

    #[test]
    fn random_result_owned_scope_survives_current_legacy_and_raw_ingress() {
        let retained = |state: &GameState, die| {
            if die {
                state
                    .resolution_stack
                    .active_die_roll()
                    .unwrap()
                    .trigger_context
                    .clone()
            } else {
                state
                    .active_coin_flip_frame()
                    .unwrap()
                    .trigger_context
                    .clone()
            }
        };
        for die in [false, true] {
            for context in [
                None,
                Some(ResolvingTriggerContext {
                    event: None,
                    events: vec![],
                    match_count: None,
                    damage_total: None,
                    die_result: None,
                }),
                Some(ResolvingTriggerContext {
                    event: None,
                    events: vec![],
                    match_count: Some(7),
                    damage_total: None,
                    die_result: Some(13),
                }),
            ] {
                let mut state = state_with_parked_coin_flip(FlipBranchContext::default());
                state.active_coin_flip_frame_mut().unwrap().trigger_context = context.clone();
                if die {
                    state.take_active_coin_flip_frame().unwrap();
                    push_parked_die_roll(&mut state, context.clone());
                }
                let mut raw = serde_json::to_value(&state).unwrap();
                declare_raw_resolution_wire(&mut raw).unwrap();
                // Bound branches and owned die scope retain their v11-era
                // date; neither implies later, unrelated carrier features.
                if context.is_some() || !die {
                    assert_eq!(raw["resolution_state_version"], 11);
                }
                let restored = serde_json::from_value::<ResolutionStateWire>(raw)
                    .unwrap()
                    .into_game_state();
                assert_eq!(retained(&restored, die), context);
                let mut wire =
                    serde_json::to_value(ResolutionStateWire::from_game_state(state)).unwrap();
                let restored = serde_json::from_value::<ResolutionStateWire>(wire.clone())
                    .unwrap()
                    .into_game_state();
                assert_eq!(retained(&restored, die), context);
                wire["resolution_state_version"] =
                    Value::from(LEGACY_UNSCOPED_RANDOM_RESULT_RESOLUTION_STATE_WIRE_VERSION);
                wire["resolution_frames"]["frames"][0]["data"]
                    .as_object_mut()
                    .unwrap()
                    .remove("trigger_context");
                if die {
                    let restored = serde_json::from_value::<ResolutionStateWire>(wire)
                        .unwrap()
                        .into_game_state();
                    assert_eq!(retained(&restored, die), None);
                } else {
                    // CR 601.2c + CR 608.2b: a pre-v11 coin frame cannot prove its
                    // announced outcome bindings.
                    let error = serde_json::from_value::<ResolutionStateWire>(wire)
                        .expect_err("a v9 coin frame is refused")
                        .to_string();
                    assert!(
                        error.contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR),
                        "{error}"
                    );
                }
            }
        }
    }

    // Real cards: wire/persistence test (it asserts how saved state restores, not card behavior). A
    // stack ability 'draw two, then flip a coin (win/lose: draw one)' round-trips; decode refuses
    // missing coin_branches/won/lost, branches on a non-coin root, and misaligned branch pins. The
    // coin ability it persists is made up (an Effect literal). Nearest printed cards: Goblin
    // Kaboomist ("At the beginning of your upkeep, create a colorless artifact token named Land
    // Mine with "{R}, Sacrifice this token: This token deals 2 damage to target attacking creature
    // without flying." Then flip a coin. If you lose the flip, this creature deals 2 damage to
    // itself."); Goblin Artisans ("{T}: Flip a coin. If you win the flip, draw a card. If you lose
    // the flip, counter target artifact spell you control that isn't the target of an ability from
    // another creature named Goblin Artisans.").
    #[test]
    fn resolution_wire_coin_decode_checks_nested_correspondence_and_pins() {
        use crate::types::ability::{AbilityKind, CoinFlipRun, Effect, TargetFilter};
        let leaf = AbilityDefinition::new(AbilityKind::Spell, resolved_draw(1).effect);
        let definition = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FlipCoins {
                flips: CoinFlipRun::single(),
                win_effect: Some(Box::new(leaf.clone())),
                lose_effect: Some(Box::new(leaf)),
                flipper: TargetFilter::Controller,
            },
        );
        let coin = build_resolved_from_def(&definition, ObjectId(1), PlayerId(0));
        let root = resolved_draw(2).sub_ability(coin);
        let current = serde_json::to_value(&root).unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedAbility>(current.clone()).unwrap(),
            root
        );
        for absent in ["coin_branches", "won", "lost"] {
            let mut malformed = current.clone();
            let node = &mut malformed["sub_ability"];
            if absent == "coin_branches" {
                node.as_object_mut().unwrap().remove(absent);
            } else {
                node["coin_branches"]
                    .as_object_mut()
                    .unwrap()
                    .remove(absent);
            }
            let error = serde_json::from_value::<ResolvedAbility>(malformed)
                .expect_err("nested correspondence is enforced")
                .to_string();
            assert!(error.contains("INVALID_COIN_BRANCH_BINDINGS:"), "{error}");
        }
        let mut malformed = current.clone();
        malformed["coin_branches"] = current["sub_ability"]["coin_branches"].clone();
        assert!(
            serde_json::from_value::<ResolvedAbility>(malformed).is_err(),
            "a non-coin root cannot carry branches"
        );
        let mut malformed = current;
        malformed["sub_ability"]["coin_branches"]["won"]["target_pins"] = serde_json::json!([null]);
        let error = serde_json::from_value::<ResolvedAbility>(malformed)
            .expect_err("child positional pins must align")
            .to_string();
        assert!(!error.contains("INVALID_COIN_BRANCH_BINDINGS:"), "{error}");
    }

    // Real cards: wire/persistence test, not a card-behavior test. Persistence/wire test: a v9 save
    // holding a dealer draw-sequence frame and a non-coin draw spell on the stack still loads
    // unchanged, with no coin branches. It persists no card state.
    #[test]
    fn resolution_wire_v9_non_coin_saves_still_load() {
        let mut state = state_with_dealer_frame(true);
        state.stack.push_back(StackEntry {
            id: ObjectId(73),
            source_id: ObjectId(73),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(73),
                ability: Some(Box::new(resolved_draw(73))),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let mut wire =
            serde_json::to_value(ResolutionStateWire::from_game_state(state.clone())).unwrap();
        wire["resolution_state_version"] = Value::from(9);
        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .unwrap()
            .into_game_state();
        assert_eq!(restored, state);
        assert!(restored
            .active_draw_sequence()
            .is_some_and(|frame| frame.dealer.is_some()));
        assert!(matches!(
            restored.stack[0].ability().unwrap().effect,
            Effect::Draw { .. }
        ));
        assert!(restored.stack[0].ability().unwrap().coin_branches.is_none());
    }

    // Real cards: wire/persistence test, not a card-behavior test. Persistence/wire test: the
    // writer refuses to serialize a Krark's-Thumb-parked coin frame whose incoming parent-target
    // object reference has no identity pin. The in-flight card state it persists: Krark's Thumb
    // ("If you would flip a coin, instead flip two coins and ignore one.").
    #[test]
    fn parked_coin_writer_refuses_an_incoming_object_without_a_pin() {
        let mut state = state_with_parked_coin_flip(FlipBranchContext::default());
        serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("reach: an empty incoming channel serializes");
        state
            .active_coin_flip_frame_mut()
            .unwrap()
            .branch_context
            .parent_occurrences
            .targets
            .push(TargetRef::Object(ObjectId(999)));
        let error = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect_err("writer must not emit a save the current reader cannot restore")
            .to_string();
        assert!(
            error.contains("incoming object reference is missing its pin"),
            "{error}"
        );
    }

    // Real cards: wire/persistence test, not a card-behavior test. Persistence/wire test: a
    // current-version Krark's-Thumb-parked coin frame with bound_branches missing or null is
    // refused as invalid bindings, not as a legacy restore. The in-flight card state it persists:
    // Krark's Thumb ("If you would flip a coin, instead flip two coins and ignore one.").
    #[test]
    fn resolution_wire_current_parked_coin_requires_explicit_payload() {
        let wire = serde_json::to_value(ResolutionStateWire::from_game_state(
            state_with_parked_coin_flip(FlipBranchContext::default()),
        ))
        .unwrap();
        serde_json::from_value::<ResolutionStateWire>(wire.clone()).unwrap();
        for payload in [None, Some(Value::Null)] {
            let mut malformed = wire.clone();
            let frame = malformed["resolution_frames"]["frames"][0]["data"]
                .as_object_mut()
                .unwrap();
            match payload {
                Some(payload) => {
                    frame.insert("bound_branches".into(), payload);
                }
                None => {
                    frame.remove("bound_branches");
                }
            }
            let error = serde_json::from_value::<ResolutionStateWire>(malformed)
                .expect_err("current parked payload is required")
                .to_string();
            assert!(error.contains("INVALID_COIN_BRANCH_BINDINGS:"), "{error}");
            assert!(!error.contains("RESTORE_INCOMPATIBLE"), "{error}");
        }
    }
    /// Synthetic building-block fixture, entered through casting and public keep
    /// actions. The inner prompt has already consumed the outer B declaration.
    fn parked_announcement_fixture(
        illegal: bool,
        post_coin_pause: bool,
    ) -> (crate::game::scenario::GameRunner, ObjectId, ObjectId) {
        let mut payoff = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::ParentTarget,
            },
        );
        if post_coin_pause {
            let mut optional = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player: TargetFilter::Controller,
                },
            );
            optional.optional = true;
            payoff = payoff.sub_ability(optional);
        }
        let flip = |win| {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::FlipCoins {
                    flips: CoinFlipRun::single(),
                    win_effect: Some(Box::new(win)),
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                },
            )
        };
        let target = || {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::TargetOnly {
                    target: TargetFilter::Typed(TypedFilter::creature()),
                },
            )
        };
        let definition = target().sub_ability(flip(target().sub_ability(flip(payoff))));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        let a = scenario.add_creature(P0, "Outer announcement", 2, 2).id();
        let b = scenario.add_creature(P0, "Inner announcement", 2, 2).id();
        let source = scenario
            .add_spell_to_hand(P0, "Synthetic nested binding", true)
            .with_ability_definition(definition)
            .id();
        let response = scenario
            .add_spell_to_hand_from_oracle(P0, "Final Death", true, "Exile target creature.")
            .with_mana_cost(ManaCost::zero())
            .id();
        scenario.add_artifact_from_oracle(
            P0,
            "Krark's Thumb",
            "If you would flip a coin, instead flip two coins and ignore one.",
        );
        let mut runner = scenario.build();
        let seed = (0..100_000)
            .find(|&seed| {
                let mut rng = GameRng::seed_from_u64(seed);
                [true, false, true, false]
                    .into_iter()
                    .all(|won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
            })
            .unwrap();
        runner.state_mut().rng_seed = seed;
        runner.state_mut().rng = GameRng::seed_from_u64(seed);
        runner.cast(source).target_objects(&[a, b]).commit();
        if illegal {
            runner.cast(response).target_object(b).commit();
        }
        for _ in 0..12 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::CoinFlipKeepChoice { .. }
            ) {
                break;
            }
            runner.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::CoinFlipKeepChoice { player: P0, .. }
        ));
        let events = runner
            .act(GameAction::SelectCoinFlips {
                keep_indices: vec![0],
            })
            .unwrap()
            .events;
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::CoinFlipped { won: true, .. }))
                .count(),
            1
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::CoinFlipKeepChoice { player: P0, .. }
        ));
        assert!(runner.state().active_coin_flip_frame().is_some());
        runner.state_mut().capture_rng_word_pos();
        (runner, a, b)
    }

    fn finish_announcement_fixture(state: GameState, a: ObjectId, b: ObjectId, illegal: bool) {
        let mut runner = GameRunner::from_state(state);
        let events = runner
            .act(GameAction::SelectCoinFlips {
                keep_indices: vec![0],
            })
            .unwrap()
            .events;
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::CoinFlipped { won: true, .. })));
        for _ in 0..12 {
            if runner.state().stack.is_empty() {
                break;
            }
            runner.act(GameAction::PassPriority).unwrap();
        }
        assert_eq!(
            runner.state().objects[&a]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0
        );
        assert_eq!(
            runner.state().objects[&b]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            u32::from(!illegal)
        );
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().resolution_stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }

    fn strip_announcement_provenance(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("parent_target_missing_reason");
                for value in object.values_mut() {
                    strip_announcement_provenance(value);
                }
            }
            Value::Array(values) => {
                for value in values {
                    strip_announcement_provenance(value);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    // Real cards: wire/persistence test (it asserts how saved state restores, not card behavior). A
    // spell with two nested target-then-coin layers paused at Krark's Thumb's inner keep prompt
    // (optionally after an exile response) restores and finishes; saves stripped of announcement
    // provenance are refused. Krark's Thumb ("If you would flip a coin, instead flip two coins and
    // ignore one.") is the printed card in play; the coin ability it persists is made up (an Effect
    // literal: the nested target-then-coin chain "Synthetic nested binding"). Nearest printed card:
    // Chaotic Strike ("Cast this spell only during combat after blockers are declared. / Flip a
    // coin. If you win the flip, target creature gets +1/+1 until end of turn. / Draw a card.").
    #[test]
    fn legacy_coin_resolution_without_announcement_provenance_is_refused() {
        for illegal in [false, true] {
            let (runner, a, b) = parked_announcement_fixture(illegal, false);
            let wire =
                serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
                    .unwrap();
            let current = serde_json::from_value::<ResolutionStateWire>(wire.clone())
                .unwrap()
                .into_game_state();
            finish_announcement_fixture(current, a, b, illegal);
            let raw_current =
                serde_json::to_value(PersistedGameState::Raw(Box::new(runner.state().clone())))
                    .unwrap();
            let restored_raw = serde_json::from_value::<PersistedGameState>(raw_current)
                .unwrap()
                .into_game_state()
                .unwrap();
            finish_announcement_fixture(restored_raw, a, b, illegal);
            let trusted_current =
                serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
            let restored_trusted = serde_json::from_value::<PersistedGameState>(trusted_current)
                .unwrap()
                .into_game_state()
                .unwrap();
            finish_announcement_fixture(restored_trusted, a, b, illegal);
            let mut legacy = wire;
            strip_announcement_provenance(&mut legacy);
            legacy["resolution_state_version"] = Value::from(10);
            assert!(
                serde_json::from_value::<ResolutionStateWire>(legacy.clone())
                    .unwrap_err()
                    .to_string()
                    .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR)
            );
            assert!(serde_json::from_value::<PersistedGameState>(legacy.clone())
                .unwrap_err()
                .to_string()
                .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR));
            let mut trusted =
                serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
            trusted["state"] = legacy;
            assert!(serde_json::from_value::<PersistedGameState>(trusted)
                .unwrap_err()
                .to_string()
                .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR));
            let mut raw = serde_json::to_value(runner.state()).unwrap();
            declare_raw_resolution_wire(&mut raw).unwrap();
            // CR 601.2c + CR 608.2b: the v11 bound-branch shape restores its
            // announced targets even when emitted by a later writer.
            assert_eq!(raw["resolution_state_version"], Value::from(11_u64));
            let restored_bare = serde_json::from_value::<PersistedGameState>(
                serde_json::to_value(runner.state()).unwrap(),
            )
            .unwrap()
            .into_game_state()
            .unwrap();
            finish_announcement_fixture(restored_bare, a, b, illegal);

            let (mut paused, _, _) = parked_announcement_fixture(illegal, true);
            paused
                .act(GameAction::SelectCoinFlips {
                    keep_indices: vec![0],
                })
                .unwrap();
            assert!(matches!(
                paused.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ));
            assert!(paused.state().active_coin_flip_frame().is_none());
            let mut post =
                serde_json::to_value(ResolutionStateWire::from_game_state(paused.state().clone()))
                    .unwrap();
            serde_json::from_value::<ResolutionStateWire>(post.clone()).unwrap();
            strip_announcement_provenance(&mut post);
            post["resolution_state_version"] = Value::from(10);
            assert!(serde_json::from_value::<ResolutionStateWire>(post.clone())
                .unwrap_err()
                .to_string()
                .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR));
            assert!(serde_json::from_value::<PersistedGameState>(post.clone())
                .unwrap_err()
                .to_string()
                .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR));
            let mut trusted_post =
                serde_json::to_value(PersistedGameState::capture(paused.state().clone())).unwrap();
            trusted_post["state"] = post;
            assert!(serde_json::from_value::<PersistedGameState>(trusted_post)
                .unwrap_err()
                .to_string()
                .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR));
            // Undeclared payloads are dated by random-result frames; past the
            // coin frame nothing dates this one current (fail-closed).
            assert!(serde_json::from_value::<PersistedGameState>(
                serde_json::to_value(paused.state()).unwrap()
            )
            .unwrap_err()
            .to_string()
            .contains(LEGACY_COIN_BRANCH_BINDINGS_RESTORE_ERROR));
        }
        let mut idle = serde_json::to_value(ResolutionStateWire::from_game_state(
            GameState::new_two_player(42),
        ))
        .unwrap();
        idle["resolution_state_version"] = Value::from(10);
        serde_json::from_value::<ResolutionStateWire>(idle)
            .expect("non-coin v10 remains compatible");
    }

    // Real cards: wire/persistence test (it asserts how saved state restores, not card behavior).
    // The same nested-binding spell parked at Krark's Thumb's prompt decodes as an unversioned
    // GameState transport and a viewer-filtered state without legacy refusal, then finishes.
    // Krark's Thumb ("If you would flip a coin, instead flip two coins and ignore one.") is the
    // printed card in play; the coin ability it persists is made up (an Effect literal: the nested
    // target-then-coin chain "Synthetic nested binding"). Nearest printed card: Chaotic Strike
    // ("Cast this spell only during combat after blockers are declared. / Flip a coin. If you win
    // the flip, target creature gets +1/+1 until end of turn. / Draw a card.").
    #[test]
    fn current_coin_transport_decodes_without_legacy_persistence_refusal() {
        for illegal in [false, true] {
            let (runner, a, b) = parked_announcement_fixture(illegal, false);
            let raw = serde_json::to_value(runner.state()).unwrap();
            assert!(raw.get("resolution_state_version").is_none());
            let current = serde_json::from_value::<GameState>(raw).unwrap();
            finish_announcement_fixture(current, a, b, illegal);
            let view =
                crate::game::visibility::filter_state_for_viewer(runner.state(), PlayerId(1));
            let decoded =
                serde_json::from_value::<GameState>(serde_json::to_value(&view).unwrap()).unwrap();
            assert_eq!(decoded.viewer_projection, view.viewer_projection);
            assert_eq!(decoded.waiting_for, view.waiting_for);
            assert_eq!(decoded.objects[&a].name, view.objects[&a].name);
            assert_eq!(decoded.objects[&b].zone, view.objects[&b].zone);
        }
        serde_json::from_value::<GameState>(
            serde_json::to_value(GameState::new_two_player(42)).unwrap(),
        )
        .unwrap();
    }

    // -----------------------------------------------------------------------
    // CR 611.2e: persisted onset admission (`admit_entry_onset_record`).
    // -----------------------------------------------------------------------

    /// An onset-admitting `GenericEffect` with the `WhenFollowed` default.
    fn onset_admitting_effect() -> Effect {
        Effect::GenericEffect {
            static_abilities: Vec::new(),
            duration: None,
            target: None,
            end_cost: None,
        }
    }

    /// A serialized `ResolvedAbility` node (`kind` + `effect`) of an onset-admitting kind.
    fn onset_admitting_resolved_node() -> Value {
        serde_json::to_value(ResolvedAbility::new(
            onset_admitting_effect(),
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        ))
        .expect("the resolved node serializes")
    }

    /// A serialized `AbilityDefinition` node (`kind` + `effect`) of an onset-admitting kind.
    fn onset_admitting_definition_node() -> Value {
        serde_json::to_value(AbilityDefinition::new(
            AbilityKind::Spell,
            onset_admitting_effect(),
        ))
        .expect("the definition node serializes")
    }

    /// A board with one plain battlefield object and no ability node of any onset-admitting
    /// kind, and that object's id.
    fn onset_free_board() -> (GameState, ObjectId) {
        let mut state = GameState::new_two_player(611);
        let object = crate::game::zones::create_object(
            &mut state,
            CardId(611),
            PlayerId(0),
            "Plain permanent".to_string(),
            Zone::Battlefield,
        );
        (state, object)
    }

    /// The current resolution wire of `state` with the onset record removed: what an engine
    /// that predates the record writes for it.
    fn unrecorded_wire(state: &GameState) -> Value {
        let mut wire = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("the resolution wire serializes");
        assert_eq!(
            wire.as_object_mut()
                .expect("the wire is an object")
                .remove(ABILITY_ONSET_RECORD_FIELD),
            Some(Value::from("Recorded")),
            "reach guard: the current writer emits the record"
        );
        wire
    }

    fn assert_onset_refusal(wire: Value, label: &str) {
        let error = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect_err(label)
            .to_string();
        assert!(
            error.starts_with("RESTORE_INCOMPATIBLE_PRE_ENTRY_ONSET:"),
            "{label}: {error}"
        );
    }

    /// U1: the admission walk is total and keys on the `kind` + `effect` fingerprint. An
    /// unrecorded payload whose only onset-admitting node sits in any one carrier is refused;
    /// the decoy shapes that carry an `effect` but are not ability nodes, a non-admitting kind
    /// and an unknown legacy tag are not counted.
    #[test]
    fn unrecorded_onset_admitting_node_in_any_carrier_is_refused() {
        let (state, object) = onset_free_board();
        let object_key = object.0.to_string();

        // Reach guard: the same board with no onset-admitting node is admitted.
        let admitted = serde_json::from_value::<ResolutionStateWire>(unrecorded_wire(&state))
            .expect("an unrecorded payload with no onset-admitting node is admitted")
            .into_game_state();
        assert_eq!(admitted.ability_onset_record, AbilityOnsetRecord::Recorded);

        // (a) a v1 `pending_continuation`.
        let mut v1 = unrecorded_wire(&state);
        v1.as_object_mut()
            .expect("the wire is an object")
            .remove("resolution_frames");
        v1["resolution_state_version"] = Value::from(LEGACY_RESOLUTION_STATE_WIRE_VERSION);
        v1["pending_continuation"] = serde_json::to_value(PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                onset_admitting_effect(),
                Vec::new(),
                object,
                PlayerId(0),
            )),
            &state,
        ))
        .expect("the legacy continuation serializes");
        assert_onset_refusal(v1, "(a) v1 pending_continuation");

        // (b) the resolved-rules journal.
        let mut journal = unrecorded_wire(&state);
        journal["resolved_rules_journal"]["entries"] = serde_json::json!([
            { "command": { "StackEntryFinalize": { "ability": onset_admitting_resolved_node() } } }
        ]);
        assert_onset_refusal(journal, "(b) resolved_rules_journal");

        // (c) an object's abilities.
        let mut abilities = unrecorded_wire(&state);
        abilities["objects"][&object_key]["abilities"] =
            serde_json::json!([onset_admitting_definition_node()]);
        assert_onset_refusal(abilities, "(c) objects.*.abilities");

        // (d) the stack.
        let mut stack = unrecorded_wire(&state);
        stack["stack"] = serde_json::json!([{
            "id": 900,
            "source_id": object.0,
            "controller": 0,
            "kind": { "type": "ActivatedAbility", "data": { "source_id": object.0,
                "ability": onset_admitting_resolved_node() } }
        }]);
        assert_onset_refusal(stack, "(d) stack");

        // (e) the current-version parked `AbilityContinuation` chain.
        let mut frames = unrecorded_wire(&state);
        frames["resolution_frames"]["frames"] = serde_json::json!([{
            "type": "AbilityContinuation",
            "data": { "pending": { "chain": onset_admitting_resolved_node() } }
        }]);
        assert_onset_refusal(frames, "(e) resolution_frames.frames[0].data.pending.chain");

        // (f) a retained token's trigger chain.
        let mut trigger = unrecorded_wire(&state);
        let mut execute = onset_admitting_definition_node();
        execute["effect"] = serde_json::json!({ "type": "Draw",
            "count": { "type": "Fixed", "value": 1 }, "target": { "type": "Controller" } });
        execute["sub_ability"] = onset_admitting_definition_node();
        trigger["objects"][&object_key]["trigger_definitions"] =
            serde_json::json!([{ "execute": execute }]);
        assert_onset_refusal(
            trigger,
            "(f) objects.*.trigger_definitions[0].execute.sub_ability",
        );

        // Not counted: a `DelayedAbilityOrigin`-shaped `{effect, creator, condition}` (no `kind`),
        // an `AbilityCost::EffectCost` `{type, effect}` (no `kind`), a non-admitting kind and an
        // unknown legacy tag. A payload holding only these is admitted and becomes `Recorded`.
        let mut decoys = unrecorded_wire(&state);
        decoys["decoys"] = serde_json::json!([
            { "effect": { "type": "GenericEffect" }, "creator": 0, "condition": null },
            { "type": "EffectCost", "effect": { "type": "GenericEffect" } },
            { "kind": "Spell", "effect": { "type": "Draw" } },
            { "kind": "Spell", "effect": { "type": "Tap" } },
        ]);
        assert!(
            !holds_onset_undecidable_ability_node(&decoys),
            "no decoy is an onset-undecidable ability node"
        );
        admit_entry_onset_record(&mut decoys).expect("a decoy-only payload is admitted");
        assert_eq!(decoys[ABILITY_ONSET_RECORD_FIELD], Value::from("Recorded"));
    }

    /// U2: a `Recorded` payload short-circuits — its `WhenFollowed` nodes are explicit current
    /// onsets — while an explicit `"Unrecorded"` record is walked like an absent one, and a
    /// record value that is not an `AbilityOnsetRecord` is a decode error naming the field.
    #[test]
    fn recorded_payload_short_circuits_the_onset_walk() {
        let (mut state, object) = onset_free_board();
        std::sync::Arc::make_mut(
            &mut state
                .objects
                .get_mut(&object)
                .expect("the object exists")
                .abilities,
        )
        .push(AbilityDefinition::new(
            AbilityKind::Activated,
            onset_admitting_effect(),
        ));

        let recorded = serde_json::to_value(ResolutionStateWire::from_game_state(state.clone()))
            .expect("the resolution wire serializes");
        assert_eq!(
            recorded[ABILITY_ONSET_RECORD_FIELD],
            Value::from("Recorded")
        );
        assert!(
            recorded["objects"][object.0.to_string()]["abilities"][0]
                .get("entry_onset")
                .is_none(),
            "reach guard: the default onset is omitted on the wire"
        );
        let restored = serde_json::from_value::<ResolutionStateWire>(recorded.clone())
            .expect("a Recorded payload is admitted")
            .into_game_state();
        let ability = &restored
            .objects
            .get(&object)
            .expect("the object is restored")
            .abilities[0];
        assert!(matches!(*ability.effect, Effect::GenericEffect { .. }));
        assert_eq!(ability.entry_onset, ContinuousEffectOnset::WhenFollowed);
        assert!(
            serde_json::to_value(ability)
                .expect("the restored ability serializes")
                .get("entry_onset")
                .is_none(),
            "the admitted node keeps the default onset"
        );

        let mut explicit = recorded.clone();
        explicit[ABILITY_ONSET_RECORD_FIELD] = Value::from("Unrecorded");
        assert_onset_refusal(explicit, "an explicit Unrecorded record is walked");

        let mut malformed = recorded;
        malformed[ABILITY_ONSET_RECORD_FIELD] = Value::from(7);
        let error = serde_json::from_value::<ResolutionStateWire>(malformed)
            .expect_err("a malformed record is a decode error")
            .to_string();
        assert!(error.contains(ABILITY_ONSET_RECORD_FIELD), "{error}");
        assert!(
            !error.starts_with("RESTORE_INCOMPATIBLE_PRE_ENTRY_ONSET:"),
            "{error}"
        );
    }

    /// U3: an unrecorded payload with no onset-admitting node is admitted as `Recorded`.
    #[test]
    fn admitted_unrecorded_payload_becomes_recorded() {
        let state = GameState::new_two_player(1);
        let wire = unrecorded_wire(&state);
        assert!(!holds_onset_undecidable_ability_node(&wire));
        let restored = serde_json::from_value::<ResolutionStateWire>(wire)
            .expect("the unrecorded payload is admitted")
            .into_game_state();
        assert_eq!(restored.ability_onset_record, AbilityOnsetRecord::Recorded);
    }

    /// U3b: a carrier stored detached from its state is admitted against the record read from the
    /// serialized state before decode, in both persisted shapes (trusted envelope and raw root).
    /// An unrecorded writer's carrier holding an onset-admitting node is refused; the same carrier
    /// beside a `Recorded` state, and an onset-free carrier beside an unrecorded one, are admitted.
    #[test]
    fn detached_carrier_is_admitted_against_the_pre_decode_record() {
        let state = GameState::new_two_player(1);
        let onset_carrier = serde_json::json!([{ "card": {
            "abilities": [onset_admitting_definition_node()] } }]);
        let onset_free_carrier = serde_json::json!([{ "card": { "abilities": [] } }]);

        let trusted = serde_json::to_value(crate::types::game_state::PersistedGameState::capture(
            state.clone(),
        ))
        .expect("the persisted envelope serializes");
        let mut unrecorded_trusted = trusted.clone();
        unrecorded_trusted["state"]
            .as_object_mut()
            .expect("the envelope's state is an object")
            .remove(ABILITY_ONSET_RECORD_FIELD);
        let unrecorded_raw = unrecorded_wire(&state);

        for (label, persisted) in [
            ("trusted envelope", &unrecorded_trusted),
            ("raw root", &unrecorded_raw),
        ] {
            let record =
                PersistedEntryOnsetRecord::of_persisted_state(persisted).expect("the record reads");
            let error = record
                .admit_detached_carrier(&onset_carrier)
                .expect_err(label);
            assert!(
                error.starts_with("RESTORE_INCOMPATIBLE_PRE_ENTRY_ONSET:"),
                "{label}: {error}"
            );
            record
                .admit_detached_carrier(&onset_free_carrier)
                .expect("an onset-free detached carrier is admitted");
        }

        PersistedEntryOnsetRecord::of_persisted_state(&trusted)
            .expect("the record reads")
            .admit_detached_carrier(&onset_carrier)
            .expect("a Recorded writer's detached carrier is admitted untouched");

        let mut malformed = trusted;
        malformed["state"][ABILITY_ONSET_RECORD_FIELD] = Value::from(7);
        let error = PersistedEntryOnsetRecord::of_persisted_state(&malformed)
            .expect_err("a malformed record is a read error");
        assert!(error.contains(ABILITY_ONSET_RECORD_FIELD), "{error}");
    }

    /// U4: every writer emits the record under its serde name — the derived serializer, the
    /// trusted persistence envelope and the client wire.
    #[test]
    fn every_writer_emits_the_onset_record() {
        let state = GameState::new_two_player(1);
        let derived = serde_json::to_value(&state).expect("the state serializes");
        assert_eq!(derived[ABILITY_ONSET_RECORD_FIELD], Value::from("Recorded"));

        let persisted = serde_json::to_value(
            crate::types::game_state::PersistedGameState::capture(state.clone()),
        )
        .expect("the persisted envelope serializes");
        assert_eq!(
            persisted["state"][ABILITY_ONSET_RECORD_FIELD],
            Value::from("Recorded")
        );

        let client = serde_json::to_value(crate::game::derived_views::ClientGameStateRef::wrap(
            &state, None,
        ))
        .expect("the client wire serializes");
        assert_eq!(
            client["state"][ABILITY_ONSET_RECORD_FIELD],
            Value::from("Recorded"),
            "the client wire does not strip the record"
        );
    }
}
