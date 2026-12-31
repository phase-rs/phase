//! Append-only, identity-bearing records for resolved rules work.
//!
//! P1 established provenance and ordering. P2 makes mana insert and exact
//! spend commands executable through their owning authority appliers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::analysis::decision_template::DecisionTemplate;
use crate::analysis::repetition_delta::{position_eq, PositionEq};
use crate::game::combat::{AttackTarget, CombatParticipation};
use crate::game::game_object::{AttachTarget, GameObject};
#[cfg(feature = "test-support")]
use crate::game::perf_counters;
use crate::game::triggers::{ConsumedTriggerEventOccurrence, PendingTriggerContext};

use super::ability::{
    AdditionalCostInstancePayment, CastTimingPermission, CastVariantPaid, ChosenAttribute,
    CoinFlipResult, ContinuousModification, CopiableValues, CostPaidObjectSnapshot,
    GameRestriction, KickerVariant, ReplacementDefinition, ResolvedAbility, ThisWayCause,
    TriggerDefinitionRef,
};
use super::actions::GameAction;
use super::card::TokenImageRef;
use super::card_type::CoreType;
use super::counter::CounterType;
use super::events::PlayerActionKind;
use super::game_state::{
    BattlefieldEntryRecord, CastOccurrence, CyclingOccurrence, CyclingRecord, DamageRecord,
    DelayedTrigger, InsertedPhaseResume, LKISnapshot, LinkedExileLki, ManaSpentSourceSnapshot,
    ResolutionCoinFlip, SpellAnnouncement, SpellCastRecord, StackEntry, StackEntryKind,
    StackPaidSnapshot, TrackedMemberOrigin, TransientContinuousEffect, TriggerSourceContext,
    WaitingFor, ZoneChangeRecord,
};
use super::identifiers::{
    DelayedTriggerInstanceId, DelayedTriggerOrigin, DelayedTriggerToken, ObjectId,
    ObjectIncarnationRef, TrackedSetId, TriggerFiring, LEGACY_INCARNATION,
};
use super::keywords::Keyword;
use super::mana::{ColoredManaCount, ManaPipId, ManaUnit};
use super::player::{PlayerCounterKind, PlayerId};
use super::proposed_event::{CopyTokenSpec, TokenSpec};
use super::resolution::{FrameKind, ResolutionFrame, ResolutionStackError};
use super::stickers::StickerLocator;
use super::zones::{EtbTapState, Zone};

/// Globally ordered identity of a resolved command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResolvedCommandOrdinal(pub u64);

/// Globally ordered identity of a rules-execution settlement node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettlementNodeOrdinal(pub u64);

/// Typed identity of one resolved rules-execution node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RulesExecutionNodeRef {
    Proposal(ResolvedCommandOrdinal),
    ActivatedMana(SettlementNodeOrdinal),
    TriggeredMana(SettlementNodeOrdinal),
    Payment(SettlementNodeOrdinal),
    PlayerLeave(ResolvedCommandOrdinal),
}

/// Exact recipient of one mana payment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManaPaymentRecipient {
    Object(ObjectIncarnationRef),
    Player(PlayerId),
}

/// One exact mana-pool insertion after mana production has been resolved.
///
/// CR 106.4: resolved mana enters this player’s pool with this already-stamped
/// pip identity; replay must neither choose a new recipient nor mint a new pip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedManaInsertCommand {
    pub player: PlayerId,
    pub unit: ManaUnit,
    pub producer: RulesExecutionNodeRef,
}

/// One exact mana unit selected by the payment solver, with its producer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedManaSpentUnit {
    pub unit: ManaUnit,
    pub producer: RulesExecutionNodeRef,
}

/// One exact mana-pool removal after the payment solver has selected its units.
///
/// CR 118.3a: this command removes precisely these units, in their recorded
/// consumption order. It never asks a solver to choose replacement mana.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedManaSpendCommand {
    pub payer: PlayerId,
    pub recipient: ManaPaymentRecipient,
    pub payment: RulesExecutionNodeRef,
    pub units: Vec<ResolvedManaSpentUnit>,
}

/// What happens to one unit a pool edit names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PoolUnitEdit {
    /// CR 106.4 + CR 500.5: the unit leaves the pool unspent.
    Lost,
    /// CR 500.5: the unit stays in its slot with this shape, same pip.
    Reshaped(ManaUnit),
}

/// One unit of a pool edit: the unit as it stands, pip included, and its fate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPoolUnitEdit {
    pub old: ManaUnit,
    pub edit: PoolUnitEdit,
}

/// One exact change to a player's pool that is not a payment: a unit lost or
/// reshaped with no recipient and no payment node (CR 118.3a governs payment;
/// CR 500.5 + CR 703.4q the step-end loss).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedManaPoolEditCommand {
    pub player: PlayerId,
    pub units: Vec<ResolvedPoolUnitEdit>,
    pub cause: RulesExecutionNodeRef,
}

/// One resolved scalar change to a player's rules-visible resources.
///
/// Each variant is a semantic edit rather than a whole-player replacement, so
/// independently retained resource commands compose against the retained
/// prefix. Life changes record their final post-replacement delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedPlayerEdit {
    /// CR 119.2 + CR 119.3 + CR 119.4 + CR 119.5: A final gain/loss delta
    /// applied after any replacement.
    Life { delta: i32 },
    /// CR 122.1 + CR 107.14: A final energy-counter delta.
    Energy { delta: i32 },
    /// CR 122.1: A final delta for one exact player counter kind.
    Counter { kind: PlayerCounterKind, delta: i32 },
    /// CR 702.179b: An exact speed transition, including no-speed.
    Speed { old: Option<u8>, new: Option<u8> },
}

/// One exact player-resource mutation after replacement and quantity resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPlayerEditCommand {
    pub player: PlayerId,
    pub edit: ResolvedPlayerEdit,
    pub cause: RulesExecutionNodeRef,
}

/// The object-state status axis owned by a resolved command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedObjectStatus {
    /// CR 701.26: The permanent's tapped state.
    Tapped,
    /// CR 701.43d: The exact object was exerted during this turn.
    Exerted,
    /// CR 702.2b + CR 704.5h: The creature was dealt damage by a source with
    /// deathtouch since state-based actions were last checked.
    DealtDeathtouchDamage,
}

/// One in-place edit of an extant object, each with an optimistic old-value precondition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedObjectEdit {
    Status {
        status: ResolvedObjectStatus,
        expected_old: bool,
        new: bool,
    },
    /// CR 120.3e + CR 120.6: The damage marked on the creature.
    MarkedDamage { expected_old: u32, new: u32 },
}

impl ResolvedObjectEdit {
    pub(crate) fn is_no_op(&self) -> bool {
        match self {
            Self::Status {
                status: _,
                expected_old,
                new,
            } => expected_old == new,
            Self::MarkedDamage { expected_old, new } => expected_old == new,
        }
    }
}

/// One exact in-place edit of an exact object incarnation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ResolvedObjectEditWire")]
pub struct ResolvedObjectEditCommand {
    pub object: ObjectIncarnationRef,
    pub edit: ResolvedObjectEdit,
    pub cause: RulesExecutionNodeRef,
}

/// The current shape, or the status-only shape saves wrote before marked damage joined it.
#[derive(Deserialize)]
#[serde(untagged)]
enum ResolvedObjectEditWire {
    Current {
        object: ObjectIncarnationRef,
        edit: ResolvedObjectEdit,
        cause: RulesExecutionNodeRef,
    },
    Legacy {
        object: ObjectIncarnationRef,
        status: ResolvedObjectStatus,
        expected_old: bool,
        new: bool,
        cause: RulesExecutionNodeRef,
    },
}

impl From<ResolvedObjectEditWire> for ResolvedObjectEditCommand {
    fn from(wire: ResolvedObjectEditWire) -> Self {
        match wire {
            ResolvedObjectEditWire::Current {
                object,
                edit,
                cause,
            } => Self {
                object,
                edit,
                cause,
            },
            ResolvedObjectEditWire::Legacy {
                object,
                status,
                expected_old,
                new,
                cause,
            } => Self {
                object,
                edit: ResolvedObjectEdit::Status {
                    status,
                    expected_old,
                    new,
                },
                cause,
            },
        }
    }
}

/// The final mutation to one exact object's counter map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedObjectCounterEdit {
    /// CR 122.1 + CR 122.6: Put this final post-replacement count of counters
    /// on the exact object. The actor is retained for counter-history facts.
    Add { actor: PlayerId, count: u32 },
    /// CR 122.1: Remove this final already-clamped count from the exact object.
    Remove { count: u32 },
}

/// One exact object-counter delivery after all replacement effects have settled.
///
/// `expected_old` makes this semantic delta non-idempotent: retained-prefix
/// replay applies it exactly once instead of adding/removing another count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedObjectCounterCommand {
    pub object: ObjectIncarnationRef,
    pub counter_type: CounterType,
    pub expected_old: u32,
    pub edit: ResolvedObjectCounterEdit,
    pub cause: RulesExecutionNodeRef,
}

/// One exact CR 701.27a transform of a double-faced permanent.
///
/// CR 613.7g + CR 731.2i: a double-faced permanent that transforms receives a new timestamp,
/// and a merged permanent keeps its own; `resulting_timestamp` is the settled one, which
/// orders it against continuous effects in the layer system. Replay installs
/// the exact recorded timestamp instead of re-drawing one from
/// `GameState::next_timestamp` — mirroring the zone-change family's
/// `entry_timestamp` — so a retained-prefix replay cannot silently reorder
/// layer application. The face payloads are not recorded: swapping the stashed
/// `back_face` with the displayed face is a structural operation over data the
/// object already carries, not a re-selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedObjectTransformCommand {
    pub object: ObjectIncarnationRef,
    pub expected_old_transformed: bool,
    pub resulting_transformed: bool,
    pub resulting_timestamp: u64,
    /// CR 701.27g: the post-transform count used to ignore stale self-transform
    /// instructions from abilities already on the stack.
    pub resulting_transformation_count: u32,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved transform.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedObjectTransformReplayInvariantError {
    #[error("transform command references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("transform occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("transform precondition mismatch: expected transformed {expected}, found {found}")]
    TransformedPreconditionMismatch { expected: bool, found: bool },
    #[error("transform command object {0:?} has no back face to swap")]
    MissingBackFace(ObjectId),
}

/// One exact CR 701.3 attachment-graph edit.
///
/// The three production authorities — `attach_to`, `attach_to_player`, and
/// `unattach` — perform the same graph mutation parameterized by the resulting
/// host, so they share one command instead of three sibling variants:
/// `Some(Object)` (CR 301.5 / CR 303.4f), `Some(Player)` (CR 303.4), and `None`
/// (CR 701.3d unattach) are leaf values of the `Option<AttachTarget>` the object
/// already stores.
///
/// CR 613.7e + CR 701.3c: attaching to a DIFFERENT host draws a new timestamp,
/// which orders the attachment against continuous effects in the layer system; a
/// same-host re-attach (CR 701.3b) and an unattach draw none. `resulting_timestamp`
/// is therefore `Some` exactly when the authority drew one, and replay installs
/// that value — mirroring the transform and zone-change families — instead of
/// re-drawing from `GameState::next_timestamp` and silently reordering layers.
///
/// The host-side `attachments` list is not recorded: removing the attachment from
/// its old host and pushing it onto the new one is a structural consequence of the
/// recorded host transition, not a re-selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAttachmentCommand {
    pub attachment: ObjectIncarnationRef,
    pub expected_old_host: Option<AttachTarget>,
    pub resulting_host: Option<AttachTarget>,
    pub resulting_timestamp: Option<u64>,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved attachment edit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedAttachmentReplayInvariantError {
    #[error("attachment command references an unknown object {0:?}")]
    UnknownAttachment(ObjectId),
    #[error("attachment occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleAttachment {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("attachment host precondition mismatch: expected {expected:?}, found {found:?}")]
    HostPreconditionMismatch {
        expected: Option<AttachTarget>,
        found: Option<AttachTarget>,
    },
    #[error("attachment command references an unknown host object {0:?}")]
    UnknownHost(ObjectId),
}

/// One exact CR 603.7 delayed-triggered-ability installation.
///
/// CR 603.7a: the ability is created during the resolution of a spell or
/// ability, as the result of a replacement effect, or from a static ability that
/// let a player take an action — never re-derived from the board. The whole
/// `DelayedTrigger` is therefore recorded verbatim: its condition, its already
/// bound `ResolvedAbility` (targets included, per CR 603.7c), its CR 603.7d/e
/// controller, and its source. Replay installs those values; it never re-runs
/// target selection or re-reads the source object.
///
/// `expected_installed_count` is the length of `GameState::delayed_triggers`
/// immediately before the push. Installed triggers are consumed by
/// `check_delayed_triggers` (CR 603.7b, one firing) and pruned at cleanup, so
/// the live length at install time is a genuine function of everything the
/// replayed prefix did. Verifying it fails a replay closed the moment journal
/// order stops matching execution order. (It is a storage-position check only:
/// the rules order in which simultaneously firing triggers reach the stack is
/// chosen by their controller under CR 603.3b, not by this index.)
///
/// No allocator value is drawn: unlike a continuous effect (CR 613.7b) a
/// delayed triggered ability takes no timestamp, because it does not
/// participate in the CR 613 layer system until it actually triggers and goes
/// on the stack as an ordinary triggered ability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDelayedTriggerCommand {
    pub trigger: DelayedTrigger,
    /// CR 603.7: The exact installation identity, minted live and replayed verbatim.
    #[serde(default)]
    pub token: DelayedTriggerToken,
    pub expected_installed_count: usize,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved delayed-trigger install.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedDelayedTriggerReplayInvariantError {
    #[error("delayed-trigger install precondition mismatch: expected {expected} already installed, found {found}")]
    InstalledCountPreconditionMismatch { expected: usize, found: usize },
    #[error("delayed-trigger install command {token:?} has no provenance")]
    MissingProvenance { token: DelayedTriggerToken },
    #[error(
        "delayed-trigger provenance token {provenance:?} does not match command token {command:?}"
    )]
    ProvenanceTokenMismatch {
        command: DelayedTriggerToken,
        provenance: DelayedTriggerToken,
    },
    #[error("delayed-trigger provenance source {provenance:?} does not match trigger source {trigger:?}")]
    ProvenanceSourceMismatch {
        trigger: ObjectId,
        provenance: ObjectId,
    },
    #[error("delayed-trigger provenance must use nonzero token and instance")]
    ZeroProvenance,
    #[error("delayed-trigger provenance token {token:?} is already installed")]
    DuplicateProvenanceToken { token: DelayedTriggerToken },
    #[error("delayed-trigger provenance instance {instance:?} is already installed")]
    DuplicateProvenanceInstance { instance: DelayedTriggerInstanceId },
}

/// One exact CR 611.2a transient continuous-effect installation.
///
/// A continuous effect generated by the resolution of a spell or ability lasts
/// as long as that spell or ability stated (CR 611.2a) and, per CR 611.2c, the
/// set of objects it affects is fixed when it begins. Both of those decisions
/// are already baked into the `TransientContinuousEffect` the authority built,
/// so the effect is recorded whole rather than as a recipe to re-evaluate.
///
/// Two allocator draws live inside that value and MUST be installed rather than
/// re-drawn:
/// - `effect.timestamp`, taken from `GameState::next_timestamp` per CR 613.7b
///   ("a continuous effect generated by the resolution of a spell or ability
///   receives a timestamp at the time it's created"). Re-drawing it at replay
///   would reorder the effect against every other effect in its CR 613 layer.
/// - `effect.id`, taken from `GameState::next_continuous_effect_id`, which is
///   the handle later duration/recipient binding addresses the effect by.
///
/// All allocator draws are carried as post-draw high-water marks
/// (`resulting_next_continuous_effect_id`,
/// `resulting_next_end_effect_group_id`, and `resulting_next_timestamp`) so
/// replay advances the allocators past the installed values exactly the way the
/// token-birth family advances `next_object_id`, rather than leaving a
/// replayed state that would hand the same identity or timestamp out twice.
///
/// `expected_installed_count` mirrors the delayed-trigger command: the live
/// length of `GameState::transient_continuous_effects` before the push, which
/// duration expiry continuously shortens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedContinuousEffectCommand {
    pub effect: TransientContinuousEffect,
    pub expected_installed_count: usize,
    pub resulting_next_continuous_effect_id: u64,
    /// CR 116.2c: post-draw high-water for the optional termination group
    /// carried by `effect`. Defaults to `0` for journals written before
    /// pay-to-end permissions existed; those commands cannot carry a group.
    #[serde(default)]
    pub resulting_next_end_effect_group_id: u64,
    pub resulting_next_timestamp: u64,
    pub cause: RulesExecutionNodeRef,
}

/// Exact records selected at one settled CR 611.2b state-duration boundary, or
/// a single-cast grant its cast used up. Replay consumes these
/// operands without rechecking their expired conditions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedContinuousEffectRetirementCommand {
    pub effects: Vec<TransientContinuousEffect>,
    pub cause: RulesExecutionNodeRef,
}

/// One continuous-effect-family edit under its causal rules-execution node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedCausedEdit<E> {
    pub edit: E,
    pub cause: RulesExecutionNodeRef,
}

/// One edit of an ordered registry, bound by position and the exact rows it reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ResolvedRowEdit<T> {
    /// `row` is pushed onto a registry of length `expected_len`.
    Append {
        expected_len: usize,
        row: T,
    },
    Withdraw(PositionalWithdrawal<T>),
    Rewrite(ResolvedRowRewrite<T>),
}

/// One edit of a keyed set: a key is consumed, or the listed keys, ascending, are released.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ResolvedKeyEdit<K> {
    Consume(K),
    Release(Vec<K>),
}

/// Installation, rewriting and retirement of resolution-created effects
/// (CR 611.2a / CR 611.2b), of the restrictions and prevention or replacement
/// shields a resolution creates (CR 615.1 / CR 614.3), and of the single-use
/// play grants a play uses up, owned by the continuous-effect storage authority.
// clippy::large_enum_variant: `Install` dwarfs `Retire`, but this enum is only
// ever stored behind the `Box` in `ResolvedRulesCommand::ContinuousEffect`;
// elsewhere it is a borrowed replay operand. Boxing `Install` as well would add
// a second indirection without shrinking any stored value.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum ResolvedContinuousEffectEdit {
    Install(ResolvedContinuousEffectCommand),
    Retire(ResolvedContinuousEffectRetirementCommand),
    /// CR 611.2a + CR 613.7b: an installed effect's duration changes in place; it keeps its id and the timestamp it was created with.
    Rewrite(ResolvedCausedEdit<ResolvedRowRewrite<TransientContinuousEffect>>),
    Restriction(ResolvedCausedEdit<ResolvedRowEdit<GameRestriction>>),
    /// CR 614.3 + CR 615.7: a replacement or prevention shield in the game-state registry, added, used up in place, or ended.
    Shield(ResolvedCausedEdit<ResolvedRowEdit<ReplacementDefinition>>),
    /// The single-use play groups a play has used up, and their release once no grant remains.
    SingleUsePlay(ResolvedCausedEdit<ResolvedKeyEdit<TrackedSetId>>),
}

impl ResolvedContinuousEffectEdit {
    /// The rules-execution node the edit was recorded under.
    pub fn cause(&self) -> RulesExecutionNodeRef {
        match self {
            Self::Install(command) => command.cause,
            Self::Retire(command) => command.cause,
            Self::Rewrite(edit) => edit.cause,
            Self::Restriction(edit) => edit.cause,
            Self::Shield(edit) => edit.cause,
            Self::SingleUsePlay(edit) => edit.cause,
        }
    }
}

impl<'de> Deserialize<'de> for ResolvedContinuousEffectEdit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EditVisitor;
        impl<'de> serde::de::Visitor<'de> for EditVisitor {
            type Value = ResolvedContinuousEffectEdit;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("one tagged operation or a legacy bare install")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                use serde::de::Error;
                let first = map.next_key::<String>()?.ok_or_else(|| {
                    M::Error::custom("continuous-effect operation cannot be empty")
                })?;
                let tagged = match first.as_str() {
                    "Install" => Some(ResolvedContinuousEffectEdit::Install(map.next_value()?)),
                    "Retire" => Some(ResolvedContinuousEffectEdit::Retire(map.next_value()?)),
                    "Rewrite" => Some(ResolvedContinuousEffectEdit::Rewrite(map.next_value()?)),
                    "Restriction" => {
                        Some(ResolvedContinuousEffectEdit::Restriction(map.next_value()?))
                    }
                    "Shield" => Some(ResolvedContinuousEffectEdit::Shield(map.next_value()?)),
                    "SingleUsePlay" => Some(ResolvedContinuousEffectEdit::SingleUsePlay(
                        map.next_value()?,
                    )),
                    _ => None,
                };
                if let Some(edit) = tagged {
                    if map.next_key::<String>()?.is_some() {
                        return Err(M::Error::custom(
                            "continuous-effect operation must have exactly one tag",
                        ));
                    }
                    return Ok(edit);
                }

                // Select the legacy form explicitly. The strict payload reader
                // rejects unknown tags and bare/tagged mixtures rather than
                // falling back to an install that silently discards fields.
                let mut fields = serde_json::Map::new();
                fields.insert(first, map.next_value::<serde_json::Value>()?);
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) {
                        return Err(M::Error::custom("duplicate legacy install field"));
                    }
                    fields.insert(key, map.next_value::<serde_json::Value>()?);
                }
                serde_json::from_value(serde_json::Value::Object(fields))
                    .map(ResolvedContinuousEffectEdit::Install)
                    .map_err(M::Error::custom)
            }
        }
        deserializer.deserialize_map(EditVisitor)
    }
}

/// Typed, atomic failures for an exact state-duration retirement batch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedContinuousEffectRetirementInvariantError {
    #[error("continuous-effect retirement batch is empty")]
    EmptyBatch,
    #[error("continuous-effect retirement repeats operand id {0}")]
    DuplicateOperandId(u64),
    #[error("continuous-effect retirement operand {0} is not installed")]
    MissingEffect(u64),
    #[error("continuous-effect retirement id {0} has multiple installed records")]
    AmbiguousStoredId(u64),
    #[error("continuous-effect retirement operand {0} does not match the installed record")]
    EffectMismatch(u64),
}

impl ResolvedContinuousEffectRetirementCommand {
    /// Payload-only validation shared by persistence and the exact remover.
    pub(crate) fn validate_effects(
        effects: &[TransientContinuousEffect],
    ) -> Result<(), ResolvedContinuousEffectRetirementInvariantError> {
        if effects.is_empty() {
            return Err(ResolvedContinuousEffectRetirementInvariantError::EmptyBatch);
        }
        let mut ids = HashSet::new();
        for effect in effects {
            if !ids.insert(effect.id) {
                return Err(
                    ResolvedContinuousEffectRetirementInvariantError::DuplicateOperandId(effect.id),
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedContinuousEffectEditReplayInvariantError {
    #[error(transparent)]
    Install(#[from] ResolvedContinuousEffectReplayInvariantError),
    #[error(transparent)]
    Retire(#[from] ResolvedContinuousEffectRetirementInvariantError),
    #[error(transparent)]
    Row(#[from] ResolvedRowEditInvariantError),
    #[error("registry append precondition mismatch: expected length {expected}, found {found}")]
    AppendLengthMismatch { expected: usize, found: usize },
    #[error("single-use play group {0:?} is already consumed")]
    SingleUsePlayConsumed(TrackedSetId),
    #[error("single-use play group {0:?} is not consumed")]
    SingleUsePlayNotConsumed(TrackedSetId),
}

/// Typed failure of a positional row edit, shared by every ordered-row family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedRowEditInvariantError {
    #[error("row withdrawal positions are not strictly increasing or not one per row")]
    MalformedWithdrawal,
    #[error("row withdrawal precondition mismatch at position {position}")]
    WithdrawMismatch { position: usize },
    #[error("row rewrite precondition mismatch at index {index}")]
    RewriteMismatch { index: usize },
}

impl From<ResolvedRowEditInvariantError> for ResolvedTriggerCollectionReplayInvariantError {
    fn from(error: ResolvedRowEditInvariantError) -> Self {
        match error {
            ResolvedRowEditInvariantError::MalformedWithdrawal => Self::MalformedWithdrawal,
            ResolvedRowEditInvariantError::WithdrawMismatch { position } => {
                Self::WithdrawMismatch { position }
            }
            ResolvedRowEditInvariantError::RewriteMismatch { index } => {
                Self::RewriteMismatch { index }
            }
        }
    }
}

/// Typed failure while applying one already-resolved continuous-effect install.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedContinuousEffectReplayInvariantError {
    #[error("continuous-effect install precondition mismatch: expected {expected} already installed, found {found}")]
    InstalledCountPreconditionMismatch { expected: usize, found: usize },
    /// Engine invariant (not a CR rule): `id` is the handle every later lookup
    /// addresses an effect by — recipient binding, duration binding, expiry — so
    /// two live effects sharing one id would be indistinguishable to all of them.
    #[error("continuous-effect install would duplicate the live effect id {0}")]
    DuplicateEffectId(u64),
    #[error("continuous-effect id {id} is not below its recorded high-water {high_water}")]
    IdAboveHighWater { id: u64, high_water: u64 },
    #[error(
        "continuous-effect termination group {group} is not below its recorded high-water {high_water}"
    )]
    EndEffectGroupAboveHighWater { group: u64, high_water: u64 },
    #[error(
        "continuous-effect timestamp {timestamp} is not below its recorded high-water {high_water}"
    )]
    TimestampAboveHighWater { timestamp: u64, high_water: u64 },
}
/// One exact effect-driven combat-membership edit (CR 506.3 / CR 506.4).
///
/// The production authorities — `enter_attacking`,
/// `place_attacking_alongside`, `place_blocking`, `mark_attacker_blocked`,
/// `remove_object_from_combat`, `retire_incoming_attack_relations_journaled`,
/// and `reselect_attack_target` — all edit the one membership structure
/// (`CombatState.attackers` plus the two blocker maps), so they share a single
/// parameterized command rather than sibling variants.
///
/// The parameterization axis stays inside one CR section, as the categorical
/// boundary rule requires: CR 506.3a-g govern putting a permanent onto the
/// battlefield "attacking or blocking" in one breath, CR 506.4 governs removal,
/// and the declaration-side rules delegate back to it — CR 509.1g ends with
/// "See rule 506.4." CR 508.4, CR 508.7 and CR 509.1g/h are the entry points;
/// CR 506 is the section that actually defines membership.
///
/// Turn-based declaration (CR 508.1 / CR 509.1) is deliberately NOT part of this
/// family: it does not use the stack and validates before mutating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedCombatMembershipCommand {
    pub object: ObjectIncarnationRef,
    pub edit: ResolvedCombatMembershipEdit,
    pub cause: RulesExecutionNodeRef,
}

/// Which membership edit one [`ResolvedCombatMembershipCommand`] settled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedCombatMembershipEdit {
    /// CR 508.4: the object became an attacking creature.
    ///
    /// CR 508.4 assigns the defender to a CHOICE ("its controller chooses which
    /// defending player, planeswalker a defending player controls, or battle a
    /// defending player protects it's attacking"). The resolve-time authority
    /// derives it from ambient state — `state.current_trigger_event`, the
    /// source's own attacker entry, and a controller-scan of the live attacker
    /// list. None of that is reconstructible at replay time, so both halves of
    /// the chosen pair are RECORDED and installed verbatim. Re-deriving would
    /// silently seat the creature against a different defender.
    Attack {
        resulting_defending_player: PlayerId,
        resulting_attack_target: AttackTarget,
        #[serde(default)]
        resulting_attack_target_identity: Option<ObjectIncarnationRef>,
    },
    /// CR 509.1g + CR 506.3e: the object became a blocking creature for the
    /// recorded attacker, which becomes blocked per CR 509.1h.
    ///
    /// `expected_attacker_blocked` pins the attacker's sticky blocked bit as it
    /// stood before this block, so a replay installing a second blocker onto an
    /// already-blocked attacker is distinguishable from the first one.
    Block {
        resulting_attacker: ObjectId,
        expected_attacker_blocked: bool,
    },
    /// CR 509.1h: the object became a blocked creature purely by effect, with no
    /// blocking creature assigned. Recorded only on a false-to-true transition,
    /// so the applier can require the bit is still clear.
    MarkBlocked,
    /// CR 506.4: the object stopped being an attacking, blocking, and/or blocked
    /// creature. Records the exact roles it held so the applier can verify it is
    /// pruning the same edges, then re-runs the structural prune — which is a
    /// consequence of the recorded participation, not a re-selection.
    Remove {
        expected_participation: CombatParticipation,
    },
    /// CR 506.4 + CR 506.4c + CR 506.4d + CR 506.4e: the object, a planeswalker or
    /// battle whose characteristics changed, stopped being attacked. Only its
    /// incoming attacked relations end: the listed attackers (in declaration
    /// order) stay attacking creatures, attacking nothing, and the object keeps
    /// any role of its own. The applier requires the same attackers still attack
    /// this exact object before retiring their edges.
    RetireAttacked { expected_attacked_by: Vec<ObjectId> },
    /// CR 508.7 + CR 508.7a: the object's attacked relation was reselected. It
    /// stays attacking (not a new CR 508.4 attacker) and its declaration history
    /// is unchanged. `expected_*` pin the relation it had, so a replay installs
    /// the edit only onto that exact relation; `resulting_*` are the recorded
    /// choice, installed verbatim.
    Reselect {
        expected_attack_target: AttackTarget,
        expected_attack_target_identity: Option<ObjectIncarnationRef>,
        resulting_defending_player: PlayerId,
        resulting_attack_target: AttackTarget,
        resulting_attack_target_identity: Option<ObjectIncarnationRef>,
    },
}

/// CR 400.7: whether a recorded permanent pin names exactly the permanent an
/// attacked relation targets. A player relation carries no pin, and a legacy
/// (pre-incarnation) identity never names a specific incarnation.
fn pin_names_attack_target(target: &AttackTarget, pin: &ObjectIncarnationRef) -> bool {
    pin.incarnation != LEGACY_INCARNATION
        && match target {
            AttackTarget::Planeswalker(id) | AttackTarget::Battle(id) => *id == pin.object_id,
            AttackTarget::Player(_) => false,
        }
}

/// Typed failure while applying one already-resolved combat-membership edit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedCombatMembershipReplayInvariantError {
    #[error("combat-membership command references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("combat-membership occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("combat-membership command applies to a state with no combat")]
    NoCombat,
    #[error("combat-membership command would attack twice with {0:?}")]
    AlreadyAttacking(ObjectId),
    #[error("combat-membership command references a non-attacking creature {0:?}")]
    NotAttacking(ObjectId),
    #[error(
        "combat-membership blocked precondition mismatch for {attacker:?}: expected {expected}, found {found}"
    )]
    BlockedPreconditionMismatch {
        attacker: ObjectId,
        expected: bool,
        found: bool,
    },
    #[error("combat-membership command would repeat the block of {attacker:?} by {blocker:?}")]
    DuplicateBlock {
        attacker: ObjectId,
        blocker: ObjectId,
    },
    #[error(
        "combat-membership participation mismatch for {object:?}: expected {expected:?}, found {found:?}"
    )]
    ParticipationMismatch {
        object: ObjectId,
        expected: Box<CombatParticipation>,
        found: Box<CombatParticipation>,
    },
    #[error(
        "combat-membership attacked-relation retirement mismatch for {object:?}: expected attackers {expected:?}, found {found:?}"
    )]
    RetiredAttackMismatch {
        object: ObjectId,
        expected: Vec<ObjectId>,
        found: Vec<ObjectId>,
    },
    /// CR 508.7 + CR 400.7: a Reselect command's relation does not hold: the
    /// creature's live prior relation differs from the recorded one, or the
    /// recorded resulting relation is incoherent (a player destination carrying
    /// a permanent pin). `expected` / `found` name the relation compared.
    #[error(
        "combat-membership reselection precondition mismatch for {object:?}: expected {expected:?}, found {found:?}"
    )]
    ReselectPreconditionMismatch {
        object: ObjectId,
        expected: Box<(AttackTarget, Option<ObjectIncarnationRef>)>,
        found: Box<(AttackTarget, Option<ObjectIncarnationRef>)>,
    },
}

/// One exact CR 110.2a + CR 603.6a "under your control" battlefield-entry
/// controller override.
///
/// The override retags the live object AND the two turn-record snapshots the
/// entry created, so a replay that installed only the object's controller would
/// leave "entered under whose control" look-back queries answering with the
/// pre-override controller.
///
/// The record positions are RECORDED rather than re-found at replay time,
/// mirroring `ResolvedZoneChangeCommand::turn_zone_change_index`: the resolve-time
/// authority knows exactly which snapshot it retagged, and re-running a
/// last-match scan against a replayed board could land on a different entry when
/// the same object entered twice in one turn. They are `Option` because the
/// override also runs for entries whose snapshots are absent (CR 603.6a
/// leaves-the-battlefield reconstruction, and the elimination path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedControllerOverrideCommand {
    pub object: ObjectIncarnationRef,
    pub expected_old_base_controller: Option<PlayerId>,
    pub expected_old_controller: PlayerId,
    pub resulting_controller: PlayerId,
    pub zone_change_index: Option<usize>,
    pub battlefield_entry_index: Option<usize>,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved controller override.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedControllerOverrideReplayInvariantError {
    #[error("controller-override command references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("controller-override occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("controller-override base-controller precondition mismatch: expected {expected:?}, found {found:?}")]
    BaseControllerPreconditionMismatch {
        expected: Option<PlayerId>,
        found: Option<PlayerId>,
    },
    #[error("controller-override controller precondition mismatch: expected {expected:?}, found {found:?}")]
    ControllerPreconditionMismatch { expected: PlayerId, found: PlayerId },
    #[error("controller-override references a missing zone-change record at {0}")]
    MissingZoneChangeRecord(usize),
    #[error("controller-override references a missing battlefield-entry record at {0}")]
    MissingBattlefieldEntryRecord(usize),
}

/// CR 601.2a–i: every field a cast stamps on its spell object, read and installed
/// whole, so a stamp's precondition is the whole record it edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CastStamp {
    pub cast_from_zone: Option<Zone>,
    pub cast_controller: Option<PlayerId>,
    pub cost_x_paid: Option<u32>,
    pub convoked_creatures: Vec<ObjectId>,
    pub kickers_paid: Vec<KickerVariant>,
    pub gift_recipient: Option<PlayerId>,
    pub chosen_modes: Vec<usize>,
    pub additional_cost_payments: Vec<AdditionalCostInstancePayment>,
    pub additional_cost_payment_count: u32,
    pub cast_timing_permission: Option<(CastTimingPermission, u32)>,
    pub cast_permission_enter_tapped: EtbTapState,
    pub cast_variant_paid: Option<(CastVariantPaid, u32)>,
    pub phyrexian_life_paid: u32,
    pub fused_split_spell: bool,
    pub mana_spent_to_cast: bool,
    pub mana_spent_to_cast_amount: u32,
    pub colors_spent_to_cast: ColoredManaCount,
    pub mana_spent_source_snapshots: Vec<ManaSpentSourceSnapshot>,
    pub cast_cost_paid_object: Option<CostPaidObjectSnapshot>,
    pub spell_announcement: Option<SpellAnnouncement>,
    pub cast_occurrence: Option<CastOccurrence>,
    pub cast_spell_keywords: Vec<Keyword>,
    pub cast_casualty_grant_sources: Vec<ObjectId>,
    pub cast_face_committed: bool,
}

impl CastStamp {
    pub fn of(object: &GameObject) -> Self {
        Self {
            cast_from_zone: object.cast_from_zone,
            cast_controller: object.cast_controller,
            cost_x_paid: object.cost_x_paid,
            convoked_creatures: object.convoked_creatures.clone(),
            kickers_paid: object.kickers_paid.clone(),
            gift_recipient: object.gift_recipient,
            chosen_modes: object.chosen_modes.clone(),
            additional_cost_payments: object.additional_cost_payments.clone(),
            additional_cost_payment_count: object.additional_cost_payment_count,
            cast_timing_permission: object.cast_timing_permission,
            cast_permission_enter_tapped: object.cast_permission_enter_tapped,
            cast_variant_paid: object.cast_variant_paid,
            phyrexian_life_paid: object.phyrexian_life_paid,
            fused_split_spell: object.fused_split_spell,
            mana_spent_to_cast: object.mana_spent_to_cast,
            mana_spent_to_cast_amount: object.mana_spent_to_cast_amount,
            colors_spent_to_cast: object.colors_spent_to_cast.clone(),
            mana_spent_source_snapshots: object.mana_spent_source_snapshots.clone(),
            cast_cost_paid_object: object.cast_cost_paid_object.clone(),
            spell_announcement: object.spell_announcement,
            cast_occurrence: object.cast_occurrence,
            cast_spell_keywords: object.cast_spell_keywords.clone(),
            cast_casualty_grant_sources: object.cast_casualty_grant_sources.clone(),
            cast_face_committed: object.cast_face_committed,
        }
    }

    pub(crate) fn install(self, object: &mut GameObject) {
        let Self {
            cast_from_zone,
            cast_controller,
            cost_x_paid,
            convoked_creatures,
            kickers_paid,
            gift_recipient,
            chosen_modes,
            additional_cost_payments,
            additional_cost_payment_count,
            cast_timing_permission,
            cast_permission_enter_tapped,
            cast_variant_paid,
            phyrexian_life_paid,
            fused_split_spell,
            mana_spent_to_cast,
            mana_spent_to_cast_amount,
            colors_spent_to_cast,
            mana_spent_source_snapshots,
            cast_cost_paid_object,
            spell_announcement,
            cast_occurrence,
            cast_spell_keywords,
            cast_casualty_grant_sources,
            cast_face_committed,
        } = self;
        object.cast_from_zone = cast_from_zone;
        object.cast_controller = cast_controller;
        object.cost_x_paid = cost_x_paid;
        object.convoked_creatures = convoked_creatures;
        object.kickers_paid = kickers_paid;
        object.gift_recipient = gift_recipient;
        object.chosen_modes = chosen_modes;
        object.additional_cost_payments = additional_cost_payments;
        object.additional_cost_payment_count = additional_cost_payment_count;
        object.cast_timing_permission = cast_timing_permission;
        object.cast_permission_enter_tapped = cast_permission_enter_tapped;
        object.cast_variant_paid = cast_variant_paid;
        object.phyrexian_life_paid = phyrexian_life_paid;
        object.fused_split_spell = fused_split_spell;
        object.mana_spent_to_cast = mana_spent_to_cast;
        object.mana_spent_to_cast_amount = mana_spent_to_cast_amount;
        object.colors_spent_to_cast = colors_spent_to_cast;
        object.mana_spent_source_snapshots = mana_spent_source_snapshots;
        object.cast_cost_paid_object = cast_cost_paid_object;
        object.spell_announcement = spell_announcement;
        object.cast_occurrence = cast_occurrence;
        object.cast_spell_keywords = cast_spell_keywords;
        object.cast_casualty_grant_sources = cast_casualty_grant_sources;
        object.cast_face_committed = cast_face_committed;
    }
}

/// One provenance stamp on an object occurrence, as old and new values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ObjectProvenanceEdit {
    /// CR 603.6a: the ability whose resolution put the permanent onto the
    /// battlefield. `new` is not an `Option`: only ability-driven entries are
    /// stamped, on a field the entry reset already cleared.
    EntrySource {
        old: Option<ObjectId>,
        new: ObjectId,
    },
    /// CR 601.2a–i: the fields the cast stamps on its spell.
    Cast {
        old: Box<CastStamp>,
        new: Box<CastStamp>,
    },
    /// CR 305.1: the zone a land was played from.
    PlayedFrom {
        old: Option<Zone>,
        new: Option<Zone>,
    },
    /// CR 701.9a: the turn a card was discarded.
    Discarded { old: Option<u32>, new: Option<u32> },
    /// CR 613.7m: the simultaneous battlefield entry a permanent took part in, named by the
    /// lowest timestamp among its entrants.
    EntryGroup { old: Option<u64>, new: Option<u64> },
}

impl ObjectProvenanceEdit {
    pub fn changes_nothing(&self) -> bool {
        match self {
            Self::EntrySource { old, new } => *old == Some(*new),
            Self::Cast { old, new } => old == new,
            Self::PlayedFrom { old, new } => old == new,
            Self::Discarded { old, new } => old == new,
            Self::EntryGroup { old, new } => old == new,
        }
    }
}

/// One exact provenance stamp on an object occurrence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "ObjectProvenanceWire")]
pub struct ResolvedObjectProvenanceCommand {
    pub object: ObjectIncarnationRef,
    pub edit: ObjectProvenanceEdit,
    pub cause: RulesExecutionNodeRef,
}

/// The current shape, or the entry-source stamp saves wrote before the other
/// stamps joined it.
#[derive(Deserialize)]
#[serde(untagged)]
enum ObjectProvenanceWire {
    Current {
        object: ObjectIncarnationRef,
        edit: ObjectProvenanceEdit,
        cause: RulesExecutionNodeRef,
    },
    EntrySource {
        object: ObjectIncarnationRef,
        expected_old_source: Option<ObjectId>,
        resulting_source: ObjectId,
        cause: RulesExecutionNodeRef,
    },
}

impl From<ObjectProvenanceWire> for ResolvedObjectProvenanceCommand {
    fn from(wire: ObjectProvenanceWire) -> Self {
        match wire {
            ObjectProvenanceWire::Current {
                object,
                edit,
                cause,
            } => Self {
                object,
                edit,
                cause,
            },
            ObjectProvenanceWire::EntrySource {
                object,
                expected_old_source,
                resulting_source,
                cause,
            } => Self {
                object,
                edit: ObjectProvenanceEdit::EntrySource {
                    old: expected_old_source,
                    new: resulting_source,
                },
                cause,
            },
        }
    }
}

/// Typed failure while applying one already-resolved provenance stamp.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedObjectProvenanceReplayInvariantError {
    #[error("object-provenance command references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("object-provenance occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("object-provenance precondition mismatch on {0:?}")]
    PreconditionMismatch(ObjectIncarnationRef),
}

/// One exact CR 704.5d / CR 704.5e cease-to-exist removal.
///
/// Ceasing to exist is NOT a zone change (CR 400.7) — no event is emitted and no
/// "whenever exiled" trigger fires — so it cannot ride the zone-change family. It
/// is the only production path that deletes an object outright, and a replay that
/// omitted it would leave a token alive in a zone the rules already swept it from.
///
/// No characteristics are recorded: replay removes the object the retained prefix
/// already reconstructed rather than rebuilding a deleted one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedObjectCeaseCommand {
    pub object: ObjectIncarnationRef,
    pub expected_zone: Zone,
    pub owner: PlayerId,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved cease-to-exist removal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedObjectCeaseReplayInvariantError {
    #[error("cease command references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("cease occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("cease zone mismatch: expected {expected:?}, found {found:?}")]
    ZoneMismatch { expected: Zone, found: Zone },
    #[error("cease owner mismatch: expected {expected:?}, found {found:?}")]
    OwnerMismatch { expected: PlayerId, found: PlayerId },
}

/// One exact CR 800.4 player departure.
///
/// The departure itself is two writes — the player's `is_eliminated` flag and
/// their append to `eliminated_players` — that always move together, so they are
/// one command rather than two. Everything the CR 800.4 sweep does afterwards
/// (exiling owned objects, reverting control effects, clearing the stack)
/// already journals through its own family; this command carries the departure,
/// and the surrounding `PlayerLeave` node carries the causal grouping.
///
/// There is no `expected_old` field: "was still in the game" is the precondition,
/// and a stored copy could only ever hold one value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPlayerLeaveCommand {
    pub player: PlayerId,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved player departure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedPlayerLeaveReplayInvariantError {
    #[error("player-leave command references an unknown player {0:?}")]
    UnknownPlayer(PlayerId),
    #[error("player-leave command re-eliminates player {0:?}, who had already left")]
    AlreadyEliminated(PlayerId),
}

/// How one copy token's CR 707.9 "except ..." exceptions relate to its birth.
///
/// The two production copy seams complete the body at different moments, and a
/// replay has to know which one it is looking at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedCopyBodyModifications {
    /// CR 707.2: no copy exceptions — the copiable values are the whole body.
    NoExceptions,
    /// CR 707.9: exceptions folded into the copiable values BEFORE the token
    /// entered (the liminal seam), so replay reapplies them from this record.
    ///
    /// `all_creature_types` is recorded rather than re-read because
    /// `remove_subtype_set` consults the live list, which changeling and other
    /// type-changing effects mutate (CR 205.3 + CR 702.73a).
    Folded {
        modifications: Vec<ContinuousModification>,
        all_creature_types: Vec<String>,
    },
    /// Exceptions applied AFTER the birth by `apply_token_modifications`
    /// (`game/effects/token_copy.rs`) — a pausable, state-level seam that has no
    /// resolved family of its own yet. The birth is still journaled, but replay
    /// REFUSES rather than installing a body that is missing them.
    ///
    /// Delete this variant when that seam gets its own family; the refusal in
    /// `apply_resolved_token_creation` disappears with it.
    DeferredToUnjournaledSeam {
        modifications: Vec<ContinuousModification>,
    },
}

/// How the entering object's body was built for one journaled token birth.
///
/// CR 111.1 is the journaled axis for BOTH variants — an object came into
/// existence and its id and timestamp were drawn. CR 707.2 governs only how a
/// copy body was derived upstream of this seam, so it parameterizes the body
/// rather than forking the family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedTokenBody {
    /// CR 111.1: an ordinary token minted from a `TokenSpec`.
    Spec {
        /// The effect's token spec — the existing replacement-visible payload
        /// type rather than a hand-rolled field list.
        spec: Box<TokenSpec>,
        /// `token_presets::find_exact_token_ref` READS game state to resolve
        /// this, so it is a re-derivation rather than a spec field.
        token_image_ref: Option<TokenImageRef>,
    },
    /// CR 707.2: a token that entered the battlefield as a copy of an object.
    /// The copy's own art pointer and printed ref already live on `copy`.
    Copy {
        copy: Box<CopyTokenSpec>,
        modifications: ResolvedCopyBodyModifications,
    },
}

/// One exact CR 111.1 token creation, ordinary or copy.
///
/// This is the first family whose replay MATERIALIZES an object rather than
/// verifying and installing into one that already exists, so its precondition is
/// inverted: the applier requires the id to be ABSENT.
///
/// Two allocator draws are recorded because both would otherwise be re-drawn:
/// the `ObjectId` (from `next_object_id`) and the CR 613.7d entry timestamp.
///
/// SCOPE: token births only. Meld is NOT here — `finish_meld_entry` reuses the
/// existing component object's id and moves it through the ordinary zone
/// pipeline, so it materializes nothing and belongs with transform/frame
/// semantics instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTokenCreationCommand {
    pub object: ObjectIncarnationRef,
    pub owner: PlayerId,
    pub entry_timestamp: u64,
    /// CR 302.6: the turn the token entered, which backs "has been under its
    /// controller's control continuously since their most recent turn began"
    /// (summoning sickness). Recorded rather than re-read from
    /// `GameState::turn_number` so the command is self-contained: a replay that
    /// observed a different live turn would stamp the wrong entered-turn and let
    /// a replayed creature attack when it should not.
    pub entry_turn: u32,
    pub body: ResolvedTokenBody,
    /// CR 614.1: the post-replacement tapped state the token actually entered
    /// with, not the spec's pre-replacement request.
    pub resulting_tapped: bool,
    /// CR 614.12a + CR 400.7: the entrant's as-enters answers (entry-payment
    /// latches, self `choose` latches) as they rode the entry event. The
    /// applier installs them onto the materialized object before its
    /// entry-record snapshot, mirroring the live fold; without them a replayed
    /// copy of a payment creature has no latch and its CDA reads 0. `default`
    /// keeps pre-change journals parsing; `skip_serializing_if` keeps the
    /// empty case byte-identical on the wire.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entry_choices: Vec<ChosenAttribute>,
    /// The `next_object_id` high-water after this token's id was drawn, so a
    /// replay resuming from a shorter prefix cannot hand the same id out twice.
    pub resulting_next_object_id: u64,
    /// CR 614.6: the zone the token was created in when a replacement sent its
    /// entry elsewhere (Hallowed Moonlight's exile); `None` is the ordinary
    /// battlefield birth. `default` keeps pre-change journals parsing and
    /// `skip_serializing_if` keeps the ordinary case byte-identical on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_zone: Option<Zone>,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved token creation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedTokenCreationReplayInvariantError {
    #[error("token-creation command would overwrite live object {0:?}")]
    ObjectAlreadyExists(ObjectId),
    #[error("token-creation command references an unknown owner {0:?}")]
    UnknownOwner(PlayerId),
    #[error("token-creation id {id:?} is not below its recorded high-water {high_water}")]
    IdAboveHighWater { id: ObjectId, high_water: u64 },
    /// CR 707.9: the birth was journaled, but its copy exceptions were applied
    /// after the fact by `apply_token_modifications`, which has no resolved
    /// family yet. Refusing keeps the hole visible instead of installing a body
    /// that is silently missing them.
    #[error(
        "copy-token {object:?} has {count} post-birth copy modification(s) owned by the \
         unjournaled `apply_token_modifications` seam; replay cannot reproduce them"
    )]
    UnreplayableCopyModifications { object: ObjectId, count: usize },
}

/// CR 707.10 + CR 707.12 + CR 723.3c: one copy birth on the stack or in exile.
/// The body is the copy as its writer built it; replay inserts it verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedCopyCreationCommand {
    pub body: Box<GameObject>,
    /// The `next_object_id` high-water after the copy's id was drawn.
    pub resulting_next_object_id: u64,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved copy birth.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedCopyCreationReplayInvariantError {
    #[error("copy-creation command would overwrite live object {0:?}")]
    ObjectAlreadyExists(ObjectId),
    #[error("copy-creation command references an unknown owner {0:?}")]
    UnknownOwner(PlayerId),
    #[error("copy-creation id {id:?} is not below its recorded high-water {high_water}")]
    IdAboveHighWater { id: ObjectId, high_water: u64 },
    #[error("copy-creation body is born in {0:?}, not on the stack or in exile")]
    UnsupportedZone(Zone),
}

/// CR 401.4 + CR 701.22a: one arrangement of cards that stay in a library.
/// CR 701.20d: `retired_reveals` are the occurrences the arrangement reordered;
/// each one still revealed stops being revealed and becomes a new object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLibraryArrangementCommand {
    pub player: PlayerId,
    pub precondition_order: Vec<ObjectId>,
    pub resulting_order: Vec<ObjectId>,
    pub retired_reveals: Vec<ObjectIncarnationRef>,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved library arrangement.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedLibraryArrangementReplayInvariantError {
    #[error("library arrangement references an unknown player {0:?}")]
    UnknownPlayer(PlayerId),
    #[error("library arrangement precondition order does not match the live library")]
    OrderMismatch,
    #[error("library arrangement resulting order is not a permutation of its precondition")]
    NotAPermutation,
    #[error("library arrangement retires a stale occurrence {0:?}")]
    StaleReveal(ObjectIncarnationRef),
}

/// The audience that received one exact revealed-card fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedInformationAudience {
    /// CR 701.20a: The controller's active reveal lease, retained only while
    /// the resolving instruction still needs the revealed card.
    Controller(PlayerId),
    /// CR 701.20a: A fact that has been published to every player.
    Public,
}

/// The precise lifetime of one revealed-card fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedInformationLifetime {
    /// CR 701.20a: The reveal remains available through the current effect or
    /// prompt and is cleared at the next applicable action boundary.
    UntilActionBoundary,
    /// CR 400.7: The published fact belongs to this object incarnation and
    /// expires when that object changes zones.
    UntilZoneChange,
    /// CR 701.20a: "If revealing a card causes a triggered ability to trigger,
    /// the card remains revealed until that triggered ability leaves the
    /// stack." A per-stack-entry public lease on one exact occurrence. Each
    /// entry owns its own lease row (`GameState::stack_bound_reveals`), so
    /// overlapping leases on one occurrence release independently. The lease
    /// also ends if the occurrence changes zones first (CR 400.7).
    UntilStackObjectLeaves { stack_entry: ObjectId },
}

/// CR 701.20a + CR 400.7: the single authority for which audience may carry
/// which reveal lifetime. Shared by live application
/// (`GameState::apply_information_edit`) and serialized-journal validation
/// (`information_command_is_invalid`), so the two can never disagree.
pub(crate) fn information_audience_lifetime_is_valid(
    audience: ResolvedInformationAudience,
    lifetime: ResolvedInformationLifetime,
) -> bool {
    match (audience, lifetime) {
        (
            ResolvedInformationAudience::Controller(_),
            ResolvedInformationLifetime::UntilActionBoundary,
        )
        | (ResolvedInformationAudience::Public, ResolvedInformationLifetime::UntilZoneChange)
        | (
            ResolvedInformationAudience::Public,
            ResolvedInformationLifetime::UntilStackObjectLeaves { .. },
        ) => true,
        (
            ResolvedInformationAudience::Controller(_),
            ResolvedInformationLifetime::UntilZoneChange
            | ResolvedInformationLifetime::UntilStackObjectLeaves { .. },
        )
        | (ResolvedInformationAudience::Public, ResolvedInformationLifetime::UntilActionBoundary) => {
            false
        }
    }
}

/// The final information-boundary transition for exact object occurrences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedInformationEdit {
    Reveal,
    Hide,
}

/// One resolved reveal or hide transition after all card selection is settled.
///
/// `occurrences` deliberately stores exact object incarnations rather than raw
/// `ObjectId`s: CR 400.7 makes a zone-changed object a new object even when the
/// engine reuses its storage id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedInformationCommand {
    pub occurrences: Vec<ObjectIncarnationRef>,
    pub audience: ResolvedInformationAudience,
    pub lifetime: ResolvedInformationLifetime,
    pub edit: ResolvedInformationEdit,
    pub cause: RulesExecutionNodeRef,
}

/// A private "look at" disclosure (CR 701.20e) — library cards shown to one
/// player without publishing to the table. Used for scry, surveil, dig, search,
/// and library-top arrangement looks. This creates an Undo boundary without
/// exposing card identities to opponents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPrivateLookCommand {
    pub player: PlayerId,
    pub card_ids: Vec<ObjectId>,
    pub cause: RulesExecutionNodeRef,
}

/// A transient public disclosure of a face-down object (CR 702.37e, CR 702.168d,
/// CR 701.40b, CR 701.58b, CR 702.106c turn-up; CR 708.9 departure) — shown to
/// all players as an event without installing a persistent reveal marker in
/// `public_revealed_cards`. This closes local Undo without keeping the object
/// visible if it enters or later returns to a hidden hand (CR 402.3), and
/// without barring CR 733.1 cast reversal (which guards library acts only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedFaceDownDisclosureCommand {
    pub object_id: ObjectId,
    pub cause: RulesExecutionNodeRef,
}

/// One exact constrained-trigger ledger fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedTriggerLedgerEdit {
    /// CR 603.2: This trigger occurrence has used its once-each-turn trigger limit.
    OncePerTurn,
    /// CR 603.2c: This trigger occurrence has used its one-per-game fact.
    OncePerGame,
    /// CR 603.2c: This trigger occurrence has used this opponent's per-turn fact.
    OncePerOpponentPerTurn { opponent: PlayerId },
    /// Increment from the captured prior count for MaxTimesPerTurn.
    MaxTimesPerTurn { expected_old: u32 },
    /// CR 603.2h: this player took this ability's indicated action this turn.
    IndicatedActionTaken { player: PlayerId },
    /// CR 603.2c: these zone changes were collected by this batched trigger;
    /// each key is `(recorded_turn_number, turn_zone_change_index)`.
    BatchedZoneChanges {
        turn_zone_change_keys: Vec<(u32, usize)>,
    },
}

/// One coin-flip ledger fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedCoinFlipLedgerEdit {
    /// CR 705.3: the flipper began their first set of coin flips this turn,
    /// the set a "first time you flip one or more coins each turn" result reads.
    SetBegun { flipper: PlayerId },
    /// CR 705.2 + CR 608.2c: the result a gate reads during one resolution
    /// changes from `expected_old` to `resulting`.
    Result {
        expected_old: Option<ResolutionCoinFlip>,
        resulting: Option<ResolutionCoinFlip>,
    },
}

/// The `LoopDecisionTally` axis one answered loop decision advances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedLoopDecisionCounter {
    Optional,
    Decision,
    TriggerOrder,
    AnnouncedTarget,
    ResolutionSet,
    ReplacementOrder,
}

/// The key of one per-turn tally, as its `GameState` map keys it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedTurnTally {
    #[serde(deserialize_with = "deserialize_ability_resolved")]
    AbilityResolved {
        key: super::game_state::AbilityResolutionKey,
    },
    /// CR 400.7: the exact incarnation that became tapped.
    ObjectTapped {
        object: ObjectIncarnationRef,
    },
    CounterPlacement {
        object: ObjectId,
    },
    /// CR 700.14: the mana this player spent on spells this turn.
    ManaSpentOnSpells {
        player: PlayerId,
    },
    /// CR 701.9a: the cards this player discarded this turn.
    CardsDiscarded {
        player: PlayerId,
    },
}

/// The current `{ key }` shape, or the `{ source, ability_index }` shape earlier writers journaled, which names a slot.
fn deserialize_ability_resolved<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<super::game_state::AbilityResolutionKey, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Current {
            key: super::game_state::AbilityResolutionKey,
        },
        Legacy {
            source: ObjectId,
            ability_index: usize,
        },
    }
    Ok(match Wire::deserialize(deserializer)? {
        Wire::Current { key } => key,
        Wire::Legacy {
            source,
            ability_index,
        } => super::game_state::AbilityResolutionKey::Indexed {
            source,
            ability_index,
        },
    })
}

/// The direction of one `ResolvedLedgerEdit::TurnTally` change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedTallyChange {
    /// The tally counts `by` more occurrences.
    #[default]
    Increase,
    /// An undone manual mana tap withdraws the tap occurrence it
    /// counted; the entry is removed when it reaches zero.
    Decrease,
}

impl ResolvedTallyChange {
    pub fn is_increase(&self) -> bool {
        matches!(self, Self::Increase)
    }
}

/// A named once-per-turn permission slot consumed by a completed play or cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResolvedOncePerTurnPermission {
    GraveyardCast,
    GraveyardCastPermanentType { permanent_type: CoreType },
    HandCastFree,
    AlternativeCostGrant,
    ExilePlay,
    ExileCast,
    TopOfLibraryCast,
}

/// A composable per-event ledger mutation.
///
/// Each payload changes only one exact key or append position. Turn-boundary
/// bulk clears intentionally belong to the future turn-transition family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedLedgerEdit {
    /// CR 702.29c + CR 702.29f: Append one completed cycling activation.
    CompletedCycle {
        player: PlayerId,
        record: CyclingRecord,
        expected_history_len: usize,
        stack_entry: ObjectId,
    },
    /// CR 601.2i: Append one finalized spell-cast fact to this player's history.
    SpellCast {
        player: PlayerId,
        record: SpellCastRecord,
        expected_turn_count: u32,
        expected_game_count: u32,
        expected_turn_history_len: u32,
        expected_game_history_len: u32,
    },
    /// CR 602.5b: Increment exactly one activated-ability occurrence's facts.
    ///
    /// CR 602.2 + CR 601.2i: `record` and `expected_turn_history_len` are a
    /// PAIR, both present or both absent. Present: append `record` to the
    /// activator's turn journal, whose length must equal
    /// `expected_turn_history_len`. Absent: a command written before the
    /// journal existed; it replays its counts and appends nothing (never a
    /// defaulted historical activation). A half-present pair is refused.
    AbilityActivated {
        key: super::game_state::AbilityUsageKey,
        expected_turn_count: u32,
        expected_game_count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<Box<super::game_state::AbilityActivationRecord>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_turn_history_len: Option<u32>,
    },
    /// CR 700.13: Record the first committed crime of the turn after its
    /// targeting action is successfully placed on the stack.
    CrimeCommitted {
        player: PlayerId,
        expected_turn_count: u32,
    },
    /// CR 603.2c: Record one constrained trigger occurrence.
    TriggerFired {
        trigger: TriggerDefinitionRef,
        edit: ResolvedTriggerLedgerEdit,
    },
    /// CR 601.2i: Consume one already-selected bounded permission slot.
    OncePerTurnPermission {
        source: super::identifiers::ObjectId,
        permission: ResolvedOncePerTurnPermission,
    },
    /// CR 121.1 + CR 121.2 + CR 121.4: Install one settled draw's bookkeeping
    /// after its zone transition has already been resolved. `drawn_object` is
    /// `None` only for an attempted draw from an empty library.
    CardsDrawn {
        player: PlayerId,
        drawn_object: Option<ObjectIncarnationRef>,
        attempted_empty_library: bool,
        expected_has_drawn_this_turn: bool,
        resulting_has_drawn_this_turn: bool,
        expected_cards_drawn_this_turn: u32,
        resulting_cards_drawn_this_turn: u32,
        expected_cards_drawn_this_step: u32,
        resulting_cards_drawn_this_step: u32,
        expected_drew_from_empty_library: bool,
        resulting_drew_from_empty_library: bool,
        expected_drawn_cards_len: u32,
        resulting_drawn_cards_len: u32,
        expected_first_card_drawn_this_turn: Option<ObjectId>,
        resulting_first_card_drawn_this_turn: Option<ObjectId>,
    },
    /// CR 104.4b: one answered loop decision; the tally is monotone, so its
    /// prior value is the exact precondition.
    LoopDecisionTallied {
        counter: ResolvedLoopDecisionCounter,
        expected_old: u64,
    },
    /// One change of a per-turn tally by `by` from its prior value, in the
    /// direction `change` names.
    TurnTally {
        tally: ResolvedTurnTally,
        expected_old: u32,
        #[serde(default = "one_u32")]
        by: u32,
        #[serde(default, skip_serializing_if = "ResolvedTallyChange::is_increase")]
        change: ResolvedTallyChange,
    },
    /// Append one player action to this turn's action history.
    PlayerActionRecorded {
        player: PlayerId,
        action: PlayerActionKind,
        expected_len: u32,
    },
    /// CR 120.1: append one damage record; while the incarnation that dealt it
    /// is on the battlefield, its source joins `objects_that_dealt_damage` and
    /// its kind joins that object's `dealt_damage_kinds` latch.
    DamageDealt {
        record: Box<DamageRecord>,
        expected_len: u32,
    },
    /// CR 701.14a: this creature fought this turn.
    CreatureFought { fighter: ObjectIncarnationRef },
    /// CR 903.9a: the owner declined to put this commander, in a graveyard or
    /// exile, into the command zone.
    CommanderZoneReturnDeclined { commander: ObjectIncarnationRef },
    /// CR 608.2c + CR 400.7j: one tracked set's row, the population a later
    /// instruction of the same effect names, changes from `expected_old` to
    /// `resulting`.
    TrackedSet {
        set: TrackedSetId,
        expected_old: Box<TrackedSetRow>,
        resulting: Box<TrackedSetRow>,
    },
    /// CR 705.2 + CR 705.3: one coin-flip fact.
    CoinFlip { edit: ResolvedCoinFlipLedgerEdit },
    /// CR 603.3b: one trigger-ordering template slot, keyed by owner and group, moved from
    /// `expected_old` to `resulting` (`None` is an absent slot).
    DecisionTemplateKey {
        expected_old: Option<DecisionTemplate>,
        resulting: Option<DecisionTemplate>,
    },
}

/// One tracked set's entries in the four maps keyed by its id; `None` is an
/// absent entry. Causes and origins are sorted by object id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedSetRow {
    pub members: Option<Vec<ObjectId>>,
    pub causes: Option<Vec<(ObjectId, ThisWayCause)>>,
    pub origins: Option<Vec<(ObjectId, TrackedMemberOrigin)>>,
    pub participants: Option<Vec<(PlayerId, ThisWayCause)>>,
}

impl ResolvedLedgerEdit {
    /// The retention of this edit, decided by every reader of its kind.
    pub fn retention(&self) -> JournalRetention {
        match self {
            // Read only by replay inside its action and by a take's measurement; the tallies
            // themselves live on the state.
            Self::TrackedSet { .. }
            | Self::DecisionTemplateKey { .. }
            | Self::LoopDecisionTallied { .. }
            | Self::TurnTally { .. }
            | Self::CoinFlip {
                edit: ResolvedCoinFlipLedgerEdit::Result { .. },
            } => JournalRetention::Action,
            // CR 601.2i + CR 602.2b: a stack-entry finalize's load check names its earlier
            // spell-cast or completed-cycle edit.
            Self::SpellCast { .. }
            | Self::CompletedCycle { .. }
            | Self::AbilityActivated { .. }
            | Self::CrimeCommitted { .. }
            | Self::TriggerFired { .. }
            | Self::OncePerTurnPermission { .. }
            | Self::CardsDrawn { .. }
            | Self::PlayerActionRecorded { .. }
            | Self::DamageDealt { .. }
            | Self::CreatureFought { .. }
            | Self::CoinFlip {
                edit: ResolvedCoinFlipLedgerEdit::SetBegun { .. },
            }
            | Self::CommanderZoneReturnDeclined { .. } => JournalRetention::Turn,
        }
    }
}

fn one_u32() -> u32 {
    1
}

/// One exact per-event ledger mutation with its causal node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLedgerEditCommand {
    pub edit: ResolvedLedgerEdit,
    pub cause: RulesExecutionNodeRef,
}

/// One exact library shuffle with its consumed ChaCha20 stream span.
///
/// CR 701.24a: the ordinary path randomizes the captured predecessor order
/// once. Replay installs `resulting_order` and advances only through the
/// recorded entropy span; it never samples the RNG again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLibraryShuffleCommand {
    pub player: PlayerId,
    pub precondition_order: Vec<ObjectId>,
    pub resulting_order: Vec<ObjectId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded: Vec<ObjectId>,
    pub pre_word_pos: u128,
    pub post_word_pos: u128,
    pub cause: RulesExecutionNodeRef,
}

/// What one coin flip or die roll drew.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DrawnResult {
    /// CR 705.1: the coin's actual result; a CR 705.3 indicated result replaces it downstream.
    Coin(CoinFlipResult),
    /// CR 706.2: a die's natural result.
    Die { sides: u8, natural: u8 },
}

/// One coin flip or die roll with its consumed ChaCha20 stream span. Replay advances the
/// generator through the span and never samples it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRandomDrawCommand {
    pub drawn: DrawnResult,
    pub pre_word_pos: u128,
    pub post_word_pos: u128,
    pub cause: RulesExecutionNodeRef,
}

/// CR 613.7k: one retained sticker's renewal, in prior relative timestamp order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetainedStickerTimestamp {
    pub locator: StickerLocator,
    pub prior_timestamp: u64,
    pub timestamp: u64,
}

/// One exact transition of an object occurrence between zone containers.
///
/// CR 400.7: the command binds the source occurrence and its resulting
/// incarnation, so replay neither selects a new object nor creates a new
/// incarnation. CR 613.7d + CR 613.7k: object-entry and retained-sticker
/// timestamps are captured by the ordinary path and installed exactly on replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedZoneChangeCommand {
    pub object: ObjectIncarnationRef,
    pub resulting_incarnation: u64,
    pub from: Zone,
    pub to: Zone,
    /// Zero-based position after the source occurrence has been removed.
    pub destination_position: usize,
    pub owner: PlayerId,
    /// The owner the object had before this transition rebound it to `owner`
    /// (Hand entry from a shared zone, or a land play, under
    /// `EntryOwnership::ActorOwns`); `None` when ownership is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebound_from: Option<PlayerId>,
    pub entry_timestamp: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_sticker_timestamps: Option<Vec<RetainedStickerTimestamp>>,
    pub turn_zone_change_index: usize,
    pub zone_change_record: ZoneChangeRecord,
    pub cause: RulesExecutionNodeRef,
}

impl ResolvedZoneChangeCommand {
    /// CR 613.7d + CR 613.7k: the structural authority for the timestamp
    /// operands. A battlefield entry carries its entry timestamp; retained
    /// sticker rows follow a recorded entry timestamp on a real move into a
    /// zone that retains stickers, with unique locators, non-decreasing prior
    /// stamps and strictly increasing installed stamps after the object's. A
    /// real public nonbattlefield move with a scalar and no rows stays
    /// loadable; the live prestate decides whether rows were required.
    pub fn validate_timestamp_operands(
        &self,
    ) -> Result<(), ResolvedZoneChangeReplayInvariantError> {
        if self.to == Zone::Battlefield && self.entry_timestamp.is_none() {
            return Err(ResolvedZoneChangeReplayInvariantError::MissingBattlefieldEntryTimestamp);
        }
        let retains = crate::game::stickers::zone_retains_stickers(self.to);
        match &self.retained_sticker_timestamps {
            Some(rows) => {
                let mismatch =
                    || ResolvedZoneChangeReplayInvariantError::RetainedStickerMetadataMismatch {
                        recorded: self.retained_sticker_timestamps.clone(),
                    };
                let Some(entry_timestamp) = self.entry_timestamp else {
                    return Err(mismatch());
                };
                if rows.is_empty() || self.from == self.to || !retains {
                    return Err(mismatch());
                }
                let mut locators = HashSet::new();
                let mut prior_floor = 0;
                let mut installed_floor = entry_timestamp;
                for row in rows {
                    if !locators.insert(&row.locator)
                        || row.prior_timestamp < prior_floor
                        || row.timestamp <= installed_floor
                    {
                        return Err(mismatch());
                    }
                    prior_floor = row.prior_timestamp;
                    installed_floor = row.timestamp;
                }
                Ok(())
            }
            None if self.to != Zone::Battlefield
                && self.entry_timestamp.is_some()
                && (self.from == self.to || !retains) =>
            {
                Err(ResolvedZoneChangeReplayInvariantError::UnexpectedNonbattlefieldTimestamp)
            }
            None => Ok(()),
        }
    }
}

/// Typed failure while applying one already-resolved zone transition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedZoneChangeReplayInvariantError {
    #[error("zone-change command references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("zone-change occurrence mismatch: expected {expected:?}, found {found:?}")]
    OccurrenceMismatch {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("zone-change owner mismatch: expected {expected:?}, found {found:?}")]
    OwnerMismatch { expected: PlayerId, found: PlayerId },
    #[error("zone-change source-zone mismatch: expected {expected:?}, found {found:?}")]
    SourceZoneMismatch { expected: Zone, found: Zone },
    #[error("zone-change destination position mismatch: expected {expected}, found {found}")]
    DestinationPositionMismatch { expected: usize, found: usize },
    #[error("zone-change turn-record index mismatch: expected {expected}, found {found}")]
    TurnRecordIndexMismatch { expected: usize, found: usize },
    #[error("zone-change recorded-turn mismatch: expected {expected}, found {found}")]
    RecordedTurnMismatch { expected: u32, found: u32 },
    #[error("zone-change battlefield entry is missing its timestamp")]
    MissingBattlefieldEntryTimestamp,
    /// CR 613.7d + CR 613.7k: a nonbattlefield move carries an entry timestamp
    /// only when it renews retained stickers.
    #[error(
        "zone-change entry timestamp is unexpected for a hidden, same-zone or unstickered nonbattlefield move"
    )]
    UnexpectedNonbattlefieldTimestamp,
    /// CR 613.7k: recorded retained timestamps disagree with the operand or the
    /// source's stickers.
    #[error("zone-change retained sticker timestamp metadata mismatch: {recorded:?}")]
    RetainedStickerMetadataMismatch {
        recorded: Option<Vec<RetainedStickerTimestamp>>,
    },
    #[error("zone-change installed incarnation mismatch: expected {expected}, found {found}")]
    ResultingIncarnationMismatch { expected: u64, found: u64 },
    #[error("zone-change names a library position for a move into {0:?}")]
    PositionedNonLibraryDestination(Zone),
}

/// One row rewrite: the row at `index` changes from `expected_old` to `resulting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRowRewrite<T> {
    pub index: usize,
    pub expected_old: T,
    pub resulting: T,
}

/// One zone-ledger edit for an object that is not moving, each reading its
/// precondition from the frame it lands on and raising no event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ResolvedZoneRecordEdit {
    /// CR 400.7: append a zone-change row, and the battlefield-entry row of an
    /// entry, exactly as supplied.
    Append {
        record: Box<ZoneChangeRecord>,
        battlefield_entry: Option<Box<BattlefieldEntryRecord>>,
        expected_index: usize,
    },
    /// CR 701.21a: append one sacrificed-permanent row; an artifact's row also
    /// records that `player` sacrificed an artifact this turn.
    Sacrificed {
        record: Box<ZoneChangeRecord>,
        player: PlayerId,
        expected_len: u32,
    },
    /// CR 603.10: settle the observation of the unobserved battlefield entry
    /// at zone-change `position`.
    ObservationSettled {
        position: usize,
        observation: Box<TriggerSourceContext>,
    },
    /// CR 400.7: the occurrence becomes `step` incarnations newer in place.
    IncarnationAdvanced {
        object: ObjectIncarnationRef,
        step: u64,
    },
    /// Rewrite a recorded zone-change row, battlefield-entry row, or both.
    Rewrite {
        zone_change: Option<Box<ResolvedRowRewrite<ZoneChangeRecord>>>,
        battlefield_entry: Option<Box<ResolvedRowRewrite<BattlefieldEntryRecord>>>,
    },
}

/// One exact zone-ledger edit with its causal node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedZoneRecordCommand {
    pub edit: ResolvedZoneRecordEdit,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved zone-ledger edit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedZoneRecordReplayInvariantError {
    #[error("zone-record append index mismatch: expected {expected}, found {found}")]
    IndexMismatch { expected: usize, found: usize },
    #[error("zone-record recorded-turn mismatch: expected {expected}, found {found}")]
    RecordedTurnMismatch { expected: u32, found: u32 },
    #[error("zone-record sacrificed length mismatch: expected {expected}, found {found}")]
    LengthMismatch { expected: u32, found: u32 },
    #[error("zone-record names no battlefield-entry row at {0}")]
    NotAnEntryRow(usize),
    #[error("zone-record entry row {0} is already observed")]
    AlreadyObserved(usize),
    #[error("zone-record references an unknown object {0:?}")]
    UnknownObject(ObjectId),
    #[error("zone-record occurrence mismatch: expected {expected:?}, found {found:?}")]
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    #[error("zone-record incarnation step overflows")]
    IncarnationOverflow,
    #[error("zone-record rewrite precondition mismatch at row {0}")]
    RowMismatch(usize),
}

/// One bounded structural transition of the resolution-frame stack.
///
/// This carries only the primitive operation and its native operand. It never
/// records stack positions, frame identities, or displaced frame payloads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ResolvedFrameTransition {
    Push {
        frame: ResolutionFrame,
    },
    InsertParentOfActive {
        frame: ResolutionFrame,
    },
    /// Park a prompt-less frame beneath the frame owning the live prompt.
    ///
    /// The operand is still native and no position is recorded: the applier
    /// asks the stack where a parked frame belongs, and the stack answers from
    /// its own shape. That keeps replay exact — the same frames plus the same
    /// operand yield the same placement — while leaving the caller no position
    /// to guess at. See [`ParkedFramePlacement`].
    ///
    /// [`ParkedFramePlacement`]: crate::types::resolution::ParkedFramePlacement
    ParkBeneathLivePrompt {
        frame: ResolutionFrame,
    },
    PopExpected {
        kind: FrameKind,
    },
    ReplaceActive {
        frame: ResolutionFrame,
    },
}

/// One exact resolution-frame transition under its causal rules-execution node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedFrameTransitionCommand {
    pub transition: ResolvedFrameTransition,
    pub cause: RulesExecutionNodeRef,
}

/// One whole-value rewrite of the current prompt or of a resolution's continuation state.
// clippy::large_enum_variant: the journal stores this behind its command's `Arc`, and boxing the
// prompts would add two allocations to the commonest entry.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ResolvedPromptTransition {
    /// The current prompt changes from `expected_old` to `resulting`.
    Prompt {
        expected_old: WaitingFor,
        resulting: WaitingFor,
    },
    /// `answer` was submitted at `prompt`; writes nothing.
    Answer {
        prompt: WaitingFor,
        answer: GameAction,
    },
    /// CR 608.2c: "that much", `(last_effect_amount, last_effect_excess_amount)`.
    EffectAmounts {
        expected_old: (Option<i32>, Option<i32>),
        resulting: (Option<i32>, Option<i32>),
    },
    /// CR 608.2c: "this way", `player_actions_this_way`, sorted.
    PlayerActionsThisWay {
        expected_old: Vec<(PlayerId, PlayerActionKind)>,
        resulting: Vec<(PlayerId, PlayerActionKind)>,
    },
    /// CR 500.8: `extra_phase_resume`.
    ExtraPhaseResume {
        expected_old: Vec<InsertedPhaseResume>,
        resulting: Vec<InsertedPhaseResume>,
    },
    /// CR 608.2c: a new top-level resolution clears a prior resolution's "that much" and "this way".
    TopLevelResolutionBegins,
}

/// One exact prompt transition under its causal rules-execution node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedPromptTransitionCommand {
    pub transition: ResolvedPromptTransition,
    pub cause: RulesExecutionNodeRef,
}

/// Exact trigger occurrences collected at one logical trigger/LKI boundary.
///
/// CR 603.2 + CR 603.3b: collected trigger contexts retain their already
/// determined firing and placement order. CR 603.10 + CR 603.10a: final
/// logical zone-change settlement uses the recorded pre-event authority.
/// CR 603.2c: consumed event occurrences prevent the generic priority scan
/// from collecting the same occurrence a second time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedTriggerCollection {
    DeferPending {
        contexts: Vec<PendingTriggerContext>,
    },
    ConsumeBeforePriority {
        occurrences: Vec<ConsumedTriggerEventOccurrence>,
    },
    /// CR 603.3: queued or delayed triggers leave their queue at exact positions.
    Withdraw(TriggerQueueWithdrawal),
    /// CR 603.3b: in-place stamps on queued contexts, each at its queue index.
    Rewrite(Vec<ResolvedRowRewrite<PendingTriggerContext>>),
    /// CR 400.7 + CR 608.2h: the last known information of one departing incarnation.
    CaptureLki {
        object: ObjectIncarnationRef,
        lki: Box<LKISnapshot>,
        copiable: Option<Box<CopiableValues>>,
        #[serde(default)]
        scope: crate::game::zones::ExitLkiScope,
    },
    /// CR 607.2a + CR 400.7: one source's linked-exile last known information changes.
    LinkedExile {
        source: ObjectId,
        expected_old: Vec<LinkedExileLki>,
        resulting: Vec<LinkedExileLki>,
    },
    /// CR 608.2c + CR 603.6a: an instruction completed at zone-ledger length `position`.
    BoundaryMark { position: usize },
    /// CR 603.3b: a drain holds the queued contexts from `from` on until its matching `Release`.
    Hold { from: usize, order: StageOrder },
    /// CR 603.3b: the drain's unplaced held contexts rejoin the queue's tail, in order.
    Release,
}

/// CR 603.3b: how a held stage's placement order was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageOrder {
    /// Each controller's group was one ability or order-independent; a paused rest keeps it.
    Settled,
    /// A controller's order was chosen or taken from a saved order; a later drain derives it.
    Chosen,
}

/// Elements removed from one ordered queue: strictly increasing `positions`, each holding the
/// matching element of `removed` before the removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionalWithdrawal<T> {
    pub positions: Vec<usize>,
    pub removed: Vec<T>,
}

impl<T: PositionEq> PositionalWithdrawal<T> {
    /// Removes the recorded elements from `queue` after checking every position holds its
    /// element, so a refused withdrawal leaves the queue unchanged.
    pub(crate) fn apply_to(&self, queue: &mut Vec<T>) -> Result<(), ResolvedRowEditInvariantError> {
        self.check(queue, &[])?;
        self.remove_checked(queue, &mut Vec::new());
        Ok(())
    }

    /// Checks the positions, which index `front` followed by `back`, are strictly increasing and
    /// one per element before reading either, then that every position holds its element.
    pub(crate) fn check(
        &self,
        front: &[T],
        back: &[T],
    ) -> Result<(), ResolvedRowEditInvariantError> {
        if self.positions.len() != self.removed.len()
            || self.positions.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(ResolvedRowEditInvariantError::MalformedWithdrawal);
        }
        let at = |position: usize| match position.checked_sub(front.len()) {
            None => front.get(position),
            Some(offset) => back.get(offset),
        };
        if let Some((&position, _)) =
            self.positions
                .iter()
                .zip(&self.removed)
                .find(|(&position, element)| {
                    !at(position).is_some_and(|queued| position_eq(queued, *element))
                })
        {
            return Err(ResolvedRowEditInvariantError::WithdrawMismatch { position });
        }
        Ok(())
    }

    /// Removes the recorded positions from `front` followed by `back`; `check` passed on both.
    pub(crate) fn remove_checked(&self, front: &mut Vec<T>, back: &mut Vec<T>) {
        let split = front.len();
        let in_back = self.positions.partition_point(|&position| position < split);
        for &position in self.positions[in_back..].iter().rev() {
            back.remove(position - split);
        }
        for &position in self.positions[..in_back].iter().rev() {
            front.remove(position);
        }
    }
}

/// Applies `rewrites` to `rows` after checking every row holds its `expected_old`, so a refused
/// rewrite leaves the rows unchanged.
pub(crate) fn apply_row_rewrites<T: PositionEq + Clone>(
    rows: &mut [T],
    rewrites: &[ResolvedRowRewrite<T>],
) -> Result<(), ResolvedRowEditInvariantError> {
    if let Some(rewrite) = rewrites.iter().find(|rewrite| {
        !rows
            .get(rewrite.index)
            .is_some_and(|row| position_eq(row, &rewrite.expected_old))
    }) {
        return Err(ResolvedRowEditInvariantError::RewriteMismatch {
            index: rewrite.index,
        });
    }
    for rewrite in rewrites {
        rows[rewrite.index] = rewrite.resulting.clone();
    }
    Ok(())
}

/// Which trigger queue a withdrawal leaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TriggerQueueWithdrawal {
    Deferred(PositionalWithdrawal<PendingTriggerContext>),
    Delayed(PositionalWithdrawal<DelayedTrigger>),
}

/// One exact trigger/LKI collection append under its causal rules-execution node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTriggerCollectionCommand {
    pub collection: ResolvedTriggerCollection,
    pub cause: RulesExecutionNodeRef,
}

/// Which rule put one object onto the stack.
///
/// This is a provenance discriminator, not an operand-set discriminator. Both
/// arms record the same fields (see [`ResolvedStackPushCommand`]); a copy stack
/// entry is structurally indistinguishable from an original, so the citing rule
/// is not recoverable from the entry alone and has to be carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedStackPushOrigin {
    /// CR 405.1 + CR 601.2a: an object was put onto the stack — a cast spell, or
    /// an activated or triggered ability going on without a card.
    Put,
    /// CR 707.10: a *copy* of a spell or ability was put onto the stack. The
    /// copy is not cast and not activated.
    Copy,
}

/// One exact object landing on the stack.
///
/// CR 405.2: the stack keeps the order objects were added in, and each new
/// object goes on top of everything already there. `resulting_position` is the
/// index this entry occupies after its push, which for a top-of-stack append is
/// also the live stack depth the applier must find before installing. It is
/// RECORDED rather than re-derived at replay time for the same reason
/// `ResolvedControllerOverrideCommand` records its snapshot indices: the
/// resolve-time authority knows exactly where the entry landed, and trusting a
/// replayed board's own depth would install at whatever position that board
/// happens to have reached.
///
/// `resulting_position` is therefore a STORAGE-POSITION CANARY, and its
/// `StackDepthMismatch` is a feature. It fails a replay closed the moment
/// journal order stops matching execution order. That moment is currently
/// reachable, because **stack POPS are not journaled yet**: CR 608.1
/// resolve-pop, CR 603.3c/d abort-pop, CR 701.6a counter-removal, and
/// CR 601.2a cast-abort each remove an entry with no corresponding record. As
/// soon as any of those runs, the replayed depth diverges from every later
/// recorded position and this precondition refuses rather than installing an
/// entry at a position the recording never described.
///
/// **The stack family is consequently NOT end-to-end replayable until the pop
/// units land.** That is a known, scheduled gap, not a defect, and the
/// precondition must not be weakened to paper over it — a canary that has been
/// silenced cannot warn. Until then this family is exact for prefixes that
/// contain no pop, which is what its tests replay.
///
/// This is ONE parameterized command rather than a CR 405.1 sibling and a
/// CR 707.10 sibling because the two authorities' divergence is entirely
/// upstream of this record. Both stamp their source-referential values *into*
/// `entry` before pushing — `push_to_stack` stamps the CR 701.27g generation
/// only when unset, additionally stamps the CR 400.7 incarnation, and binds the
/// CR 509.1c force-block source; `push_copy_to_stack` stamps the generation
/// unconditionally and deliberately leaves the force-block binding alone. Every
/// one of those differences is already resolved into a field value by the time
/// the entry is recorded, so the two arms record identical operand sets and the
/// only real difference is which rule to cite. `origin` carries that.
///
/// Nothing here is re-derived on replay: the applier installs the recorded
/// entry verbatim, so the stamped generation, incarnation, and force-block
/// referent survive exactly rather than being recomputed from a live rescan.
///
/// SCOPE: the push itself, which for a cast spell is only the first half of the
/// cast. `announce_spell_on_stack` pushes at CR 601.2a with `ability: None` and
/// `actual_mana_spent: 0`; the finalized ability and mana are retagged onto that
/// same entry later at CR 601.2i (`casting_costs.rs`). So a recorded `Put` for a
/// spell is the *announcement* snapshot, not the finalized spell.
///
/// That CR 601.2i retag is NOT a lone special case. It is one of roughly ten
/// production sites that mutate an entry IN PLACE after it is on the stack,
/// spread across cast finalization, triggers, copy retargeting, planechase, and
/// the engine's own entry fix-ups. In-place mutation is a third mutation class
/// alongside pushes and pops, and it is invisible to any census keyed on
/// container verbs (`push_back` / `pop_back` / `retain`) because it reaches the
/// element through `iter_mut()`. Whoever journals it is building a class, not
/// patching a card, and none of it is journaled today.
///
/// `stack_paid_facts` is written immediately after that retag, so it moves
/// atomically with cast FINALIZATION rather than with this push, and belongs to
/// the same future unit. `stack_trigger_event_batches` likewise belongs to the
/// trigger authorities. Neither side table has a writer inside either stack
/// authority, which is why neither is part of this record.
///
/// An activated or triggered ability has no CR 601.2i phase: its entry is
/// complete when it is pushed, so for those kinds the record IS the finished
/// entry.
///
/// There is no allocator receipt because neither authority allocates: both are
/// handed an already-built entry, and the CR 400.7 incarnation is read from the
/// source rather than drawn. A recorded high-water here would have nothing
/// behind it to validate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedStackPushCommand {
    /// Boxed because `StackEntryKind` embeds a whole `ResolvedAbility`, which
    /// would otherwise widen every `ResolvedRulesCommand` in the journal.
    pub entry: Box<StackEntry>,
    /// Private CR 603.7 firing classification; present exactly for a triggered
    /// ability, allowing replay to restore the stack side-map atomically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) trigger_firing: Option<TriggerFiring>,
    pub origin: ResolvedStackPushOrigin,
    /// Zero-based index the entry occupies after the push (CR 405.2).
    pub resulting_position: usize,
    /// Legacy: private interruption latches installed by this push. New records
    /// install none; replay applies what an older record carries and never
    /// consults later preferences or turn-control assignments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) interrupted_actors: Vec<PlayerId>,
    /// CR 601.2a + CR 707.10: the identity minted for a spell put onto the
    /// stack, stamped on its object. `None` for abilities and legacy journals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell_announcement: Option<crate::types::game_state::SpellAnnouncement>,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved stack push.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedStackPushReplayInvariantError {
    #[error("stack-push command targets depth {expected}, found {found}")]
    StackDepthMismatch { expected: usize, found: usize },
    #[error("stack-push command would duplicate stack entry {0:?}")]
    DuplicateStackEntry(ObjectId),
    #[error("stack-push command references an unknown controller {0:?}")]
    UnknownController(PlayerId),
    #[error("stack-push trigger firing does not match entry kind")]
    TriggerFiringShapeMismatch,
}

/// One exact CR 601.2i cast finalization, retagging an announced stack entry.
///
/// CR 601.2a puts the spell on the stack at announcement, but the entry that
/// lands there is a stub: `ability: None` and `actual_mana_spent: 0`, because
/// neither is known until costs are chosen and paid. CR 601.2i is where "the
/// spell becomes cast" — the point the finalized ability and the mana actually
/// spent are written back onto that same entry, together with the paid-facts
/// snapshot the rest of the engine reads for X, kicker, and convoke questions.
///
/// The two mutations are ONE command rather than two families because they
/// settle together: nothing observes the retagged entry without also observing
/// the snapshot, and a replay that installed one without the other would leave a
/// finalized spell whose paid facts are missing (or vice versa).
///
/// `entry_position` is recorded rather than re-found. The authority locates its
/// entry with `rfind`, a LAST-match scan, so a replay that re-derived the target
/// could retag a different entry than the original execution did — the same
/// hazard `ResolvedZoneChangeCommand::turn_zone_change_index` and the
/// battlefield-entry retags already record positions to avoid.
///
/// `expected_old_paid_facts` is an `Option` rather than an absence assertion.
/// The authority is re-entered from the top by its resume callers (Phyrexian
/// shard choices, paused mana abilities, prepaid casts), so "no snapshot is
/// present yet" is not a property this record can assert without proving no
/// resume path re-reaches the insert. Recording the prior value instead makes
/// the precondition exact under either reading and fails closed on a replay
/// whose predecessor disagrees.
///
/// SCOPE: the CR 601.2i retag of an already-announced entry. The CR 601.2a push
/// that created the entry is a separate family and a separate seam — it does not
/// move atomically with this retag, which is precisely why the announcement
/// snapshot and the finalized entry are two records rather than one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedStackEntryFinalizeCommand {
    /// The stack entry's own id. This family keys on the ENTRY rather than on
    /// an `ObjectIncarnationRef` because the retag targets a stack entry, not an
    /// object record — the same reason `ResolvedStackPushCommand` identifies its
    /// subject by `entry.id`.
    pub object: ObjectId,
    /// Zero-based index of the retagged entry (CR 405.2), recorded so replay
    /// never repeats the authority's `rfind`.
    pub entry_position: usize,
    /// Boxed because `StackEntryKind` embeds a whole `ResolvedAbility`, which
    /// would otherwise widen every `ResolvedRulesCommand` in the journal.
    pub expected_old_kind: Box<StackEntryKind>,
    pub resulting_kind: Box<StackEntryKind>,
    pub expected_old_paid_facts: Option<Box<StackPaidSnapshot>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resulting_paid_facts: Option<Box<StackPaidSnapshot>>,
    /// The spell object's occurrence carrier settles with the finalized entry.
    /// Legacy journals predate this provenance and therefore replay `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_old_cast_occurrence: Option<CastOccurrence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resulting_cast_occurrence: Option<CastOccurrence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resulting_cycling_occurrence: Option<CyclingOccurrence>,
    /// Legacy (CR 117.3d + CR 601.2i): interruption latches installed when the
    /// spell became cast. New records install none; replay applies what an older
    /// record carries and never consults later preferences.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) interrupted_actors: Vec<PlayerId>,
    pub cause: RulesExecutionNodeRef,
}

impl ResolvedStackEntryFinalizeCommand {
    pub(crate) fn validate_shape(
        &self,
    ) -> Result<(), ResolvedStackEntryFinalizeReplayInvariantError> {
        use ResolvedStackEntryFinalizeReplayInvariantError as Error;

        match (
            self.expected_old_kind.as_ref(),
            self.resulting_kind.as_ref(),
        ) {
            (StackEntryKind::Spell { .. }, StackEntryKind::Spell { ability, .. }) => {
                if self.resulting_paid_facts.is_none() {
                    return Err(Error::MissingResultPaidFacts(self.object));
                }
                if self.resulting_cycling_occurrence.is_some()
                    || ability.as_deref().is_some_and(has_cycling_stamp)
                {
                    return Err(Error::CyclingOccurrenceMismatch(self.object));
                }
                if self.resulting_cast_occurrence.is_some_and(|occurrence| {
                    ability
                        .as_deref()
                        .is_some_and(|root| !root.cast_occurrence_matches_recursive(occurrence))
                }) {
                    return Err(Error::CastOccurrenceMismatch(self.object));
                }
            }
            (
                StackEntryKind::ActivatedAbility { .. },
                StackEntryKind::ActivatedAbility { ability, .. },
            ) => {
                if self.expected_old_paid_facts.is_some() || self.resulting_paid_facts.is_some() {
                    return Err(Error::PaidFactsMismatch(self.object));
                }
                if self.expected_old_cast_occurrence.is_some()
                    || self.resulting_cast_occurrence.is_some()
                {
                    return Err(Error::CastOccurrenceMismatch(self.object));
                }
                let invalid_cycling_graph = match self.resulting_cycling_occurrence {
                    Some(occurrence) => !ability.cycling_occurrence_matches_recursive(occurrence),
                    None => has_cycling_stamp(ability),
                };
                if invalid_cycling_graph {
                    return Err(Error::CyclingOccurrenceMismatch(self.object));
                }
            }
            // CR 601.2i + CR 602.2b: finalization settles a spell or an
            // activated ability in place, so any other pairing changes the
            // entry's kind or names a kind that is never finalized. Each kind
            // is listed so a new one must be classified here.
            (
                StackEntryKind::Spell { .. }
                | StackEntryKind::ActivatedAbility { .. }
                | StackEntryKind::TriggeredAbility { .. }
                | StackEntryKind::KeywordAction { .. }
                | StackEntryKind::CombatDamage { .. },
                StackEntryKind::Spell { .. }
                | StackEntryKind::ActivatedAbility { .. }
                | StackEntryKind::TriggeredAbility { .. }
                | StackEntryKind::KeywordAction { .. }
                | StackEntryKind::CombatDamage { .. },
            ) => return Err(Error::EntryKindMismatch(self.entry_position)),
        }
        Ok(())
    }
}

fn has_cycling_stamp(ability: &ResolvedAbility) -> bool {
    ability.cycling_occurrence.is_some()
        || ability
            .child_links()
            .any(|(_, child)| has_cycling_stamp(child))
}

/// Typed failure while applying one already-resolved stack entry finalization.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedStackEntryFinalizeReplayInvariantError {
    #[error("stack-entry finalize targets position {position}, but the stack holds {depth}")]
    PositionOutOfRange { position: usize, depth: usize },
    #[error("stack-entry finalize targets {expected:?} at position {position}, found {found:?}")]
    EntryIdentityMismatch {
        position: usize,
        expected: ObjectId,
        found: ObjectId,
    },
    #[error("stack-entry finalize expected a different pre-finalize entry at position {0}")]
    EntryKindMismatch(usize),
    #[error("stack-entry finalize expected different pre-existing paid facts for {0:?}")]
    PaidFactsMismatch(ObjectId),
    #[error("stack-entry finalize expected different cast provenance for {0:?}")]
    CastOccurrenceMismatch(ObjectId),
    #[error("stack-entry finalize cycling provenance disagrees with the installed history or resulting ability graph for {0:?}")]
    CyclingOccurrenceMismatch(ObjectId),
    #[error("stack-entry finalize requires a resulting paid-facts snapshot for {0:?}")]
    MissingResultPaidFacts(ObjectId),
}

/// One exact in-place edit of a stack entry between its push and its removal
/// (CR 405.2: the entry keeps its position).
///
/// Recorded by `stack::edit_stack_entry`, the single authority for every such
/// edit (trigger targets, an X rewrite, a copy's or a retargeted spell's new
/// targets). Replay replaces the entry whole, so a replayed removal sees the
/// entry the original execution removed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedStackEntryEditCommand {
    /// The edited entry's own id.
    pub object: ObjectId,
    /// Zero-based index of the entry (CR 405.2), recorded rather than re-found.
    pub entry_position: usize,
    pub expected_old: Box<StackEntry>,
    pub resulting: Box<StackEntry>,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved stack-entry edit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedStackEntryEditReplayInvariantError {
    #[error("stack-entry edit targets position {position}, but the stack holds {depth}")]
    PositionOutOfRange { position: usize, depth: usize },
    #[error("stack-entry edit targets {expected:?} at position {position}, found {found:?}")]
    EntryIdentityMismatch {
        position: usize,
        expected: ObjectId,
        found: ObjectId,
    },
    #[error("stack-entry edit expected a different pre-edit entry at position {0}")]
    ExpectedOldMismatch(usize),
}

/// One exact CR 603.3d removal of an uncommitted triggered ability.
///
/// The "push first, choose second" invariant puts a triggered ability on the
/// stack BEFORE its choices are gathered, so the entry is live while a
/// `WaitingFor` fills its slots. CR 603.3d: if no legal choices can be made for
/// it, "the ability is simply removed from the stack."
///
/// TWO OUTCOMES, both mutating, which is why `removed` is an `Option` rather
/// than a plain entry. `stack::pop_uncommitted_pending_trigger_entry` consumes
/// `pending_trigger_entry` UNCONDITIONALLY and only then decides whether to pop:
///
/// * guard holds — the cursor is consumed AND the entry leaves the stack with
///   both per-entry side tables.
/// * guard fails — the cursor is consumed and NOTHING else, because the cursor
///   outlived its entry (another path already removed it).
///
/// A command that modelled only the first would leave a replay of the second
/// holding `pending_trigger_entry == Some(id)` while the real execution cleared
/// it — a divergence needing no forged journal, only an honest replay.
///
/// The removed side-table VALUES are deliberately not recorded. Contrast
/// [`ResolvedStackEntryFinalizeCommand`], which records `expected_old_paid_facts`
/// because it INSTALLS a value and must verify the predecessor it overwrites.
/// This command only removes rows keyed on the recorded entry's own id — nothing
/// is installed and nothing is re-derived, so there is no invariant a recorded
/// value would pin, and carrying `Vec<GameEvent>` batches would widen every
/// journal entry for nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedUncommittedTriggerRemovalCommand {
    /// The cursor value consumed by the `.take()`. Always present, because the
    /// take is unconditional.
    pub consumed_entry_id: ObjectId,
    /// The entry actually removed, recorded verbatim so replay verifies the
    /// whole object rather than trusting the id. `None` when the guard declined
    /// to pop.
    pub removed: Option<Box<StackEntry>>,
    /// Stack depth AFTER the operation (CR 405.2).
    pub resulting_depth: usize,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved CR 603.3d removal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedUncommittedTriggerRemovalReplayInvariantError {
    #[error("uncommitted-trigger removal expected pending cursor {expected:?}, found {found:?}")]
    CursorMismatch {
        expected: ObjectId,
        found: Option<ObjectId>,
    },
    #[error("uncommitted-trigger removal targets depth {expected}, found {found}")]
    DepthMismatch { expected: usize, found: usize },
    #[error("uncommitted-trigger removal expected a different entry on top of the stack")]
    RemovedEntryMismatch,
    #[error(
        "uncommitted-trigger removal recorded no pop, but {0:?} is on top and would have been popped"
    )]
    UnexpectedRemovableEntry(ObjectId),
}

/// One exact CR 405.2 removal of a single object from the stack.
///
/// Recorded by `stack::remove_stack_entry_at`, the single authority behind every
/// one-entry stack removal: the CR 405.5 resolution pop, the drain loops
/// (batched resolution, inert no-op batches, CR 725.1b stack exile), the
/// CR 701.6a counter, and the CR 734.1 cast rollbacks.
///
/// PARAMETERIZED BY `index` RATHER THAN SPLIT INTO POP/REMOVE-AT SIBLINGS. A
/// top-of-stack pop is exactly the removal at `index == resulting_depth`, so a
/// separate pop command would be this one with a field the caller could derive.
/// Adding that sibling is what the enum's existing `StackPush` /
/// `StackEntryFinalize` / `UncommittedTriggerRemoval` cluster makes tempting and
/// is precisely the debt to avoid.
///
/// A drain of N entries records N of these rather than one bulk removal, so a
/// replay reproduces the removal ORDER and not merely the final depth.
///
/// NOT unified with [`ResolvedUncommittedTriggerRemovalCommand`], despite both
/// removing a stack entry. That axis would have to span CR 603.3d
/// trigger-construction and CR 405.5 resolution — different rule sections the
/// engine resolves separately — and the operand sets genuinely differ: the
/// CR 603.3d removal consumes a cursor and may legitimately remove NOTHING, an
/// outcome that has no analogue here. Unifying them would buy one enum variant
/// at the cost of an applier that checks preconditions belonging to whichever
/// family it was not handed.
///
/// The removed side-table VALUES are deliberately not recorded, for the same
/// reason the CR 603.3d removal omits them: this command installs nothing. It
/// drops rows keyed on the recorded entry's own id, so no recorded value would
/// pin an invariant, and carrying `Vec<GameEvent>` batches would widen every
/// journal entry on the hottest path in the engine for nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedStackRemovalCommand {
    /// The removed entry, recorded verbatim so replay verifies the whole object
    /// rather than trusting the id.
    pub entry: Box<StackEntry>,
    /// CR 405.2: the index the entry occupied. Recorded rather than re-found,
    /// because the production sites locate it by a `position`/`rposition` scan
    /// whose predicate can match a DIFFERENT entry on a stack that has since
    /// diverged.
    pub index: usize,
    /// Stack depth AFTER the removal (CR 405.2).
    pub resulting_depth: usize,
    pub cause: RulesExecutionNodeRef,
}

/// Typed failure while applying one already-resolved CR 405.2 stack removal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedStackRemovalReplayInvariantError {
    #[error("stack removal expected depth {expected} before removal, found {found}")]
    DepthMismatch { expected: usize, found: usize },
    #[error("stack removal targets index {index}, but the stack holds only {depth} entries")]
    IndexOutOfRange { index: usize, depth: usize },
    #[error("stack removal expected a different entry at the recorded index")]
    RemovedEntryMismatch,
}

/// Semantic command payload currently carried by a resolved-rules journal entry.
///
/// Each family applies through its owner's `apply_resolved_*`, routed by
/// [`crate::game::period_batch::apply_command`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ResolvedRulesCommand {
    ManaInsert(ResolvedManaInsertCommand),
    ManaSpend(ResolvedManaSpendCommand),
    PlayerEdit(ResolvedPlayerEditCommand),
    #[serde(alias = "ObjectStatus")]
    ObjectEdit(ResolvedObjectEditCommand),
    ObjectCounter(ResolvedObjectCounterCommand),
    ObjectTransform(ResolvedObjectTransformCommand),
    Attachment(ResolvedAttachmentCommand),
    DelayedTriggerInstall(Box<ResolvedDelayedTriggerCommand>),
    #[serde(alias = "ContinuousEffectInstall")]
    ContinuousEffect(Box<ResolvedContinuousEffectEdit>),
    CombatMembership(ResolvedCombatMembershipCommand),
    ControllerOverride(ResolvedControllerOverrideCommand),
    #[serde(alias = "EntryProvenance")]
    ObjectProvenance(ResolvedObjectProvenanceCommand),
    ObjectCease(ResolvedObjectCeaseCommand),
    PlayerLeave(ResolvedPlayerLeaveCommand),
    TokenCreation(Box<ResolvedTokenCreationCommand>),
    Information(ResolvedInformationCommand),
    PrivateLook(ResolvedPrivateLookCommand),
    FaceDownDisclosure(ResolvedFaceDownDisclosureCommand),
    LedgerEdit(ResolvedLedgerEditCommand),
    LibraryShuffle(ResolvedLibraryShuffleCommand),
    RandomDraw(ResolvedRandomDrawCommand),
    ZoneChange(Box<ResolvedZoneChangeCommand>),
    FrameTransition(Box<ResolvedFrameTransitionCommand>),
    PromptTransition(Arc<ResolvedPromptTransitionCommand>),
    TriggerCollection(ResolvedTriggerCollectionCommand),
    StackPush(Box<ResolvedStackPushCommand>),
    StackEntryFinalize(Box<ResolvedStackEntryFinalizeCommand>),
    UncommittedTriggerRemoval(Box<ResolvedUncommittedTriggerRemovalCommand>),
    StackRemoval(Box<ResolvedStackRemovalCommand>),
    StackEntryEdit(Box<ResolvedStackEntryEditCommand>),
    ZoneRecord(Box<ResolvedZoneRecordCommand>),
    ManaPoolEdit(ResolvedManaPoolEditCommand),
    CopyCreation(Box<ResolvedCopyCreationCommand>),
    LibraryArrangement(ResolvedLibraryArrangementCommand),
}

/// How long a journal entry is read after the action that recorded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalRetention {
    /// Read only inside the recording action or while the cast it belongs to is live: by the
    /// cast-scoped `entries_since` classifications a live `SpellCastReversal` anchors
    /// (CR 601.2 + CR 734.1), by the offer a cancelled cast returns to
    /// (`originating_cast_offer`), and by a take's repetition measurement and replay.
    Action,
    /// Read after the recording action: by a keyed journal index, by the load validator's
    /// cross-checks, by a reader at the action boundary, or by a restore migration.
    Turn,
}

impl ResolvedRulesCommand {
    /// The retention of this command, decided by every reader of its kind.
    pub fn retention(&self) -> JournalRetention {
        match self {
            // The load validator checks both against the produced and spent mana
            // records, which `has_produced_pip` and `latest_mana_producer_for_source` key.
            Self::ManaInsert(_) | Self::ManaSpend(_) => JournalRetention::Turn,
            // CR 603.7: `delayed_install_origins_sharing` keys these, and the delayed-trigger
            // provenance validator walks them.
            Self::DelayedTriggerInstall(_) => JournalRetention::Turn,
            // CR 800.4: a leave is kept with its node (see `ResolvedCommandJournalEntry::retention`).
            Self::PlayerLeave(_) => JournalRetention::Turn,
            // CR 701.20a: `remember_public_reveals` reads the controller reveals since the action's
            // start at the action boundary, after a shortcut's repetitions have committed.
            Self::Information(_) => JournalRetention::Turn,
            // CR 701.20e: private look disclosures create Undo boundaries and are read
            // by the boundary scan at action boundaries.
            Self::PrivateLook(_) => JournalRetention::Turn,
            // CR 708.9 / CR 702.37e / CR 702.168d / CR 701.40b / CR 701.58b / CR 702.106c:
            // transient face-down public disclosures close local Undo at the action boundary.
            Self::FaceDownDisclosure(_) => JournalRetention::Turn,
            Self::LedgerEdit(command) => command.edit.retention(),
            // CR 509.1a: `migrate_restored_entering_block_history` reads this turn's blocks.
            Self::CombatMembership(_) => JournalRetention::Turn,
            // Read as `JournalRetention::Action` says. A zone change a player's leave
            // caused (CR 800.4a) belongs to that leave's node and is kept with it.
            Self::PlayerEdit(_)
            | Self::ObjectEdit(_)
            | Self::ObjectCounter(_)
            | Self::ObjectTransform(_)
            | Self::Attachment(_)
            | Self::ContinuousEffect(_)
            | Self::ControllerOverride(_)
            | Self::ObjectProvenance(_)
            | Self::ObjectCease(_)
            | Self::TokenCreation(_)
            | Self::LibraryShuffle(_)
            | Self::RandomDraw(_)
            | Self::ZoneChange(_)
            | Self::FrameTransition(_)
            | Self::PromptTransition(_)
            | Self::TriggerCollection(_)
            | Self::StackPush(_)
            | Self::StackEntryFinalize(_)
            | Self::UncommittedTriggerRemoval(_)
            | Self::StackRemoval(_)
            | Self::StackEntryEdit(_)
            | Self::ZoneRecord(_)
            | Self::ManaPoolEdit(_)
            | Self::CopyCreation(_)
            | Self::LibraryArrangement(_) => JournalRetention::Action,
        }
    }
}

/// Typed failure while applying an already-resolved trigger/LKI collection command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedTriggerCollectionReplayInvariantError {
    #[error("trigger withdrawal positions are not strictly increasing or not one per element")]
    MalformedWithdrawal,
    #[error("trigger withdrawal precondition mismatch at queue position {position}")]
    WithdrawMismatch { position: usize },
    #[error("queued trigger rewrite precondition mismatch at queue index {index}")]
    RewriteMismatch { index: usize },
    #[error("linked-exile last known information precondition mismatch for {object:?}")]
    LinkedExileMismatch { object: ObjectId },
    #[error("instruction boundary mark {position} is past the zone ledger's length {ledger_len}")]
    MarkBeyondLedger { position: usize, ledger_len: usize },
    #[error("instruction boundary mark {position} is not past the last mark {last}")]
    MarkNotAfterLast { position: usize, last: usize },
    #[error("trigger hold from {from} is past a queue of {queued}")]
    HoldPastQueue { from: usize, queued: usize },
    #[error("trigger release with no held stage")]
    ReleaseWithoutHold,
}

/// Typed failure while applying an already-resolved frame transition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedFrameTransitionReplayInvariantError {
    #[error(transparent)]
    Stack(#[from] ResolutionStackError),
}

/// Typed failure while applying an already-resolved prompt transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedPromptTransitionReplayInvariantError {
    #[error("prompt transition precondition mismatch: the current prompt differs")]
    PromptMismatch,
    #[error("prompt answer precondition mismatch: the current prompt differs")]
    AnswerPromptMismatch,
    #[error("effect amounts precondition mismatch")]
    EffectAmountsMismatch,
    #[error("player actions this way precondition mismatch")]
    PlayerActionsThisWayMismatch,
    #[error("extra phase resume precondition mismatch")]
    ExtraPhaseResumeMismatch,
}

/// Typed failure while advancing the canonical ChaCha20 entropy high-water mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedRngReplayInvariantError {
    HighWaterRegression { current: u128, requested: u128 },
    StreamPositionRegression { current: u128, requested: u128 },
}

impl std::fmt::Display for ResolvedRngReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HighWaterRegression { current, requested } => write!(
                f,
                "resolved entropy command would regress high-water from {current} to {requested}"
            ),
            Self::StreamPositionRegression { current, requested } => write!(
                f,
                "resolved entropy command would rewind the ChaCha20 stream from {current} to {requested}"
            ),
        }
    }
}

impl std::error::Error for ResolvedRngReplayInvariantError {}

/// Typed failure while applying an already-resolved library shuffle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLibraryShuffleReplayInvariantError {
    UnknownPlayer(PlayerId),
    LibraryOrderPreconditionMismatch,
    RngWordPositionPreconditionMismatch {
        expected: u128,
        found: u128,
    },
    RngCursorPositionPreconditionMismatch {
        expected: u128,
        found: u128,
    },
    InvalidLibraryOrderReceipt,
    EntropyReceiptRegression {
        pre: u128,
        post: u128,
    },
    /// CR 701.24a: A Fisher-Yates shuffle of two or more cards always consumes
    /// at least one random draw, so a multi-card receipt whose entropy span is
    /// empty could not have come from a real shuffle. Accepting it would install
    /// a permutation while leaving the RNG cursor unadvanced, desynchronizing
    /// every later entropy-backed replay.
    MultiCardReceiptWithoutEntropy {
        cards: usize,
        position: u128,
    },
    TrivialReceiptWithEntropy {
        pre: u128,
        post: u128,
    },
    RngHighWater(ResolvedRngReplayInvariantError),
}

impl std::fmt::Display for ResolvedLibraryShuffleReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPlayer(player) => {
                write!(
                    f,
                    "resolved library shuffle cannot find player {}",
                    player.0
                )
            }
            Self::LibraryOrderPreconditionMismatch => {
                write!(
                    f,
                    "resolved library shuffle does not match its recorded predecessor order"
                )
            }
            Self::RngWordPositionPreconditionMismatch { expected, found } => write!(
                f,
                "resolved library shuffle expected RNG high-water {expected}, found {found}"
            ),
            Self::RngCursorPositionPreconditionMismatch { expected, found } => write!(
                f,
                "resolved library shuffle expected ChaCha20 position {expected}, found {found}"
            ),
            Self::InvalidLibraryOrderReceipt => {
                write!(
                    f,
                    "resolved library shuffle has an invalid ordered-card receipt"
                )
            }
            Self::EntropyReceiptRegression { pre, post } => write!(
                f,
                "resolved library shuffle regresses entropy from {pre} to {post}"
            ),
            Self::MultiCardReceiptWithoutEntropy { cards, position } => write!(
                f,
                "resolved library shuffle permutes {cards} cards without advancing entropy past {position}"
            ),
            Self::TrivialReceiptWithEntropy { pre, post } => write!(
                f,
                "resolved library shuffle advances entropy from {pre} to {post} with fewer than two shuffled cards"
            ),
            Self::RngHighWater(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ResolvedLibraryShuffleReplayInvariantError {}

impl From<ResolvedRngReplayInvariantError> for ResolvedLibraryShuffleReplayInvariantError {
    fn from(error: ResolvedRngReplayInvariantError) -> Self {
        Self::RngHighWater(error)
    }
}

/// Typed failure while applying an already-resolved coin flip or die roll.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolvedRandomDrawReplayInvariantError {
    #[error("resolved random draw regresses entropy from {pre} to {post}")]
    EntropyReceiptRegression { pre: u128, post: u128 },
    #[error("resolved random draw consumes no entropy at {position}")]
    EmptyEntropySpan { position: u128 },
    #[error("resolved die roll natural {natural} is outside 1..={sides}")]
    DieResultOutOfRange { sides: u8, natural: u8 },
    #[error("resolved random draw expected ChaCha20 position {expected}, found {found}")]
    RngCursorPositionPreconditionMismatch { expected: u128, found: u128 },
    #[error(transparent)]
    Rng(#[from] ResolvedRngReplayInvariantError),
}

/// Typed failure while applying an already-resolved mana command to a replay state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedManaReplayInvariantError {
    UnknownPlayer(PlayerId),
    UnstampedManaPip,
    DuplicateManaPip(ManaPipId),
    ManaPipIdOverflow(ManaPipId),
    DuplicateSpentManaPip(ManaPipId),
    MissingExactManaUnit(ManaPipId),
    MismatchedExactManaUnit(ManaPipId),
}

impl std::fmt::Display for ResolvedManaReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPlayer(player) => write!(f, "unknown mana-command player {}", player.0),
            Self::UnstampedManaPip => write!(f, "resolved mana command has an unstamped pip"),
            Self::DuplicateManaPip(pip) => {
                write!(f, "resolved mana command would duplicate pip {}", pip.0)
            }
            Self::ManaPipIdOverflow(pip) => {
                write!(f, "resolved mana command cannot advance past pip {}", pip.0)
            }
            Self::DuplicateSpentManaPip(pip) => {
                write!(f, "resolved mana spend repeats pip {}", pip.0)
            }
            Self::MissingExactManaUnit(pip) => {
                write!(f, "resolved mana spend cannot find pip {}", pip.0)
            }
            Self::MismatchedExactManaUnit(pip) => {
                write!(f, "resolved mana spend found mismatched pip {}", pip.0)
            }
        }
    }
}

impl std::error::Error for ResolvedManaReplayInvariantError {}

/// Typed failure while applying an already-resolved player-resource command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedPlayerEditReplayInvariantError {
    UnknownPlayer(PlayerId),
    ZeroDelta,
    ResourceUnderflow,
    ResourceOverflow,
    SpeedPreconditionMismatch {
        expected: Option<u8>,
        found: Option<u8>,
    },
}

impl std::fmt::Display for ResolvedPlayerEditReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPlayer(player) => write!(f, "unknown player-command player {}", player.0),
            Self::ZeroDelta => write!(f, "resolved player command has a zero delta"),
            Self::ResourceUnderflow => {
                write!(f, "resolved player command would underflow a resource")
            }
            Self::ResourceOverflow => {
                write!(f, "resolved player command would overflow a resource")
            }
            Self::SpeedPreconditionMismatch { expected, found } => write!(
                f,
                "resolved speed command expected {expected:?}, found {found:?}"
            ),
        }
    }
}

impl std::error::Error for ResolvedPlayerEditReplayInvariantError {}

/// Typed failure while applying an already-resolved object-edit command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedObjectEditReplayInvariantError {
    UnknownObject(super::identifiers::ObjectId),
    MissingObject(ObjectIncarnationRef),
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    StatusPreconditionMismatch {
        status: ResolvedObjectStatus,
        expected: bool,
        found: bool,
    },
    MarkedDamagePreconditionMismatch {
        expected: u32,
        found: u32,
    },
}

impl std::fmt::Display for ResolvedObjectEditReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownObject(object) => {
                write!(
                    f,
                    "resolved object-edit command cannot find object {}",
                    object.0
                )
            }
            Self::MissingObject(object) => {
                write!(f, "resolved object-edit command cannot find {object:?}")
            }
            Self::StaleObject { expected, found } => write!(
                f,
                "resolved object-edit command expected {expected:?}, found {found:?}"
            ),
            Self::StatusPreconditionMismatch {
                status,
                expected,
                found,
            } => write!(
                f,
                "resolved {status:?} command expected status {expected}, found {found}"
            ),
            Self::MarkedDamagePreconditionMismatch { expected, found } => write!(
                f,
                "resolved marked-damage command expected {expected} damage, found {found}"
            ),
        }
    }
}

impl std::error::Error for ResolvedObjectEditReplayInvariantError {}

/// Typed failure while applying an already-resolved object-counter command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedObjectCounterReplayInvariantError {
    MissingObject(ObjectIncarnationRef),
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    ZeroCount,
    CounterPreconditionMismatch {
        counter_type: CounterType,
        expected: u32,
        found: u32,
    },
    CounterOverflow {
        counter_type: CounterType,
        previous: u32,
        added: u32,
    },
}

impl std::fmt::Display for ResolvedObjectCounterReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingObject(object) => {
                write!(f, "resolved counter command cannot find {object:?}")
            }
            Self::StaleObject { expected, found } => write!(
                f,
                "resolved counter command expected {expected:?}, found {found:?}"
            ),
            Self::ZeroCount => write!(f, "resolved counter command has a zero count"),
            Self::CounterPreconditionMismatch {
                counter_type,
                expected,
                found,
            } => write!(
                f,
                "resolved {counter_type:?} counter command expected {expected}, found {found}"
            ),
            Self::CounterOverflow {
                counter_type,
                previous,
                added,
            } => write!(
                f,
                "resolved {counter_type:?} counter command overflows {previous} + {added}"
            ),
        }
    }
}

impl std::error::Error for ResolvedObjectCounterReplayInvariantError {}

/// Typed failure while applying an exact revealed-information command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedInformationReplayInvariantError {
    EmptyOccurrences,
    DuplicateOccurrence(ObjectIncarnationRef),
    MissingObject(ObjectIncarnationRef),
    StaleObject {
        expected: ObjectIncarnationRef,
        found: ObjectIncarnationRef,
    },
    RevealAlreadyActive(ObjectIncarnationRef),
    HideWithoutActiveReveal(ObjectIncarnationRef),
    InvalidAudienceLifetime {
        audience: ResolvedInformationAudience,
        lifetime: ResolvedInformationLifetime,
    },
}

impl std::fmt::Display for ResolvedInformationReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyOccurrences => write!(f, "resolved information command has no occurrences"),
            Self::DuplicateOccurrence(occurrence) => {
                write!(f, "resolved information command repeats {occurrence:?}")
            }
            Self::MissingObject(occurrence) => {
                write!(f, "resolved information command cannot find {occurrence:?}")
            }
            Self::StaleObject { expected, found } => write!(
                f,
                "resolved information command expected {expected:?}, found {found:?}"
            ),
            Self::RevealAlreadyActive(occurrence) => {
                write!(
                    f,
                    "resolved information command reveals active {occurrence:?}"
                )
            }
            Self::HideWithoutActiveReveal(occurrence) => {
                write!(
                    f,
                    "resolved information command hides inactive {occurrence:?}"
                )
            }
            Self::InvalidAudienceLifetime { audience, lifetime } => write!(
                f,
                "resolved information command has incompatible {audience:?} and {lifetime:?}"
            ),
        }
    }
}

impl std::error::Error for ResolvedInformationReplayInvariantError {}

/// Typed failure while applying an already-resolved per-event ledger command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLedgerEditReplayInvariantError {
    UnknownPlayer(PlayerId),
    SpellCastPreconditionMismatch,
    CompletedCyclePreconditionMismatch,
    AbilityActivationPreconditionMismatch,
    CrimeCommittedPreconditionMismatch,
    CardsDrawnPreconditionMismatch,
    DrawnObjectMismatch {
        expected: ObjectIncarnationRef,
        found: Option<ObjectIncarnationRef>,
    },
    DrawnObjectStillInLibrary(ObjectIncarnationRef),
    TriggerAlreadyRecorded,
    TriggerCountPreconditionMismatch {
        expected: u32,
        found: u32,
    },
    PermissionAlreadyConsumed(ResolvedOncePerTurnPermission),
    CounterOverflow,
    CounterUnderflow,
    LoopDecisionTallyMismatch {
        counter: ResolvedLoopDecisionCounter,
        expected: u64,
        found: u64,
    },
    TurnTallyMismatch {
        tally: ResolvedTurnTally,
        expected: u32,
        found: u32,
    },
    AppendLengthMismatch {
        expected: u32,
        found: u32,
    },
    CreatureAlreadyFought(ObjectIncarnationRef),
    CommanderReturnNotDeclinable(ObjectIncarnationRef),
    TrackedSetRowMismatch(TrackedSetId),
    DecisionTemplatePreconditionMismatch,
    CoinFlipperAlreadyRecorded(PlayerId),
    ResolutionCoinFlipMismatch {
        expected: Option<ResolutionCoinFlip>,
        found: Option<ResolutionCoinFlip>,
    },
}

impl std::fmt::Display for ResolvedLedgerEditReplayInvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPlayer(player) => write!(f, "unknown ledger-command player {}", player.0),
            Self::SpellCastPreconditionMismatch => {
                write!(
                    f,
                    "resolved spell-cast command does not match its ledger prefix"
                )
            }
            Self::CompletedCyclePreconditionMismatch => write!(
                f,
                "resolved completed-cycle command has invalid facts or does not match its ledger prefix"
            ),
            Self::AbilityActivationPreconditionMismatch => write!(
                f,
                "resolved activated-ability command does not match its ledger prefix"
            ),
            Self::CrimeCommittedPreconditionMismatch => {
                write!(f, "resolved crime command does not match its ledger prefix")
            }
            Self::CardsDrawnPreconditionMismatch => write!(
                f,
                "resolved draw-bookkeeping command does not match its ledger prefix"
            ),
            Self::DrawnObjectMismatch { expected, found } => write!(
                f,
                "resolved drawn-object occurrence mismatch: expected {expected:?}, found {found:?}"
            ),
            Self::DrawnObjectStillInLibrary(object) => write!(
                f,
                "resolved drawn-object occurrence remained in its library: {object:?}"
            ),
            Self::TriggerAlreadyRecorded => {
                write!(
                    f,
                    "resolved trigger command repeats an existing once-only fact"
                )
            }
            Self::TriggerCountPreconditionMismatch { expected, found } => write!(
                f,
                "resolved trigger command expected count {expected}, found {found}"
            ),
            Self::PermissionAlreadyConsumed(permission) => {
                write!(f, "resolved {permission:?} permission was already consumed")
            }
            Self::CounterOverflow => write!(f, "resolved ledger command overflows a counter"),
            Self::CounterUnderflow => write!(f, "resolved ledger command underflows a counter"),
            Self::LoopDecisionTallyMismatch {
                counter,
                expected,
                found,
            } => write!(
                f,
                "resolved loop-decision tally {counter:?} expected {expected}, found {found}"
            ),
            Self::TurnTallyMismatch {
                tally,
                expected,
                found,
            } => write!(
                f,
                "resolved turn tally {tally:?} expected {expected}, found {found}"
            ),
            Self::AppendLengthMismatch { expected, found } => write!(
                f,
                "resolved ledger append expected history length {expected}, found {found}"
            ),
            Self::CreatureAlreadyFought(fighter) => {
                write!(f, "resolved fight repeats a recorded fighter: {fighter:?}")
            }
            Self::CommanderReturnNotDeclinable(commander) => write!(
                f,
                "resolved decline names a commander not awaiting a return: {commander:?}"
            ),
            Self::TrackedSetRowMismatch(set) => write!(
                f,
                "resolved tracked-set rewrite does not match set {}'s row",
                set.0
            ),
            Self::DecisionTemplatePreconditionMismatch => {
                f.write_str("resolved decision-template edit does not match its slot")
            }
            Self::CoinFlipperAlreadyRecorded(player) => write!(
                f,
                "resolved coin-flip set repeats a recorded flipper {}",
                player.0
            ),
            Self::ResolutionCoinFlipMismatch { expected, found } => write!(
                f,
                "resolved coin-flip result expected {expected:?}, found {found:?}"
            ),
        }
    }
}

impl std::error::Error for ResolvedLedgerEditReplayInvariantError {}

/// Semantic category of a resolved rules-execution node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RulesExecutionNodeKind {
    Proposal,
    ActivatedMana {
        source: ObjectIncarnationRef,
    },
    TriggeredMana {
        source: ObjectIncarnationRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<TriggerDefinitionRef>,
    },
    Payment {
        payer: PlayerId,
        recipient: ManaPaymentRecipient,
    },
    PlayerLeave,
}

/// Metadata shared by every resolved rules-execution node.
///
/// bundle_parent lets a triggered mana ability remain selectable with its
/// causing activation while retaining its own distinct causal node.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(feature = "test-support"), derive(Clone))]
pub struct SettlementNode {
    pub ordinal: SettlementNodeOrdinal,
    pub identity: RulesExecutionNodeRef,
    pub kind: RulesExecutionNodeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caused_by: Option<RulesExecutionNodeRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<RulesExecutionNodeRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_parent: Option<RulesExecutionNodeRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub produced_pips: Vec<ManaPipId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spent_pips: Vec<ManaPipId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub journal_ordinals: Vec<ResolvedCommandOrdinal>,
}

#[cfg(feature = "test-support")]
impl Clone for SettlementNode {
    fn clone(&self) -> Self {
        crate::game::perf_counters::record_history_entry_copied(self);
        let Self {
            ordinal,
            identity,
            kind,
            caused_by,
            depends_on,
            bundle_parent,
            produced_pips,
            spent_pips,
            journal_ordinals,
        } = self;
        Self {
            ordinal: *ordinal,
            identity: *identity,
            kind: kind.clone(),
            caused_by: *caused_by,
            depends_on: depends_on.clone(),
            bundle_parent: *bundle_parent,
            produced_pips: produced_pips.clone(),
            spent_pips: spent_pips.clone(),
            journal_ordinals: journal_ordinals.clone(),
        }
    }
}

/// One command slot assigned to a journal node.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(not(feature = "test-support"), derive(Clone))]
pub struct ResolvedCommandJournalEntry {
    pub ordinal: ResolvedCommandOrdinal,
    pub node: RulesExecutionNodeRef,
    /// P1 node slots intentionally have no semantic payload. P2 commands append
    /// their own globally ordered entry while preserving those original slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<ResolvedRulesCommand>,
}

#[cfg(feature = "test-support")]
impl Clone for ResolvedCommandJournalEntry {
    fn clone(&self) -> Self {
        crate::game::perf_counters::record_history_entry_copied(self);
        let Self {
            ordinal,
            node,
            command,
        } = self;
        Self {
            ordinal: *ordinal,
            node: *node,
            command: command.clone(),
        }
    }
}

impl ResolvedCommandJournalEntry {
    /// The retention of this entry. A node's opening slot is kept for as long as the node,
    /// and CR 800.4a: every command of a player's leave is kept, so the sweep stays one causal
    /// unit and `records_player_leave_move` still finds its zone changes.
    pub fn retention(&self) -> JournalRetention {
        match (&self.command, self.node) {
            (None, _) | (Some(_), RulesExecutionNodeRef::PlayerLeave(_)) => JournalRetention::Turn,
            (
                Some(command),
                RulesExecutionNodeRef::Proposal(_)
                | RulesExecutionNodeRef::ActivatedMana(_)
                | RulesExecutionNodeRef::TriggeredMana(_)
                | RulesExecutionNodeRef::Payment(_),
            ) => command.retention(),
        }
    }
}

/// Exact stamped mana created by one node.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(not(feature = "test-support"), derive(Clone))]
pub struct ProducedManaUnit {
    pub unit: ManaUnit,
    pub producer: RulesExecutionNodeRef,
}

#[cfg(feature = "test-support")]
impl Clone for ProducedManaUnit {
    fn clone(&self) -> Self {
        crate::game::perf_counters::record_history_entry_copied(self);
        let Self { unit, producer } = self;
        Self {
            unit: unit.clone(),
            producer: *producer,
        }
    }
}

impl PartialEq for ProducedManaUnit {
    fn eq(&self, other: &Self) -> bool {
        self.unit.pip_id == other.unit.pip_id
            && self.unit == other.unit
            && self.producer == other.producer
    }
}

impl Eq for ProducedManaUnit {}

/// Exact mana unit consumed for one cost component, in consumption order.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(not(feature = "test-support"), derive(Clone))]
pub struct SpentManaUnit {
    pub unit: ManaUnit,
    pub producer: RulesExecutionNodeRef,
    pub payment: RulesExecutionNodeRef,
    pub recipient: ManaPaymentRecipient,
}

#[cfg(feature = "test-support")]
impl Clone for SpentManaUnit {
    fn clone(&self) -> Self {
        crate::game::perf_counters::record_history_entry_copied(self);
        let Self {
            unit,
            producer,
            payment,
            recipient,
        } = self;
        Self {
            unit: unit.clone(),
            producer: *producer,
            payment: *payment,
            recipient: recipient.clone(),
        }
    }
}

impl PartialEq for SpentManaUnit {
    fn eq(&self, other: &Self) -> bool {
        self.unit.pip_id == other.unit.pip_id
            && self.unit == other.unit
            && self.producer == other.producer
            && self.payment == other.payment
            && self.recipient == other.recipient
    }
}

impl Eq for SpentManaUnit {}

/// Ordinals a persisted journal must still have free in each allocator for restore to admit it.
///
/// An admission policy, not a rules bound: restore repairs and play both allocate further
/// ordinals, so a journal this close to a limit was not written by play and is treated as
/// exhausted.
pub const RESTORE_ORDINAL_RESERVE: u64 = 1 << 32;

/// Checked allocation and authority-validation failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedRulesJournalError {
    CommandOrdinalOverflow,
    SettlementNodeOrdinalOverflow,
    UnstampedManaPip,
    DuplicateProducedPip(ManaPipId),
    UnknownProducedPip(ManaPipId),
    DuplicateSpentPip(ManaPipId),
    UnknownNode(RulesExecutionNodeRef),
    InvalidSerializedAuthority(String),
    CursorBackwards,
}

impl std::fmt::Display for ResolvedRulesJournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CommandOrdinalOverflow => write!(f, "resolved-command ordinal overflow"),
            Self::SettlementNodeOrdinalOverflow => write!(f, "settlement-node ordinal overflow"),
            Self::UnstampedManaPip => write!(f, "mana provenance requires a stamped pip id"),
            Self::DuplicateProducedPip(pip) => write!(f, "duplicate produced pip {}", pip.0),
            Self::UnknownProducedPip(pip) => write!(f, "spent pip {} has no producer", pip.0),
            Self::DuplicateSpentPip(pip) => write!(f, "pip {} was spent more than once", pip.0),
            Self::UnknownNode(node) => write!(f, "journal references unknown node {node:?}"),
            Self::InvalidSerializedAuthority(reason) => {
                write!(f, "invalid resolved-rules journal: {reason}")
            }
            Self::CursorBackwards => write!(f, "journal cursor moved backwards"),
        }
    }
}

impl std::error::Error for ResolvedRulesJournalError {}

/// Persistent resolved rules journal.
#[derive(Debug, Clone, Default)]
pub struct ResolvedRulesJournal {
    next_command_ordinal: u64,
    next_settlement_node_ordinal: u64,
    entries: im::Vector<Arc<ResolvedCommandJournalEntry>>,
    nodes: im::Vector<SettlementNode>,
    produced_mana: im::Vector<ProducedManaUnit>,
    spent_mana: im::Vector<SpentManaUnit>,
    /// The command ordinal at each layer settlement the performed path ran between commands.
    settles: im::Vector<ResolvedCommandOrdinal>,
    index: JournalIndex,
}

// An entry's `==` is reflexive, so an entry shared by pointer is equal without a walk; the entry
// type is not `Eq`, so neither `Arc` nor `im::Vector` takes that shortcut.
impl PartialEq for ResolvedRulesJournal {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            next_command_ordinal,
            next_settlement_node_ordinal,
            entries,
            nodes,
            produced_mana,
            spent_mana,
            settles,
            index,
        } = self;
        *next_command_ordinal == other.next_command_ordinal
            && *next_settlement_node_ordinal == other.next_settlement_node_ordinal
            && entries.len() == other.entries.len()
            && entries
                .iter()
                .zip(&other.entries)
                .all(|(entry, other)| Arc::ptr_eq(entry, other) || entry == other)
            && *nodes == other.nodes
            && *produced_mana == other.produced_mana
            && *spent_mana == other.spent_mana
            && *settles == other.settles
            && *index == other.index
    }
}

/// Where each keyed record sits in the journal's vectors. A function of those vectors, kept by the
/// journal's own appenders and rebuilt on load; never serialized.
#[derive(Debug, Clone, PartialEq, Default)]
struct JournalIndex {
    nodes: im::HashMap<RulesExecutionNodeRef, usize>,
    produced: im::HashMap<ManaPipId, usize>,
    spent: im::HashMap<ManaPipId, usize>,
    latest_producer: im::HashMap<ObjectId, usize>,
    delayed_by_token: im::HashMap<DelayedTriggerToken, im::Vector<usize>>,
    delayed_by_instance: im::HashMap<DelayedTriggerInstanceId, im::Vector<usize>>,
    player_leave_moves: im::HashSet<PlayerLeaveMove>,
}

/// CR 800.4a: a zone change caused by a player leaving the game. A log event carries no
/// incarnation, so the turn zone-change index tells repeated identical moves apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlayerLeaveMove {
    pub object_id: ObjectId,
    pub from: Zone,
    pub to: Zone,
    pub turn_zone_change_index: usize,
}

impl JournalIndex {
    fn record_entry(&mut self, position: usize, entry: &ResolvedCommandJournalEntry) {
        self.record_delayed_install(position, entry);
        if let Some(ResolvedRulesCommand::ZoneChange(command)) = &entry.command {
            if matches!(command.cause, RulesExecutionNodeRef::PlayerLeave(_)) {
                self.player_leave_moves.insert(PlayerLeaveMove {
                    object_id: command.object.object_id,
                    from: command.from,
                    to: command.to,
                    turn_zone_change_index: command.turn_zone_change_index,
                });
            }
        }
    }

    /// Forgets the delayed-install positions at and after `start`, which `entries` held.
    fn forget_delayed_installs_from(
        &mut self,
        start: usize,
        entries: &im::Vector<Arc<ResolvedCommandJournalEntry>>,
    ) {
        for origin in entries
            .iter()
            .filter_map(|entry| delayed_install_origin(entry))
        {
            forget_positions_from(&mut self.delayed_by_token, origin.token, start);
            forget_positions_from(&mut self.delayed_by_instance, origin.instance, start);
        }
    }

    fn record_delayed_install(&mut self, position: usize, entry: &ResolvedCommandJournalEntry) {
        if let Some(origin) = delayed_install_origin(entry) {
            self.delayed_by_token
                .entry(origin.token)
                .or_default()
                .push_back(position);
            self.delayed_by_instance
                .entry(origin.instance)
                .or_default()
                .push_back(position);
        }
    }
}

/// Drops `key`'s positions at and after `start`, and the key once it has none, so the index
/// stays the one `rebuild_index` derives.
fn forget_positions_from<K: std::hash::Hash + Eq + Clone>(
    map: &mut im::HashMap<K, im::Vector<usize>>,
    key: K,
    start: usize,
) {
    let Some(positions) = map.get_mut(&key) else {
        return;
    };
    while positions.back().is_some_and(|&position| position >= start) {
        positions.pop_back();
    }
    if positions.is_empty() {
        map.remove(&key);
    }
}

/// CR 603.7: the origin of the delayed-trigger install an entry records, if it records one.
fn delayed_install_origin(entry: &ResolvedCommandJournalEntry) -> Option<DelayedTriggerOrigin> {
    match &entry.command {
        Some(ResolvedRulesCommand::DelayedTriggerInstall(command)) => {
            command.trigger.provenance.origin()
        }
        _ => None,
    }
}

/// Counts one keyed journal read, and the record it found if any.
#[cfg(feature = "test-support")]
fn meter_keyed_read(found: bool) {
    perf_counters::record_journal_keyed_read();
    if found {
        perf_counters::record_journal_record_examined();
    }
}

#[derive(Serialize, Deserialize)]
struct ResolvedRulesJournalWire {
    next_command_ordinal: u64,
    next_settlement_node_ordinal: u64,
    #[serde(default)]
    entries: im::Vector<Arc<ResolvedCommandJournalEntry>>,
    #[serde(default)]
    nodes: im::Vector<SettlementNode>,
    #[serde(default)]
    produced_mana: im::Vector<ProducedManaUnit>,
    #[serde(default)]
    spent_mana: im::Vector<SpentManaUnit>,
    #[serde(default, skip_serializing_if = "im::Vector::is_empty")]
    settles: im::Vector<ResolvedCommandOrdinal>,
}

impl Serialize for ResolvedRulesJournal {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        ResolvedRulesJournalWire {
            next_command_ordinal: self.next_command_ordinal,
            next_settlement_node_ordinal: self.next_settlement_node_ordinal,
            entries: self.entries.clone(),
            nodes: self.nodes.clone(),
            produced_mana: self.produced_mana.clone(),
            spent_mana: self.spent_mana.clone(),
            settles: self.settles.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ResolvedRulesJournal {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = ResolvedRulesJournalWire::deserialize(deserializer)?;
        let mut journal = Self {
            next_command_ordinal: wire.next_command_ordinal,
            next_settlement_node_ordinal: wire.next_settlement_node_ordinal,
            entries: wire.entries,
            nodes: wire.nodes,
            produced_mana: wire.produced_mana,
            spent_mana: wire.spent_mana,
            settles: wire.settles,
            index: JournalIndex::default(),
        };
        journal.rebuild_index();
        journal
            .validate_serialized_authority()
            .map_err(serde::de::Error::custom)?;
        Ok(journal)
    }
}

impl ResolvedRulesJournal {
    /// CR 601.2 + CR 734.1: keeps, in a serialized journal, only the records below its
    /// allocators, so a rewound cast drops what was recorded after the point it returns to.
    pub(crate) fn retain_allocated_serialized(
        value: &mut serde_json::Value,
    ) -> Result<(), serde_json::Error> {
        let mut wire = ResolvedRulesJournalWire::deserialize(value.take())?;
        let next = ResolvedCommandOrdinal(wire.next_command_ordinal);
        let next_node = SettlementNodeOrdinal(wire.next_settlement_node_ordinal);
        wire.entries.retain(|entry| entry.ordinal < next);
        wire.nodes.retain(|node| node.ordinal < next_node);
        for node in wire.nodes.iter_mut() {
            node.journal_ordinals.retain(|ordinal| *ordinal < next);
        }
        wire.settles.retain(|settle| *settle <= next);
        *value = serde_json::to_value(wire)?;
        Ok(())
    }

    /// True when `other` holds every serialized part of this journal in the
    /// same storage. An empty vector holds no storage to compare and
    /// serializes identically.
    pub(crate) fn shares_storage_with(&self, other: &Self) -> bool {
        fn same<A: Clone>(this: &im::Vector<A>, other: &im::Vector<A>) -> bool {
            this.ptr_eq(other) || (this.is_empty() && other.is_empty())
        }
        self.next_command_ordinal == other.next_command_ordinal
            && self.next_settlement_node_ordinal == other.next_settlement_node_ordinal
            // An inline `im::Vector` is never `ptr_eq` to a copy, so the entries are compared by
            // pointer.
            && self.entries.len() == other.entries.len()
            && (same(&self.entries, &other.entries)
                || self
                    .entries
                    .iter()
                    .zip(&other.entries)
                    .all(|(entry, other)| Arc::ptr_eq(entry, other)))
            && same(&self.nodes, &other.nodes)
            && same(&self.produced_mana, &other.produced_mana)
            && same(&self.spent_mana, &other.spent_mana)
            && same(&self.settles, &other.settles)
    }

    pub fn entries(&self) -> &im::Vector<Arc<ResolvedCommandJournalEntry>> {
        &self.entries
    }

    pub fn nodes(&self) -> &im::Vector<SettlementNode> {
        &self.nodes
    }

    pub fn produced_mana(&self) -> &im::Vector<ProducedManaUnit> {
        &self.produced_mana
    }

    pub fn spent_mana(&self) -> &im::Vector<SpentManaUnit> {
        &self.spent_mana
    }

    pub fn settles(&self) -> &im::Vector<ResolvedCommandOrdinal> {
        &self.settles
    }

    /// CR 613.1: records that derived characteristics were settled before the next command.
    pub fn record_settle(&mut self) {
        let next = self.next_command_ordinal();
        if self.settles.last() != Some(&next) {
            self.settles.push_back(next);
        }
    }

    /// The entries from `start` on; empty when `start` is past the end, as it is once a turn
    /// boundary has truncated the journal under a caller's earlier length.
    pub fn entries_since(&self, start: usize) -> im::Vector<Arc<ResolvedCommandJournalEntry>> {
        self.entries.skip(start.min(self.entries.len()))
    }

    /// CR 800.4a: whether this turn's journal records `key` as caused by a player leaving.
    pub fn records_player_leave_move(&self, key: &PlayerLeaveMove) -> bool {
        self.index.player_leave_moves.contains(key)
    }

    pub fn has_produced_pip(&self, pip: ManaPipId) -> bool {
        let found = self.index.produced.contains_key(&pip);
        #[cfg(feature = "test-support")]
        meter_keyed_read(found);
        found
    }

    pub fn latest_mana_producer_for_source(
        &self,
        source_id: ObjectId,
    ) -> Option<RulesExecutionNodeRef> {
        let producer = self
            .index
            .latest_producer
            .get(&source_id)
            .map(|&position| self.produced_mana[position].producer);
        #[cfg(feature = "test-support")]
        meter_keyed_read(producer.is_some());
        producer
    }

    pub fn contains_node(&self, node: RulesExecutionNodeRef) -> bool {
        self.node_index(node).is_ok()
    }

    /// CR 603.7: the origins of the recorded delayed-trigger installs sharing `token` or
    /// `instance`, in journal order.
    pub(crate) fn delayed_install_origins_sharing(
        &self,
        token: DelayedTriggerToken,
        instance: DelayedTriggerInstanceId,
    ) -> Vec<DelayedTriggerOrigin> {
        let mut positions: Vec<usize> = self
            .index
            .delayed_by_token
            .get(&token)
            .into_iter()
            .chain(self.index.delayed_by_instance.get(&instance))
            .flatten()
            .copied()
            .collect();
        positions.sort_unstable();
        positions.dedup();
        #[cfg(feature = "test-support")]
        {
            perf_counters::record_journal_keyed_read();
            for _ in &positions {
                perf_counters::record_journal_record_examined();
            }
        }
        positions
            .into_iter()
            .filter_map(|position| delayed_install_origin(&self.entries[position]))
            .collect()
    }

    pub fn next_command_ordinal(&self) -> ResolvedCommandOrdinal {
        ResolvedCommandOrdinal(self.next_command_ordinal)
    }

    pub fn next_settlement_node_ordinal(&self) -> SettlementNodeOrdinal {
        SettlementNodeOrdinal(self.next_settlement_node_ordinal)
    }

    /// Moves the command and node cursors forward to `command` and `node`, leaving the ordinals
    /// they pass unused; refuses a move backwards.
    pub fn advance_cursors(
        &mut self,
        command: ResolvedCommandOrdinal,
        node: SettlementNodeOrdinal,
    ) -> Result<(), ResolvedRulesJournalError> {
        if command.0 < self.next_command_ordinal || node.0 < self.next_settlement_node_ordinal {
            return Err(ResolvedRulesJournalError::CursorBackwards);
        }
        self.next_command_ordinal = command.0;
        self.next_settlement_node_ordinal = node.0;
        Ok(())
    }

    /// Opens a proposal node for legacy production outside a specific scope.
    pub fn begin_proposal(&mut self) -> Result<RulesExecutionNodeRef, ResolvedRulesJournalError> {
        self.ensure_command_capacity()?;
        self.ensure_node_capacity()?;
        let command = self.allocate_command();
        let ordinal = self.allocate_node();
        let identity = RulesExecutionNodeRef::Proposal(command);
        self.entries
            .push_back(Arc::new(ResolvedCommandJournalEntry {
                ordinal: command,
                node: identity,
                command: None,
            }));
        self.push_node(SettlementNode {
            ordinal,
            identity,
            kind: RulesExecutionNodeKind::Proposal,
            caused_by: None,
            depends_on: Vec::new(),
            bundle_parent: None,
            produced_pips: Vec::new(),
            spent_pips: Vec::new(),
            journal_ordinals: vec![command],
        });
        Ok(identity)
    }

    /// CR 800.4: Begin the distinct execution node for one player leaving the
    /// game.
    ///
    /// A leave is not a proposal: every mutation the CR 800.4 sweep performs —
    /// the owned-object exiles, the control-effect reversions, the stack
    /// removals — is caused by the leave itself, not by whatever rules work
    /// happened to be in flight when the state-based action fired. Giving the
    /// leave its own node keeps those commands attributed to it, so a replay can
    /// identify the sweep as one causal unit.
    pub fn begin_player_leave(
        &mut self,
    ) -> Result<RulesExecutionNodeRef, ResolvedRulesJournalError> {
        self.ensure_command_capacity()?;
        self.ensure_node_capacity()?;
        let command = self.allocate_command();
        let ordinal = self.allocate_node();
        let identity = RulesExecutionNodeRef::PlayerLeave(command);
        self.entries
            .push_back(Arc::new(ResolvedCommandJournalEntry {
                ordinal: command,
                node: identity,
                command: None,
            }));
        self.push_node(SettlementNode {
            ordinal,
            identity,
            kind: RulesExecutionNodeKind::PlayerLeave,
            caused_by: None,
            depends_on: Vec::new(),
            bundle_parent: None,
            produced_pips: Vec::new(),
            spent_pips: Vec::new(),
            journal_ordinals: vec![command],
        });
        Ok(identity)
    }

    pub fn begin_activated_mana(
        &mut self,
        source: ObjectIncarnationRef,
        caused_by: Option<RulesExecutionNodeRef>,
    ) -> Result<RulesExecutionNodeRef, ResolvedRulesJournalError> {
        self.begin_settlement(
            RulesExecutionNodeRef::ActivatedMana,
            RulesExecutionNodeKind::ActivatedMana { source },
            caused_by,
            None,
        )
    }

    pub fn begin_triggered_mana(
        &mut self,
        source: ObjectIncarnationRef,
        trigger: Option<TriggerDefinitionRef>,
        caused_by: Option<RulesExecutionNodeRef>,
    ) -> Result<RulesExecutionNodeRef, ResolvedRulesJournalError> {
        let bundle_parent = caused_by
            .map(|cause| self.bundle_owner(cause))
            .transpose()?
            .flatten();
        self.begin_settlement(
            RulesExecutionNodeRef::TriggeredMana,
            RulesExecutionNodeKind::TriggeredMana { source, trigger },
            caused_by,
            bundle_parent,
        )
    }

    pub fn record_produced_mana(
        &mut self,
        producer: RulesExecutionNodeRef,
        unit: ManaUnit,
    ) -> Result<(), ResolvedRulesJournalError> {
        Self::require_stamped(unit.pip_id)?;
        let node_index = self.node_index(producer)?;
        if self.has_produced_pip(unit.pip_id) {
            return Err(ResolvedRulesJournalError::DuplicateProducedPip(unit.pip_id));
        }
        self.nodes[node_index].produced_pips.push(unit.pip_id);
        let position = self.produced_mana.len();
        self.index.produced.insert(unit.pip_id, position);
        self.index.latest_producer.insert(unit.source_id, position);
        self.produced_mana
            .push_back(ProducedManaUnit { unit, producer });
        Ok(())
    }

    /// Records and owns the exact command that inserted one mana unit.
    pub fn record_mana_insert(
        &mut self,
        command: ResolvedManaInsertCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.ensure_command_capacity()?;
        self.record_produced_mana(command.producer, command.unit.clone())?;
        self.append_command(command.producer, ResolvedRulesCommand::ManaInsert(command))
    }

    /// Records all exact units consumed by one cost component in solver order.
    pub fn record_spent_mana(
        &mut self,
        payer: PlayerId,
        recipient: ManaPaymentRecipient,
        spent: &[ManaUnit],
    ) -> Result<Option<RulesExecutionNodeRef>, ResolvedRulesJournalError> {
        if spent.is_empty() {
            return Ok(None);
        }
        let mut seen = HashSet::new();
        let mut dependencies = Vec::new();
        let mut producers = Vec::with_capacity(spent.len());
        for unit in spent {
            Self::require_stamped(unit.pip_id)?;
            if !seen.insert(unit.pip_id) || self.spent_pip_exists(unit.pip_id) {
                return Err(ResolvedRulesJournalError::DuplicateSpentPip(unit.pip_id));
            }
            let produced = self
                .index
                .produced
                .get(&unit.pip_id)
                .map(|&position| &self.produced_mana[position]);
            #[cfg(feature = "test-support")]
            meter_keyed_read(produced.is_some());
            let Some(produced) = produced else {
                return Err(ResolvedRulesJournalError::UnknownProducedPip(unit.pip_id));
            };
            if !dependencies.contains(&produced.producer) {
                dependencies.push(produced.producer);
            }
            producers.push(produced.producer);
        }
        let payment = self.begin_settlement(
            RulesExecutionNodeRef::Payment,
            RulesExecutionNodeKind::Payment {
                payer,
                recipient: recipient.clone(),
            },
            None,
            None,
        )?;
        let payment_index = self.node_index(payment)?;
        self.nodes[payment_index].depends_on = dependencies;
        self.nodes[payment_index].spent_pips = spent.iter().map(|unit| unit.pip_id).collect();
        for (offset, unit) in spent.iter().enumerate() {
            self.index
                .spent
                .insert(unit.pip_id, self.spent_mana.len() + offset);
        }
        self.spent_mana.extend(
            spent
                .iter()
                .cloned()
                .zip(producers)
                .map(|(unit, producer)| SpentManaUnit {
                    unit,
                    producer,
                    payment,
                    recipient: recipient.clone(),
                }),
        );
        Ok(Some(payment))
    }

    /// Records and owns one exact solver-selected mana payment command.
    pub fn record_mana_spend(
        &mut self,
        payer: PlayerId,
        recipient: ManaPaymentRecipient,
        spent: &[ManaUnit],
    ) -> Result<Option<ResolvedManaSpendCommand>, ResolvedRulesJournalError> {
        if spent.is_empty() {
            return Ok(None);
        }
        self.ensure_command_capacity_for(2)?;
        let Some(payment) = self.record_spent_mana(payer, recipient.clone(), spent)? else {
            return Ok(None);
        };
        self.ensure_command_capacity()?;
        let units = spent
            .iter()
            .map(|unit| {
                let record = self
                    .index
                    .spent
                    .get(&unit.pip_id)
                    .map(|&position| &self.spent_mana[position])
                    .filter(|record| record.payment == payment);
                #[cfg(feature = "test-support")]
                meter_keyed_read(record.is_some());
                let producer = record
                    .expect("recorded spent mana must retain its producer")
                    .producer;
                ResolvedManaSpentUnit {
                    unit: unit.clone(),
                    producer,
                }
            })
            .collect();
        let command = ResolvedManaSpendCommand {
            payer,
            recipient,
            payment,
            units,
        };
        self.append_command(payment, ResolvedRulesCommand::ManaSpend(command.clone()))?;
        Ok(Some(command))
    }

    /// Records one final scalar player-resource mutation under its causal node.
    pub fn record_player_edit(
        &mut self,
        command: ResolvedPlayerEditCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::PlayerEdit(command))
    }

    /// Records one exact in-place object edit under its causal node.
    pub fn record_object_edit(
        &mut self,
        command: ResolvedObjectEditCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::ObjectEdit(command))
    }

    /// Records one final object-counter delivery under its causal node.
    pub fn record_object_counter(
        &mut self,
        command: ResolvedObjectCounterCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::ObjectCounter(command))
    }

    /// Records one exact information-boundary transition under its causal node.
    pub fn record_information(
        &mut self,
        command: ResolvedInformationCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::Information(command))
    }

    /// Records one private "look at" disclosure (CR 701.20e) under its causal node.
    /// This creates an Undo boundary without publishing card identities to opponents.
    pub fn record_private_look(
        &mut self,
        command: ResolvedPrivateLookCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::PrivateLook(command))
    }

    /// Records one transient face-down public disclosure (CR 708.9 / turn-face-up)
    /// under its causal node, without installing a persistent reveal lease.
    pub fn record_face_down_disclosure(
        &mut self,
        command: ResolvedFaceDownDisclosureCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::FaceDownDisclosure(command),
        )
    }

    /// Records one exact semantic ledger mutation under its causal node.
    pub fn record_ledger_edit(
        &mut self,
        command: ResolvedLedgerEditCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::LedgerEdit(command))
    }

    /// Records one exact library order plus its already-consumed entropy span.
    pub fn record_library_shuffle(
        &mut self,
        command: ResolvedLibraryShuffleCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::LibraryShuffle(command))
    }

    /// Records one coin flip or die roll plus its already-consumed entropy span.
    pub fn record_random_draw(
        &mut self,
        command: ResolvedRandomDrawCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::RandomDraw(command))
    }

    /// Records one exact zone-container transition under its causal node.
    pub fn record_zone_change(
        &mut self,
        command: ResolvedZoneChangeCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::ZoneChange(Box::new(command)),
        )
    }

    /// Records one exact CR 701.27a transform under its causal node.
    pub fn record_object_transform(
        &mut self,
        command: ResolvedObjectTransformCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::ObjectTransform(command),
        )
    }

    /// Records one exact CR 701.3 attachment-graph edit under its causal node.
    pub fn record_attachment(
        &mut self,
        command: ResolvedAttachmentCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::Attachment(command))
    }

    /// Records one exact CR 603.7 delayed-trigger install under its causal node.
    pub fn record_delayed_trigger_install(
        &mut self,
        command: ResolvedDelayedTriggerCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::DelayedTriggerInstall(Box::new(command)),
        )
    }

    /// Records one exact continuous-effect-family edit under its causal node.
    pub fn record_continuous_effect_edit(
        &mut self,
        edit: ResolvedContinuousEffectEdit,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            edit.cause(),
            ResolvedRulesCommand::ContinuousEffect(Box::new(edit)),
        )
    }

    /// Records one exact CR 506.3 / CR 506.4 combat-membership edit under its
    /// causal node.
    pub fn record_combat_membership(
        &mut self,
        command: ResolvedCombatMembershipCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::CombatMembership(command),
        )
    }

    /// Records one exact CR 110.2a controller override under its causal node.
    pub fn record_controller_override(
        &mut self,
        command: ResolvedControllerOverrideCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::ControllerOverride(command),
        )
    }

    /// Records one exact provenance stamp under its causal node.
    pub fn record_object_provenance(
        &mut self,
        command: ResolvedObjectProvenanceCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::ObjectProvenance(command),
        )
    }

    /// Records one exact zone-ledger edit under its causal node.
    pub fn record_zone_record(
        &mut self,
        command: ResolvedZoneRecordCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::ZoneRecord(Box::new(command)),
        )
    }

    /// Records one exact copy birth under its causal node.
    pub fn record_copy_creation(
        &mut self,
        command: ResolvedCopyCreationCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::CopyCreation(Box::new(command)),
        )
    }

    /// Records one exact library arrangement under its causal node.
    pub fn record_library_arrangement(
        &mut self,
        command: ResolvedLibraryArrangementCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::LibraryArrangement(command),
        )
    }

    /// Records one exact non-payment pool edit under its causal node.
    pub fn record_mana_pool_edit(
        &mut self,
        command: ResolvedManaPoolEditCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::ManaPoolEdit(command))
    }

    /// Records one exact CR 704.5d cease-to-exist removal under its causal node.
    pub fn record_object_cease(
        &mut self,
        command: ResolvedObjectCeaseCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::ObjectCease(command))
    }

    /// Records one exact CR 800.4 player departure under its causal node.
    pub fn record_player_leave(
        &mut self,
        command: ResolvedPlayerLeaveCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(command.cause, ResolvedRulesCommand::PlayerLeave(command))
    }

    /// Records one exact CR 111.1 token creation under its causal node.
    pub fn record_token_creation(
        &mut self,
        command: ResolvedTokenCreationCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::TokenCreation(Box::new(command)),
        )
    }

    /// Records one exact prompt transition under its causal node.
    pub fn record_prompt_transition(
        &mut self,
        command: ResolvedPromptTransitionCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::PromptTransition(Arc::new(command)),
        )
    }

    /// Records one exact bounded resolution-frame transition under its causal node.
    pub fn record_frame_transition(
        &mut self,
        mut command: ResolvedFrameTransitionCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        // The journal keeps only the rules operands that replay and CR 734.1
        // reversal need. A private look is presentation for its live frame and
        // never enters history.
        match &mut command.transition {
            ResolvedFrameTransition::Push { frame }
            | ResolvedFrameTransition::InsertParentOfActive { frame }
            | ResolvedFrameTransition::ParkBeneathLivePrompt { frame }
            | ResolvedFrameTransition::ReplaceActive { frame } => match frame {
                ResolutionFrame::AbilityContinuation(frame) => {
                    frame.pending.pending_look = Default::default();
                    frame.pending.predecessor_look = Default::default();
                }
                ResolutionFrame::OptionalEffect(frame) => frame.completed_look = Default::default(),
                _ => {}
            },
            ResolvedFrameTransition::PopExpected { .. } => {}
        }
        self.append_command(
            command.cause,
            ResolvedRulesCommand::FrameTransition(Box::new(command)),
        )
    }

    /// Records one exact object landing on the stack under its causal node.
    pub fn record_stack_push(
        &mut self,
        command: ResolvedStackPushCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::StackPush(Box::new(command)),
        )
    }

    /// Records one exact trigger/LKI collection append under its causal node.
    pub fn record_trigger_collection(
        &mut self,
        command: ResolvedTriggerCollectionCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::TriggerCollection(command),
        )
    }

    /// Records one resolved stack-entry finalization under its causal node.
    pub fn record_stack_entry_finalize(
        &mut self,
        command: ResolvedStackEntryFinalizeCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::StackEntryFinalize(Box::new(command)),
        )
    }

    /// Records one exact CR 603.3d uncommitted-trigger removal under its cause.
    pub fn record_uncommitted_trigger_removal(
        &mut self,
        command: ResolvedUncommittedTriggerRemovalCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::UncommittedTriggerRemoval(Box::new(command)),
        )
    }

    /// Records one exact in-place stack-entry edit under its cause.
    pub fn record_stack_entry_edit(
        &mut self,
        command: ResolvedStackEntryEditCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::StackEntryEdit(Box::new(command)),
        )
    }

    /// Records one exact CR 405.2 top-of-stack removal under its cause.
    pub fn record_stack_removal(
        &mut self,
        command: ResolvedStackRemovalCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.append_command(
            command.cause,
            ResolvedRulesCommand::StackRemoval(Box::new(command)),
        )
    }

    /// CR 733.1b: retires the [`JournalRetention::Action`] entries at and after `start`, and each
    /// proposal node opened there that they leave holding only its opening slot.
    ///
    /// The shortcut rules settle how many times a loop's actions repeat without the players
    /// performing each one, so each committed repetition of a taken shortcut keeps only the entries
    /// read after its action; the board it leaves is its result. Kept entries keep their ordinals
    /// and nodes, so command ordinals from `start` on may skip, and each retired ordinal leaves its
    /// node's metadata with it. A proposal node goes with its opening slot unless it records mana
    /// or a later node names it, so node ordinals may skip too.
    pub fn retire_action_scoped_since(&mut self, start: usize) {
        if start >= self.entries.len() {
            return;
        }
        let start_ordinal = self.entries[start].ordinal;
        let tail = self.entries.split_off(start);
        self.index.forget_delayed_installs_from(start, &tail);
        let mut turn_entries = Vec::new();
        let mut retired: HashMap<RulesExecutionNodeRef, Vec<ResolvedCommandOrdinal>> =
            HashMap::new();
        for entry in tail {
            match entry.retention() {
                JournalRetention::Turn => turn_entries.push(entry),
                JournalRetention::Action => {
                    retired.entry(entry.node).or_default().push(entry.ordinal);
                }
            }
        }
        let mut emptied = Vec::new();
        for (node, ordinals) in retired {
            let node_index = self
                .node_index(node)
                .expect("a recorded entry's node is recorded");
            let settlement = &mut self.nodes[node_index];
            // Ordinals ascend in both lists, so only the node's tail from the first retired
            // ordinal can hold one.
            let journal_ordinals = &mut settlement.journal_ordinals;
            let first = journal_ordinals.partition_point(|ordinal| *ordinal < ordinals[0]);
            let kept: Vec<_> = journal_ordinals
                .drain(first..)
                .filter(|ordinal| ordinals.binary_search(ordinal).is_err())
                .collect();
            journal_ordinals.extend(kept);
            if matches!(settlement.kind, RulesExecutionNodeKind::Proposal)
                && settlement.produced_pips.is_empty()
                && settlement.spent_pips.is_empty()
                && matches!(
                    settlement.journal_ordinals.as_slice(),
                    [opening] if *opening >= start_ordinal
                )
            {
                emptied.push(node_index);
            }
        }
        let removed = self.remove_unnamed_nodes(emptied);
        for entry in turn_entries {
            if entry.command.is_none() && removed.contains(&entry.node) {
                continue;
            }
            self.index.record_entry(self.entries.len(), &entry);
            self.entries.push_back(entry);
        }
    }

    /// Removes the nodes at `positions` that no later node names and returns their identities;
    /// only the nodes after the first removed one are re-pushed.
    fn remove_unnamed_nodes(
        &mut self,
        mut positions: Vec<usize>,
    ) -> HashSet<RulesExecutionNodeRef> {
        positions.sort_unstable();
        let Some(&first) = positions.first() else {
            return HashSet::new();
        };
        // A node names only nodes before it.
        let named: HashSet<RulesExecutionNodeRef> = self
            .nodes
            .iter()
            .skip(first + 1)
            .flat_map(|node| {
                node.caused_by
                    .iter()
                    .chain(&node.depends_on)
                    .chain(&node.bundle_parent)
            })
            .copied()
            .collect();
        positions.retain(|&position| !named.contains(&self.nodes[position].identity));
        let Some(&lowest) = positions.first() else {
            return HashSet::new();
        };
        let removed: HashSet<_> = positions
            .iter()
            .map(|&position| self.nodes[position].identity)
            .collect();
        for node in self.nodes.split_off(lowest) {
            if removed.contains(&node.identity) {
                self.index.nodes.remove(&node.identity);
            } else {
                self.index.nodes.insert(node.identity, self.nodes.len());
                self.nodes.push_back(node);
            }
        }
        removed
    }

    fn begin_settlement(
        &mut self,
        identity_for: impl FnOnce(SettlementNodeOrdinal) -> RulesExecutionNodeRef,
        kind: RulesExecutionNodeKind,
        caused_by: Option<RulesExecutionNodeRef>,
        bundle_parent: Option<RulesExecutionNodeRef>,
    ) -> Result<RulesExecutionNodeRef, ResolvedRulesJournalError> {
        self.ensure_command_capacity()?;
        self.ensure_node_capacity()?;
        for dependency in caused_by.iter().chain(bundle_parent.iter()) {
            self.node_index(*dependency)?;
        }
        let command = self.allocate_command();
        let ordinal = self.allocate_node();
        let identity = identity_for(ordinal);
        self.entries
            .push_back(Arc::new(ResolvedCommandJournalEntry {
                ordinal: command,
                node: identity,
                command: None,
            }));
        self.push_node(SettlementNode {
            ordinal,
            identity,
            kind,
            caused_by,
            depends_on: caused_by.into_iter().collect(),
            bundle_parent,
            produced_pips: Vec::new(),
            spent_pips: Vec::new(),
            journal_ordinals: vec![command],
        });
        Ok(identity)
    }

    fn append_command(
        &mut self,
        node: RulesExecutionNodeRef,
        command: ResolvedRulesCommand,
    ) -> Result<ResolvedCommandOrdinal, ResolvedRulesJournalError> {
        self.ensure_command_capacity()?;
        let node_index = self.node_index(node)?;
        let ordinal = self.allocate_command();
        let entry = ResolvedCommandJournalEntry {
            ordinal,
            node,
            command: Some(command),
        };
        self.index.record_entry(self.entries.len(), &entry);
        self.entries.push_back(Arc::new(entry));
        self.nodes[node_index].journal_ordinals.push(ordinal);
        Ok(ordinal)
    }

    /// Refuses a journal with fewer than [`RESTORE_ORDINAL_RESERVE`] ordinals left in either
    /// allocator. The command allocator is checked first.
    pub fn ensure_restore_reserve(&self) -> Result<(), ResolvedRulesJournalError> {
        self.ensure_command_capacity_for(RESTORE_ORDINAL_RESERVE)?;
        (self.next_settlement_node_ordinal <= u64::MAX - RESTORE_ORDINAL_RESERVE)
            .then_some(())
            .ok_or(ResolvedRulesJournalError::SettlementNodeOrdinalOverflow)
    }

    fn ensure_command_capacity(&self) -> Result<(), ResolvedRulesJournalError> {
        self.ensure_command_capacity_for(1)
    }

    fn ensure_command_capacity_for(&self, count: u64) -> Result<(), ResolvedRulesJournalError> {
        (self.next_command_ordinal <= u64::MAX.saturating_sub(count))
            .then_some(())
            .ok_or(ResolvedRulesJournalError::CommandOrdinalOverflow)
    }

    fn ensure_node_capacity(&self) -> Result<(), ResolvedRulesJournalError> {
        (self.next_settlement_node_ordinal != u64::MAX)
            .then_some(())
            .ok_or(ResolvedRulesJournalError::SettlementNodeOrdinalOverflow)
    }

    fn allocate_command(&mut self) -> ResolvedCommandOrdinal {
        let ordinal = ResolvedCommandOrdinal(self.next_command_ordinal);
        self.next_command_ordinal += 1;
        ordinal
    }

    fn allocate_node(&mut self) -> SettlementNodeOrdinal {
        let ordinal = SettlementNodeOrdinal(self.next_settlement_node_ordinal);
        self.next_settlement_node_ordinal += 1;
        ordinal
    }

    fn node_index(
        &self,
        identity: RulesExecutionNodeRef,
    ) -> Result<usize, ResolvedRulesJournalError> {
        let position = self.index.nodes.get(&identity).copied();
        #[cfg(feature = "test-support")]
        meter_keyed_read(position.is_some());
        position.ok_or(ResolvedRulesJournalError::UnknownNode(identity))
    }

    fn bundle_owner(
        &self,
        identity: RulesExecutionNodeRef,
    ) -> Result<Option<RulesExecutionNodeRef>, ResolvedRulesJournalError> {
        let node = &self.nodes[self.node_index(identity)?];
        Ok(node.bundle_parent.or(Some(identity)))
    }

    fn spent_pip_exists(&self, pip: ManaPipId) -> bool {
        let found = self.index.spent.contains_key(&pip);
        #[cfg(feature = "test-support")]
        meter_keyed_read(found);
        found
    }

    fn push_node(&mut self, node: SettlementNode) {
        self.index
            .nodes
            .entry(node.identity)
            .or_insert(self.nodes.len());
        self.nodes.push_back(node);
    }

    /// Rebuilds the lookup index from the vectors. A repeated key keeps its first position, as the
    /// forward scans it answers for would; `validate_serialized_authority` rejects the repeats a
    /// valid journal cannot hold.
    fn rebuild_index(&mut self) {
        let mut index = JournalIndex::default();
        for (position, node) in self.nodes.iter().enumerate() {
            index.nodes.entry(node.identity).or_insert(position);
        }
        for (position, record) in self.produced_mana.iter().enumerate() {
            index.produced.entry(record.unit.pip_id).or_insert(position);
            index
                .latest_producer
                .insert(record.unit.source_id, position);
        }
        for (position, record) in self.spent_mana.iter().enumerate() {
            index.spent.entry(record.unit.pip_id).or_insert(position);
        }
        for (position, entry) in self.entries.iter().enumerate() {
            index.record_entry(position, entry);
        }
        self.index = index;
    }

    fn require_stamped(pip: ManaPipId) -> Result<(), ResolvedRulesJournalError> {
        (pip.0 != 0)
            .then_some(())
            .ok_or(ResolvedRulesJournalError::UnstampedManaPip)
    }

    fn validate_serialized_authority(&self) -> Result<(), ResolvedRulesJournalError> {
        // CR 733.1b: command and node ordinals ascend below their allocators but may skip, where
        // a taken shortcut's repetition retired an action-scoped entry or a proposal node it left
        // holding only its opening slot (`retire_action_scoped_since`).
        if self
            .nodes
            .back()
            .is_some_and(|node| node.ordinal.0 >= self.next_settlement_node_ordinal)
        {
            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                "node allocator is behind its nodes".to_string(),
            ));
        }
        if self
            .entries
            .back()
            .is_some_and(|entry| entry.ordinal.0 >= self.next_command_ordinal)
        {
            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                "command allocator is behind its entries".to_string(),
            ));
        }
        if self
            .entries
            .iter()
            .zip(self.entries.iter().skip(1))
            .any(|(earlier, later)| earlier.ordinal >= later.ordinal)
        {
            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                "command entries are duplicate or nonmonotonic".to_string(),
            ));
        }
        if self
            .settles
            .iter()
            .zip(self.settles.iter().skip(1))
            .any(|(a, b)| a > b)
            || self
                .settles
                .last()
                .is_some_and(|last| last.0 > self.next_command_ordinal)
        {
            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                "settle points are decreasing or past the next command".to_string(),
            ));
        }
        for (expected, node) in self.nodes.iter().enumerate() {
            if expected
                .checked_sub(1)
                .is_some_and(|previous| self.nodes[previous].ordinal >= node.ordinal)
                || !identity_matches_kind(node.identity, &node.kind)
            {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "settlement node identity is duplicate, nonmonotonic, or mismatched"
                        .to_string(),
                ));
            }
            if has_duplicate_values(&node.journal_ordinals)
                || has_duplicate_values(&node.produced_pips)
                || has_duplicate_values(&node.spent_pips)
            {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "node metadata contains duplicate identities".to_string(),
                ));
            }
            for dependency in node
                .caused_by
                .iter()
                .chain(node.depends_on.iter())
                .chain(node.bundle_parent.iter())
            {
                let dependency_index = self.node_index(*dependency).map_err(|_| {
                    ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "node references an unknown dependency".to_string(),
                    )
                })?;
                if dependency_index >= expected {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "node depends on a non-prior node".to_string(),
                    ));
                }
            }
        }
        for entry in &self.entries {
            let node = self.node_index(entry.node).map_err(|_| {
                ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "command entry references an unknown node".to_string(),
                )
            })?;
            if !self.nodes[node].journal_ordinals.contains(&entry.ordinal) {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "command entry is absent from node metadata".to_string(),
                ));
            }
        }
        let mut inserted_command_pips = HashSet::new();
        let mut spent_command_pips = HashSet::new();
        for entry in &self.entries {
            let Some(command) = &entry.command else {
                continue;
            };
            self.validate_resolved_command(entry, command)?;
            match command {
                ResolvedRulesCommand::ManaInsert(command) => {
                    if !inserted_command_pips.insert(command.unit.pip_id) {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "duplicate mana-insert command pip".to_string(),
                        ));
                    }
                }
                ResolvedRulesCommand::ManaSpend(command) => {
                    for spent in &command.units {
                        if !spent_command_pips.insert(spent.unit.pip_id) {
                            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                                "duplicate mana-spend command pip".to_string(),
                            ));
                        }
                    }
                }
                ResolvedRulesCommand::PlayerEdit(_)
                | ResolvedRulesCommand::ObjectEdit(_)
                | ResolvedRulesCommand::ObjectCounter(_)
                | ResolvedRulesCommand::ObjectTransform(_)
                | ResolvedRulesCommand::Attachment(_)
                | ResolvedRulesCommand::DelayedTriggerInstall(_)
                | ResolvedRulesCommand::ContinuousEffect(_)
                | ResolvedRulesCommand::CombatMembership(_)
                | ResolvedRulesCommand::ControllerOverride(_)
                | ResolvedRulesCommand::ObjectProvenance(_)
                | ResolvedRulesCommand::ObjectCease(_)
                | ResolvedRulesCommand::PlayerLeave(_)
                | ResolvedRulesCommand::TokenCreation(_)
                | ResolvedRulesCommand::Information(_)
                | ResolvedRulesCommand::LedgerEdit(_)
                | ResolvedRulesCommand::LibraryShuffle(_)
                | ResolvedRulesCommand::RandomDraw(_)
                | ResolvedRulesCommand::ZoneChange(_)
                | ResolvedRulesCommand::FrameTransition(_)
                | ResolvedRulesCommand::PromptTransition(_)
                | ResolvedRulesCommand::TriggerCollection(_)
                | ResolvedRulesCommand::StackPush(_)
                | ResolvedRulesCommand::StackEntryFinalize(_)
                | ResolvedRulesCommand::UncommittedTriggerRemoval(_)
                | ResolvedRulesCommand::StackRemoval(_)
                | ResolvedRulesCommand::PrivateLook(_)
                | ResolvedRulesCommand::FaceDownDisclosure(_)
                | ResolvedRulesCommand::StackEntryEdit(_)
                | ResolvedRulesCommand::ZoneRecord(_)
                | ResolvedRulesCommand::ManaPoolEdit(_)
                | ResolvedRulesCommand::CopyCreation(_)
                | ResolvedRulesCommand::LibraryArrangement(_) => {}
            }
        }
        for node in &self.nodes {
            for ordinal in &node.journal_ordinals {
                if !self
                    .entries
                    .iter()
                    .any(|entry| entry.ordinal == *ordinal && entry.node == node.identity)
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "node metadata references an unrelated journal entry".to_string(),
                    ));
                }
            }
        }

        let mut produced_pips = HashSet::new();
        for record in &self.produced_mana {
            Self::require_stamped(record.unit.pip_id)?;
            if !produced_pips.insert(record.unit.pip_id) {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "duplicate produced mana pip".to_string(),
                ));
            }
            let node = self.node_index(record.producer).map_err(|_| {
                ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "produced mana references unknown node".to_string(),
                )
            })?;
            if !self.nodes[node].produced_pips.contains(&record.unit.pip_id) {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "produced mana is absent from node metadata".to_string(),
                ));
            }
        }
        for node in &self.nodes {
            if node.produced_pips.iter().any(|pip| {
                self.produced_mana
                    .iter()
                    .filter(|record| record.producer == node.identity)
                    .all(|record| record.unit.pip_id != *pip)
            }) {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "node metadata references unrecorded produced mana".to_string(),
                ));
            }
        }
        let mut spent_pips = HashSet::new();
        for record in &self.spent_mana {
            Self::require_stamped(record.unit.pip_id)?;
            if !spent_pips.insert(record.unit.pip_id) {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "duplicate spent mana pip".to_string(),
                ));
            }
            let Some(produced) = self
                .produced_mana
                .iter()
                .find(|item| item.unit.pip_id == record.unit.pip_id)
            else {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "spent mana has no producer".to_string(),
                ));
            };
            let payment = self.node_index(record.payment).map_err(|_| {
                ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "spent mana references unknown payment".to_string(),
                )
            })?;
            let RulesExecutionNodeKind::Payment { recipient, .. } = &self.nodes[payment].kind
            else {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "spent mana references a non-payment node".to_string(),
                ));
            };
            if produced.producer != record.producer
                || produced.unit != record.unit
                || *recipient != record.recipient
                || !self.nodes[payment].spent_pips.contains(&record.unit.pip_id)
            {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "spent mana disagrees with recorded provenance".to_string(),
                ));
            }
        }
        for node in &self.nodes {
            if node.spent_pips.iter().any(|pip| {
                self.spent_mana
                    .iter()
                    .filter(|record| record.payment == node.identity)
                    .all(|record| record.unit.pip_id != *pip)
            }) {
                return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                    "node metadata references unrecorded spent mana".to_string(),
                ));
            }
        }
        Ok(())
    }

    fn validate_resolved_command(
        &self,
        entry: &ResolvedCommandJournalEntry,
        command: &ResolvedRulesCommand,
    ) -> Result<(), ResolvedRulesJournalError> {
        match command {
            ResolvedRulesCommand::ManaInsert(command) => {
                Self::require_stamped(command.unit.pip_id)?;
                if entry.node != command.producer
                    || !self.produced_mana.iter().any(|record| {
                        record.producer == command.producer
                            && exact_mana_unit_eq(&record.unit, &command.unit)
                    })
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-insert command disagrees with produced mana".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ManaSpend(command) => {
                if command.units.is_empty() || entry.node != command.payment {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-spend command has an empty or unrelated payment".to_string(),
                    ));
                }
                let payment = self.node_index(command.payment).map_err(|_| {
                    ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-spend command references an unknown payment".to_string(),
                    )
                })?;
                let RulesExecutionNodeKind::Payment { payer, recipient } =
                    &self.nodes[payment].kind
                else {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-spend command references a non-payment node".to_string(),
                    ));
                };
                if *payer != command.payer || *recipient != command.recipient {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-spend command disagrees with payment metadata".to_string(),
                    ));
                }
                let records: Vec<&SpentManaUnit> = self
                    .spent_mana
                    .iter()
                    .filter(|record| record.payment == command.payment)
                    .collect();
                if records.len() != command.units.len()
                    || records.iter().zip(&command.units).any(|(record, spent)| {
                        record.producer != spent.producer
                            || !exact_mana_unit_eq(&record.unit, &spent.unit)
                            || record.recipient != command.recipient
                    })
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-spend command disagrees with spent mana".to_string(),
                    ));
                }
                let mut pips = HashSet::new();
                if command
                    .units
                    .iter()
                    .any(|spent| spent.unit.pip_id.0 == 0 || !pips.insert(spent.unit.pip_id))
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-spend command has duplicate or unstamped pips".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::PlayerEdit(command) => {
                if entry.node != command.cause || player_edit_is_empty(&command.edit) {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "player command has an empty edit or unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ObjectEdit(command) => {
                if entry.node != command.cause || command.edit.is_no_op() {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "object-edit command has a no-op transition or unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ObjectCounter(command) => {
                if entry.node != command.cause || object_counter_edit_is_empty(&command.edit) {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "object-counter command has an empty edit or unrelated cause".to_string(),
                    ));
                }
                if command.object.incarnation == LEGACY_INCARNATION {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "object-counter command cannot use a legacy object identity".to_string(),
                    ));
                }
                if let ResolvedObjectCounterEdit::Remove { count } = &command.edit {
                    if *count > command.expected_old {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "object-counter removal has an impossible predecessor".to_string(),
                        ));
                    }
                }
            }
            ResolvedRulesCommand::Information(command) => {
                if entry.node != command.cause || information_command_is_invalid(command) {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "information command has an invalid occurrence, audience, lifetime, or cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::LedgerEdit(command) => {
                if entry.node != command.cause
                    || ledger_edit_is_invalid(&command.edit)
                    || ledger_edit_has_legacy_object_identity(&command.edit)
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "ledger command has an impossible edit, legacy identity, or unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::CopyCreation(command) => {
                // CR 707.10: the copy's id lies below the high-water its draw set.
                if entry.node != command.cause
                    || command.body.id.0 >= command.resulting_next_object_id
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "copy-creation command has an impossible id high-water, or an \
                         unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::LibraryArrangement(command) => {
                let mut sorted_old = command.precondition_order.clone();
                let mut sorted_new = command.resulting_order.clone();
                sorted_old.sort();
                sorted_new.sort();
                if entry.node != command.cause
                    || sorted_old != sorted_new
                    || command
                        .retired_reveals
                        .iter()
                        .any(|occurrence| occurrence.incarnation == LEGACY_INCARNATION)
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "library arrangement is not a permutation, retires a legacy identity, \
                         or has an unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::LibraryShuffle(command) => {
                if entry.node != command.cause || validate_library_shuffle_receipt(command).is_err()
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "library shuffle command has an invalid receipt or unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::RandomDraw(command) => {
                if entry.node != command.cause || validate_random_draw_receipt(command).is_err() {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "random draw command has an invalid receipt or unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ZoneChange(command) => {
                if entry.node != command.cause || zone_change_command_is_invalid(command) {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "zone-change command has an invalid occurrence, receipt, or unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ObjectTransform(command) => {
                // CR 701.27a: a transform turns the permanent to its OTHER face,
                // so a recorded transform that leaves `transformed` unchanged is
                // not a transform that ever happened.
                if entry.node != command.cause
                    || command.expected_old_transformed == command.resulting_transformed
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "transform command does not change the displayed face, or has an \
                         unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::Attachment(command) => {
                // CR 701.3b: re-attaching to the host it is already attached to
                // does nothing, so a recorded edit that leaves the host unchanged
                // is not an edit that ever happened.
                // CR 613.7e + CR 701.3c/d: a move to a new host draws a timestamp
                // and an unattach does not, so the drawn value is present on
                // exactly the commands that installed a host.
                if entry.node != command.cause
                    || command.expected_old_host == command.resulting_host
                    || command.resulting_timestamp.is_some() != command.resulting_host.is_some()
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "attachment command does not change the host, mismatches its timestamp \
                         draw, or has an unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::DelayedTriggerInstall(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "delayed-trigger install command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ContinuousEffect(edit) => {
                if entry.node != edit.cause() {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "continuous-effect command has an unrelated cause".to_string(),
                    ));
                }
                match edit.as_ref() {
                    ResolvedContinuousEffectEdit::Install(command) => {
                        // CR 613.7b: the effect's timestamp was drawn when it was
                        // created, so it — the effect id drawn alongside it, and any CR
                        // 116.2c termination-group identity — must lie strictly below
                        // the high-water the draw left behind, or the receipt describes
                        // an allocation that never happened.
                        let end_group_above_high_water = command
                            .effect
                            .end_permission
                            .as_ref()
                            .is_some_and(|permission| {
                                permission.group.0 >= command.resulting_next_end_effect_group_id
                            });
                        if command.effect.id >= command.resulting_next_continuous_effect_id
                            || command.effect.timestamp >= command.resulting_next_timestamp
                            || end_group_above_high_water
                        {
                            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "continuous-effect install command has an impossible allocator receipt"
                                .to_string(),
                        ));
                        }
                    }
                    ResolvedContinuousEffectEdit::Retire(command) => {
                        ResolvedContinuousEffectRetirementCommand::validate_effects(
                            &command.effects,
                        )
                        .map_err(|error| {
                            ResolvedRulesJournalError::InvalidSerializedAuthority(error.to_string())
                        })?;
                    }
                    // CR 613.7b: a rewrite keeps the effect's identity and the timestamp it was
                    // created with.
                    ResolvedContinuousEffectEdit::Rewrite(ResolvedCausedEdit {
                        edit: rewrite,
                        ..
                    }) => {
                        if rewrite.expected_old.id != rewrite.resulting.id
                            || rewrite.expected_old.timestamp != rewrite.resulting.timestamp
                        {
                            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                                "continuous-effect rewrite changes the effect's id or timestamp"
                                    .to_string(),
                            ));
                        }
                    }
                    ResolvedContinuousEffectEdit::Restriction(ResolvedCausedEdit {
                        edit, ..
                    }) => {
                        if row_edit_is_invalid(edit) {
                            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                                "restriction edit withdraws no row or is malformed".to_string(),
                            ));
                        }
                    }
                    ResolvedContinuousEffectEdit::Shield(ResolvedCausedEdit { edit, .. }) => {
                        if row_edit_is_invalid(edit) {
                            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                                "shield edit withdraws no row or is malformed".to_string(),
                            ));
                        }
                    }
                    ResolvedContinuousEffectEdit::SingleUsePlay(ResolvedCausedEdit {
                        edit: ResolvedKeyEdit::Release(groups),
                        ..
                    }) => {
                        if groups.is_empty() || groups.windows(2).any(|pair| pair[0] >= pair[1]) {
                            return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                                "single-use play release is empty or not strictly ascending"
                                    .to_string(),
                            ));
                        }
                    }
                    ResolvedContinuousEffectEdit::SingleUsePlay(ResolvedCausedEdit {
                        edit: ResolvedKeyEdit::Consume(_),
                        ..
                    }) => {}
                }
            }
            ResolvedRulesCommand::CombatMembership(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "combat-membership command has an unrelated cause".to_string(),
                    ));
                }
                // CR 400.7: combat membership is per-incarnation, so a re-entered
                // object must never satisfy a command recorded for its predecessor.
                if command.object.incarnation == LEGACY_INCARNATION {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "combat-membership command cannot use a legacy object identity".to_string(),
                    ));
                }
                match &command.edit {
                    ResolvedCombatMembershipEdit::Attack {
                        resulting_attack_target,
                        resulting_attack_target_identity: Some(pin),
                        ..
                    } if !pin_names_attack_target(resulting_attack_target, pin) => {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership attack has incoherent permanent identity"
                                .to_string(),
                        ));
                    }
                    ResolvedCombatMembershipEdit::Remove {
                        expected_participation,
                    } if !expected_participation.is_coherent(command.object.object_id) => {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership removal has incoherent attack authority".to_string(),
                        ));
                    }
                    // CR 509.1a: a creature is chosen to block an attacking
                    // creature, which is never itself.
                    ResolvedCombatMembershipEdit::Block {
                        resulting_attacker, ..
                    } if *resulting_attacker == command.object.object_id => {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership command blocks its own blocker".to_string(),
                        ));
                    }
                    // CR 506.4: removing an object that held no combat role
                    // pruned nothing, so it is not a removal that ever happened.
                    ResolvedCombatMembershipEdit::Remove {
                        expected_participation,
                    } if expected_participation.is_empty() => {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership removal prunes no combat role".to_string(),
                        ));
                    }
                    // CR 506.4: a retirement that ends no relation never happened.
                    ResolvedCombatMembershipEdit::RetireAttacked {
                        expected_attacked_by,
                    } if expected_attacked_by.is_empty() => {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership retirement ends no attacked relation".to_string(),
                        ));
                    }
                    // CR 508.7: re-choosing the current relation changes
                    // nothing, so it is not a reselection that was journaled.
                    ResolvedCombatMembershipEdit::Reselect {
                        expected_attack_target,
                        expected_attack_target_identity,
                        resulting_attack_target,
                        resulting_attack_target_identity,
                        ..
                    } if (resulting_attack_target, resulting_attack_target_identity)
                        == (expected_attack_target, expected_attack_target_identity) =>
                    {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership reselection changes no attacked relation"
                                .to_string(),
                        ));
                    }
                    // CR 400.7 + CR 506.4c: a prior player relation has no pin; a
                    // prior permanent relation is pinned to that permanent, or is
                    // unpinned when the relation was retired (attacking nothing).
                    ResolvedCombatMembershipEdit::Reselect {
                        expected_attack_target,
                        expected_attack_target_identity,
                        ..
                    } if match (expected_attack_target, expected_attack_target_identity) {
                        (AttackTarget::Player(_), Some(_)) => true,
                        (AttackTarget::Player(_), None)
                        | (AttackTarget::Planeswalker(_) | AttackTarget::Battle(_), None) => false,
                        (
                            target @ (AttackTarget::Planeswalker(_) | AttackTarget::Battle(_)),
                            Some(pin),
                        ) => !pin_names_attack_target(target, pin),
                    } =>
                    {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership reselection has incoherent prior identity"
                                .to_string(),
                        ));
                    }
                    // CR 508.5 + CR 508.7c: a creature reselected to attack a
                    // player has that player as its defending player.
                    ResolvedCombatMembershipEdit::Reselect {
                        resulting_attack_target: AttackTarget::Player(player),
                        resulting_defending_player,
                        ..
                    } if resulting_defending_player != player => {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership reselection has mismatched defending player"
                                .to_string(),
                        ));
                    }
                    // CR 400.7 + CR 508.7c: a reselected player has no pin; a
                    // reselected permanent is pinned to that exact permanent.
                    ResolvedCombatMembershipEdit::Reselect {
                        resulting_attack_target,
                        resulting_attack_target_identity,
                        ..
                    } if match (resulting_attack_target, resulting_attack_target_identity) {
                        (AttackTarget::Player(_), Some(_))
                        | (AttackTarget::Planeswalker(_) | AttackTarget::Battle(_), None) => true,
                        (AttackTarget::Player(_), None) => false,
                        (
                            target @ (AttackTarget::Planeswalker(_) | AttackTarget::Battle(_)),
                            Some(pin),
                        ) => !pin_names_attack_target(target, pin),
                    } =>
                    {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "combat-membership reselection has incoherent resulting identity"
                                .to_string(),
                        ));
                    }
                    ResolvedCombatMembershipEdit::Attack { .. }
                    | ResolvedCombatMembershipEdit::Block { .. }
                    | ResolvedCombatMembershipEdit::MarkBlocked
                    | ResolvedCombatMembershipEdit::Remove { .. }
                    | ResolvedCombatMembershipEdit::RetireAttacked { .. }
                    | ResolvedCombatMembershipEdit::Reselect { .. } => {}
                }
            }
            ResolvedRulesCommand::ControllerOverride(command) => {
                // CR 110.2a: an override that leaves both the derived and the
                // pinned controller exactly as they were retagged nothing, so it
                // is not an override that ever happened.
                if entry.node != command.cause
                    || (command.expected_old_base_controller == Some(command.resulting_controller)
                        && command.expected_old_controller == command.resulting_controller)
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "controller-override command changes no controller, or has an unrelated \
                         cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ObjectProvenance(command) => {
                // A stamp that leaves every value as it was recorded nothing.
                if entry.node != command.cause
                    || command.object.incarnation == LEGACY_INCARNATION
                    || command.edit.changes_nothing()
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "object-provenance command changes nothing, has a legacy identity, or \
                         has an unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ZoneRecord(command) => {
                if entry.node != command.cause || zone_record_edit_is_invalid(&command.edit) {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "zone-record command has an impossible edit or unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ManaPoolEdit(command) => {
                let mut pips = HashSet::new();
                // CR 106.4: each named unit is one stamped pip, changed exactly once.
                if entry.node != command.cause
                    || command.units.is_empty()
                    || command.units.iter().any(|unit| {
                        unit.old.pip_id.0 == 0
                            || !pips.insert(unit.old.pip_id)
                            || matches!(&unit.edit, PoolUnitEdit::Reshaped(new)
                                if new.pip_id != unit.old.pip_id
                                    || exact_mana_unit_eq(new, &unit.old))
                    })
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "mana-pool edit is empty, repeats or misstamps a pip, reshapes to the \
                         same unit, or has an unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::ObjectCease(command) => {
                // CR 704.5d/e: only a token or a copy of a card ceases to exist,
                // and never from the battlefield or the stack.
                if entry.node != command.cause
                    || matches!(command.expected_zone, Zone::Battlefield | Zone::Stack)
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "cease command names a zone objects never cease from, or has an \
                         unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::PlayerLeave(command) => {
                // CR 800.4: a departure is caused by the leave node opened for
                // it, never by an unrelated proposal that happened to be live.
                if entry.node != command.cause
                    || !matches!(command.cause, RulesExecutionNodeRef::PlayerLeave(_))
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "player-leave command is not attributed to a player-leave node".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::TokenCreation(command) => {
                // CR 111.1: the token's id must be below the high-water its own
                // draw established, or the record cannot describe an allocation
                // that actually happened.
                if entry.node != command.cause
                    || command.object.object_id.0 >= command.resulting_next_object_id
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "token-creation command has an impossible id high-water, or an \
                         unrelated cause"
                            .to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::FrameTransition(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "frame-transition command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::PromptTransition(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "prompt-transition command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::TriggerCollection(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "trigger-collection command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::StackPush(command) => {
                // Cause-only, like the frame-transition and trigger-collection
                // arms. There is no allocator receipt to cross-check: neither
                // stack authority draws an id or a timestamp, so this record
                // holds no high-water that could be forged past. Its remaining
                // preconditions (CR 405.2 depth, duplicate entry id, live
                // controller) are all state-dependent and are enforced by
                // `stack::apply_resolved_stack_push` where the state exists.
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "stack-push command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::StackEntryFinalize(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "stack-entry finalize command has an unrelated cause".to_string(),
                    ));
                }
                // CR 601.2i: a non-legacy occurrence is not free-form metadata.
                // It must name the earlier SpellCast edit at the recorded
                // per-caster coordinate, and that record must identify the
                // finalized spell object. The ledger write and the finalizer
                // can be emitted by adjacent rules nodes in the casting
                // pipeline, so their shared receipt is the occurrence/object
                // tuple rather than node identity.
                if let Some(occurrence) = command.resulting_cast_occurrence {
                    let matching_cast = self
                        .entries
                        .iter()
                        .take_while(|candidate| candidate.ordinal != entry.ordinal)
                        .any(|candidate| {
                            matches!(
                                candidate.command.as_ref(),
                                Some(ResolvedRulesCommand::LedgerEdit(ledger))
                                    if matches!(
                                        &ledger.edit,
                                        ResolvedLedgerEdit::SpellCast {
                                            player,
                                            record,
                                            expected_turn_history_len,
                                            ..
                                        } if *player == occurrence.caster
                                            && *expected_turn_history_len
                                                == occurrence.turn_journal_index
                                            && record.spell_object_id == Some(command.object)
                                    )
                            )
                        });
                    if !matching_cast {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "stack-entry finalize cast provenance has no matching prior spell-cast ledger edit"
                                .to_string(),
                        ));
                    }
                }
                if let Some(occurrence) = command.resulting_cycling_occurrence {
                    let matching_cycles = self
                        .entries
                        .iter()
                        .take_while(|candidate| candidate.ordinal != entry.ordinal)
                        .filter(|candidate| {
                            matches!(
                                candidate.command.as_ref(),
                                Some(ResolvedRulesCommand::LedgerEdit(ledger))
                                    if matches!(&ledger.edit, ResolvedLedgerEdit::CompletedCycle {
                                        player, expected_history_len, stack_entry, ..
                                    } if *player == occurrence.activator
                                        && *expected_history_len == occurrence.journal_index
                                        && *stack_entry == command.object)
                            )
                        })
                        .count();
                    if matching_cycles != 1 {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "stack-entry finalize cycling provenance requires exactly one matching prior completed-cycle ledger edit"
                                .to_string(),
                        ));
                    }
                }
                // A missing coordinate is valid only for an unstamped result graph.
                command.validate_shape().map_err(|error| {
                    ResolvedRulesJournalError::InvalidSerializedAuthority(error.to_string())
                })?;
            }
            ResolvedRulesCommand::UncommittedTriggerRemoval(command) => {
                // Cause-only, plus the one invariant checkable without state: a
                // recorded pop must name the entry it removed. Everything else
                // (the live cursor, the CR 405.2 depth, the exact entry on top)
                // is state-dependent and is enforced by
                // `stack::apply_resolved_uncommitted_trigger_removal`. There is
                // no allocator receipt — a removal draws nothing.
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "uncommitted-trigger removal command has an unrelated cause".to_string(),
                    ));
                }
                if let Some(removed) = command.removed.as_ref() {
                    if removed.id != command.consumed_entry_id {
                        return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                            "uncommitted-trigger removal popped an entry other than its cursor"
                                .to_string(),
                        ));
                    }
                }
            }
            ResolvedRulesCommand::StackRemoval(command) => {
                // Cause-only. A pop draws no id and no timestamp, so there is no
                // allocator receipt to cross-check. Both of its preconditions
                // (the CR 405.2 depth and the exact entry on top) are
                // state-dependent and are enforced by
                // `stack::apply_resolved_stack_removal`, where the state exists to
                // check them against.
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "stack pop command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::PrivateLook(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "private look command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::FaceDownDisclosure(command) => {
                if entry.node != command.cause {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "face-down disclosure command has an unrelated cause".to_string(),
                    ));
                }
            }
            ResolvedRulesCommand::StackEntryEdit(command) => {
                // An edit keeps the entry's identity and changes it; position and
                // the exact predecessor are checked by
                // `stack::apply_resolved_stack_entry_edit`.
                if entry.node != command.cause
                    || command.expected_old.id != command.object
                    || command.resulting.id != command.object
                    || position_eq(command.expected_old.as_ref(), command.resulting.as_ref())
                {
                    return Err(ResolvedRulesJournalError::InvalidSerializedAuthority(
                        "stack-entry edit changes nothing, changes the entry's identity, or has \
                         an unrelated cause"
                            .to_string(),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn identity_matches_kind(identity: RulesExecutionNodeRef, kind: &RulesExecutionNodeKind) -> bool {
    matches!(
        (identity, kind),
        (
            RulesExecutionNodeRef::Proposal(_),
            RulesExecutionNodeKind::Proposal
        ) | (
            RulesExecutionNodeRef::ActivatedMana(_),
            RulesExecutionNodeKind::ActivatedMana { .. }
        ) | (
            RulesExecutionNodeRef::TriggeredMana(_),
            RulesExecutionNodeKind::TriggeredMana { .. }
        ) | (
            RulesExecutionNodeRef::Payment(_),
            RulesExecutionNodeKind::Payment { .. }
        ) | (
            RulesExecutionNodeRef::PlayerLeave(_),
            RulesExecutionNodeKind::PlayerLeave
        )
    )
}

fn row_edit_is_invalid<T>(edit: &ResolvedRowEdit<T>) -> bool {
    match edit {
        ResolvedRowEdit::Withdraw(withdrawal) => {
            withdrawal.positions.is_empty()
                || withdrawal.positions.len() != withdrawal.removed.len()
                || withdrawal
                    .positions
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
        }
        ResolvedRowEdit::Append { .. } | ResolvedRowEdit::Rewrite(_) => false,
    }
}

fn has_duplicate_values<T: Eq + std::hash::Hash>(values: &[T]) -> bool {
    let mut seen = HashSet::new();
    values.iter().any(|value| !seen.insert(value))
}

fn exact_mana_unit_eq(left: &ManaUnit, right: &ManaUnit) -> bool {
    left.pip_id == right.pip_id && left == right
}

fn player_edit_is_empty(edit: &ResolvedPlayerEdit) -> bool {
    match edit {
        ResolvedPlayerEdit::Life { delta }
        | ResolvedPlayerEdit::Energy { delta }
        | ResolvedPlayerEdit::Counter { delta, .. } => *delta == 0,
        ResolvedPlayerEdit::Speed { old, new } => old == new,
    }
}

fn object_counter_edit_is_empty(edit: &ResolvedObjectCounterEdit) -> bool {
    match edit {
        ResolvedObjectCounterEdit::Add { count, .. }
        | ResolvedObjectCounterEdit::Remove { count } => *count == 0,
    }
}

fn information_command_is_invalid(command: &ResolvedInformationCommand) -> bool {
    let valid_lifetime = information_audience_lifetime_is_valid(command.audience, command.lifetime);
    let mut object_ids = HashSet::new();
    command.occurrences.is_empty()
        || !valid_lifetime
        || command.occurrences.iter().any(|occurrence| {
            occurrence.incarnation == LEGACY_INCARNATION || !object_ids.insert(occurrence.object_id)
        })
}

fn zone_change_command_is_invalid(command: &ResolvedZoneChangeCommand) -> bool {
    let record = &command.zone_change_record;
    let changes_incarnation = command.from != command.to;
    command.object.incarnation == LEGACY_INCARNATION
        || command.owner != record.arrival.owner
        || record.owner != command.rebound_from.unwrap_or(command.owner)
        || record.object_id != command.object.object_id
        || record.from_zone != Some(command.from)
        || record.to_zone != command.to
        || record.turn_zone_change_index != command.turn_zone_change_index
        || (changes_incarnation && command.resulting_incarnation <= command.object.incarnation)
        || (!changes_incarnation && command.resulting_incarnation != command.object.incarnation)
        || command.validate_timestamp_operands().is_err()
        || (command.to == Zone::Battlefield
            && record.entered_incarnation != Some(command.resulting_incarnation))
        || (command.to != Zone::Battlefield && record.entered_incarnation.is_some())
        || command
            .rebound_from
            .is_some_and(|previous| previous == command.owner || !rebinds(command.from, command.to))
}

/// The moves `zone_pipeline::entry_receiver` rebinds to a non-owner: a Hand
/// entry out of a zone a format can share; any cast (CR 601.2a: the card moves
/// "from where it is to the stack"); and a land play (CR 305.1) from wherever a
/// land can be played.
fn rebinds(from: Zone, to: Zone) -> bool {
    match (from, to) {
        (Zone::Library | Zone::Graveyard, Zone::Hand) => true,
        (Zone::Stack, Zone::Stack) => false,
        (_, Zone::Stack) => true,
        (Zone::Library | Zone::Graveyard | Zone::Exile | Zone::Hand, Zone::Battlefield) => true,
        _ => false,
    }
}

pub(crate) fn ledger_edit_is_invalid(edit: &ResolvedLedgerEdit) -> bool {
    match edit {
        ResolvedLedgerEdit::CompletedCycle {
            record,
            stack_entry,
            ..
        } => record.name.is_empty() || stack_entry.0 == 0,
        ResolvedLedgerEdit::SpellCast {
            expected_game_count,
            expected_turn_history_len,
            expected_game_history_len,
            ..
        } => {
            // `expected_turn_count` is a u8 advanced via saturating_add in the
            // applier, so 255 is a legitimate saturated value, not a reserved
            // sentinel — only the u32 count fields carry the u32::MAX
            // "never recorded" marker this pre-screen fails closed on.
            *expected_game_count == u32::MAX
                || *expected_turn_history_len == u32::MAX
                || *expected_game_history_len == u32::MAX
        }
        ResolvedLedgerEdit::AbilityActivated {
            key,
            expected_turn_count,
            expected_game_count,
            record,
            expected_turn_history_len,
            ..
        } => {
            *expected_turn_count == u32::MAX
                || *expected_game_count == u32::MAX
                || record.is_some() != expected_turn_history_len.is_some()
                || *expected_turn_history_len == Some(u32::MAX)
                // CR 602.2: the record describes the very activation the
                // command counts; a record for another source is malformed.
                || record.as_ref().is_some_and(|record| record.source != key.source)
        }
        ResolvedLedgerEdit::CrimeCommitted {
            expected_turn_count,
            ..
        } => *expected_turn_count != 0,
        ResolvedLedgerEdit::CardsDrawn {
            drawn_object,
            attempted_empty_library,
            expected_has_drawn_this_turn,
            resulting_has_drawn_this_turn,
            expected_cards_drawn_this_turn,
            resulting_cards_drawn_this_turn,
            expected_cards_drawn_this_step,
            resulting_cards_drawn_this_step,
            expected_drew_from_empty_library,
            resulting_drew_from_empty_library,
            expected_drawn_cards_len,
            resulting_drawn_cards_len,
            expected_first_card_drawn_this_turn,
            resulting_first_card_drawn_this_turn,
            ..
        } => {
            let settled_card = drawn_object.is_some();
            let expected_first = if let Some(object) = drawn_object {
                expected_first_card_drawn_this_turn.or(Some(object.object_id))
            } else {
                *expected_first_card_drawn_this_turn
            };
            (!settled_card && !attempted_empty_library)
                || *resulting_has_drawn_this_turn
                    != if settled_card {
                        true
                    } else {
                        *expected_has_drawn_this_turn
                    }
                || *resulting_cards_drawn_this_turn
                    != if settled_card {
                        expected_cards_drawn_this_turn.saturating_add(1)
                    } else {
                        *expected_cards_drawn_this_turn
                    }
                || *resulting_cards_drawn_this_step
                    != if settled_card {
                        expected_cards_drawn_this_step.saturating_add(1)
                    } else {
                        *expected_cards_drawn_this_step
                    }
                || *resulting_drew_from_empty_library
                    != (*expected_drew_from_empty_library || *attempted_empty_library)
                || *expected_drawn_cards_len == u32::MAX
                || *resulting_drawn_cards_len
                    != if settled_card {
                        expected_drawn_cards_len + 1
                    } else {
                        *expected_drawn_cards_len
                    }
                || *resulting_first_card_drawn_this_turn != expected_first
        }
        ResolvedLedgerEdit::TriggerFired {
            edit: ResolvedTriggerLedgerEdit::MaxTimesPerTurn { expected_old, .. },
            ..
        } => *expected_old == u32::MAX,
        ResolvedLedgerEdit::TriggerFired {
            edit:
                ResolvedTriggerLedgerEdit::BatchedZoneChanges {
                    turn_zone_change_keys,
                },
            ..
        } => turn_zone_change_keys.is_empty() || has_duplicate_values(turn_zone_change_keys),
        ResolvedLedgerEdit::LoopDecisionTallied { expected_old, .. } => *expected_old == u64::MAX,
        ResolvedLedgerEdit::TurnTally {
            expected_old,
            by,
            change,
            ..
        } => {
            *by == 0
                || match change {
                    ResolvedTallyChange::Increase => expected_old.checked_add(*by).is_none(),
                    ResolvedTallyChange::Decrease => *by > *expected_old,
                }
        }
        ResolvedLedgerEdit::PlayerActionRecorded { expected_len, .. }
        | ResolvedLedgerEdit::DamageDealt { expected_len, .. } => *expected_len == u32::MAX,
        ResolvedLedgerEdit::TriggerFired { .. }
        | ResolvedLedgerEdit::OncePerTurnPermission { .. }
        | ResolvedLedgerEdit::CreatureFought { .. }
        | ResolvedLedgerEdit::CommanderZoneReturnDeclined { .. } => false,
        ResolvedLedgerEdit::TrackedSet {
            expected_old,
            resulting,
            ..
        } => expected_old == resulting,
        ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::SetBegun { .. },
        } => false,
        ResolvedLedgerEdit::CoinFlip {
            edit:
                ResolvedCoinFlipLedgerEdit::Result {
                    expected_old,
                    resulting,
                },
        } => expected_old == resulting,
        ResolvedLedgerEdit::DecisionTemplateKey {
            expected_old,
            resulting,
        } => match (expected_old, resulting) {
            (None, None) => true,
            (Some(old), Some(new)) => old.owner != new.owner || old.key != new.key,
            (Some(_), None) | (None, Some(_)) => false,
        },
    }
}

fn zone_record_edit_is_invalid(edit: &ResolvedZoneRecordEdit) -> bool {
    match edit {
        ResolvedZoneRecordEdit::Append {
            record,
            battlefield_entry,
            expected_index,
        } => {
            record.turn_zone_change_index != *expected_index
                || (battlefield_entry.is_some() && record.to_zone != Zone::Battlefield)
        }
        ResolvedZoneRecordEdit::Sacrificed { expected_len, .. } => *expected_len == u32::MAX,
        ResolvedZoneRecordEdit::ObservationSettled { .. } => false,
        ResolvedZoneRecordEdit::IncarnationAdvanced { object, step } => {
            *step == 0 || object.incarnation == LEGACY_INCARNATION
        }
        ResolvedZoneRecordEdit::Rewrite {
            zone_change,
            battlefield_entry,
        } => {
            (zone_change.is_none() && battlefield_entry.is_none())
                || zone_change
                    .as_ref()
                    .is_some_and(|row| position_eq(&row.expected_old, &row.resulting))
                || battlefield_entry
                    .as_ref()
                    .is_some_and(|row| row.expected_old == row.resulting)
        }
    }
}

fn ledger_edit_has_legacy_object_identity(edit: &ResolvedLedgerEdit) -> bool {
    matches!(
        edit,
        ResolvedLedgerEdit::TriggerFired { trigger, .. }
            if trigger.source.incarnation == LEGACY_INCARNATION
    ) || matches!(
        edit,
        ResolvedLedgerEdit::CardsDrawn {
            drawn_object: Some(object),
            ..
        } | ResolvedLedgerEdit::CreatureFought { fighter: object }
            | ResolvedLedgerEdit::CommanderZoneReturnDeclined { commander: object }
            if object.incarnation == LEGACY_INCARNATION
    )
}

/// Validates the closed operands of a library-order entropy receipt.
///
/// CR 701.24a: shuffling can only permute the same exact cards. The recorded
/// stream span can advance or remain unchanged, but never rewind.
pub(crate) fn validate_library_shuffle_receipt(
    command: &ResolvedLibraryShuffleCommand,
) -> Result<(), ResolvedLibraryShuffleReplayInvariantError> {
    if command.precondition_order.len() != command.resulting_order.len()
        || has_duplicate_values(&command.precondition_order)
        || has_duplicate_values(&command.resulting_order)
    {
        return Err(ResolvedLibraryShuffleReplayInvariantError::InvalidLibraryOrderReceipt);
    }

    let expected: HashSet<_> = command.precondition_order.iter().copied().collect();
    let resulting: HashSet<_> = command.resulting_order.iter().copied().collect();
    let excluded: HashSet<_> = command.excluded.iter().copied().collect();
    if expected != resulting
        || excluded.len() != command.excluded.len()
        || !excluded.is_subset(&expected)
        || command
            .precondition_order
            .iter()
            .zip(&command.resulting_order)
            .any(|(before, after)| excluded.contains(before) && before != after)
    {
        return Err(ResolvedLibraryShuffleReplayInvariantError::InvalidLibraryOrderReceipt);
    }

    if command.post_word_pos < command.pre_word_pos {
        return Err(
            ResolvedLibraryShuffleReplayInvariantError::EntropyReceiptRegression {
                pre: command.pre_word_pos,
                post: command.post_word_pos,
            },
        );
    }

    // CR 701.24a + CR 701.24b: Only the cards included in the shuffle draw
    // entropy, and Fisher-Yates draws only when there are at least two.
    let shuffled = expected.len() - excluded.len();
    if shuffled >= 2 && command.post_word_pos == command.pre_word_pos {
        return Err(
            ResolvedLibraryShuffleReplayInvariantError::MultiCardReceiptWithoutEntropy {
                cards: shuffled,
                position: command.pre_word_pos,
            },
        );
    }

    if shuffled < 2 && command.post_word_pos != command.pre_word_pos {
        return Err(
            ResolvedLibraryShuffleReplayInvariantError::TrivialReceiptWithEntropy {
                pre: command.pre_word_pos,
                post: command.post_word_pos,
            },
        );
    }
    Ok(())
}

/// Validates the closed operands of a coin-flip or die-roll entropy receipt: every draw consumes
/// at least one word, and a die's natural is one of its faces (CR 706.1).
pub(crate) fn validate_random_draw_receipt(
    command: &ResolvedRandomDrawCommand,
) -> Result<(), ResolvedRandomDrawReplayInvariantError> {
    let (pre, post) = (command.pre_word_pos, command.post_word_pos);
    if post < pre {
        return Err(ResolvedRandomDrawReplayInvariantError::EntropyReceiptRegression { pre, post });
    }
    if post == pre {
        return Err(ResolvedRandomDrawReplayInvariantError::EmptyEntropySpan { position: pre });
    }
    match command.drawn {
        DrawnResult::Coin(_) => Ok(()),
        DrawnResult::Die { sides, natural } if (1..=sides).contains(&natural) => Ok(()),
        DrawnResult::Die { sides, natural } => {
            Err(ResolvedRandomDrawReplayInvariantError::DieResultOutOfRange { sides, natural })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef};
    use crate::types::identifiers::ObjectId;
    use crate::types::mana::{ManaRestriction, ManaType};

    fn unit(pip: u64) -> ManaUnit {
        ManaUnit {
            color: ManaType::Green,
            source_id: ObjectId(9),
            pip_id: ManaPipId(pip),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForSpell],
            grants: Vec::new(),
            expiry: None,
        }
    }

    #[test]
    fn advance_cursors_moves_both_forward_and_refuses_either_backwards() {
        let mut journal = ResolvedRulesJournal::default();
        journal
            .advance_cursors(ResolvedCommandOrdinal(5), SettlementNodeOrdinal(3))
            .unwrap();
        assert_eq!(journal.next_command_ordinal(), ResolvedCommandOrdinal(5));
        assert_eq!(
            journal.next_settlement_node_ordinal(),
            SettlementNodeOrdinal(3)
        );
        for (command, node) in [(4, 3), (5, 2)] {
            assert_eq!(
                journal
                    .advance_cursors(ResolvedCommandOrdinal(command), SettlementNodeOrdinal(node)),
                Err(ResolvedRulesJournalError::CursorBackwards)
            );
        }
        assert_eq!(journal.next_command_ordinal(), ResolvedCommandOrdinal(5));
        assert_eq!(
            journal.next_settlement_node_ordinal(),
            SettlementNodeOrdinal(3)
        );
    }

    /// A clone shares the journal's storage, empty vectors included; a write
    /// to any serialized vector, with the ordinals unchanged, ends the sharing.
    #[test]
    fn a_journal_shares_storage_only_with_an_unwritten_clone() {
        let empty = ResolvedRulesJournal::default();
        assert!(
            empty.shares_storage_with(&empty.clone()),
            "reach-guard: two empty vectors count as shared"
        );
        let mut journal = ResolvedRulesJournal::default();
        journal.begin_proposal().unwrap();
        assert!(journal.shares_storage_with(&journal.clone()));

        let mut settled = journal.clone();
        settled.record_settle();
        assert_eq!(settled.next_command_ordinal, journal.next_command_ordinal);
        assert!(!journal.shares_storage_with(&settled));

        let mut appended = journal.clone();
        let entry = appended.entries[0].clone();
        appended.entries.push_back(entry);
        assert_eq!(appended.next_command_ordinal, journal.next_command_ordinal);
        assert!(!journal.shares_storage_with(&appended));
    }

    /// Journal equality takes a shared entry as equal and compares an unshared one by value.
    #[test]
    fn journal_equality_compares_unshared_entries_by_value() {
        let mut base = ResolvedRulesJournal::default();
        let cause = base.begin_proposal().unwrap();
        let drawn = |natural: u8| {
            let mut journal = base.clone();
            journal
                .record_random_draw(ResolvedRandomDrawCommand {
                    drawn: DrawnResult::Die { sides: 6, natural },
                    pre_word_pos: 3,
                    post_word_pos: 4,
                    cause,
                })
                .unwrap();
            journal
        };
        let (one, other) = (drawn(2), drawn(2));
        assert!(
            !Arc::ptr_eq(one.entries.back().unwrap(), other.entries.back().unwrap()),
            "reach: the receipts are separate allocations"
        );
        assert_eq!(one, other);
        assert_ne!(one, drawn(5));
        assert_eq!(one, one.clone());
    }

    #[test]
    fn ordinals_are_monotonic_unique_and_checked() {
        let mut journal = ResolvedRulesJournal::default();
        assert_eq!(
            journal.begin_proposal().unwrap(),
            RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(0))
        );
        assert_eq!(
            journal.begin_proposal().unwrap(),
            RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(1))
        );
        assert_eq!(journal.next_command_ordinal(), ResolvedCommandOrdinal(2));
        assert_eq!(
            journal.next_settlement_node_ordinal(),
            SettlementNodeOrdinal(2)
        );
        journal.next_command_ordinal = u64::MAX;
        assert_eq!(
            journal.begin_proposal(),
            Err(ResolvedRulesJournalError::CommandOrdinalOverflow)
        );
        let mut nodes = ResolvedRulesJournal {
            next_settlement_node_ordinal: u64::MAX,
            ..ResolvedRulesJournal::default()
        };
        assert_eq!(
            nodes.begin_activated_mana(ObjectIncarnationRef::of(ObjectId(1), 1), None),
            Err(ResolvedRulesJournalError::SettlementNodeOrdinalOverflow)
        );
    }

    #[test]
    fn records_exact_producer_spender_and_trigger_bundle() {
        let mut journal = ResolvedRulesJournal::default();
        let activation = journal
            .begin_activated_mana(ObjectIncarnationRef::of(ObjectId(1), 2), None)
            .unwrap();
        let trigger = journal
            .begin_triggered_mana(
                ObjectIncarnationRef::of(ObjectId(2), 3),
                None,
                Some(activation),
            )
            .unwrap();
        let produced = unit(1);
        journal
            .record_produced_mana(trigger, produced.clone())
            .unwrap();
        let payment = journal
            .record_spent_mana(
                PlayerId(0),
                ManaPaymentRecipient::Object(ObjectIncarnationRef::of(ObjectId(4), 5)),
                std::slice::from_ref(&produced),
            )
            .unwrap()
            .unwrap();
        assert_eq!(journal.spent_mana()[0].unit, produced);
        assert_eq!(journal.spent_mana()[0].producer, trigger);
        assert_eq!(
            journal.spent_mana()[0].unit.restrictions,
            vec![ManaRestriction::OnlyForSpell],
            "spent provenance preserves the produced unit's restrictions"
        );
        let node = journal
            .nodes()
            .iter()
            .find(|node| node.identity == trigger)
            .unwrap();
        assert_eq!(node.caused_by, Some(activation));
        assert_eq!(node.bundle_parent, Some(activation));
        assert_eq!(
            journal
                .nodes()
                .iter()
                .find(|node| node.identity == payment)
                .unwrap()
                .depends_on,
            vec![trigger]
        );
        assert_eq!(
            journal
                .nodes()
                .iter()
                .map(|node| node.journal_ordinals.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![ResolvedCommandOrdinal(0)],
                vec![ResolvedCommandOrdinal(1)],
                vec![ResolvedCommandOrdinal(2)],
            ],
            "each distinct execution node receives a globally ordered journal slot"
        );
        let roundtrip =
            serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(&journal).unwrap())
                .unwrap();
        assert_eq!(roundtrip, journal);
    }

    #[test]
    fn serde_roundtrip_rejects_duplicate_and_nonmonotonic_ordinals() {
        let mut journal = ResolvedRulesJournal::default();
        journal.begin_proposal().unwrap();
        journal.begin_proposal().unwrap();
        let serialized = serde_json::to_value(&journal).unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(serialized.clone()).unwrap(),
            journal
        );
        let mut duplicate = serialized.clone();
        duplicate["entries"][1]["ordinal"] = serde_json::json!(0);
        assert!(serde_json::from_value::<ResolvedRulesJournal>(duplicate).is_err());
        let mut nonmonotonic = serialized;
        nonmonotonic["nodes"][1]["ordinal"] = serde_json::json!(0);
        assert!(serde_json::from_value::<ResolvedRulesJournal>(nonmonotonic).is_err());
    }

    #[test]
    fn semantic_commands_roundtrip_and_reject_malformed_payloads() {
        let mut journal = ResolvedRulesJournal::default();
        let producer = journal.begin_proposal().unwrap();
        let produced = unit(1);
        journal
            .record_mana_insert(ResolvedManaInsertCommand {
                player: PlayerId(0),
                unit: produced.clone(),
                producer,
            })
            .unwrap();
        let spend = journal
            .record_mana_spend(
                PlayerId(0),
                ManaPaymentRecipient::Player(PlayerId(0)),
                std::slice::from_ref(&produced),
            )
            .unwrap()
            .unwrap();
        assert_eq!(spend.units[0].unit, produced);
        assert!(matches!(
            journal.entries()[1].command.as_ref(),
            Some(ResolvedRulesCommand::ManaInsert(_))
        ));
        assert!(matches!(
            journal.entries()[3].command.as_ref(),
            Some(ResolvedRulesCommand::ManaSpend(_))
        ));
        let serialized = serde_json::to_value(&journal).unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(serialized).unwrap(),
            journal
        );

        let mut mismatched_insert = journal.clone();
        let Some(ResolvedRulesCommand::ManaInsert(command)) =
            Arc::make_mut(&mut mismatched_insert.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the insert command");
        };
        command.unit.pip_id = ManaPipId(99);
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(mismatched_insert).unwrap()
        )
        .is_err());

        let mut duplicate_spend = journal.clone();
        let mut duplicate_entry = (*duplicate_spend.entries[3]).clone();
        duplicate_entry.ordinal = ResolvedCommandOrdinal(4);
        duplicate_spend.entries.push_back(Arc::new(duplicate_entry));
        duplicate_spend.nodes[1]
            .journal_ordinals
            .push(ResolvedCommandOrdinal(4));
        duplicate_spend.next_command_ordinal = 5;
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(duplicate_spend).unwrap()
        )
        .is_err());
    }

    #[test]
    fn scalar_and_object_status_commands_roundtrip_and_reject_malformed_payloads() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        journal
            .record_player_edit(ResolvedPlayerEditCommand {
                player: PlayerId(0),
                edit: ResolvedPlayerEdit::Life { delta: -3 },
                cause,
            })
            .unwrap();
        journal
            .record_object_edit(ResolvedObjectEditCommand {
                object: ObjectIncarnationRef::of(ObjectId(9), 0),
                edit: ResolvedObjectEdit::Status {
                    status: ResolvedObjectStatus::Tapped,
                    expected_old: false,
                    new: true,
                },
                cause,
            })
            .unwrap();
        journal
            .record_object_edit(ResolvedObjectEditCommand {
                object: ObjectIncarnationRef::of(ObjectId(9), 0),
                edit: ResolvedObjectEdit::MarkedDamage {
                    expected_old: 1,
                    new: 3,
                },
                cause,
            })
            .unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(&journal).unwrap())
                .unwrap(),
            journal
        );

        let mut empty_player_edit = journal.clone();
        let Some(ResolvedRulesCommand::PlayerEdit(command)) =
            Arc::make_mut(&mut empty_player_edit.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the player edit");
        };
        command.edit = ResolvedPlayerEdit::Energy { delta: 0 };
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(empty_player_edit).unwrap()
        )
        .is_err());

        for (index, no_op) in [
            ResolvedObjectEdit::Status {
                status: ResolvedObjectStatus::Tapped,
                expected_old: false,
                new: false,
            },
            ResolvedObjectEdit::MarkedDamage {
                expected_old: 1,
                new: 1,
            },
        ]
        .into_iter()
        .enumerate()
        {
            let mut no_op_edit = journal.clone();
            let Some(ResolvedRulesCommand::ObjectEdit(command)) =
                Arc::make_mut(&mut no_op_edit.entries[2 + index])
                    .command
                    .as_mut()
            else {
                panic!("entries 2 and 3 must be the object edits");
            };
            command.edit = no_op;
            assert!(serde_json::from_value::<ResolvedRulesJournal>(
                serde_json::to_value(no_op_edit).unwrap()
            )
            .is_err());
        }

        let mut unrelated_cause = journal.clone();
        let Some(ResolvedRulesCommand::PlayerEdit(command)) =
            Arc::make_mut(&mut unrelated_cause.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the player edit");
        };
        command.cause = RulesExecutionNodeRef::Payment(SettlementNodeOrdinal(99));
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(unrelated_cause).unwrap()
        )
        .is_err());
    }

    #[test]
    fn a_saved_object_status_entry_loads_as_a_status_edit() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        let object = ObjectIncarnationRef::of(ObjectId(9), 0);
        journal
            .record_object_edit(ResolvedObjectEditCommand {
                object,
                edit: ResolvedObjectEdit::Status {
                    status: ResolvedObjectStatus::Exerted,
                    expected_old: false,
                    new: true,
                },
                cause,
            })
            .unwrap();
        let mut saved = serde_json::to_value(&journal).unwrap();
        saved["entries"][1]["command"] = serde_json::json!({
            "ObjectStatus": {
                "object": object,
                "status": "Exerted",
                "expected_old": false,
                "new": true,
                "cause": cause,
            }
        });
        let loaded = serde_json::from_value::<ResolvedRulesJournal>(saved).unwrap();
        assert_eq!(loaded, journal);
        let current = serde_json::to_value(&loaded).unwrap();
        assert!(current["entries"][1]["command"]["ObjectEdit"]["edit"]["Status"].is_object());
    }

    #[test]
    fn library_shuffle_receipt_checks_exclusions_before_counting_entropy() {
        use ResolvedLibraryShuffleReplayInvariantError::{
            InvalidLibraryOrderReceipt, MultiCardReceiptWithoutEntropy, TrivialReceiptWithEntropy,
        };

        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        let found = ObjectId(1);
        let other = ObjectId(2);
        let receipt = ResolvedLibraryShuffleCommand {
            player: PlayerId(0),
            precondition_order: vec![found, other],
            resulting_order: vec![found, other],
            excluded: vec![found],
            pre_word_pos: 7,
            post_word_pos: 7,
            cause,
        };
        assert_eq!(validate_library_shuffle_receipt(&receipt), Ok(()));
        journal.record_library_shuffle(receipt.clone()).unwrap();
        serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(&journal).unwrap())
            .unwrap();

        for invalid in [
            ResolvedLibraryShuffleCommand {
                resulting_order: vec![other, found],
                ..receipt.clone()
            },
            ResolvedLibraryShuffleCommand {
                excluded: vec![found, found, found],
                ..receipt.clone()
            },
            ResolvedLibraryShuffleCommand {
                excluded: vec![ObjectId(9)],
                ..receipt.clone()
            },
        ] {
            assert_eq!(
                validate_library_shuffle_receipt(&invalid),
                Err(InvalidLibraryOrderReceipt)
            );
        }

        let mut all = ResolvedLibraryShuffleCommand {
            excluded: Vec::new(),
            ..receipt.clone()
        };
        assert_eq!(
            validate_library_shuffle_receipt(&all),
            Err(MultiCardReceiptWithoutEntropy {
                cards: 2,
                position: 7
            })
        );
        all.precondition_order.pop();
        all.resulting_order.pop();
        assert_eq!(validate_library_shuffle_receipt(&all), Ok(()));
        all.post_word_pos = 8;
        assert_eq!(
            validate_library_shuffle_receipt(&all),
            Err(TrivialReceiptWithEntropy { pre: 7, post: 8 })
        );
    }

    #[test]
    fn library_shuffle_command_roundtrips_and_rejects_invalid_receipts() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        journal
            .record_library_shuffle(ResolvedLibraryShuffleCommand {
                player: PlayerId(0),
                precondition_order: vec![ObjectId(1), ObjectId(2), ObjectId(3)],
                resulting_order: vec![ObjectId(3), ObjectId(1), ObjectId(2)],
                excluded: Vec::new(),
                pre_word_pos: 7,
                post_word_pos: 11,
                cause,
            })
            .unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(&journal).unwrap())
                .unwrap(),
            journal
        );

        let mut missing_entropy = serde_json::to_value(&journal).unwrap();
        missing_entropy["entries"][1]["command"]["LibraryShuffle"]
            .as_object_mut()
            .unwrap()
            .remove("post_word_pos");
        assert!(serde_json::from_value::<ResolvedRulesJournal>(missing_entropy).is_err());

        let mut duplicate_card = journal.clone();
        let Some(ResolvedRulesCommand::LibraryShuffle(command)) =
            Arc::make_mut(&mut duplicate_card.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the library shuffle");
        };
        command.resulting_order = vec![ObjectId(3), ObjectId(3), ObjectId(2)];
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(duplicate_card).unwrap()
        )
        .is_err());

        let mut backwards_entropy = journal.clone();
        let Some(ResolvedRulesCommand::LibraryShuffle(command)) =
            Arc::make_mut(&mut backwards_entropy.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the library shuffle");
        };
        command.post_word_pos = 6;
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(backwards_entropy).unwrap()
        )
        .is_err());

        // CR 701.24a: a three-card permutation with an empty entropy span could
        // not have come from a real shuffle and must be rejected.
        let mut zero_span_multi_card = journal.clone();
        let Some(ResolvedRulesCommand::LibraryShuffle(command)) =
            Arc::make_mut(&mut zero_span_multi_card.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the library shuffle");
        };
        command.post_word_pos = command.pre_word_pos;
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(zero_span_multi_card).unwrap()
        )
        .is_err());
    }

    #[test]
    fn information_commands_roundtrip_and_reject_malformed_payloads() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        let occurrence = ObjectIncarnationRef::of(ObjectId(9), 2);
        journal
            .record_information(ResolvedInformationCommand {
                occurrences: vec![occurrence],
                audience: ResolvedInformationAudience::Controller(PlayerId(0)),
                lifetime: ResolvedInformationLifetime::UntilActionBoundary,
                edit: ResolvedInformationEdit::Reveal,
                cause,
            })
            .unwrap();
        journal
            .record_information(ResolvedInformationCommand {
                occurrences: vec![occurrence],
                audience: ResolvedInformationAudience::Public,
                lifetime: ResolvedInformationLifetime::UntilZoneChange,
                edit: ResolvedInformationEdit::Reveal,
                cause,
            })
            .unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(&journal).unwrap())
                .unwrap(),
            journal
        );

        let mut empty = journal.clone();
        let Some(ResolvedRulesCommand::Information(command)) =
            Arc::make_mut(&mut empty.entries[1]).command.as_mut()
        else {
            panic!("entry 1 must be the controller information command");
        };
        command.occurrences.clear();
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(empty).unwrap()
        )
        .is_err());

        let mut invalid_lifetime = journal.clone();
        let Some(ResolvedRulesCommand::Information(command)) =
            Arc::make_mut(&mut invalid_lifetime.entries[2])
                .command
                .as_mut()
        else {
            panic!("entry 2 must be the public information command");
        };
        command.lifetime = ResolvedInformationLifetime::UntilActionBoundary;
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(invalid_lifetime).unwrap()
        )
        .is_err());

        let mut legacy_occurrence = journal.clone();
        let Some(ResolvedRulesCommand::Information(command)) =
            Arc::make_mut(&mut legacy_occurrence.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the controller information command");
        };
        command.occurrences[0].incarnation = LEGACY_INCARNATION;
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(legacy_occurrence).unwrap()
        )
        .is_err());

        let mut missing_lifetime = serde_json::to_value(&journal).unwrap();
        missing_lifetime["entries"][1]["command"]["Information"]
            .as_object_mut()
            .unwrap()
            .remove("lifetime");
        assert!(serde_json::from_value::<ResolvedRulesJournal>(missing_lifetime).is_err());
    }

    #[test]
    fn counter_and_ledger_commands_roundtrip_and_reject_malformed_payloads() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        journal
            .record_object_counter(ResolvedObjectCounterCommand {
                object: ObjectIncarnationRef::of(ObjectId(9), 0),
                counter_type: CounterType::Plus1Plus1,
                expected_old: 2,
                edit: ResolvedObjectCounterEdit::Add {
                    actor: PlayerId(0),
                    count: 1,
                },
                cause,
            })
            .unwrap();
        journal
            .record_ledger_edit(ResolvedLedgerEditCommand {
                edit: ResolvedLedgerEdit::AbilityActivated {
                    key: crate::types::game_state::AbilityUsageKey {
                        source: ObjectId(9),
                        provenance: None,
                        description: None,
                        fingerprint: "test".to_string(),
                        grant_chain: Vec::new(),
                    },
                    expected_turn_count: 0,
                    expected_game_count: 0,
                    record: None,
                    expected_turn_history_len: None,
                },
                cause,
            })
            .unwrap();
        journal
            .record_ledger_edit(ResolvedLedgerEditCommand {
                edit: ResolvedLedgerEdit::TriggerFired {
                    trigger: TriggerDefinitionRef {
                        source: ObjectIncarnationRef::of(ObjectId(10), 0),
                        occurrence: TriggerDefinitionOccurrenceRef::Printed {
                            base_set: TriggerBaseSetInstanceRef::INITIAL,
                            printed_index: 0,
                        },
                    },
                    edit: ResolvedTriggerLedgerEdit::OncePerTurn,
                },
                cause,
            })
            .unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(&journal).unwrap())
                .unwrap(),
            journal
        );

        let mut empty_counter = journal.clone();
        let Some(ResolvedRulesCommand::ObjectCounter(command)) =
            Arc::make_mut(&mut empty_counter.entries[1])
                .command
                .as_mut()
        else {
            panic!("entry 1 must be the counter command");
        };
        command.edit = ResolvedObjectCounterEdit::Add {
            actor: PlayerId(0),
            count: 0,
        };
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(empty_counter).unwrap()
        )
        .is_err());

        // A pre-incarnation bare object id deserializes to LEGACY_INCARNATION.
        // It is valid only for its original compatibility readers, never for a
        // new executable command whose applier requires an exact occurrence.
        let mut legacy_counter = serde_json::to_value(&journal).unwrap();
        legacy_counter["entries"][1]["command"]["ObjectCounter"]["object"] = serde_json::json!(9);
        assert!(serde_json::from_value::<ResolvedRulesJournal>(legacy_counter).is_err());

        let mut legacy_trigger = serde_json::to_value(&journal).unwrap();
        legacy_trigger["entries"][3]["command"]["LedgerEdit"]["edit"]["TriggerFired"]["trigger"]
            ["source"] = serde_json::json!(10);
        assert!(serde_json::from_value::<ResolvedRulesJournal>(legacy_trigger).is_err());

        let mut impossible_ledger = journal.clone();
        let Some(ResolvedRulesCommand::LedgerEdit(command)) =
            Arc::make_mut(&mut impossible_ledger.entries[2])
                .command
                .as_mut()
        else {
            panic!("entry 2 must be the ledger command");
        };
        command.edit = ResolvedLedgerEdit::AbilityActivated {
            key: crate::types::game_state::AbilityUsageKey {
                source: ObjectId(9),
                provenance: None,
                description: None,
                fingerprint: "test".to_string(),
                grant_chain: Vec::new(),
            },
            expected_turn_count: u32::MAX,
            expected_game_count: 0,
            record: None,
            expected_turn_history_len: None,
        };
        assert!(serde_json::from_value::<ResolvedRulesJournal>(
            serde_json::to_value(impossible_ledger).unwrap()
        )
        .is_err());
    }

    /// r5c #4: an `AbilityActivated` command's record and history length are a
    /// pair. The paired and the legacy (neither) shapes decode; either half
    /// alone is refused at the journal's decode prescreen.
    #[test]
    fn an_activation_command_decodes_only_with_a_paired_or_absent_record() {
        let object = crate::game::game_object::GameObject::new(
            ObjectId(9),
            crate::types::identifiers::CardId(9),
            PlayerId(0),
            "Journal Source".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let record = crate::types::game_state::AbilityActivationRecord {
            activator: PlayerId(0),
            source: ObjectId(9),
            source_lki: object.snapshot_public_characteristics(),
            source_zone: crate::types::zones::Zone::Battlefield,
            ability_tag: None,
            is_loyalty_ability: false,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            targets: vec![crate::types::game_state::ActivationTargetFact::Player(
                PlayerId(1),
            )],
        };
        let journal_with = |record: Option<Box<_>>, expected_turn_history_len: Option<u32>| {
            let mut journal = ResolvedRulesJournal::default();
            let cause = journal.begin_proposal().unwrap();
            journal
                .record_ledger_edit(ResolvedLedgerEditCommand {
                    edit: ResolvedLedgerEdit::AbilityActivated {
                        key: crate::types::game_state::AbilityUsageKey {
                            source: ObjectId(9),
                            provenance: None,
                            description: None,
                            fingerprint: "test".to_string(),
                            grant_chain: Vec::new(),
                        },
                        expected_turn_count: 0,
                        expected_game_count: 0,
                        record,
                        expected_turn_history_len,
                    },
                    cause,
                })
                .map(|_| journal)
        };
        for (label, record, len) in [
            ("paired", Some(Box::new(record.clone())), Some(0)),
            ("legacy", None, None),
        ] {
            let journal = journal_with(record, len).expect(label);
            assert_eq!(
                serde_json::from_value::<ResolvedRulesJournal>(
                    serde_json::to_value(&journal).unwrap()
                )
                .expect(label),
                journal,
                "{label}"
            );
        }
        // Built well-formed, then one half removed on the wire, so the refusal
        // is the decode prescreen's, not the recorder's.
        let paired =
            serde_json::to_value(journal_with(Some(Box::new(record)), Some(0)).expect("paired"))
                .unwrap();
        let edit = |value: &mut serde_json::Value| -> serde_json::Map<String, serde_json::Value> {
            value["entries"][1]["command"]["LedgerEdit"]["edit"]["AbilityActivated"]
                .as_object()
                .expect("the AbilityActivated edit")
                .clone()
        };
        for (label, drop) in [
            ("record without length", "expected_turn_history_len"),
            ("length without record", "record"),
        ] {
            let mut wire = paired.clone();
            let mut fields = edit(&mut wire);
            assert!(fields.remove(drop).is_some(), "{label}: reach guard");
            wire["entries"][1]["command"]["LedgerEdit"]["edit"]["AbilityActivated"] =
                serde_json::Value::Object(fields);
            assert!(
                serde_json::from_value::<ResolvedRulesJournal>(wire).is_err(),
                "{label}"
            );
        }
        // CR 602.2: a record for another source than the command's.
        let mut wire = paired.clone();
        let fields = edit(&mut wire);
        assert!(
            fields["record"]["source"] == serde_json::json!(9),
            "reach guard: {fields:?}"
        );
        wire["entries"][1]["command"]["LedgerEdit"]["edit"]["AbilityActivated"]["record"]
            ["source"] = serde_json::json!(10);
        assert!(
            serde_json::from_value::<ResolvedRulesJournal>(wire).is_err(),
            "a record for another source"
        );
    }

    #[test]
    fn entries_since_past_the_end_is_empty() {
        let mut journal = ResolvedRulesJournal::default();
        journal.begin_proposal().unwrap();
        journal.begin_proposal().unwrap();
        let len = journal.entries().len();
        assert!(len >= 2, "reach: the proposals journaled their entries");
        assert_eq!(&journal.entries_since(0), journal.entries());
        assert_eq!(
            journal.entries_since(1),
            journal.entries().iter().skip(1).cloned().collect()
        );
        assert!(journal.entries_since(len).is_empty());
        assert!(journal.entries_since(len + 1).is_empty());
    }

    /// Every indexed read against the linear scan it replaces, on `journal`'s own records and
    /// on one absent key of each kind.
    fn assert_index_answers_as_the_scan(label: &str, journal: &ResolvedRulesJournal) {
        for (position, node) in journal.nodes().iter().enumerate() {
            let first = journal
                .nodes()
                .iter()
                .position(|candidate| candidate.identity == node.identity);
            if first == Some(position) {
                assert_eq!(journal.node_index(node.identity).ok(), first, "{label}");
                assert!(journal.contains_node(node.identity), "{label}");
            }
        }
        for record in journal.produced_mana() {
            let pip = record.unit.pip_id;
            assert_eq!(
                journal.index.produced.get(&pip).copied(),
                journal
                    .produced_mana()
                    .iter()
                    .position(|candidate| candidate.unit.pip_id == pip),
                "{label}"
            );
            assert!(journal.has_produced_pip(pip), "{label}");
            let source = record.unit.source_id;
            assert_eq!(
                journal.latest_mana_producer_for_source(source),
                journal
                    .produced_mana()
                    .iter()
                    .rev()
                    .find(|candidate| candidate.unit.source_id == source)
                    .map(|candidate| candidate.producer),
                "{label}"
            );
        }
        for record in journal.spent_mana() {
            let pip = record.unit.pip_id;
            assert_eq!(
                journal.index.spent.get(&pip).copied(),
                journal
                    .spent_mana()
                    .iter()
                    .position(|candidate| candidate.unit.pip_id == pip),
                "{label}"
            );
            assert!(journal.spent_pip_exists(pip), "{label}");
        }
        let installs: Vec<DelayedTriggerOrigin> = journal
            .entries()
            .iter()
            .filter_map(|entry| delayed_install_origin(entry))
            .collect();
        for origin in &installs {
            assert_eq!(
                journal.delayed_install_origins_sharing(origin.token, origin.instance),
                installs
                    .iter()
                    .filter(|candidate| candidate.token == origin.token
                        || candidate.instance == origin.instance)
                    .copied()
                    .collect::<Vec<_>>(),
                "{label}"
            );
        }

        let absent_node = RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(u64::MAX));
        assert!(journal.node_index(absent_node).is_err(), "{label}");
        assert!(!journal.contains_node(absent_node), "{label}");
        assert!(!journal.has_produced_pip(ManaPipId(u64::MAX)), "{label}");
        assert!(!journal.spent_pip_exists(ManaPipId(u64::MAX)), "{label}");
        assert_eq!(
            journal.latest_mana_producer_for_source(ObjectId(u64::MAX)),
            None,
            "{label}"
        );
        assert!(
            journal
                .delayed_install_origins_sharing(
                    DelayedTriggerToken(u64::MAX),
                    DelayedTriggerInstanceId(u64::MAX)
                )
                .is_empty(),
            "{label}"
        );
    }

    #[test]
    fn journal_index_answers_as_the_scan_on_a_rebound_cast() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::game_state::GameState;
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let strike = scenario.add_real_card(P0, "Distortion Strike", Zone::Hand, db);
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.cast(strike).target_object(bears).resolve();

        let live = runner.state();
        let journal = &live.resolved_rules_journal;
        assert!(
            !journal.nodes().is_empty()
                && !journal.produced_mana().is_empty()
                && !journal.spent_mana().is_empty()
                && journal
                    .entries()
                    .iter()
                    .any(|entry| delayed_install_origin(entry).is_some()),
            "reach: the cast journals a node, produced and spent mana, and rebound's delayed \
             trigger ({} nodes, {} produced, {} spent)",
            journal.nodes().len(),
            journal.produced_mana().len(),
            journal.spent_mana().len()
        );
        assert_index_answers_as_the_scan("live", journal);

        let reloaded: GameState =
            serde_json::from_str(&serde_json::to_string(live).unwrap()).expect("the state reloads");
        assert_index_answers_as_the_scan("reloaded", &reloaded.resolved_rules_journal);
    }

    /// A hidden-origin Library → Exile move of one object under `cause`.
    fn sweep_move(
        cause: RulesExecutionNodeRef,
        incarnation: u64,
        turn_zone_change_index: usize,
    ) -> ResolvedZoneChangeCommand {
        let owner = PlayerId(1);
        let mut record =
            ZoneChangeRecord::test_minimal(ObjectId(5), Some(Zone::Library), Zone::Exile);
        record.owner = owner;
        record.arrival.owner = owner;
        record.turn_zone_change_index = turn_zone_change_index;
        ResolvedZoneChangeCommand {
            object: ObjectIncarnationRef::of(ObjectId(5), incarnation),
            resulting_incarnation: incarnation + 1,
            from: Zone::Library,
            to: Zone::Exile,
            destination_position: 0,
            owner,
            rebound_from: None,
            entry_timestamp: None,
            retained_sticker_timestamps: None,
            turn_zone_change_index,
            zone_change_record: record,
            cause,
        }
    }

    /// CR 800.4a: the index holds exactly the zone changes a player leaving caused, survives a
    /// reload, and starts empty.
    #[test]
    fn player_leave_move_index_tracks_leave_caused_zone_changes() {
        let key = |turn_zone_change_index| PlayerLeaveMove {
            object_id: ObjectId(5),
            from: Zone::Library,
            to: Zone::Exile,
            turn_zone_change_index,
        };
        let mut journal = ResolvedRulesJournal::default();
        let leave = journal.begin_player_leave().unwrap();
        journal.record_zone_change(sweep_move(leave, 1, 0)).unwrap();
        let proposal = journal.begin_proposal().unwrap();
        journal
            .record_zone_change(sweep_move(proposal, 2, 1))
            .unwrap();
        let assert_leave_only = |label: &str, journal: &ResolvedRulesJournal| {
            assert!(
                journal.records_player_leave_move(&key(0)),
                "{label}: the leave-caused move is indexed"
            );
            assert!(
                !journal.records_player_leave_move(&key(1)),
                "{label}: the proposal-caused move is not"
            );
        };
        assert_leave_only("live", &journal);
        let reloaded: ResolvedRulesJournal =
            serde_json::from_value(serde_json::to_value(&journal).unwrap()).unwrap();
        assert_leave_only("reloaded", &reloaded);
        assert!(!ResolvedRulesJournal::default().records_player_leave_move(&key(0)));
    }

    #[test]
    fn settle_points_load_only_nondecreasing_and_within_the_ordinals() {
        let mut journal = ResolvedRulesJournal::default();
        journal.record_settle();
        journal.begin_proposal().unwrap();
        journal.record_settle();
        journal.record_settle();
        journal.begin_proposal().unwrap();
        journal.record_settle();
        assert_eq!(
            journal.settles().iter().map(|o| o.0).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        let reload = |journal: &ResolvedRulesJournal| {
            serde_json::from_value::<ResolvedRulesJournal>(serde_json::to_value(journal).unwrap())
        };
        assert_eq!(reload(&journal).unwrap(), journal);

        for settles in [[1, 0], [0, 3]] {
            let mut bad = journal.clone();
            bad.settles = settles.into_iter().map(ResolvedCommandOrdinal).collect();
            assert!(
                matches!(
                    bad.validate_serialized_authority(),
                    Err(ResolvedRulesJournalError::InvalidSerializedAuthority(_))
                ),
                "{settles:?}"
            );
            assert!(reload(&bad).is_err(), "{settles:?}");
        }
    }

    /// Each node's metadata names exactly the entries recorded under it, in order.
    fn assert_nodes_name_their_entries(label: &str, journal: &ResolvedRulesJournal) {
        for node in journal.nodes() {
            let recorded: Vec<_> = journal
                .entries()
                .iter()
                .filter(|entry| entry.node == node.identity)
                .map(|entry| entry.ordinal)
                .collect();
            assert_eq!(
                node.journal_ordinals, recorded,
                "{label}: {:?}",
                node.identity
            );
        }
    }

    /// CR 733.1b: retiring the action-scoped entries from a position keeps every entry read after
    /// its action — mana, a delayed install, a player leave's sweep — and the earlier entries
    /// untouched, drops each proposal node opened there that it leaves holding only its opening
    /// slot, with that slot, prunes each retired ordinal from its node, keeps the index the one a
    /// reload derives, and reloads through the load validator with its ordinal gaps.
    #[test]
    fn retiring_action_scoped_entries_keeps_the_turn_record() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let strike = scenario.add_real_card(P0, "Distortion Strike", Zone::Hand, db);
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.cast(strike).target_object(bears).resolve();
        let mut journal = runner.state().resolved_rules_journal.clone();
        let leave = journal.begin_player_leave().unwrap();
        journal.record_zone_change(sweep_move(leave, 1, 0)).unwrap();
        let proposal = journal.begin_proposal().unwrap();
        journal
            .record_zone_change(sweep_move(proposal, 2, 1))
            .unwrap();

        const START: usize = 1;
        let before = journal.clone();
        let tail = before.entries().skip(START);
        let retired = tail
            .iter()
            .filter(|entry| entry.retention() == JournalRetention::Action)
            .count();
        assert!(
            retired > 0
                && tail
                    .iter()
                    .any(|entry| delayed_install_origin(entry).is_some())
                && tail.iter().any(|entry| {
                    matches!(
                        entry.command,
                        Some(
                            ResolvedRulesCommand::StackPush(_)
                                | ResolvedRulesCommand::StackRemoval(_)
                        )
                    )
                }),
            "reach: the tail holds stack commands to retire and a delayed install that moves \
             down past them"
        );

        journal.retire_action_scoped_since(START);

        let opened_before = before
            .nodes()
            .iter()
            .take_while(|node| node.journal_ordinals[0] < tail[0].ordinal)
            .count();
        let holds_turn_command = |node: &SettlementNode| {
            tail.iter().any(|entry| {
                entry.node == node.identity
                    && entry.command.is_some()
                    && entry.retention() == JournalRetention::Turn
            })
        };
        let (kept_nodes, dropped_nodes): (Vec<_>, Vec<_>) =
            before.nodes().iter().skip(opened_before).partition(|node| {
                !matches!(node.kind, RulesExecutionNodeKind::Proposal) || holds_turn_command(node)
            });
        let kept_nodes: Vec<_> = kept_nodes.iter().map(|node| node.identity).collect();
        let dropped_nodes: HashSet<_> = dropped_nodes.iter().map(|node| node.identity).collect();
        let kinds_kept = |kind: fn(&RulesExecutionNodeKind) -> bool| {
            before
                .nodes()
                .iter()
                .any(|node| kept_nodes.contains(&node.identity) && kind(&node.kind))
        };
        assert!(
            opened_before > 0
                && kept_nodes.contains(&leave)
                && dropped_nodes.contains(&proposal)
                && kinds_kept(|kind| {
                    matches!(kind, RulesExecutionNodeKind::ActivatedMana { .. })
                })
                && kinds_kept(|kind| matches!(kind, RulesExecutionNodeKind::Payment { .. }))
                && kinds_kept(|kind| matches!(kind, RulesExecutionNodeKind::Proposal)),
            "reach: a node opened before the start, tail nodes of each kept kind, and one to drop"
        );
        assert_eq!(
            journal
                .nodes()
                .iter()
                .skip(opened_before)
                .map(|node| node.identity)
                .collect::<Vec<_>>(),
            kept_nodes,
            "the tail keeps its non-proposal nodes and the proposal nodes holding a kept command"
        );
        assert!(!journal.contains_node(proposal));
        assert_eq!(
            journal.entries().take(START),
            before.entries().take(START),
            "entries before the start are untouched"
        );
        assert_eq!(
            journal.entries().skip(START),
            tail.iter()
                .filter(|entry| entry.retention() == JournalRetention::Turn
                    && !(entry.command.is_none() && dropped_nodes.contains(&entry.node)))
                .cloned()
                .collect::<im::Vector<_>>(),
            "the tail keeps its turn-retained entries less the dropped nodes' opening slots, in \
             order"
        );
        assert_eq!(
            journal.entries().len(),
            before.entries().len() - retired - dropped_nodes.len()
        );
        assert_eq!(
            journal.next_command_ordinal(),
            before.next_command_ordinal()
        );
        assert_eq!(
            journal.next_settlement_node_ordinal(),
            before.next_settlement_node_ordinal()
        );
        assert_eq!(journal.produced_mana(), before.produced_mana());
        assert_eq!(journal.spent_mana(), before.spent_mana());
        assert_nodes_name_their_entries("retired", &journal);
        assert_index_answers_as_the_scan("retired", &journal);
        let key = |turn_zone_change_index| PlayerLeaveMove {
            object_id: ObjectId(5),
            from: Zone::Library,
            to: Zone::Exile,
            turn_zone_change_index,
        };
        assert!(
            journal.records_player_leave_move(&key(0)),
            "CR 800.4a: the leave's sweep is kept"
        );
        assert!(
            !journal.entries().iter().any(|entry| entry.node == proposal
                && matches!(entry.command, Some(ResolvedRulesCommand::ZoneChange(_)))),
            "the proposal's zone change is retired"
        );

        let serialized = serde_json::to_value(&journal).unwrap();
        let reloaded: ResolvedRulesJournal = serde_json::from_value(serialized.clone())
            .expect("the load validator admits the retired ordinals' gaps");
        assert_eq!(reloaded, journal, "a reload derives the same index");

        let mut behind = serialized.clone();
        behind["next_command_ordinal"] = serde_json::json!(journal.entries().len() - 1);
        assert!(
            serde_json::from_value::<ResolvedRulesJournal>(behind).is_err(),
            "an allocator behind its last entry is still refused"
        );
        let mut nonmonotonic = serialized;
        let last = journal.entries().len() - 1;
        nonmonotonic["entries"][last]["ordinal"] =
            serde_json::json!(journal.entries()[last - 1].ordinal.0);
        assert!(
            serde_json::from_value::<ResolvedRulesJournal>(nonmonotonic).is_err(),
            "a repeated ordinal is still refused"
        );
    }

    /// CR 733.1b + CR 601.2i: a tracked-set rewrite is read only inside its action, so retiring
    /// from a position drops it, while a spell-cast edit, which a later finalize's load check
    /// names, is kept.
    #[test]
    fn retiring_drops_a_tracked_set_rewrite_and_keeps_a_spell_cast_edit() {
        use crate::types::game_state::GameState;
        use crate::types::zones::Zone;
        let mut state = GameState::new_two_player(7);
        let object = GameObject::new(
            ObjectId(71),
            crate::types::CardId(71),
            PlayerId(0),
            "Retention Test".to_string(),
            Zone::Stack,
        );
        let record = crate::game::restrictions::spell_cast_record_for(
            &object,
            Zone::Hand,
            crate::types::game_state::CastingVariant::Normal,
            false,
        );
        crate::game::ledger::rewrite_tracked_set(&mut state, TrackedSetId(1), |row| {
            row.members = Some(vec![ObjectId(9)]);
        });
        crate::game::ledger::record_spell_cast(&mut state, PlayerId(0), record)
            .expect("the cast records");
        let edits = |journal: &ResolvedRulesJournal| -> Vec<&'static str> {
            journal
                .entries()
                .iter()
                .filter_map(|entry| match &entry.command {
                    Some(ResolvedRulesCommand::LedgerEdit(command)) => Some(match command.edit {
                        ResolvedLedgerEdit::TrackedSet { .. } => "tracked set",
                        ResolvedLedgerEdit::SpellCast { .. } => "spell cast",
                        _ => "other",
                    }),
                    _ => None,
                })
                .collect()
        };
        let mut journal = state.resolved_rules_journal.clone();
        assert_eq!(
            edits(&journal),
            ["tracked set", "spell cast"],
            "reach: both edits are journaled"
        );
        journal.retire_action_scoped_since(0);
        assert_eq!(edits(&journal), ["spell cast"]);
    }

    fn prompt_transition(cause: RulesExecutionNodeRef) -> ResolvedPromptTransitionCommand {
        ResolvedPromptTransitionCommand {
            transition: ResolvedPromptTransition::Prompt {
                expected_old: WaitingFor::Priority {
                    player: PlayerId(0),
                },
                resulting: WaitingFor::Priority {
                    player: PlayerId(1),
                },
            },
            cause,
        }
    }

    /// CR 733.1b: a prompt transition is read only by its action's repetition measurement and
    /// replay, so retiring drops it, while a spell-cast edit is kept.
    #[test]
    fn retiring_drops_a_prompt_transition_and_keeps_a_spell_cast_edit() {
        use crate::types::game_state::GameState;
        use crate::types::zones::Zone;
        let mut state = GameState::new_two_player(7);
        let object = GameObject::new(
            ObjectId(71),
            crate::types::CardId(71),
            PlayerId(0),
            "Retention Test".to_string(),
            Zone::Stack,
        );
        let record = crate::game::restrictions::spell_cast_record_for(
            &object,
            Zone::Hand,
            crate::types::game_state::CastingVariant::Normal,
            false,
        );
        crate::game::ledger::record_spell_cast(&mut state, PlayerId(0), record)
            .expect("the cast records");
        let cause = state.current_or_begin_rules_execution_node();
        state
            .resolved_rules_journal
            .record_prompt_transition(prompt_transition(cause))
            .expect("the prompt transition records");
        let kinds = |journal: &ResolvedRulesJournal| -> Vec<&'static str> {
            journal
                .entries()
                .iter()
                .filter_map(|entry| match &entry.command {
                    Some(ResolvedRulesCommand::LedgerEdit(command)) => {
                        matches!(command.edit, ResolvedLedgerEdit::SpellCast { .. })
                            .then_some("spell cast")
                    }
                    Some(ResolvedRulesCommand::PromptTransition(_)) => Some("prompt"),
                    _ => None,
                })
                .collect()
        };
        let mut journal = state.resolved_rules_journal.clone();
        assert_eq!(
            kinds(&journal),
            ["spell cast", "prompt"],
            "reach: both commands are journaled"
        );
        journal.retire_action_scoped_since(0);
        assert_eq!(kinds(&journal), ["spell cast"]);
    }

    fn spell_cast_edit() -> ResolvedLedgerEdit {
        use crate::types::zones::Zone;
        let object = GameObject::new(
            ObjectId(71),
            crate::types::CardId(71),
            PlayerId(0),
            "Retention Test".to_string(),
            Zone::Stack,
        );
        ResolvedLedgerEdit::SpellCast {
            player: PlayerId(0),
            record: crate::game::restrictions::spell_cast_record_for(
                &object,
                Zone::Hand,
                crate::types::game_state::CastingVariant::Normal,
                false,
            ),
            expected_turn_count: 0,
            expected_game_count: 0,
            expected_turn_history_len: 0,
            expected_game_history_len: 0,
        }
    }

    fn record_edit(
        journal: &mut ResolvedRulesJournal,
        cause: RulesExecutionNodeRef,
        edit: ResolvedLedgerEdit,
    ) {
        journal
            .record_ledger_edit(ResolvedLedgerEditCommand { edit, cause })
            .unwrap();
    }

    /// CR 400.7: a journal written before the tap tally was keyed by incarnation
    /// stored the tapped object as a bare id, which decodes to
    /// `LEGACY_INCARNATION`. An `Increase` omits `change`, and a `Decrease`
    /// includes it.
    #[test]
    fn object_tapped_tally_edit_reads_legacy_journals_and_omits_an_increase() {
        let legacy: ResolvedLedgerEdit = serde_json::from_str(
            r#"{"TurnTally":{"tally":{"ObjectTapped":{"object":3}},"expected_old":0,"by":1}}"#,
        )
        .expect("a legacy object-tapped edit decodes");
        assert_eq!(
            legacy,
            ResolvedLedgerEdit::TurnTally {
                tally: ResolvedTurnTally::ObjectTapped {
                    object: ObjectIncarnationRef::of(ObjectId(3), LEGACY_INCARNATION),
                },
                expected_old: 0,
                by: 1,
                change: ResolvedTallyChange::Increase,
            }
        );

        let tally = ResolvedTurnTally::ObjectTapped {
            object: ObjectIncarnationRef::of(ObjectId(3), 2),
        };
        let increase = ResolvedLedgerEdit::TurnTally {
            tally: tally.clone(),
            expected_old: 0,
            by: 1,
            change: ResolvedTallyChange::Increase,
        };
        assert_eq!(
            serde_json::to_value(&increase).unwrap(),
            serde_json::json!({"TurnTally": {
                "tally": {"ObjectTapped": {"object": {"object_id": 3, "incarnation": 2}}},
                "expected_old": 0,
                "by": 1,
            }}),
            "an increase serializes with no change field"
        );
        let decrease = ResolvedLedgerEdit::TurnTally {
            tally,
            expected_old: 1,
            by: 1,
            change: ResolvedTallyChange::Decrease,
        };
        let json = serde_json::to_value(&decrease).unwrap();
        assert_eq!(json["TurnTally"]["change"], "Decrease");
        assert_eq!(
            serde_json::from_value::<ResolvedLedgerEdit>(json).unwrap(),
            decrease
        );
    }

    /// A decrease must withdraw at least one and no more than the tally holds.
    #[test]
    fn a_decrease_past_zero_is_an_invalid_turn_tally_edit() {
        let edit = |expected_old, by| ResolvedLedgerEdit::TurnTally {
            tally: ResolvedTurnTally::ObjectTapped {
                object: ObjectIncarnationRef::of(ObjectId(3), 2),
            },
            expected_old,
            by,
            change: ResolvedTallyChange::Decrease,
        };
        assert!(
            !ledger_edit_is_invalid(&edit(1, 1)),
            "reach: 1 - 1 is valid"
        );
        assert!(ledger_edit_is_invalid(&edit(1, 2)));
        assert!(ledger_edit_is_invalid(&edit(0, 1)));
        assert!(ledger_edit_is_invalid(&edit(1, 0)));
    }

    /// CR 733.1b: a turn tally and a loop-decision tally live on the state, so retiring drops
    /// their edits, while a spell-cast edit is kept.
    #[test]
    fn retiring_drops_the_tallies_and_keeps_a_spell_cast_edit() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        for edit in [
            ResolvedLedgerEdit::TurnTally {
                tally: ResolvedTurnTally::ObjectTapped {
                    object: ObjectIncarnationRef::of(ObjectId(3), 1),
                },
                expected_old: 0,
                by: 1,
                change: ResolvedTallyChange::Increase,
            },
            ResolvedLedgerEdit::LoopDecisionTallied {
                counter: ResolvedLoopDecisionCounter::Optional,
                expected_old: 0,
            },
            spell_cast_edit(),
        ] {
            record_edit(&mut journal, cause, edit);
        }
        let edits = |journal: &ResolvedRulesJournal| -> Vec<&'static str> {
            journal
                .entries()
                .iter()
                .filter_map(|entry| match &entry.command {
                    Some(ResolvedRulesCommand::LedgerEdit(command)) => Some(match command.edit {
                        ResolvedLedgerEdit::TurnTally { .. } => "turn tally",
                        ResolvedLedgerEdit::LoopDecisionTallied { .. } => "loop decision",
                        ResolvedLedgerEdit::SpellCast { .. } => "spell cast",
                        _ => "other",
                    }),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            edits(&journal),
            ["turn tally", "loop decision", "spell cast"],
            "reach: the three edits are journaled"
        );
        journal.retire_action_scoped_since(0);
        assert_eq!(edits(&journal), ["spell cast"]);
    }

    /// Proposal nodes opened from `start`: `a` and `g` hold one action-scoped command each, `b`
    /// one and a spell-cast edit, `c` one and a later activation's cause, `e` one and a produced
    /// pip, `f` none; `earlier`, opened before `start`, holds one there.
    struct RetirementBoard {
        journal: ResolvedRulesJournal,
        start: usize,
        earlier: RulesExecutionNodeRef,
        a: RulesExecutionNodeRef,
        b: RulesExecutionNodeRef,
        c: RulesExecutionNodeRef,
        e: RulesExecutionNodeRef,
        f: RulesExecutionNodeRef,
        g: RulesExecutionNodeRef,
        payment: RulesExecutionNodeRef,
    }

    fn retirement_board() -> RetirementBoard {
        let mut journal = ResolvedRulesJournal::default();
        let earlier = journal.begin_proposal().unwrap();
        let start = journal.entries().len();
        let proposal = |journal: &mut ResolvedRulesJournal| {
            let node = journal.begin_proposal().unwrap();
            journal
                .record_prompt_transition(prompt_transition(node))
                .unwrap();
            node
        };
        let a = proposal(&mut journal);
        journal
            .record_prompt_transition(prompt_transition(earlier))
            .unwrap();
        let b = proposal(&mut journal);
        record_edit(&mut journal, b, spell_cast_edit());
        let g = proposal(&mut journal);
        let c = proposal(&mut journal);
        let activation = journal
            .begin_activated_mana(ObjectIncarnationRef::of(ObjectId(1), 2), Some(c))
            .unwrap();
        journal.record_produced_mana(activation, unit(2)).unwrap();
        let e = proposal(&mut journal);
        journal.record_produced_mana(e, unit(1)).unwrap();
        let payment = journal
            .record_spent_mana(
                PlayerId(0),
                ManaPaymentRecipient::Object(ObjectIncarnationRef::of(ObjectId(4), 5)),
                &[unit(2)],
            )
            .unwrap()
            .unwrap();
        let f = journal.begin_proposal().unwrap();
        RetirementBoard {
            journal,
            start,
            earlier,
            a,
            b,
            c,
            e,
            f,
            g,
            payment,
        }
    }

    /// CR 733.1b: retiring drops, with its opening slot, each proposal node opened at or after the
    /// start that it leaves holding only that slot, and keeps one holding a kept command, one a
    /// later node names, one that produced mana, one that never held a command and one opened
    /// before the start; the index stays the one a reload derives.
    #[test]
    fn retiring_drops_the_proposal_nodes_it_empties_unless_named() {
        let RetirementBoard {
            mut journal,
            start,
            earlier,
            a,
            b,
            c,
            e,
            f,
            g,
            ..
        } = retirement_board();
        let before = journal.clone();
        assert!(
            [earlier, a, b, c, e, f, g]
                .iter()
                .all(|node| journal.contains_node(*node)),
            "reach: every node is recorded before the retirement"
        );

        journal.retire_action_scoped_since(start);

        for (node, kept) in [
            (earlier, true),
            (a, false),
            (b, true),
            (c, true),
            (e, true),
            (f, true),
            (g, false),
        ] {
            assert_eq!(journal.contains_node(node), kept, "{node:?}");
        }
        assert!(
            !journal.entries().iter().any(|entry| entry.node == a
                || entry.node == g
                || ((entry.node == earlier || entry.node == c) && entry.command.is_some())),
            "the dropped nodes' opening slots go with them, and `earlier` and `c` keep only theirs"
        );
        assert_eq!(journal.nodes().len(), before.nodes().len() - 2);
        assert_eq!(
            journal.next_settlement_node_ordinal(),
            before.next_settlement_node_ordinal()
        );
        assert_nodes_name_their_entries("retired", &journal);
        assert_index_answers_as_the_scan("retired", &journal);
        let reloaded: ResolvedRulesJournal =
            serde_json::from_value(serde_json::to_value(&journal).unwrap())
                .expect("the load validator admits the skipped node ordinals");
        assert_eq!(reloaded, journal);
    }

    /// CR 733.1b: a journal whose node ordinals skip where a retirement dropped nodes loads, and
    /// the load validator still refuses each reference to a missing node and each misordered or
    /// overrun node ordinal.
    #[test]
    fn a_journal_with_skipped_node_ordinals_loads_and_its_references_are_checked() {
        let RetirementBoard {
            mut journal,
            start,
            earlier,
            a,
            e,
            f,
            payment,
            ..
        } = retirement_board();
        let before = serde_json::to_value(&journal).unwrap();
        let a_slot = serde_json::to_value(
            journal
                .entries()
                .iter()
                .find(|entry| entry.node == a && entry.command.is_none())
                .unwrap()
                .as_ref(),
        )
        .unwrap();
        journal.retire_action_scoped_since(start);
        assert!(!journal.contains_node(a), "reach: `a` is dropped");
        let retired = serde_json::to_value(&journal).unwrap();
        let load = |value: serde_json::Value| {
            serde_json::from_value::<ResolvedRulesJournal>(value).map_err(|error| error.to_string())
        };
        let refused = |value: serde_json::Value, message: &str| {
            assert_eq!(
                load(value).map(|_| ()),
                Err(format!("invalid resolved-rules journal: {message}"))
            );
        };
        let position_of = |value: &serde_json::Value, node: RulesExecutionNodeRef| {
            let node = serde_json::to_value(node).unwrap();
            value["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .position(|candidate| candidate["identity"] == node)
                .unwrap()
        };
        let without = |node: RulesExecutionNodeRef| {
            let mut value = retired.clone();
            let identity = serde_json::to_value(node).unwrap();
            let position = position_of(&value, node);
            value["nodes"].as_array_mut().unwrap().remove(position);
            value["entries"]
                .as_array_mut()
                .unwrap()
                .retain(|entry| entry["node"] != identity);
            value
        };

        assert_eq!(load(retired.clone()).unwrap(), journal, "control");

        let mut slot_kept = retired.clone();
        let after_earlier = 1 + slot_kept["entries"]
            .as_array()
            .unwrap()
            .iter()
            .position(|entry| entry["node"] == serde_json::to_value(earlier).unwrap())
            .unwrap();
        slot_kept["entries"]
            .as_array_mut()
            .unwrap()
            .insert(after_earlier, a_slot);
        refused(slot_kept, "command entry references an unknown node");

        for field in ["caused_by", "depends_on"] {
            let name = |mut value: serde_json::Value| {
                let named = match field {
                    "caused_by" => serde_json::to_value(a).unwrap(),
                    _ => serde_json::to_value([a]).unwrap(),
                };
                let last = position_of(&value, f);
                value["nodes"][last][field] = named;
                value
            };
            assert!(load(name(before.clone())).is_ok(), "{field}: control");
            refused(
                name(retired.clone()),
                "node references an unknown dependency",
            );
        }

        refused(without(payment), "spent mana references unknown payment");
        refused(without(e), "produced mana references unknown node");

        let mut swapped = retired.clone();
        swapped["nodes"].as_array_mut().unwrap().swap(0, 1);
        refused(
            swapped,
            "settlement node identity is duplicate, nonmonotonic, or mismatched",
        );
        let mut repeated = retired.clone();
        repeated["nodes"][1]["ordinal"] = repeated["nodes"][0]["ordinal"].clone();
        refused(
            repeated,
            "settlement node identity is duplicate, nonmonotonic, or mismatched",
        );

        let mut behind = retired.clone();
        behind["next_settlement_node_ordinal"] = journal.nodes().back().unwrap().ordinal.0.into();
        refused(behind, "node allocator is behind its nodes");
    }

    /// A journaled prompt transition reloads as it was saved, and one whose cause is not its
    /// entry's node is refused at load.
    #[test]
    fn a_prompt_transition_reloads_and_its_cause_is_checked() {
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        let other = journal.begin_proposal().unwrap();
        journal
            .record_prompt_transition(prompt_transition(cause))
            .unwrap();
        let serialized = serde_json::to_value(&journal).unwrap();
        let reloaded: ResolvedRulesJournal =
            serde_json::from_value(serialized.clone()).expect("the journal reloads");
        assert_eq!(reloaded, journal);

        let mut unrelated = serialized;
        let last = journal.entries().len() - 1;
        let recorded = &mut unrelated["entries"][last]["command"]["PromptTransition"]["cause"];
        assert_eq!(*recorded, serde_json::to_value(cause).unwrap(), "reach");
        *recorded = serde_json::to_value(other).unwrap();
        assert!(
            serde_json::from_value::<ResolvedRulesJournal>(unrelated).is_err(),
            "a prompt transition attributed to another node is refused"
        );
    }

    /// CR 601.2 + CR 734.1: with a journal's allocators written back over its later records,
    /// retaining the allocated records restores that journal, and leaves an unextended one as is.
    #[test]
    fn retaining_the_allocated_records_restores_the_journal_its_allocators_name() {
        let mut journal = ResolvedRulesJournal::default();
        let held = journal.begin_proposal().unwrap();
        journal
            .record_prompt_transition(prompt_transition(held))
            .unwrap();
        journal.record_settle();
        assert_eq!(
            journal.settles().last(),
            Some(&journal.next_command_ordinal()),
            "reach: the last settle sits at the command allocator"
        );
        let serialized = serde_json::to_value(&journal).unwrap();

        let mut later = journal.clone();
        later
            .record_prompt_transition(prompt_transition(held))
            .unwrap();
        later.begin_proposal().unwrap();
        later.record_settle();
        let mut extended = serde_json::to_value(&later).unwrap();
        extended["next_command_ordinal"] = serialized["next_command_ordinal"].clone();
        extended["next_settlement_node_ordinal"] =
            serialized["next_settlement_node_ordinal"].clone();
        assert_ne!(extended, serialized, "reach: the later records are present");
        ResolvedRulesJournal::retain_allocated_serialized(&mut extended).unwrap();
        assert_eq!(extended, serialized);

        let mut unextended = serialized.clone();
        ResolvedRulesJournal::retain_allocated_serialized(&mut unextended).unwrap();
        assert_eq!(unextended, serialized);
    }

    use crate::types::game_state::GameState;

    fn commands(state: &GameState, pick: fn(&ResolvedRulesCommand) -> bool) -> usize {
        state
            .resolved_rules_journal
            .entries()
            .iter()
            .filter(|entry| entry.command.as_ref().is_some_and(pick))
            .count()
    }

    fn a_cause(state: &GameState) -> RulesExecutionNodeRef {
        state
            .resolved_rules_journal
            .entries()
            .back()
            .expect("the board's play is journaled")
            .node
    }

    /// An edit confined to a field `ResolvedAbility`'s `PartialEq` skips is recorded,
    /// and a replayed edit, finalize or removal whose recorded entry differs from the live one only
    /// there is refused, on Zulaport Cutthroat's trigger and Elixir of Immortality's activation.
    #[test]
    fn the_stack_checks_decide_on_what_an_entry_renders() {
        use crate::analysis::repetition_delta::position_eq_tests::altar_sacrificed;
        use crate::game::stack::{
            apply_resolved_stack_entry_edit, apply_resolved_stack_entry_finalize,
            apply_resolved_stack_removal, edit_stack_entry,
        };
        use crate::types::game_state::AbilityUsageKey;
        let (state, _) = altar_sacrificed();
        let position = state.stack.len() - 1;
        let entry = state.stack[position].clone();
        assert!(entry
            .ability()
            .is_some_and(|ability| ability.trigger_source.is_some()));
        let key = Some(Box::new(AbilityUsageKey {
            source: entry.source_id,
            provenance: None,
            description: None,
            fingerprint: "Zulaport Cutthroat".to_string(),
            grant_chain: Vec::new(),
        }));
        let mut keyed = entry.clone();
        keyed.ability_mut().unwrap().announced_usage_key = key.clone();
        assert_eq!(entry, keyed);

        let is_edit = |command: &ResolvedRulesCommand| {
            matches!(command, ResolvedRulesCommand::StackEntryEdit(_))
        };
        let mut recorded = state.clone();
        edit_stack_entry(&mut recorded, entry.id, |live| {
            live.ability_mut().unwrap().announced_usage_key = key.clone()
        });
        assert_eq!(commands(&recorded, is_edit), commands(&state, is_edit) + 1);
        assert_eq!(recorded.stack[position], keyed);
        recorded
            .resolved_rules_journal
            .validate_serialized_authority()
            .expect("the recorded edit validates");

        let cause = a_cause(&state);
        let edit = |expected_old: &StackEntry| ResolvedStackEntryEditCommand {
            object: entry.id,
            entry_position: position,
            expected_old: Box::new(expected_old.clone()),
            resulting: Box::new(keyed.clone()),
            cause,
        };
        assert_eq!(
            apply_resolved_stack_entry_edit(&mut state.clone(), &edit(&entry)),
            Ok(())
        );
        assert_eq!(
            apply_resolved_stack_entry_edit(&mut state.clone(), &edit(&keyed)),
            Err(ResolvedStackEntryEditReplayInvariantError::ExpectedOldMismatch(position))
        );

        // CR 601.2i + CR 602.2b: a finalize settles a spell or an activated ability, so its check
        // runs on Elixir of Immortality's activation.
        let activated = crate::analysis::repetition_delta::position_eq_tests::elixir_activated();
        let activation_position = activated.stack.len() - 1;
        let activation = activated.stack[activation_position].clone();
        let mut keyed_activation = activation.clone();
        keyed_activation.ability_mut().unwrap().announced_usage_key = key.clone();
        assert_eq!(activation, keyed_activation);
        let activation_cause = a_cause(&activated);
        let finalize = |expected_old: &StackEntry| ResolvedStackEntryFinalizeCommand {
            object: activation.id,
            entry_position: activation_position,
            expected_old_kind: Box::new(expected_old.kind.clone()),
            resulting_kind: Box::new(activation.kind.clone()),
            expected_old_paid_facts: None,
            resulting_paid_facts: None,
            expected_old_cast_occurrence: None,
            resulting_cast_occurrence: None,
            resulting_cycling_occurrence: None,
            interrupted_actors: Vec::new(),
            cause: activation_cause,
        };
        assert_eq!(
            apply_resolved_stack_entry_finalize(&mut activated.clone(), &finalize(&activation)),
            Ok(())
        );
        assert_eq!(
            apply_resolved_stack_entry_finalize(
                &mut activated.clone(),
                &finalize(&keyed_activation)
            ),
            Err(
                ResolvedStackEntryFinalizeReplayInvariantError::EntryKindMismatch(
                    activation_position
                )
            )
        );

        let removal = |removed: &StackEntry| ResolvedStackRemovalCommand {
            entry: Box::new(removed.clone()),
            index: position,
            resulting_depth: position,
            cause,
        };
        assert_eq!(
            apply_resolved_stack_removal(&mut state.clone(), &removal(&entry)),
            Ok(())
        );
        assert_eq!(
            apply_resolved_stack_removal(&mut state.clone(), &removal(&keyed)),
            Err(ResolvedStackRemovalReplayInvariantError::RemovedEntryMismatch)
        );
    }

    /// CR 603.3: the trigger queue's withdrawal and rewrite refuse a recorded context that
    /// differs from the queued one only in the life total its event reports, and a rewrite of
    /// only that reading is recorded.
    #[test]
    fn the_trigger_queue_checks_decide_on_what_a_context_renders() {
        use crate::analysis::repetition_delta::position_eq_tests::play_with_fire_paused;
        use crate::types::events::{GameEvent, LifeTotalReading};
        let state = play_with_fire_paused();
        let reread = |context: &mut PendingTriggerContext| {
            for event in &mut context.trigger_events {
                if let GameEvent::LifeChanged {
                    new_total: LifeTotalReading(Some(total)),
                    ..
                } = event
                {
                    total.total += 1;
                }
            }
        };
        let queued = state.deferred_triggers[0].clone();
        let mut stale = queued.clone();
        reread(&mut stale);
        assert_eq!(queued, stale);

        let withdrawal = |removed: &PendingTriggerContext| PositionalWithdrawal {
            positions: vec![0],
            removed: vec![removed.clone()],
        };
        assert_eq!(
            withdrawal(&queued).apply_to(&mut state.deferred_triggers.to_vec()),
            Ok(())
        );
        assert_eq!(
            withdrawal(&stale).apply_to(&mut state.deferred_triggers.to_vec()),
            Err(ResolvedRowEditInvariantError::WithdrawMismatch { position: 0 })
        );
        let rewrite = |expected_old: &PendingTriggerContext| ResolvedRowRewrite {
            index: 0,
            expected_old: expected_old.clone(),
            resulting: stale.clone(),
        };
        assert_eq!(
            apply_row_rewrites(&mut state.deferred_triggers.to_vec(), &[rewrite(&queued)]),
            Ok(())
        );
        assert_eq!(
            apply_row_rewrites(&mut state.deferred_triggers.to_vec(), &[rewrite(&stale)]),
            Err(ResolvedRowEditInvariantError::RewriteMismatch { index: 0 })
        );

        let is_rewrite = |command: &ResolvedRulesCommand| {
            matches!(
                command,
                ResolvedRulesCommand::TriggerCollection(ResolvedTriggerCollectionCommand {
                    collection: ResolvedTriggerCollection::Rewrite(rows),
                    ..
                }) if rows.len() == 1
            )
        };
        let mut rewritten = state.clone();
        crate::game::triggers::rewrite_deferred(&mut rewritten, 0.., |_, context| reread(context));
        assert_eq!(
            commands(&rewritten, is_rewrite),
            commands(&state, is_rewrite) + 1
        );
    }

    /// CR 400.7: the zone-record checks agree with the rendering of a record's source context,
    /// which omits `subject_scope` and writes `mana_cost`, on Gravecrawler's record of its
    /// sacrifice to Phyrexian Altar.
    #[test]
    fn the_zone_record_checks_decide_on_what_a_record_renders() {
        use crate::analysis::repetition_delta::position_eq_tests::altar_sacrificed;
        use crate::analysis::repetition_delta::rendered_eq;
        use crate::game::zones::{apply_resolved_zone_record_edit, rewrite_zone_rows, row_rewrite};
        use crate::types::game_state::SubjectIncarnationScope;
        use crate::types::mana::{ManaCost, ManaCostShard};
        use crate::types::zones::Zone;
        let (state, gravecrawler) = altar_sacrificed();
        let rows = &state.zone_changes_this_turn;
        let index = rows
            .iter()
            .position(|row| {
                row.object_id == gravecrawler
                    && row.from_zone == Some(Zone::Battlefield)
                    && row.to_zone == Zone::Graveyard
            })
            .expect("Gravecrawler's sacrifice is recorded");
        let record = rows[index].clone();
        assert!(matches!(
            &record.trigger_source_context,
            Some(context) if context.mana_cost == ManaCost::Cost { shards: vec![ManaCostShard::Black], generic: 0 }
        ));
        let scope = |row: &mut ZoneChangeRecord| {
            row.trigger_source_context.as_mut().unwrap().subject_scope =
                SubjectIncarnationScope::DepartureWindow
        };
        let mut scoped = record.clone();
        scope(&mut scoped);
        assert!(record != scoped && rendered_eq(&record, &scoped));

        assert!(row_rewrite(rows, index, |row| row.power = (Some(9)).into()).is_some());
        assert!(row_rewrite(rows, index, scope).is_none());
        let is_zone_record =
            |command: &ResolvedRulesCommand| matches!(command, ResolvedRulesCommand::ZoneRecord(_));
        let mut costed = state.clone();
        let row = row_rewrite(rows, index, |row| {
            row.trigger_source_context.as_mut().unwrap().mana_cost = ManaCost::zero()
        });
        assert!(row.is_some());
        rewrite_zone_rows(&mut costed, row, None);
        assert_eq!(
            commands(&costed, is_zone_record),
            commands(&state, is_zone_record) + 1
        );

        let rewrite = |expected_old: &ZoneChangeRecord, resulting: &ZoneChangeRecord| {
            ResolvedZoneRecordEdit::Rewrite {
                zone_change: Some(Box::new(ResolvedRowRewrite {
                    index,
                    expected_old: expected_old.clone(),
                    resulting: resulting.clone(),
                })),
                battlefield_entry: None,
            }
        };
        let mut powered = record.clone();
        powered.power = (Some(9)).into();
        let replay = ResolvedZoneRecordCommand {
            edit: rewrite(&scoped, &powered),
            cause: a_cause(&state),
        };
        assert_eq!(
            apply_resolved_zone_record_edit(&mut state.clone(), &replay),
            Ok(())
        );
        assert!(!zone_record_edit_is_invalid(&rewrite(&record, &powered)));
        assert!(zone_record_edit_is_invalid(&rewrite(&record, &scoped)));
    }
}
